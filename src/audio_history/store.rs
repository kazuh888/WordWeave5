//! Immutable publication boundary. Publishing objects is not a host commit.
//! I1b-2a signatures are fixed before independent behavioral tests.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::store::{acquire_progress_write, ExternalExportGuard, ProgressGateError};

use super::closure::{contract_error, related, ReadSession, DOCUMENT_CAP};
use super::mutation::{conflict, ObjectPlan, PlanOutcome};
use super::recovery::{self, RecoveryIntent};
use super::*;

fn gate_error(err: ProgressGateError) -> HistoryError {
    error(match err {
        ProgressGateError::Reentrant => HistoryErrorKind::Busy,
        ProgressGateError::Poisoned | ProgressGateError::WriteBlocked => HistoryErrorKind::Io,
    })
}

pub trait CommittedHistoryHead {
    fn read_current(&self, storage: &Storage) -> Result<Option<RootRef>, HistoryError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryQuota {
    pub limit_bytes: u64,
}

impl HistoryQuota {
    pub fn v1() -> Self {
        Self {
            limit_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialTarget {
    pub id: TrialId,
    pub expected: BlobRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateConfirmation {
    pub original: Sha256,
    pub matches: Vec<TrialId>,
    pub confirmed_at: RecordedAt,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoryMutation {
    CreateTrial {
        id: TrialId,
        created_at: RecordedAt,
        input: FrozenInput,
        claim: PracticeClaim,
        #[serde(deserialize_with = "Option::deserialize")]
        duplicate: Option<DuplicateConfirmation>,
    },
    ConfirmPractice {
        target: TrialTarget,
        claim: PracticeClaim,
        #[serde(deserialize_with = "Option::deserialize")]
        duplicate: Option<DuplicateConfirmation>,
    },
    AddAnalysisRun {
        target: TrialTarget,
        run: AnalysisRun,
    },
    AddAdviceRun {
        target: TrialTarget,
        run: AdviceRun,
    },
    /// Finish a successful Sending run and append its matching evidence in
    /// one revision. AddAdviceRun keeps the original intent and plan format.
    CompleteAdviceRun {
        target: TrialTarget,
        run: AdviceRun,
    },
    AddReflection {
        target: TrialTarget,
        reflection: Reflection,
    },
    AddMatchEvidence {
        target: TrialTarget,
        evidence: MatchEvidence,
    },
    SetTrash {
        target: TrialTarget,
        #[serde(deserialize_with = "Option::deserialize")]
        trashed_at: Option<RecordedAt>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmationKind {
    Practice,
    Match,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiredConfirmation {
    pub trial: TrialId,
    pub kind: ConfirmationKind,
}

#[derive(Clone, Copy)]
pub(super) struct LearnerConfirmation<'a> {
    kind: ConfirmationKind,
    pub(super) target: &'a TrialTarget,
}

pub(super) fn learner_confirmation(mutation: &HistoryMutation) -> Option<LearnerConfirmation<'_>> {
    match mutation {
        HistoryMutation::ConfirmPractice { target, .. } => Some(LearnerConfirmation {
            kind: ConfirmationKind::Practice,
            target,
        }),
        HistoryMutation::AddMatchEvidence {
            target,
            evidence: MatchEvidence::HumanConfirmed { .. },
        } => Some(LearnerConfirmation {
            kind: ConfirmationKind::Match,
            target,
        }),
        _ => None,
    }
}

pub struct FrozenHistoryRequest {
    mutation: HistoryMutation,
    mutation_json: String,
    request: Sha256,
    pub(super) payloads: BTreeMap<Sha256, Arc<[u8]>>,
}

impl fmt::Debug for FrozenHistoryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrozenHistoryRequest")
            .field("request", &self.request)
            .field("payload_count", &self.payloads.len())
            .finish_non_exhaustive()
    }
}

impl FrozenHistoryRequest {
    pub fn new(mutation: HistoryMutation, payloads: Vec<Arc<[u8]>>) -> Result<Self, HistoryError> {
        mutation.validate()?;
        let mutation_json = serde_json::to_string(&mutation)
            .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
        Self::from_exact(mutation_json, payloads)
    }

    fn from_exact(mutation_json: String, payloads: Vec<Arc<[u8]>>) -> Result<Self, HistoryError> {
        if mutation_json.len() > recovery::INTENT_CAP {
            return Err(error(HistoryErrorKind::LimitExceeded));
        }
        let mutation: HistoryMutation = serde_json::from_str(&mutation_json)
            .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
        mutation.validate()?;
        let request = hash_bytes(mutation_json.as_bytes())?;
        let mut retained: BTreeMap<Sha256, Arc<[u8]>> = BTreeMap::new();
        for bytes in payloads {
            if bytes.len() as u64 > DOCUMENT_CAP {
                return Err(error(HistoryErrorKind::LimitExceeded));
            }
            let hash = hash_bytes(&bytes)?;
            related(mutation.payload_refs().iter().any(|reference| {
                reference.sha256 == hash && reference.bytes == bytes.len() as u64
            }))?;
            if let Some(previous) = retained.get(&hash) {
                related(previous.as_ref() == bytes.as_ref())?;
            } else {
                retained.insert(hash, bytes);
            }
        }
        Ok(Self {
            mutation,
            mutation_json,
            request,
            payloads: retained,
        })
    }

    pub fn request_hash(&self) -> &Sha256 {
        &self.request
    }
    pub fn mutation_json(&self) -> &str {
        &self.mutation_json
    }
    pub fn mutation(&self) -> &HistoryMutation {
        &self.mutation
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaLedger {
    pub object_bytes: u64,
    pub recovery_bytes: u64,
    pub residual_bytes: u64,
    pub retained_bytes: u64,
    pub limit_bytes: u64,
    pub warning: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaPlan {
    pub before: QuotaLedger,
    pub added_object_bytes: u64,
    pub intent_delta_bytes: i64,
    pub projected_bytes: u64,
}

pub struct PreparedHistory {
    reviewed_missing: Option<Vec<BlobRef>>,
    quota: QuotaPlan,
    session: Arc<()>,
    intent: RecoveryIntent,
    intent_bytes: Vec<u8>,
    plan: ObjectPlan,
}

impl fmt::Debug for PreparedHistory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedHistory")
            .field("operation", &self.intent.operation)
            .field("request", &self.intent.request)
            .field("root", &self.plan.root)
            .field("object_count", &self.plan.objects.len())
            .field("quota", &self.quota)
            .finish_non_exhaustive()
    }
}

impl PreparedHistory {
    pub fn quota_plan(&self) -> &QuotaPlan {
        &self.quota
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedHistory {
    pub base: Option<RootRef>,
    pub next: RootRef,
    pub operation: OperationId,
    pub request: Sha256,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedHistory {
    pub current: RootRef,
    pub operation: OperationId,
    pub receipt: OperationReceipt,
}

// The host supplies these observations only for a manually selected recovery.
// The ordinary writer and same-operation retries keep their existing contracts.
pub(super) struct ReviewedIntent {
    pub(super) root: Option<RootRef>,
    pub(super) candidate: RecoveryCandidate,
    pub(super) digest: Sha256,
    // After a successful resume only this exact (possibly rebased) intent can
    // be retried. Missing objects may then decrease due to our own writes.
    pub(super) resumed: std::sync::OnceLock<Sha256>,
    pub(super) issued: std::sync::atomic::AtomicBool,
}

impl ReviewedIntent {
    pub(super) fn unissued(&self) -> bool {
        !self.issued.load(std::sync::atomic::Ordering::Acquire)
    }

    fn issue(&self) {
        self.issued
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Debug)]
pub enum PrepareOutcome {
    Ready(PreparedHistory),
    AlreadyCommitted(CommittedHistory),
    DuplicateConfirmationRequired(Vec<TrialId>),
}

#[derive(Debug)]
pub enum PublishOutcome {
    Published(PublishedHistory),
    AlreadyCommitted(CommittedHistory),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryCheckpoint {
    BeforeIntent,
    AfterIntent,
    BeforeObject { index: usize },
    AfterObject { index: usize },
    BeforeClosure,
    AfterClosure,
    BeforeFinish,
    AfterFinish,
}

pub trait HistoryFaults {
    fn check(&self, point: HistoryCheckpoint) -> Result<(), HistoryError>;
}

pub struct NoHistoryFaults;

impl HistoryFaults for NoHistoryFaults {
    fn check(&self, _point: HistoryCheckpoint) -> Result<(), HistoryError> {
        Ok(())
    }
}

pub struct HistoryWriter<'a> {
    storage: &'a mut Storage,
    head: &'a dyn CommittedHistoryHead,
    quota: HistoryQuota,
    faults: &'a dyn HistoryFaults,
    session: Arc<()>,
}

#[derive(Debug)]
pub(crate) struct RecoveryExportRecord {
    pub operation: OperationId,
    pub state: RecoveryState,
}

#[derive(Debug)]
pub(crate) struct RecoveryExportSnapshot {
    pub complete: bool,
    pub records: Vec<RecoveryExportRecord>,
    pub diagnostics: Vec<HistoryError>,
}

fn recovery_for_export_with<O, F>(
    storage: &Storage,
    expected: Option<&RootRef>,
    _guard: &ExternalExportGuard,
    enumerate: O,
    before_final_check: F,
) -> Result<RecoveryExportSnapshot, HistoryError>
where
    O: FnOnce(&Storage) -> Result<(Vec<OperationId>, Vec<HistoryError>), HistoryError>,
    F: FnOnce(&Storage),
{
    export_recovery_guard(storage)?;
    let head = crate::store::ProgressHistoryHead;
    let reference = head.read_current(storage)?;
    conflict(reference.as_ref() == expected)?;
    let reader = publication_reader(storage)?;
    let current = read_history_at(&reader, reference)?;
    let mut snapshot = RecoveryExportSnapshot {
        complete: false,
        records: Vec::new(),
        diagnostics: Vec::new(),
    };
    match enumerate(storage) {
        Ok((operations, diagnostics)) => {
            snapshot.diagnostics = diagnostics;
            for operation in operations {
                let intent = match recovery::read_intent(storage, &operation)
                    .and_then(|value| value.ok_or_else(|| error(HistoryErrorKind::MissingObject)))
                {
                    Ok((intent, _)) => intent,
                    Err(err) => {
                        snapshot.diagnostics.push(err);
                        continue;
                    }
                };
                let state = match classify_with_reader(&reader, &intent, &current, false) {
                    Ok(IntentDisposition::Candidate(state, _)) => state,
                    Ok(IntentDisposition::ExpiredConfirmation { .. }) => RecoveryState::Conflict,
                    Ok(IntentDisposition::Superseded(_)) => {
                        snapshot.diagnostics.push(error(HistoryErrorKind::Conflict));
                        RecoveryState::Conflict
                    }
                    Err(err) => {
                        let state = if err.kind == HistoryErrorKind::Conflict {
                            RecoveryState::Conflict
                        } else {
                            RecoveryState::Damaged
                        };
                        snapshot.diagnostics.push(err);
                        state
                    }
                };
                snapshot.records.push(RecoveryExportRecord {
                    operation: intent.operation,
                    state,
                });
            }
            snapshot.complete = true;
        }
        Err(err) => snapshot.diagnostics.push(err),
    }
    // Partial enumeration must not hide a changed head or pending commit.
    before_final_check(storage);
    export_recovery_guard(storage)?;
    conflict(head.read_current(storage)?.as_ref() == expected)?;
    Ok(snapshot)
}

fn export_recovery_guard(storage: &Storage) -> Result<(), HistoryError> {
    recovery::guard(storage)?;
    let pending = crate::commit::pending_checked(&storage.dir).map_err(|err| {
        error(match err {
            crate::commit::PendingCheckError::UnsafePath => HistoryErrorKind::UnsafePath,
            crate::commit::PendingCheckError::Io => HistoryErrorKind::Io,
        })
    })?;
    if pending {
        return Err(error(HistoryErrorKind::PendingMaterial));
    }
    Ok(())
}

struct CurrentHistory {
    reference: Option<RootRef>,
    document: HistoryRoot,
    closure: Vec<BlobRef>,
}

/// Only the interruption inspector separates these from ordinary conflicts.
/// Bind the exact on-disk intent to the current head of its own trial.
pub(super) type SupersededIntents = BTreeMap<OperationId, (Sha256, TrialTarget)>;

enum IntentDisposition {
    Candidate(RecoveryState, Vec<BlobRef>),
    Superseded(TrialTarget),
    ExpiredConfirmation {
        kind: ConfirmationKind,
        head: TrialTarget,
    },
}

impl<'a> HistoryWriter<'a> {
    pub(crate) fn recovery_for_export(
        storage: &Storage,
        expected: Option<&RootRef>,
        guard: &ExternalExportGuard,
    ) -> Result<RecoveryExportSnapshot, HistoryError> {
        recovery_for_export_with(storage, expected, guard, recovery::operations, |_| {})
    }

    pub(crate) fn verify_publication_under_guard(
        storage: &Storage,
        published: &PublishedHistory,
        guard: &crate::store::ProgressWriteGuard,
    ) -> Result<(), HistoryError> {
        guard.ensure_writable().map_err(gate_error)?;
        recovery::guard(storage)?;
        published.operation.validate().map_err(contract_error)?;
        published.request.validate().map_err(contract_error)?;
        if let Some(base) = &published.base {
            base.validate().map_err(contract_error)?;
        }
        published.next.validate().map_err(contract_error)?;
        let head = crate::store::ProgressHistoryHead;
        conflict(head.read_current(storage)? == published.base)?;
        let (intent, raw) = recovery::read_intent(storage, &published.operation)?
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        conflict(
            intent.operation == published.operation
                && intent.request == published.request
                && intent.base == published.base
                && intent.planned_root == published.next,
        )?;
        let request = FrozenHistoryRequest::from_exact(intent.mutation_json.clone(), vec![])?;
        let reader = publication_reader(storage)?;
        let base = read_history_at(&reader, published.base.clone())?;
        conflict(!base.document.receipts.contains_key(&published.operation))?;
        if let Some(confirmation) = learner_confirmation(request.mutation()) {
            check_confirmation_intents(
                storage,
                &reader,
                base.reference.as_ref(),
                &base.document,
                confirmation,
                Some(&published.operation),
            )?;
        }
        let (plan, missing) = checked_old_plan_with_reader(&reader, &intent, &request)?;
        if !missing.is_empty() {
            return Err(error(HistoryErrorKind::MissingObject));
        }
        let plan = plan.complete()?;
        let next = read_history_at(&reader, Some(plan.root))?;
        let receipt = next
            .document
            .receipts
            .get(&published.operation)
            .ok_or_else(|| error(HistoryErrorKind::RelationshipMismatch))?;
        related(
            receipt.request == published.request
                && receipt.affected == [request.mutation().affected().clone()]
                && receipt.committed_revision == next.document.revision,
        )?;
        recovery::guard(storage)?;
        conflict(head.read_current(storage)? == published.base)?;
        let latest = recovery::read_intent(storage, &published.operation)?
            .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
        conflict(latest.1 == raw)
    }

    pub(crate) fn confirm_publication(
        storage: &Storage,
        published: &PublishedHistory,
    ) -> Result<CommittedHistory, HistoryError> {
        confirm_with_reader_and_head(
            storage,
            &publication_reader(storage)?,
            &crate::store::ProgressHistoryHead,
            published,
        )
    }

    pub fn new(
        storage: &'a mut Storage,
        head: &'a dyn CommittedHistoryHead,
        quota: HistoryQuota,
    ) -> Result<Self, HistoryError> {
        Self::with_faults(storage, head, quota, &NoHistoryFaults)
    }

    pub fn with_faults(
        storage: &'a mut Storage,
        head: &'a dyn CommittedHistoryHead,
        quota: HistoryQuota,
        faults: &'a dyn HistoryFaults,
    ) -> Result<Self, HistoryError> {
        if quota.limit_bytes == 0 {
            return Err(error(HistoryErrorKind::InvalidDocument));
        }
        recovery::paths(storage)?;
        Ok(Self {
            storage,
            head,
            quota,
            faults,
            session: Arc::new(()),
        })
    }

    pub fn prepare(
        &mut self,
        operation: OperationId,
        base: Option<&RootRef>,
        request: &FrozenHistoryRequest,
    ) -> Result<PrepareOutcome, HistoryError> {
        let _guard = acquire_progress_write().map_err(gate_error)?;
        operation.validate().map_err(contract_error)?;
        recovery::guard(self.storage)?;
        let inventory = recovery::inventory(self.storage, self.quota)?;
        let current = self.current(inventory.ledger.retained_bytes)?;
        if let Some(committed) = Self::receipt(
            &current,
            &operation,
            request.request_hash(),
            request.mutation().affected(),
        )? {
            return Ok(PrepareOutcome::AlreadyCommitted(committed));
        }
        conflict(current.reference.as_ref() == base)?;
        if let Some((intent, _)) = recovery::read_intent(self.storage, &operation)? {
            conflict(
                intent.request == *request.request_hash()
                    && intent.mutation_json == request.mutation_json(),
            )?;
            return Err(error(HistoryErrorKind::Busy));
        }
        if inventory.ledger.retained_bytes > self.quota.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        let reader = self.reader(inventory.ledger.retained_bytes)?;
        if let Some(confirmation) = learner_confirmation(request.mutation()) {
            check_confirmation_intents(
                self.storage,
                &reader,
                current.reference.as_ref(),
                &current.document,
                confirmation,
                None,
            )?;
        }
        let plan = match mutation::plan(&reader, current.document, &operation, request)? {
            PlanOutcome::Duplicate(ids) => {
                return Ok(PrepareOutcome::DuplicateConfirmationRequired(ids))
            }
            PlanOutcome::Planned(plan) => plan,
        };
        // Replacing the root retains all old Trial revisions, but the base root
        // itself is no longer a closure edge. Bound nodes before creating intent.
        let mut nodes: BTreeSet<_> = current.closure.iter().map(|r| &r.sha256).collect();
        if let Some(root) = &current.reference {
            nodes.remove(&root.as_blob().sha256);
        }
        for object in &plan.objects {
            nodes.insert(&object.reference.sha256);
        }
        if nodes.len() > 100_000 {
            return Err(error(HistoryErrorKind::LimitExceeded));
        }
        let intent = RecoveryIntent {
            schema_version: 1,
            operation,
            request: request.request_hash().clone(),
            mutation_json: request.mutation_json().to_owned(),
            base: current.reference,
            planned_root: plan.root.clone(),
            planned_objects: plan.objects.iter().map(|o| o.reference.clone()).collect(),
        };
        let intent_bytes = intent.encode()?;
        let added_object_bytes = Self::missing_bytes(&inventory, &plan)?;
        let intent_delta_bytes = i64::try_from(intent_bytes.len())
            .map_err(|_| error(HistoryErrorKind::LimitExceeded))?;
        let projected_bytes = recovery::add(
            recovery::add(inventory.ledger.retained_bytes, added_object_bytes)?,
            intent_bytes.len() as u64,
        )?;
        if projected_bytes > self.quota.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        let quota = QuotaPlan {
            before: inventory.ledger,
            added_object_bytes,
            intent_delta_bytes,
            projected_bytes,
        };
        self.faults.check(HistoryCheckpoint::BeforeIntent)?;
        self.unchanged(&intent.base)?;
        recovery::save_intent(self.storage, &intent, &intent_bytes)?;
        self.faults.check(HistoryCheckpoint::AfterIntent)?;
        Ok(PrepareOutcome::Ready(PreparedHistory {
            reviewed_missing: None,
            quota,
            session: Arc::clone(&self.session),
            intent,
            intent_bytes,
            plan,
        }))
    }

    pub fn publish(&mut self, prepared: &PreparedHistory) -> Result<PublishOutcome, HistoryError> {
        self.publish_checked(prepared, None)
    }

    pub(super) fn publish_checked(
        &mut self,
        prepared: &PreparedHistory,
        review: Option<&ReviewedIntent>,
    ) -> Result<PublishOutcome, HistoryError> {
        let _guard = acquire_progress_write().map_err(gate_error)?;
        conflict(prepared.reviewed_missing.is_some() == review.is_some())?;
        conflict(Arc::ptr_eq(&self.session, &prepared.session))?;
        recovery::guard(self.storage)?;
        let inventory = recovery::inventory(self.storage, self.quota)?;
        let current = self.current(inventory.ledger.retained_bytes)?;
        let mutation: HistoryMutation = serde_json::from_str(&prepared.intent.mutation_json)
            .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
        if let Some(committed) = Self::receipt(
            &current,
            &prepared.intent.operation,
            &prepared.intent.request,
            mutation.affected(),
        )? {
            conflict(!review.is_some_and(ReviewedIntent::unissued))?;
            return Ok(PublishOutcome::AlreadyCommitted(committed));
        }
        conflict(current.reference == prepared.intent.base)?;
        let Some((intent, bytes)) =
            recovery::read_intent(self.storage, &prepared.intent.operation)?
        else {
            return Err(error(HistoryErrorKind::MissingObject));
        };
        conflict(intent == prepared.intent && bytes == prepared.intent_bytes)?;
        if let Some(confirmation) = learner_confirmation(&mutation) {
            check_confirmation_intents(
                self.storage,
                &self.reader(inventory.ledger.retained_bytes)?,
                current.reference.as_ref(),
                &current.document,
                confirmation,
                Some(&intent.operation),
            )?;
        }
        let missing = Self::missing_bytes(&inventory, &prepared.plan)?;
        if inventory.ledger.retained_bytes > self.quota.limit_bytes
            || recovery::add(inventory.ledger.retained_bytes, missing)? > self.quota.limit_bytes
        {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        for (index, object) in prepared.plan.objects.iter().enumerate() {
            self.faults
                .check(HistoryCheckpoint::BeforeObject { index })?;
            if let (0, Some(review), Some(expected)) = (index, review, &prepared.reviewed_missing) {
                // Resume and publication hold separate writer guards. Recheck
                // missing objects at the first publication boundary as well.
                let current = recovery::inventory(self.storage, self.quota)?;
                conflict(Self::missing_objects(&current, &prepared.plan) == *expected)?;
                conflict(
                    review.root == prepared.intent.base
                        && review.resumed.get() == Some(&hash_bytes(&prepared.intent_bytes)?),
                )?;
            }
            self.unchanged(&prepared.intent.base)?;
            // Recheck the intent before each object. A removed or replaced intent
            // must never grant publication authority to a surviving memory token.
            let stored = recovery::read_intent(self.storage, &prepared.intent.operation)?;
            conflict(stored.as_ref().is_some_and(|(intent, bytes)| {
                intent == &prepared.intent && bytes == &prepared.intent_bytes
            }))?;
            if let Some(review) = review {
                review.issue();
            }
            crate::assets::AssetStore::new(self.storage.dir.join("audio-history"))
                .put(crate::assets::AssetKind::FileBlob, &object.bytes)
                .map_err(|_| error(HistoryErrorKind::Io))?;
            let reader = self.reader(self.quota.limit_bytes)?;
            let actual = ReadSession::new(&reader).bytes(&object.reference, DOCUMENT_CAP)?;
            related(actual.as_slice() == object.bytes.as_ref())?;
            self.faults
                .check(HistoryCheckpoint::AfterObject { index })?;
        }
        self.faults.check(HistoryCheckpoint::BeforeClosure)?;
        self.unchanged(&prepared.intent.base)?;
        self.reader(self.quota.limit_bytes)?
            .verify_closure(&prepared.plan.root)?;
        self.faults.check(HistoryCheckpoint::AfterClosure)?;
        self.unchanged(&prepared.intent.base)?;
        Ok(PublishOutcome::Published(PublishedHistory {
            base: prepared.intent.base.clone(),
            next: prepared.plan.root.clone(),
            operation: prepared.intent.operation.clone(),
            request: prepared.intent.request.clone(),
        }))
    }

    pub fn quota(&self) -> Result<QuotaLedger, HistoryError> {
        Ok(recovery::inventory(self.storage, self.quota)?.ledger)
    }

    /// A bounded read-only snapshot; candidate states never grant write authority.
    pub fn recover(&self, after: Option<&OperationId>) -> RecoveryView {
        self.recover_page(after, None)
    }

    pub(super) fn recover_page(
        &self,
        after: Option<&OperationId>,
        superseded: Option<&mut SupersededIntents>,
    ) -> RecoveryView {
        self.scan_page(after, superseded, None, None)
    }

    pub(super) fn scan_page(
        &self,
        after: Option<&OperationId>,
        mut superseded: Option<&mut SupersededIntents>,
        mut digests: Option<&mut BTreeMap<OperationId, Sha256>>,
        mut expired: Option<&mut BTreeMap<OperationId, ExpiredConfirmation>>,
    ) -> RecoveryView {
        let mut view = RecoveryView {
            candidates: Vec::new(),
            next_after: None,
            diagnostics: Vec::new(),
        };
        let result = (|| -> Result<(), HistoryError> {
            let (operations, diagnostics) = recovery::operations(self.storage)?;
            view.diagnostics.extend(diagnostics);
            if let Some(after) = after {
                after.validate().map_err(contract_error)?;
                if !operations.contains(after) {
                    return Err(error(HistoryErrorKind::InvalidDocument));
                }
            }
            let current = self.current(u64::MAX)?;
            let remaining: Vec<_> = operations
                .iter()
                .filter(|id| after.is_none_or(|after| *id > after))
                .collect();
            for operation in remaining.iter().take(32) {
                let (intent, bytes) = match self.required_intent(operation) {
                    Ok(pair) => pair,
                    Err(err) => {
                        view.diagnostics.push(err);
                        continue;
                    }
                };
                let mut candidate = RecoveryCandidate {
                    operation: intent.operation.clone(),
                    request: intent.request.clone(),
                    state: RecoveryState::Damaged,
                    missing: vec![],
                };
                match classify_with_reader(
                    &self.reader(u64::MAX)?,
                    &intent,
                    &current,
                    superseded.is_some(),
                ) {
                    Ok(IntentDisposition::ExpiredConfirmation { head, kind })
                        if superseded.is_none() =>
                    {
                        candidate.state = RecoveryState::Conflict;
                        if let Some(expired) = expired.as_deref_mut() {
                            expired.insert(
                                intent.operation,
                                ExpiredConfirmation {
                                    trial: head.id,
                                    kind,
                                },
                            );
                        }
                    }
                    Ok(
                        IntentDisposition::Superseded(head)
                        | IntentDisposition::ExpiredConfirmation { head, .. },
                    ) => {
                        let records = superseded
                            .as_deref_mut()
                            .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
                        let observation = (hash_bytes(&bytes)?, head);
                        conflict(records.insert(intent.operation, observation).is_none())?;
                        continue;
                    }
                    Ok(IntentDisposition::Candidate(state, missing)) => {
                        if let Some(digests) = digests.as_deref_mut() {
                            digests.insert(intent.operation.clone(), hash_bytes(&bytes)?);
                        }
                        candidate.state = state;
                        candidate.missing = missing;
                    }
                    Err(err) => {
                        if err.kind == HistoryErrorKind::Conflict {
                            candidate.state = RecoveryState::Conflict;
                        }
                        view.diagnostics.push(err);
                    }
                }
                view.candidates.push(candidate);
            }
            if remaining.len() > 32 {
                view.next_after = Some(remaining[31].clone());
            }
            // Do not return readiness computed from a head that moved mid-scan.
            conflict(self.head.read_current(self.storage)? == current.reference)?;
            recovery::paths(self.storage)?;
            Ok(())
        })();
        if let Err(err) = result {
            if let Some(expired) = expired {
                expired.clear();
            }
            for candidate in &mut view.candidates {
                candidate.state = if err.kind == HistoryErrorKind::Conflict {
                    RecoveryState::Conflict
                } else {
                    RecoveryState::Damaged
                };
            }
            view.diagnostics.push(err);
        }
        view
    }

    pub fn read_recovery_request(
        &self,
        operation: &OperationId,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<FrozenHistoryRequest, HistoryError> {
        let (intent, _) = self.required_intent(operation)?;
        let request = FrozenHistoryRequest::from_exact(intent.mutation_json.clone(), payloads)?;
        self.checked_old_plan(&intent, &request)?.0.complete()?;
        Ok(request)
    }

    pub fn resume(
        &mut self,
        operation: &OperationId,
        request: &FrozenHistoryRequest,
    ) -> Result<PrepareOutcome, HistoryError> {
        self.resume_checked(operation, request, None)
    }

    pub(super) fn check_review(&self, review: &ReviewedIntent) -> Result<(), HistoryError> {
        let current = self.current(u64::MAX)?;
        conflict(current.reference == review.root)?;
        let c = &review.candidate;
        let (intent, bytes) = self.required_intent(&c.operation)?;
        let resumed = review.resumed.get();
        conflict(
            intent.request == c.request
                && &hash_bytes(&bytes)? == resumed.unwrap_or(&review.digest),
        )?;
        if review.unissued() {
            let state = classify_with_reader(&self.reader(u64::MAX)?, &intent, &current, false)?;
            conflict(matches!(state, IntentDisposition::Candidate(state, missing)
                if state == c.state && missing == c.missing))?;
        }
        self.unchanged(&review.root)
    }

    pub(super) fn resume_checked(
        &mut self,
        operation: &OperationId,
        request: &FrozenHistoryRequest,
        review: Option<&ReviewedIntent>,
    ) -> Result<PrepareOutcome, HistoryError> {
        let _guard = acquire_progress_write().map_err(gate_error)?;
        operation.validate().map_err(contract_error)?;
        recovery::guard(self.storage)?;
        let (old, old_bytes) = self.required_intent(operation).map_err(|e| {
            if review.is_some() {
                error(HistoryErrorKind::Conflict)
            } else {
                e
            }
        })?;
        if let Some(review) = review {
            conflict(
                &review.candidate.operation == operation
                    && review.candidate.state != RecoveryState::AlreadyCommitted
                    && &hash_bytes(&old_bytes)? == review.resumed.get().unwrap_or(&review.digest),
            )?;
        }
        conflict(
            old.request == *request.request_hash() && old.mutation_json == request.mutation_json(),
        )?;
        let inventory = recovery::inventory(self.storage, self.quota)?;
        let current = self.current(inventory.ledger.retained_bytes)?;
        // Even a rebased or already-committed operation must have a real old plan.
        if let Some(review) = review {
            conflict(current.reference == review.root)?;
        }
        self.checked_old_plan(&old, request)?;
        if let Some(committed) = Self::receipt(
            &current,
            operation,
            request.request_hash(),
            request.mutation().affected(),
        )? {
            return Ok(PrepareOutcome::AlreadyCommitted(committed));
        }
        if inventory.ledger.retained_bytes > self.quota.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        let reader = self.reader(inventory.ledger.retained_bytes)?;
        if let Some(confirmation) = learner_confirmation(request.mutation()) {
            // A fresh confirmation must retain the root shown to the learner.
            conflict(current.reference == old.base)?;
            check_confirmation_intents(
                self.storage,
                &reader,
                current.reference.as_ref(),
                &current.document,
                confirmation,
                Some(operation),
            )?;
        }
        let plan = match mutation::plan(&reader, current.document, operation, request)? {
            PlanOutcome::Planned(plan) => plan,
            PlanOutcome::Duplicate(ids) => {
                return Ok(PrepareOutcome::DuplicateConfirmationRequired(ids))
            }
        };
        self.check_nodes(&current.closure, current.reference.as_ref(), &plan)?;
        let intent = RecoveryIntent {
            schema_version: 1,
            operation: operation.clone(),
            request: request.request_hash().clone(),
            mutation_json: request.mutation_json().to_owned(),
            base: current.reference,
            planned_root: plan.root.clone(),
            planned_objects: plan.objects.iter().map(|o| o.reference.clone()).collect(),
        };
        let intent_bytes = if intent == old {
            old_bytes.clone()
        } else {
            intent.encode()?
        };
        let added_object_bytes = Self::missing_bytes(&inventory, &plan)?;
        let intent_delta_bytes = i64::try_from(intent_bytes.len())
            .map_err(|_| error(HistoryErrorKind::LimitExceeded))?
            - i64::try_from(old_bytes.len()).map_err(|_| error(HistoryErrorKind::LimitExceeded))?;
        let without_old = inventory
            .ledger
            .retained_bytes
            .checked_sub(old_bytes.len() as u64)
            .ok_or_else(|| error(HistoryErrorKind::RelationshipMismatch))?;
        let projected_bytes = recovery::add(
            recovery::add(without_old, added_object_bytes)?,
            intent_bytes.len() as u64,
        )?;
        if projected_bytes > self.quota.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        let reviewed_missing = review.map(|_| Self::missing_objects(&inventory, &plan));
        let quota = QuotaPlan {
            before: inventory.ledger,
            added_object_bytes,
            intent_delta_bytes,
            projected_bytes,
        };
        self.faults.check(HistoryCheckpoint::BeforeIntent)?;
        self.unchanged(&intent.base)?;
        let reviewed_digest = if let Some(review) = review {
            self.check_review(review)
                .map_err(|_| error(HistoryErrorKind::Conflict))?;
            let digest = hash_bytes(&intent_bytes)?;
            if intent != old {
                review.issue();
            }
            Some(digest)
        } else {
            None
        };
        recovery::replace_intent(self.storage, &old, &old_bytes, &intent, &intent_bytes)?;
        if let (Some(review), Some(digest)) = (review, reviewed_digest) {
            conflict(review.resumed.get_or_init(|| digest.clone()) == &digest)?;
        }
        self.faults.check(HistoryCheckpoint::AfterIntent)?;
        Ok(PrepareOutcome::Ready(PreparedHistory {
            reviewed_missing,
            quota,
            session: Arc::clone(&self.session),
            intent,
            intent_bytes,
            plan,
        }))
    }

    pub fn confirm_committed(
        &self,
        published: &PublishedHistory,
    ) -> Result<CommittedHistory, HistoryError> {
        confirm_with_reader_and_head(self.storage, &self.reader(u64::MAX)?, self.head, published)
    }

    pub fn finish(&mut self, committed: &CommittedHistory) -> Result<(), HistoryError> {
        let _guard = acquire_progress_write().map_err(gate_error)?;
        recovery::guard(self.storage)?;
        self.checked_committed(committed)?;
        let Some((intent, bytes)) = recovery::read_intent(self.storage, &committed.operation)?
        else {
            return Ok(());
        };
        conflict(intent.request == committed.receipt.request)?;
        let request = FrozenHistoryRequest::from_exact(intent.mutation_json.clone(), vec![])?;
        conflict(committed.receipt.affected == [request.mutation().affected().clone()])?;
        self.checked_old_plan(&intent, &request)?.0.complete()?;
        // Verify the intent's planned receipt, not merely the public token fields.
        let planned = self.at(Some(intent.planned_root.clone()), u64::MAX)?;
        conflict(planned.document.receipts.get(&committed.operation) == Some(&committed.receipt))?;
        self.faults.check(HistoryCheckpoint::BeforeFinish)?;
        self.checked_committed(committed)?;
        recovery::remove_intent(self.storage, &intent, &bytes)?;
        self.faults.check(HistoryCheckpoint::AfterFinish)
    }

    fn checked_committed(&self, committed: &CommittedHistory) -> Result<(), HistoryError> {
        committed.operation.validate().map_err(contract_error)?;
        let original = self.at(Some(committed.current.clone()), u64::MAX)?;
        conflict(original.document.receipts.get(&committed.operation) == Some(&committed.receipt))?;
        let latest = self.current(u64::MAX)?;
        let Some(receipt) = latest.document.receipts.get(&committed.operation) else {
            return Err(error(if latest.reference.is_none() {
                HistoryErrorKind::Busy
            } else {
                HistoryErrorKind::Conflict
            }));
        };
        conflict(receipt == &committed.receipt)?;
        self.unchanged(&latest.reference)
    }

    fn required_intent(
        &self,
        operation: &OperationId,
    ) -> Result<(RecoveryIntent, Vec<u8>), HistoryError> {
        recovery::read_intent(self.storage, operation)?
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))
    }

    /// Rebuild on the original base and compare every reference and existing byte.
    /// Missing external leaves remain absent; generated metadata stays available.
    fn checked_old_plan(
        &self,
        intent: &RecoveryIntent,
        request: &FrozenHistoryRequest,
    ) -> Result<(mutation::RecoveryPlan, Vec<BlobRef>), HistoryError> {
        checked_old_plan_with_reader(&self.reader(u64::MAX)?, intent, request)
    }

    fn check_nodes(
        &self,
        closure: &[BlobRef],
        base: Option<&RootRef>,
        plan: &ObjectPlan,
    ) -> Result<(), HistoryError> {
        let mut nodes: BTreeSet<_> = closure.iter().map(|r| &r.sha256).collect();
        if let Some(root) = base {
            nodes.remove(&root.as_blob().sha256);
        }
        nodes.extend(plan.objects.iter().map(|o| &o.reference.sha256));
        if nodes.len() > 100_000 {
            return Err(error(HistoryErrorKind::LimitExceeded));
        }
        Ok(())
    }

    fn reader(&self, retained: u64) -> Result<HistoryReader<'_>, HistoryError> {
        HistoryReader::with_limits(
            self.storage,
            HistoryLimits {
                max_nodes: 100_000,
                max_total_bytes: self.quota.limit_bytes.max(retained),
            },
        )
    }

    fn current(&self, retained: u64) -> Result<CurrentHistory, HistoryError> {
        let reference = self.head.read_current(self.storage)?;
        self.at(reference, retained)
    }

    fn at(
        &self,
        reference: Option<RootRef>,
        retained: u64,
    ) -> Result<CurrentHistory, HistoryError> {
        read_history_at(&self.reader(retained)?, reference)
    }

    fn receipt(
        current: &CurrentHistory,
        operation: &OperationId,
        request: &Sha256,
        affected: &TrialId,
    ) -> Result<Option<CommittedHistory>, HistoryError> {
        let Some(receipt) = matching_receipt(&current.document, operation, request, affected)?
        else {
            return Ok(None);
        };
        let root = current
            .reference
            .clone()
            .ok_or_else(|| error(HistoryErrorKind::InvalidDocument))?;
        Ok(Some(CommittedHistory {
            current: root,
            operation: operation.clone(),
            receipt: receipt.clone(),
        }))
    }

    fn unchanged(&self, base: &Option<RootRef>) -> Result<(), HistoryError> {
        recovery::guard(self.storage)?;
        conflict(self.head.read_current(self.storage)? == *base)
    }

    fn missing_objects(inventory: &recovery::Inventory, plan: &ObjectPlan) -> Vec<BlobRef> {
        plan.objects
            .iter()
            .filter(|o| !inventory.objects.contains_key(&o.reference.sha256))
            .map(|o| o.reference.clone())
            .collect()
    }

    fn missing_bytes(
        inventory: &recovery::Inventory,
        plan: &ObjectPlan,
    ) -> Result<u64, HistoryError> {
        let mut added = 0;
        for object in &plan.objects {
            if let Some(existing) = inventory.objects.get(&object.reference.sha256) {
                related(existing == &object.reference)?;
            } else {
                added = recovery::add(added, object.reference.bytes)?;
            }
        }
        Ok(added)
    }
}

fn publication_reader(storage: &Storage) -> Result<HistoryReader<'_>, HistoryError> {
    HistoryReader::with_limits(
        storage,
        HistoryLimits {
            max_nodes: 100_000,
            max_total_bytes: u64::MAX,
        },
    )
}

/// A different expected head alone does not establish ancestry. Walk the
/// bounded, validated revision chain, excluding the current revision itself.
fn superseded_head(
    reader: &HistoryReader<'_>,
    mutation: &HistoryMutation,
    current: &HistoryRoot,
) -> Result<Option<TrialTarget>, HistoryError> {
    let target = match mutation {
        HistoryMutation::CreateTrial { .. } => return Ok(None),
        HistoryMutation::ConfirmPractice { target, .. }
        | HistoryMutation::AddAnalysisRun { target, .. }
        | HistoryMutation::AddAdviceRun { target, .. }
        | HistoryMutation::CompleteAdviceRun { target, .. }
        | HistoryMutation::AddReflection { target, .. }
        | HistoryMutation::AddMatchEvidence { target, .. }
        | HistoryMutation::SetTrash { target, .. } => target,
    };
    let head = current
        .trials
        .get(&target.id)
        .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
    if head.document == target.expected {
        return Ok(None);
    }
    let mut reads = ReadSession::new(reader);
    let mut trial = reads.trial(&head.document, &target.id)?;
    while let Some(previous) = reads.previous(&trial)? {
        if trial.previous.as_ref() == Some(&target.expected) {
            return Ok(Some(TrialTarget {
                id: target.id.clone(),
                expected: head.document.clone(),
            }));
        }
        trial = previous;
    }
    Err(error(HistoryErrorKind::Conflict))
}

fn matching_receipt<'a>(
    current: &'a HistoryRoot,
    operation: &OperationId,
    request: &Sha256,
    affected: &TrialId,
) -> Result<Option<&'a OperationReceipt>, HistoryError> {
    let receipt = current.receipts.get(operation);
    if let Some(receipt) = receipt {
        conflict(
            &receipt.request == request
                && receipt.affected.as_slice() == std::slice::from_ref(affected),
        )?;
    }
    Ok(receipt)
}

pub(super) fn check_confirmation_intents(
    storage: &Storage,
    reader: &HistoryReader<'_>,
    current_root: Option<&RootRef>,
    current: &HistoryRoot,
    confirmation: LearnerConfirmation<'_>,
    own: Option<&OperationId>,
) -> Result<(), HistoryError> {
    let (operations, diagnostics) = recovery::operations(storage)?;
    if let Some(diagnostic) = diagnostics.into_iter().next() {
        return Err(diagnostic);
    }
    for operation in operations {
        if own == Some(&operation) {
            continue;
        }
        let (intent, _) = recovery::read_intent(storage, &operation)?
            .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
        let request = FrozenHistoryRequest::from_exact(intent.mutation_json.clone(), vec![])?;
        if request.mutation().affected() != &confirmation.target.id {
            continue;
        }
        match classify_request_with_reader(reader, &intent, &request, current_root, current, true)?
        {
            IntentDisposition::Superseded(_)
            | IntentDisposition::Candidate(RecoveryState::AlreadyCommitted, _) => {}
            IntentDisposition::ExpiredConfirmation { kind, head }
                if kind == confirmation.kind && &head == confirmation.target => {}
            IntentDisposition::ExpiredConfirmation { .. } | IntentDisposition::Candidate(_, _) => {
                return Err(error(HistoryErrorKind::Busy));
            }
        }
    }
    Ok(())
}

fn classify_with_reader(
    reader: &HistoryReader<'_>,
    intent: &RecoveryIntent,
    current: &CurrentHistory,
    separate_ancestors: bool,
) -> Result<IntentDisposition, HistoryError> {
    let request = FrozenHistoryRequest::from_exact(intent.mutation_json.clone(), vec![])?;
    classify_request_with_reader(
        reader,
        intent,
        &request,
        current.reference.as_ref(),
        &current.document,
        separate_ancestors,
    )
}

fn classify_request_with_reader(
    reader: &HistoryReader<'_>,
    intent: &RecoveryIntent,
    request: &FrozenHistoryRequest,
    current_root: Option<&RootRef>,
    current: &HistoryRoot,
    separate_ancestors: bool,
) -> Result<IntentDisposition, HistoryError> {
    let (_, missing) = checked_old_plan_with_reader(reader, intent, request)?;
    if matching_receipt(
        current,
        &intent.operation,
        &intent.request,
        request.mutation().affected(),
    )?
    .is_some()
    {
        return Ok(IntentDisposition::Candidate(
            RecoveryState::AlreadyCommitted,
            missing,
        ));
    }
    // Never discard a diagnostic after classification. This branch requires
    // both a valid original plan and a verified absence of a current receipt.
    if separate_ancestors {
        if let Some(head) = superseded_head(reader, request.mutation(), current)? {
            return Ok(IntentDisposition::Superseded(head));
        }
    }
    if let Some(confirmation) = learner_confirmation(request.mutation()) {
        if intent.base.as_ref() != current_root {
            let base = intent
                .base
                .as_ref()
                .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
            // The old plan and receipt were already checked above. Establish forward
            // progress without granting any authority to the old confirmation.
            let previous: HistoryRoot =
                ReadSession::new(reader).document(base.as_blob(), super::closure::ROOT_CAP)?;
            let head_matches = |root: &HistoryRoot| {
                root.trials
                    .get(&confirmation.target.id)
                    .is_some_and(|head| head.document == confirmation.target.expected)
            };
            conflict(
                previous.revision < current.revision
                    && previous
                        .receipts
                        .iter()
                        .all(|(id, receipt)| current.receipts.get(id) == Some(receipt))
                    && head_matches(&previous)
                    && head_matches(current),
            )?;
            return Ok(IntentDisposition::ExpiredConfirmation {
                kind: confirmation.kind,
                head: confirmation.target.clone(),
            });
        }
    }
    if matches!(
        mutation::recovery_plan(reader, current.clone(), &intent.operation, request, true)?,
        mutation::RecoveryPlanOutcome::Duplicate(_)
    ) {
        return Err(error(HistoryErrorKind::Conflict));
    }
    let state = if request
        .mutation()
        .payload_refs()
        .iter()
        .any(|r| missing.contains(r))
    {
        if matches!(request.mutation(), HistoryMutation::CreateTrial { .. }) {
            RecoveryState::OriginalMissing
        } else {
            RecoveryState::PayloadMissing
        }
    } else if missing.is_empty() {
        RecoveryState::PublishedUncommitted
    } else {
        RecoveryState::AssociationReady
    };
    Ok(IntentDisposition::Candidate(state, missing))
}

fn read_history_at(
    reader: &HistoryReader<'_>,
    reference: Option<RootRef>,
) -> Result<CurrentHistory, HistoryError> {
    let (document, closure) = match &reference {
        Some(reference) => {
            let closure = reader.verify_closure(reference)?.objects;
            let document =
                ReadSession::new(reader).document(reference.as_blob(), 8 * 1024 * 1024)?;
            (document, closure)
        }
        None => (
            HistoryRoot {
                schema_version: 1,
                revision: 0,
                next_save_sequence: 1,
                trials: BTreeMap::new(),
                receipts: BTreeMap::new(),
            },
            vec![],
        ),
    };
    Ok(CurrentHistory {
        reference,
        document,
        closure,
    })
}

/// Shared original-base recomputation; missing leaves remain absent.
fn checked_old_plan_with_reader(
    reader: &HistoryReader<'_>,
    intent: &RecoveryIntent,
    request: &FrozenHistoryRequest,
) -> Result<(mutation::RecoveryPlan, Vec<BlobRef>), HistoryError> {
    conflict(
        intent.request == *request.request_hash()
            && intent.mutation_json == request.mutation_json(),
    )?;
    let base = read_history_at(reader, intent.base.clone())?;
    let plan =
        match mutation::recovery_plan(reader, base.document, &intent.operation, request, true)? {
            mutation::RecoveryPlanOutcome::Planned(plan) => plan,
            mutation::RecoveryPlanOutcome::Duplicate(_) => {
                return Err(error(HistoryErrorKind::RelationshipMismatch))
            }
        };
    related(
        plan.root == intent.planned_root
            && plan
                .objects
                .iter()
                .map(|o| &o.reference)
                .eq(intent.planned_objects.iter()),
    )?;
    let mut missing = vec![];
    let mut reads = ReadSession::new(reader);
    for object in &plan.objects {
        match reads.bytes(&object.reference, DOCUMENT_CAP) {
            Ok(bytes) => {
                if let Some(expected) = &object.bytes {
                    related(bytes.as_slice() == expected.as_ref())?;
                }
            }
            Err(err) if err.kind == HistoryErrorKind::MissingObject => {
                missing.push(object.reference.clone())
            }
            Err(err) => return Err(err),
        }
    }
    if missing.is_empty() {
        reader.verify_closure(&plan.root)?;
    }
    Ok((plan, missing))
}

fn confirm_with_reader_and_head(
    storage: &Storage,
    reader: &HistoryReader<'_>,
    head: &dyn CommittedHistoryHead,
    published: &PublishedHistory,
) -> Result<CommittedHistory, HistoryError> {
    recovery::guard(storage)?;
    published.operation.validate().map_err(contract_error)?;
    published.request.validate().map_err(contract_error)?;
    let planned = read_history_at(reader, Some(published.next.clone()))?;
    let expected = planned
        .document
        .receipts
        .get(&published.operation)
        .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
    conflict(expected.request == published.request)?;
    if let Some((intent, _)) = recovery::read_intent(storage, &published.operation)? {
        conflict(
            intent.request == published.request
                && intent.base == published.base
                && intent.planned_root == published.next,
        )?;
        let request = FrozenHistoryRequest::from_exact(intent.mutation_json.clone(), vec![])?;
        checked_old_plan_with_reader(reader, &intent, &request)?
            .0
            .complete()?;
        conflict(expected.affected == [request.mutation().affected().clone()])?;
    }
    let current = read_history_at(reader, head.read_current(storage)?)?;
    let Some(receipt) = current.document.receipts.get(&published.operation) else {
        return Err(error(if current.reference == published.base {
            HistoryErrorKind::Busy
        } else {
            HistoryErrorKind::Conflict
        }));
    };
    conflict(receipt == expected)?;
    let reference = current
        .reference
        .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
    recovery::guard(storage)?;
    conflict(head.read_current(storage)? == Some(reference.clone()))?;
    Ok(CommittedHistory {
        current: reference,
        operation: published.operation.clone(),
        receipt: receipt.clone(),
    })
}

#[cfg(all(test, windows))]
mod i2_publication_authority_tests {
    use super::*;
    use crate::{
        assets,
        store::{
            i2_gate_tests::{tree, Temp},
            Progress, ProgressGateError, ProgressHistoryHead,
        },
    };
    use serde::Serialize;
    use serde_json::{json, Value};
    use std::{
        fs::{self, OpenOptions},
        os::windows::fs::OpenOptionsExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    type Ledger = BTreeMap<PathBuf, Vec<u8>>;
    struct Fixture {
        storage: Storage,
        temp: Temp,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(temp.root.join("neighbor"), b"synthetic neighbor").unwrap();
            fs::write(storage.dir.join("keep.wav"), b"synthetic host media").unwrap();
            Self { storage, temp }
        }
        fn history(&self) -> PathBuf {
            self.storage.dir.join("audio-history")
        }
        fn path(&self, r: &BlobRef) -> PathBuf {
            self.history()
                .join(format!("assets/{}.bin", r.sha256.as_str()))
        }
        fn intent_path(&self, operation: &OperationId) -> PathBuf {
            self.history()
                .join(format!("recovery/{}.json", operation.as_str()))
        }
        fn ledger(&self) -> Ledger {
            tree(&self.temp.root)
        }
        fn put_bytes(&self, bytes: &[u8]) -> BlobRef {
            let r = blob(bytes);
            let path = self.path(&r);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
            r
        }
        fn put(&self, value: &impl Serialize) -> BlobRef {
            self.put_bytes(&serde_json::to_vec(value).unwrap())
        }
        fn seed(&self, trials: &[TrialRevision]) -> (HistoryRoot, RootRef) {
            let mut root = empty_root();
            root.revision = 1;
            for t in trials {
                self.put_bytes(&wav(t.id.as_str().as_bytes()[35]));
                root.trials.insert(
                    t.id.clone(),
                    TrialHead {
                        document: self.put(t),
                        admitted_sequence: root.next_save_sequence,
                    },
                );
                root.next_save_sequence += 1;
            }
            let r = RootRef::new(self.put(&root));
            self.healthy(&r);
            (root, r)
        }
        fn healthy(&self, r: &RootRef) {
            HistoryReader::new(&self.storage)
                .verify_closure(r)
                .expect("hand-built closure must be valid before mutation");
        }
        fn intent(&self, operation: &OperationId, value: &Value) {
            let p = self.intent_path(operation);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, serde_json::to_vec(value).unwrap()).unwrap();
        }
        fn objects(&self, p: &Plan) {
            for bytes in &p.objects {
                self.put_bytes(bytes);
            }
            self.healthy(&p.root_ref());
        }
        fn install(&self, p: &Plan) {
            self.objects(p);
            self.intent(&p.operation, &p.intent());
        }
        fn head(&self, root: Option<&RootRef>) {
            // Independent disk fixture, not a call to a root-preserving writer.
            let raw = format!(
                r#"{{"version":2,"audio_history":{},"settings":{{"topic":"disk sentinel"}},"memories":{{}},"reviews":[],"suspended":[],"ai_calls":{{}},"study_seconds":{{}}}}"#,
                serde_json::to_string(&root).unwrap()
            );
            let p: Progress = serde_json::from_str(&raw).unwrap();
            p.validate().unwrap();
            fs::write(self.storage.dir.join("progress.json"), raw).unwrap();
        }
        fn seeded_plan(&self) -> Plan {
            let (mut base, _) = self.seed(&[trial(1)]);
            base.receipts.insert(
                op(90),
                OperationReceipt {
                    request: digest(b"unrelated old exact request"),
                    committed_revision: 1,
                    affected: vec![tid(1)],
                },
            );
            let base_ref = RootRef::new(self.put(&base));
            self.healthy(&base_ref);
            let p = Plan::create_on(trial(2), op(1), &base, Some(base_ref), None);
            self.install(&p);
            self.head(p.base.as_ref());
            p
        }
        fn verify(&self, published: &PublishedHistory) -> Result<(), HistoryError> {
            let guard = acquire_progress_write().unwrap();
            let r = HistoryWriter::verify_publication_under_guard(&self.storage, published, &guard);
            assert_eq!(
                guard.ensure_writable(),
                Ok(()),
                "verification refusal must not set process block"
            );
            r
        }
        fn public_confirm(
            &mut self,
            published: &PublishedHistory,
            head: &dyn CommittedHistoryHead,
            quota: u64,
        ) -> Result<CommittedHistory, HistoryError> {
            HistoryWriter::new(&mut self.storage, head, HistoryQuota { limit_bytes: quota })
                .unwrap()
                .confirm_committed(published)
        }
    }
    struct Head(Option<RootRef>);
    impl CommittedHistoryHead for Head {
        fn read_current(&self, _: &Storage) -> Result<Option<RootRef>, HistoryError> {
            Ok(self.0.clone())
        }
    }

    fn rejected(f: &Fixture, p: &PublishedHistory, kind: HistoryErrorKind) {
        let before = f.ledger();
        assert_eq!(f.verify(p).unwrap_err().kind, kind);
        assert!(f.ledger() == before, "all file/directory bytes unchanged");
    }
    fn confirmed(f: &mut Fixture, p: &Plan, current: &RootRef) {
        let before = f.ledger();
        let token = p.publication();
        let expected = CommittedHistory {
            current: current.clone(),
            operation: p.operation.clone(),
            receipt: p.root.receipts[&p.operation].clone(),
        };
        assert_eq!(
            f.public_confirm(&token, &ProgressHistoryHead, 1).unwrap(),
            expected,
            "existing public confirmation is the independent positive control"
        );
        assert_eq!(
            HistoryWriter::confirm_publication(&f.storage, &token).unwrap(),
            expected
        );
        assert!(f.ledger() == before, "all file/directory bytes unchanged");
    }
    #[test]
    fn v01_exact_publication_preserves_unrelated_history_and_every_byte() {
        for with_base in [true, false] {
            let mut f = Fixture::new();
            let p = if with_base {
                f.seeded_plan()
            } else {
                let p = Plan::create(trial(2), op(1));
                f.install(&p);
                f.head(None);
                p
            };
            if with_base {
                assert_eq!(p.root.trials.len(), 2);
                assert_eq!(p.root.next_save_sequence, 3);
                assert_eq!(
                    p.root.receipts.keys().cloned().collect::<Vec<_>>(),
                    vec![op(1), op(90)]
                );
            }
            let (intent, _) = recovery::read_intent(&f.storage, &p.operation)
                .unwrap()
                .unwrap();
            let exact = FrozenHistoryRequest::from_exact(p.mutation_json.clone(), vec![]).unwrap();
            {
                let writer =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                let (plan, missing) = writer.checked_old_plan(&intent, &exact).unwrap();
                assert!(missing.is_empty());
                let actual = plan.complete().unwrap();
                assert_eq!(actual.root, p.root_ref());
                assert_eq!(
                    actual
                        .objects
                        .iter()
                        .map(|o| o.reference.clone())
                        .collect::<Vec<_>>(),
                    p.refs()
                );
            }
            let before = f.ledger();
            assert_eq!(f.verify(&p.publication()), Ok(()));
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
            assert_eq!(
                ProgressHistoryHead.read_current(&f.storage).unwrap(),
                p.base
            );
        }
    }
    #[test]
    fn v02_self_consistent_forged_roots_do_not_grant_authority() {
        for mode in 0..3 {
            for align_intent in [false, true] {
                let f = Fixture::new();
                let mut p = f.seeded_plan();
                match mode {
                    0 => {
                        p.root.trials.remove(&tid(1));
                        p.root.receipts.remove(&op(90));
                    }
                    1 => {
                        p.root.receipts.remove(&op(90));
                    }
                    _ => p.root.next_save_sequence += 1,
                }
                *p.objects.last_mut().unwrap() = serde_json::to_vec(&p.root).unwrap();
                f.objects(&p);
                if align_intent {
                    f.intent(&p.operation, &p.intent());
                    recovery::read_intent(&f.storage, &p.operation)
                        .unwrap()
                        .unwrap();
                }
                rejected(
                    &f,
                    &p.publication(),
                    if align_intent {
                        HistoryErrorKind::RelationshipMismatch
                    } else {
                        HistoryErrorKind::Conflict
                    },
                );
            }
        }
    }
    #[test]
    fn v03_public_token_fields_are_bound_to_disk_and_strict_intent() {
        for mode in 0..5 {
            let f = Fixture::new();
            let p = f.seeded_plan();
            let mut token = p.publication();
            match mode {
                0 => {
                    let raw = fs::read(f.path(p.base.as_ref().unwrap().as_blob())).unwrap();
                    let base: HistoryRoot = serde_json::from_slice(&raw).unwrap();
                    let other = Plan::create_on(trial(2), op(2), &base, p.base.clone(), None);
                    f.install(&other);
                    token.operation = op(2);
                }
                1 => token.request = digest(b"other request"),
                2 => token.base = None,
                3 => {
                    token.next = RootRef::new(BlobRef {
                        sha256: token.next.as_blob().sha256.clone(),
                        bytes: token.next.as_blob().bytes + 1,
                    })
                }
                _ => {
                    token.base = Some(RootRef::new(BlobRef {
                        sha256: token.base.as_ref().unwrap().as_blob().sha256.clone(),
                        bytes: token.base.as_ref().unwrap().as_blob().bytes + 1,
                    }))
                }
            };
            rejected(&f, &token, HistoryErrorKind::Conflict);
        }
    }
    #[test]
    fn v03_strict_intent_and_ordered_planned_refs_cannot_be_substituted() {
        for mode in 0..10 {
            let f = Fixture::new();
            let p = f.seeded_plan();
            let mut value = p.intent();
            let kind = match mode {
                0 => {
                    value["schema_version"] = json!(99);
                    HistoryErrorKind::UnsupportedVersion
                }
                1 => {
                    value["unknown"] = json!(true);
                    HistoryErrorKind::InvalidDocument
                }
                2 => {
                    value.as_object_mut().unwrap().remove("base");
                    HistoryErrorKind::InvalidDocument
                }
                3 => {
                    value["operation"] = json!(op(77));
                    HistoryErrorKind::RelationshipMismatch
                }
                4 => {
                    value["mutation_json"] = json!(format!(" {}", p.mutation_json));
                    HistoryErrorKind::RelationshipMismatch
                }
                5 => {
                    value["planned_objects"].as_array_mut().unwrap().swap(0, 1);
                    HistoryErrorKind::RelationshipMismatch
                }
                6 => {
                    value["planned_objects"].as_array_mut().unwrap().remove(1);
                    HistoryErrorKind::RelationshipMismatch
                }
                7 => {
                    value["planned_objects"][1] = json!(f.put_bytes(b"different immutable object"));
                    HistoryErrorKind::RelationshipMismatch
                }
                8 => HistoryErrorKind::LimitExceeded,
                _ => HistoryErrorKind::InvalidDocument,
            };
            f.intent(&p.operation, &value);
            if mode == 8 {
                let mut raw = fs::read(f.intent_path(&p.operation)).unwrap();
                raw.resize(512 * 1024 + 1, b' ');
                fs::write(f.intent_path(&p.operation), raw).unwrap();
            }
            if mode == 9 {
                let raw = fs::read_to_string(f.intent_path(&p.operation))
                    .unwrap()
                    .replacen("{", "{\"schema_version\":1,", 1);
                fs::write(f.intent_path(&p.operation), raw).unwrap();
            }
            if (5..=7).contains(&mode) {
                recovery::read_intent(&f.storage, &p.operation)
                    .expect("structurally valid planned-ref mutation")
                    .unwrap();
            } else {
                assert_eq!(
                    recovery::read_intent(&f.storage, &p.operation)
                        .unwrap_err()
                        .kind,
                    kind,
                    "strict fixture diagnosis"
                );
            }
            rejected(&f, &p.publication(), kind);
        }
    }
    #[test]
    fn v03_exact_whitespace_request_is_accepted_but_semantic_copy_is_not() {
        let f = Fixture::new();
        let first = f.seeded_plan();
        let base: HistoryRoot = serde_json::from_slice(
            &fs::read(f.path(first.base.as_ref().unwrap().as_blob())).unwrap(),
        )
        .unwrap();
        let p = Plan::create_on(
            trial(2),
            op(1),
            &base,
            first.base,
            Some(format!(" \n{}\n ", first.mutation_json)),
        );
        f.install(&p);
        let before = f.ledger();
        assert_eq!(f.verify(&p.publication()), Ok(()));
        assert!(f.ledger() == before, "all file/directory bytes unchanged");
        let mut semantic = p.publication();
        semantic.request = FrozenHistoryRequest::new(create(&p.trial), vec![])
            .unwrap()
            .request_hash()
            .clone();
        assert_ne!(semantic.request, p.publication().request);
        rejected(&f, &semantic, HistoryErrorKind::Conflict);
    }
    #[test]
    fn v04_generated_metadata_missing_is_rejected_even_when_plan_is_complete() {
        for index in [1, 2] {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            let absent = p.refs()[index].clone();
            fs::remove_file(f.path(&absent)).unwrap();
            let before = f.ledger();
            let (intent, _) = recovery::read_intent(&f.storage, &p.operation)
                .unwrap()
                .unwrap();
            let request =
                FrozenHistoryRequest::from_exact(p.mutation_json.clone(), vec![]).unwrap();
            {
                let w =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                let (plan, missing) = w.checked_old_plan(&intent, &request).unwrap();
                assert_eq!(missing, vec![absent]);
                let complete = plan
                    .complete()
                    .expect("generated bytes exist in memory, not on disk");
                assert_eq!(complete.root, p.root_ref());
                assert_eq!(
                    complete
                        .objects
                        .iter()
                        .map(|o| o.reference.clone())
                        .collect::<Vec<_>>(),
                    p.refs()
                );
            }
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
            rejected(&f, &p.publication(), HistoryErrorKind::MissingObject);
        }
    }
    #[test]
    fn v04_external_audio_and_result_missing_are_not_recreated() {
        for result_leaf in [false, true] {
            let mut f = Fixture::new();
            let p = if result_leaf {
                let (base, p) = advice_plan(&f);
                f.install(&p);
                f.head(Some(&base));
                p
            } else {
                f.seeded_plan()
            };
            let absent = p.refs()[0].clone();
            fs::remove_file(f.path(&absent)).unwrap();
            let (intent, _) = recovery::read_intent(&f.storage, &p.operation)
                .unwrap()
                .unwrap();
            let request =
                FrozenHistoryRequest::from_exact(p.mutation_json.clone(), vec![]).unwrap();
            {
                let w =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                let (plan, missing) = w.checked_old_plan(&intent, &request).unwrap();
                assert_eq!(missing, vec![absent]);
                assert_eq!(
                    plan.complete().unwrap_err().kind,
                    HistoryErrorKind::MissingObject
                );
            }
            rejected(&f, &p.publication(), HistoryErrorKind::MissingObject);
        }
    }
    #[test]
    fn v04_real_read_denial_and_object_corruption_preserve_all_bytes() {
        for mode in 0..4 {
            let f = Fixture::new();
            let p = f.seeded_plan();
            let path = if mode < 2 {
                f.path(&p.refs()[0])
            } else {
                f.intent_path(&p.operation)
            };
            if mode < 2 {
                let mut bytes = fs::read(&path).unwrap();
                if mode == 0 {
                    bytes.push(0);
                } else {
                    bytes[0] ^= 1;
                }
                fs::write(path, bytes).unwrap();
                rejected(&f, &p.publication(), HistoryErrorKind::DamagedObject);
            } else {
                let target = if mode == 2 {
                    path
                } else {
                    f.path(&p.refs()[0])
                };
                let before = f.ledger();
                let held = OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&target)
                    .unwrap();
                assert_eq!(fs::read(&target).unwrap_err().raw_os_error(), Some(32));
                let result = f.verify(&p.publication());
                drop(held);
                assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Io);
                assert!(f.ledger() == before, "all file/directory bytes unchanged");
                assert_eq!(
                    f.verify(&p.publication()),
                    Ok(()),
                    "same fixture succeeds after unlocking"
                );
                assert!(f.ledger() == before, "all file/directory bytes unchanged");
                eprintln!("V actual read32 and unlocked success mode={mode}");
            }
        }
    }

    #[test]
    fn v05_pending_head_and_base_failures_are_readonly_and_do_not_block() {
        for mode in 0..6 {
            let f = Fixture::new();
            let p = f.seeded_plan();
            let kind = match mode {
                0 => {
                    fs::write(
                        f.storage.dir.join("pending-material-commit.json"),
                        b"not parsed by history guard",
                    )
                    .unwrap();
                    fs::write(
                        f.intent_path(&p.operation),
                        b"broken intent hidden by earlier guard",
                    )
                    .unwrap();
                    HistoryErrorKind::PendingMaterial
                }
                1 => {
                    fs::create_dir(f.storage.dir.join("pending-material-commit.json")).unwrap();
                    HistoryErrorKind::UnsafePath
                }
                2 => {
                    fs::write(f.storage.dir.join("progress.json"), b"{broken").unwrap();
                    HistoryErrorKind::InvalidDocument
                }
                3 => {
                    let other = RootRef::new(f.put(&empty_root()));
                    f.head(Some(&other));
                    HistoryErrorKind::Conflict
                }
                4 => {
                    let root: HistoryRoot = serde_json::from_slice(
                        &fs::read(f.path(p.base.as_ref().unwrap().as_blob())).unwrap(),
                    )
                    .unwrap();
                    let leaf = &root.trials[&tid(1)].document;
                    let mut raw = fs::read(f.path(leaf)).unwrap();
                    raw[0] ^= 1;
                    fs::write(f.path(leaf), raw).unwrap();
                    HistoryErrorKind::DamagedObject
                }
                _ => {
                    fs::remove_file(f.intent_path(&p.operation)).unwrap();
                    HistoryErrorKind::MissingObject
                }
            };
            rejected(&f, &p.publication(), kind);
            if mode < 2 {
                let before = f.ledger();
                assert_eq!(
                    HistoryWriter::confirm_publication(&f.storage, &p.publication())
                        .unwrap_err()
                        .kind,
                    kind
                );
                assert!(f.ledger() == before, "all file/directory bytes unchanged");
            }
        }
    }
    #[test]
    fn v05_strict_intent_paths_and_asset_junctions_are_not_followed() {
        for mode in 0..2 {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            if mode == 0 {
                fs::remove_file(f.intent_path(&p.operation)).unwrap();
                fs::create_dir(f.intent_path(&p.operation)).unwrap();
            } else {
                let original = f.history().join("assets");
                let target = f.temp.root.join("owned-assets-target");
                fs::rename(&original, &target).unwrap();
                f.temp.junction(&original, &target);
            }
            rejected(&f, &p.publication(), HistoryErrorKind::UnsafePath);
            let before = f.ledger();
            assert_eq!(
                HistoryWriter::confirm_publication(&f.storage, &p.publication())
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::UnsafePath
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
        }
    }
    #[test]
    fn v06_v07_committed_next_or_later_root_survives_cleanup_without_new_authority() {
        for later in [false, true] {
            for cleanup in [false, true] {
                let mut f = Fixture::new();
                let p = f.seeded_plan();
                let current = if later {
                    let next = Plan::create_on(trial(3), op(3), &p.root, Some(p.root_ref()), None);
                    f.install(&next);
                    next.root_ref()
                } else {
                    p.root_ref()
                };
                f.head(Some(&current));
                if cleanup {
                    fs::remove_file(f.intent_path(&p.operation)).unwrap();
                }
                confirmed(&mut f, &p, &current);
                rejected(&f, &p.publication(), HistoryErrorKind::Conflict);
                let committed = CommittedHistory {
                    current: current.clone(),
                    operation: p.operation.clone(),
                    receipt: p.root.receipts[&p.operation].clone(),
                };
                let mut expected = f.ledger();
                expected.remove(Path::new(&format!(
                    "host/audio-history/recovery/{}.json",
                    p.operation.as_str()
                )));
                {
                    let mut writer = HistoryWriter::new(
                        &mut f.storage,
                        &ProgressHistoryHead,
                        HistoryQuota::v1(),
                    )
                    .unwrap();
                    writer.finish(&committed).unwrap();
                    writer.finish(&committed).unwrap();
                }
                assert!(
                    f.ledger() == expected,
                    "only specific intent cleanup allowed"
                );
                confirmed(&mut f, &p, &current);
            }
        }
    }
    #[test]
    fn v06_reused_operation_receipt_cannot_be_overwritten_by_a_new_valid_mutation() {
        let f = Fixture::new();
        let p = f.seeded_plan();
        f.head(Some(&p.root_ref()));
        let reused = Plan::create_on(
            trial(3),
            p.operation.clone(),
            &p.root,
            Some(p.root_ref()),
            None,
        );
        f.install(&reused);
        recovery::read_intent(&f.storage, &reused.operation)
            .unwrap()
            .unwrap();
        rejected(&f, &reused.publication(), HistoryErrorKind::Conflict);
    }
    #[test]
    fn v07_disk_confirm_distinguishes_base_busy_from_other_head_conflict() {
        for mode in 0..2 {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            if mode == 1 {
                let empty = RootRef::new(f.put(&empty_root()));
                f.head(Some(&empty));
            }
            let kind = if mode == 0 {
                HistoryErrorKind::Busy
            } else {
                HistoryErrorKind::Conflict
            };
            let before = f.ledger();
            assert_eq!(
                f.public_confirm(&p.publication(), &ProgressHistoryHead, 1)
                    .unwrap_err()
                    .kind,
                kind
            );
            assert_eq!(
                HistoryWriter::confirm_publication(&f.storage, &p.publication())
                    .unwrap_err()
                    .kind,
                kind
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
        }
    }
    #[test]
    fn v07_confirm_checks_receipt_content_remaining_intent_and_latest_closure() {
        for mode in 0..8 {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            f.head(Some(&p.root_ref()));
            let kind = if mode < 3 {
                let mut root = p.root.clone();
                let receipt = root.receipts.get_mut(&p.operation).unwrap();
                match mode {
                    0 => receipt.request = digest(b"different receipt request"),
                    1 => receipt.affected = vec![tid(1)],
                    _ => receipt.committed_revision = 1,
                };
                let r = RootRef::new(f.put(&root));
                f.healthy(&r);
                f.head(Some(&r));
                HistoryErrorKind::Conflict
            } else {
                match mode {
                    3 => {
                        fs::write(f.intent_path(&p.operation), b"{bad").unwrap();
                        HistoryErrorKind::InvalidDocument
                    }
                    4 => {
                        let mut raw = fs::read(f.path(p.root_ref().as_blob())).unwrap();
                        raw[0] ^= 1;
                        fs::write(f.path(p.root_ref().as_blob()), raw).unwrap();
                        HistoryErrorKind::DamagedObject
                    }
                    5 => {
                        let later =
                            Plan::create_on(trial(3), op(3), &p.root, Some(p.root_ref()), None);
                        f.install(&later);
                        f.head(Some(&later.root_ref()));
                        fs::remove_file(f.path(&later.refs()[0])).unwrap();
                        HistoryErrorKind::MissingObject
                    }
                    6 => {
                        let mut token = p.publication();
                        token.request = digest(b"wrong public request");
                        let before = f.ledger();
                        assert_eq!(
                            f.public_confirm(&token, &ProgressHistoryHead, 1)
                                .unwrap_err()
                                .kind,
                            HistoryErrorKind::Conflict
                        );
                        assert_eq!(
                            HistoryWriter::confirm_publication(&f.storage, &token)
                                .unwrap_err()
                                .kind,
                            HistoryErrorKind::Conflict
                        );
                        assert!(f.ledger() == before, "all file/directory bytes unchanged");
                        continue;
                    }
                    _ => {
                        let mut intent = p.intent();
                        intent["schema_version"] = json!(99);
                        f.intent(&p.operation, &intent);
                        HistoryErrorKind::UnsupportedVersion
                    }
                }
            };
            let before = f.ledger();
            assert_eq!(
                f.public_confirm(&p.publication(), &ProgressHistoryHead, 1)
                    .unwrap_err()
                    .kind,
                kind,
                "existing public control mode {mode}"
            );
            assert_eq!(
                HistoryWriter::confirm_publication(&f.storage, &p.publication())
                    .unwrap_err()
                    .kind,
                kind
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
        }
    }
    #[test]
    fn v08_custom_head_remains_public_only_and_new_confirm_reads_disk() {
        let mut f = Fixture::new();
        let p = f.seeded_plan();
        let later = Plan::create_on(trial(3), op(3), &p.root, Some(p.root_ref()), None);
        f.install(&later);
        let custom = Head(Some(later.root_ref()));
        let before = f.ledger();
        let old = f.public_confirm(&p.publication(), &custom, 1).unwrap();
        assert_eq!(old.current, later.root_ref());
        assert_eq!(old.receipt, p.root.receipts[&p.operation]);
        assert_eq!(
            HistoryWriter::confirm_publication(&f.storage, &p.publication())
                .unwrap_err()
                .kind,
            HistoryErrorKind::Busy
        );
        assert!(f.ledger() == before, "all file/directory bytes unchanged");
        f.head(Some(&p.root_ref()));
        let before = f.ledger();
        let actual = HistoryWriter::confirm_publication(&f.storage, &p.publication()).unwrap();
        assert_eq!(actual.current, p.root_ref());
        assert_ne!(actual.current, old.current);
        assert_eq!(f.public_confirm(&p.publication(), &custom, 1).unwrap(), old);
        assert!(f.ledger() == before, "all file/directory bytes unchanged");
    }
    #[test]
    fn v08_retained_reader_quota_and_exact_root_document_cap_are_preserved() {
        for extra in [0, 1] {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            fs::remove_file(f.intent_path(&p.operation)).unwrap();
            let mut raw = serde_json::to_vec(&p.root).unwrap();
            raw.resize(8 * 1024 * 1024 + extra, b' ');
            let next = RootRef::new(f.put_bytes(&raw));
            let mut token = p.publication();
            token.next = next.clone();
            if extra == 0 {
                f.head(Some(&next));
            } else {
                // The oversized next belongs only to the public token, not disk Progress.
                assert_eq!(
                    ProgressHistoryHead.read_current(&f.storage).unwrap(),
                    p.base
                );
                f.healthy(p.base.as_ref().unwrap());
            }
            let before = f.ledger();
            {
                let writer = HistoryWriter::new(
                    &mut f.storage,
                    &ProgressHistoryHead,
                    HistoryQuota { limit_bytes: 1 },
                )
                .unwrap();
                let reader = writer.reader(u64::MAX).unwrap();
                assert_eq!(reader.limits.max_nodes, 100_000);
                assert_eq!(reader.limits.max_total_bytes, u64::MAX);
            }
            let old = f.public_confirm(&token, &ProgressHistoryHead, 1);
            let new = HistoryWriter::confirm_publication(&f.storage, &token);
            if extra == 0 {
                let expected = CommittedHistory {
                    current: next,
                    operation: p.operation.clone(),
                    receipt: p.root.receipts[&p.operation].clone(),
                };
                assert_eq!(old.unwrap(), expected);
                assert_eq!(new.unwrap(), expected);
            } else {
                assert_eq!(old.unwrap_err().kind, HistoryErrorKind::LimitExceeded);
                assert_eq!(new.unwrap_err().kind, HistoryErrorKind::LimitExceeded);
            }
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
        }
    }

    fn isolated(case: &str, body: impl FnOnce()) {
        const ENV: &str = "WW5_I2_V_CHILD";
        if std::env::var(ENV).as_deref() == Ok(case) {
            body();
            println!("WW5_V_CHILD_OK:{case}");
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case, "--exact", "--nocapture", "--test-threads=1"])
            .env(ENV, case)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut timed_out = false;
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timed_out = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !timed_out,
            "child timeout killed/reaped\n{stdout}\n{stderr}"
        );
        assert!(out.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("running 1 test")
                && stdout.contains("1 passed; 0 failed")
                && stdout.contains(&format!("WW5_V_CHILD_OK:{case}"))
        );
    }
    #[test]
    fn v09_held_guard_verification_and_both_confirms_do_not_reacquire_gate() {
        const CASE:&str="audio_history::store::i2_publication_authority_tests::v09_held_guard_verification_and_both_confirms_do_not_reacquire_gate";
        isolated(CASE, || {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            let guard = acquire_progress_write().unwrap();
            let before = f.ledger();
            assert_eq!(
                acquire_progress_write().unwrap_err(),
                ProgressGateError::Reentrant
            );
            assert_eq!(
                HistoryWriter::verify_publication_under_guard(&f.storage, &p.publication(), &guard),
                Ok(())
            );
            assert_eq!(
                HistoryWriter::confirm_publication(&f.storage, &p.publication())
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::Busy
            );
            assert_eq!(
                f.public_confirm(&p.publication(), &ProgressHistoryHead, 1)
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::Busy
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
            f.head(Some(&p.root_ref()));
            confirmed(&mut f, &p, &p.root_ref());
            assert_eq!(guard.ensure_writable(), Ok(()));
            drop(guard);
            assert!(acquire_progress_write().is_ok());
        });
    }
    #[test]
    fn v09_write_block_rejects_verify_but_leaves_both_confirms_pure() {
        const CASE:&str="audio_history::store::i2_publication_authority_tests::v09_write_block_rejects_verify_but_leaves_both_confirms_pure";
        isolated(CASE, || {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            let guard = acquire_progress_write().unwrap();
            let before = f.ledger();
            assert_eq!(
                HistoryWriter::verify_publication_under_guard(&f.storage, &p.publication(), &guard),
                Ok(())
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
            guard.block_writes();
            let before = f.ledger();
            assert_eq!(
                HistoryWriter::verify_publication_under_guard(&f.storage, &p.publication(), &guard)
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::Io
            );
            assert_eq!(
                guard.ensure_writable(),
                Err(ProgressGateError::WriteBlocked)
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
            f.head(Some(&p.root_ref()));
            confirmed(&mut f, &p, &p.root_ref());
            assert_eq!(
                guard.ensure_writable(),
                Err(ProgressGateError::WriteBlocked)
            );
            drop(guard);
            assert_eq!(
                acquire_progress_write().unwrap_err(),
                ProgressGateError::WriteBlocked
            );
            confirmed(&mut f, &p, &p.root_ref());
            assert_eq!(
                acquire_progress_write().unwrap_err(),
                ProgressGateError::WriteBlocked
            );
        });
    }
    #[test]
    fn v09_poison_prevents_guard_acquisition_without_preventing_readonly_confirmation() {
        const CASE:&str="audio_history::store::i2_publication_authority_tests::v09_poison_prevents_guard_acquisition_without_preventing_readonly_confirmation";
        isolated(CASE, || {
            let mut f = Fixture::new();
            let p = f.seeded_plan();
            f.head(Some(&p.root_ref()));
            let before = f.ledger();
            let guard = acquire_progress_write().unwrap();
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _held = guard;
                panic!("isolated intentional G poison");
            }));
            assert!(panic.is_err());
            assert_eq!(
                acquire_progress_write().unwrap_err(),
                ProgressGateError::Poisoned
            );
            confirmed(&mut f, &p, &p.root_ref());
            assert_eq!(
                acquire_progress_write().unwrap_err(),
                ProgressGateError::Poisoned
            );
            assert!(f.ledger() == before, "all file/directory bytes unchanged");
            // No valid ProgressWriteGuard exists after poison: do not pretend
            // verify was directly invoked with an impossible poisoned guard.
        });
    }

    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
    }
    fn blob(bytes: &[u8]) -> BlobRef {
        BlobRef {
            sha256: digest(bytes),
            bytes: bytes.len() as u64,
        }
    }
    fn op(n: u64) -> OperationId {
        OperationId::parse(&format!("33333333-3333-4333-8333-{n:012x}")).unwrap()
    }
    fn tid(n: u64) -> TrialId {
        TrialId::parse(&format!("44444444-4444-4444-8444-{n:012x}")).unwrap()
    }
    fn at() -> RecordedAt {
        RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        }
    }
    fn wav(sample: u8) -> Vec<u8> {
        let mut b = b"RIFF".to_vec();
        b.extend(38u32.to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8000u32.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(2u32.to_le_bytes());
        b.extend(i16::from(sample).to_le_bytes());
        b
    }
    fn trial(n: u64) -> TrialRevision {
        let id = tid(n);
        TrialRevision {
            schema_version: 1,
            id: id.clone(),
            revision: 1,
            previous: None,
            created_at: at(),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original: blob(&wav(id.as_str().as_bytes()[35])),
                    format: AudioFormat::Wav,
                    rate: 8000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![],
                },
                reference: ReferenceSnapshot {
                    text: "Keep this sentence.\n復元".into(),
                    sha256: digest("Keep this sentence.\n復元".as_bytes()),
                    source: None,
                },
                goal: None,
                capture: CaptureProfile {
                    device: None,
                    distance: None,
                    gain: None,
                    environment: None,
                    confirmed_at: None,
                    version: digest(
                        br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                    ),
                },
            },
            claim: PracticeClaim::Reference,
            match_evidence: vec![],
            analysis: BTreeMap::new(),
            advice: BTreeMap::new(),
            reflections: vec![],
            trashed_at: None,
        }
    }
    fn create(t: &TrialRevision) -> HistoryMutation {
        HistoryMutation::CreateTrial {
            id: t.id.clone(),
            created_at: t.created_at,
            input: t.input.clone(),
            claim: t.claim.clone(),
            duplicate: None,
        }
    }
    fn target(t: &TrialRevision) -> TrialTarget {
        TrialTarget {
            id: t.id.clone(),
            expected: blob(&serde_json::to_vec(t).unwrap()),
        }
    }
    fn empty_root() -> HistoryRoot {
        HistoryRoot {
            schema_version: 1,
            revision: 0,
            next_save_sequence: 1,
            trials: BTreeMap::new(),
            receipts: BTreeMap::new(),
        }
    }

    fn advice_result() -> AdviceResult {
        AdviceResult {
            schema_version: 1,
            assessment: AdviceAssessment::Assessed,
            heard_text: Some("Keep this sentence.".into()),
            summary: "Synthetic completed result".into(),
            strengths: vec![],
            improvements: vec![],
            unassessable_reason: None,
            requested_model: "fixture".into(),
            requested_effort: "fixture".into(),
            actual_model: None,
            actual_effort: None,
            usage: None,
        }
    }
    fn advice_plan(f: &Fixture) -> (RootRef, Plan) {
        let mut t = trial(1);
        let mut run = AdviceRun {
            schema_version: 1,
            id: RunId::parse("55555555-5555-4555-8555-000000000001").unwrap(),
            trial: t.id.clone(),
            audio: t.input.audio.original.sha256.clone(),
            reference: t.input.reference.sha256.clone(),
            confirmed_at: at(),
            confirmation: digest(b"visible synthetic confirmation"),
            destination: "https://fixture.invalid".into(),
            versions: AdviceVersions {
                provider: "fixture".into(),
                prompt: "1".into(),
                parser: "1".into(),
            },
            state: AdviceRunState::Sending,
            send: SendCertainty::MayHaveBeenSent,
            started_at: at(),
            ended_at: None,
            result: None,
            failure: None,
        };
        t.advice.insert(run.id.clone(), f.put(&run));
        let (root, base) = f.seed(&[t.clone()]);
        let result_bytes = serde_json::to_vec(&advice_result()).unwrap();
        run.state = AdviceRunState::Assessed;
        run.send = SendCertainty::ResponseReceived;
        run.ended_at = Some(at());
        run.result = Some(blob(&result_bytes));
        let mutation = HistoryMutation::AddAdviceRun {
            target: target(&t),
            run: run.clone(),
        };
        let mut next = t.clone();
        next.revision += 1;
        next.previous = Some(target(&t).expected);
        next.advice
            .insert(run.id.clone(), blob(&serde_json::to_vec(&run).unwrap()));
        let p = Plan::update(
            next,
            &root,
            base.clone(),
            op(1),
            mutation,
            vec![result_bytes, serde_json::to_vec(&run).unwrap()],
        );
        (base, p)
    }

    // This is an independent schema oracle, not a call to writer planning.
    struct Plan {
        operation: OperationId,
        base: Option<RootRef>,
        mutation_json: String,
        trial: TrialRevision,
        root: HistoryRoot,
        objects: Vec<Vec<u8>>,
    }
    impl Plan {
        fn create(t: TrialRevision, operation: OperationId) -> Self {
            Self::create_on(t, operation, &empty_root(), None, None)
        }
        fn create_on(
            t: TrialRevision,
            operation: OperationId,
            base_root: &HistoryRoot,
            base: Option<RootRef>,
            exact: Option<String>,
        ) -> Self {
            let mutation_json =
                exact.unwrap_or_else(|| serde_json::to_string(&create(&t)).unwrap());
            let mut root = base_root.clone();
            root.revision += 1;
            root.trials.insert(
                t.id.clone(),
                TrialHead {
                    document: blob(&serde_json::to_vec(&t).unwrap()),
                    admitted_sequence: root.next_save_sequence,
                },
            );
            root.next_save_sequence += 1;
            root.receipts.insert(
                operation.clone(),
                OperationReceipt {
                    request: digest(mutation_json.as_bytes()),
                    committed_revision: root.revision,
                    affected: vec![t.id.clone()],
                },
            );
            let objects = vec![
                wav(t.id.as_str().as_bytes()[35]),
                serde_json::to_vec(&t).unwrap(),
                serde_json::to_vec(&root).unwrap(),
            ];
            Self {
                operation,
                base,
                mutation_json,
                trial: t,
                root,
                objects,
            }
        }
        fn update(
            t: TrialRevision,
            root: &HistoryRoot,
            base: RootRef,
            operation: OperationId,
            mutation: HistoryMutation,
            mut leaves: Vec<Vec<u8>>,
        ) -> Self {
            let mutation_json = serde_json::to_string(&mutation).unwrap();
            let mut root = root.clone();
            root.revision += 1;
            root.trials.get_mut(&t.id).unwrap().document = blob(&serde_json::to_vec(&t).unwrap());
            root.receipts.insert(
                operation.clone(),
                OperationReceipt {
                    request: digest(mutation_json.as_bytes()),
                    committed_revision: root.revision,
                    affected: vec![t.id.clone()],
                },
            );
            leaves.push(serde_json::to_vec(&t).unwrap());
            leaves.push(serde_json::to_vec(&root).unwrap());
            Self {
                operation,
                base: Some(base),
                mutation_json,
                trial: t,
                root,
                objects: leaves,
            }
        }
        fn root_ref(&self) -> RootRef {
            RootRef::new(blob(&serde_json::to_vec(&self.root).unwrap()))
        }
        fn refs(&self) -> Vec<BlobRef> {
            self.objects.iter().map(|b| blob(b)).collect()
        }
        fn intent(&self) -> Value {
            json!({"schema_version":1,"operation":self.operation,"request":digest(self.mutation_json.as_bytes()),
            "mutation_json":self.mutation_json,"base":self.base,"planned_root":self.root_ref(),"planned_objects":self.refs()})
        }
        fn publication(&self) -> PublishedHistory {
            PublishedHistory {
                base: self.base.clone(),
                next: self.root_ref(),
                operation: self.operation.clone(),
                request: digest(self.mutation_json.as_bytes()),
            }
        }
    }

    // AH-AC16 / I3-E-R: independent read-only export recovery oracles.
    // Reuse only the synthetic schema fixture above; never writer planning.
    mod i3_export_recovery_tests {
        use super::*;
        use crate::store::acquire_external_export;
        use std::cell::{Cell, RefCell};
        use std::os::windows::fs::MetadataExt;

        fn ledger(f: &Fixture) -> Ledger {
            // app.lock is held exclusively (OS 33); prove the metadata of the
            // zero-length regular file instead of reopening or omitting it.
            let lock = fs::symlink_metadata(f.storage.dir.join("app.lock")).unwrap();
            assert!(lock.is_file());
            assert_eq!(lock.file_attributes() & 0x400, 0);
            assert_eq!(lock.len(), 0);
            f.ledger()
        }

        fn scan(
            f: &Fixture,
            expected: Option<&RootRef>,
        ) -> Result<RecoveryExportSnapshot, HistoryError> {
            let before = ledger(f);
            let guard = acquire_external_export().unwrap();
            let result = HistoryWriter::recovery_for_export(&f.storage, expected, &guard);
            assert!(ledger(f) == before, "export scan changed the full ledger");
            result
        }

        fn records(snapshot: &RecoveryExportSnapshot) -> Vec<(OperationId, RecoveryState)> {
            snapshot
                .records
                .iter()
                // Exhaustive destructuring also fixes the summary-only shape:
                // adding request hashes or payload references fails this test's build.
                .map(|RecoveryExportRecord { operation, state }| (operation.clone(), *state))
                .collect()
        }

        fn kinds(snapshot: &RecoveryExportSnapshot) -> Vec<HistoryErrorKind> {
            snapshot
                .diagnostics
                .iter()
                .map(|error| error.kind)
                .collect()
        }

        fn old_view(f: &mut Fixture, head: &dyn CommittedHistoryHead) -> RecoveryView {
            HistoryWriter::new(&mut f.storage, head, HistoryQuota { limit_bytes: 1 })
                .unwrap()
                .recover(None)
        }

        #[test]
        fn er01_empty_is_complete_without_creating_history_or_progress() {
            let f = Fixture::new();
            for _ in 0..2 {
                let snapshot = scan(&f, None).unwrap();
                assert!(snapshot.complete);
                assert!(snapshot.records.is_empty());
                assert!(snapshot.diagnostics.is_empty());
                assert!(!f.history().exists());
                assert!(!f.storage.dir.join("progress.json").exists());
            }
        }

        #[test]
        fn er02_all_records_cross_32_boundary_and_old_cursor_remains_bounded() {
            for count in [1, 32, 33, 65] {
                let mut f = Fixture::new();
                for n in (1..=count).rev() {
                    let plan = Plan::create(trial(n), op(n));
                    f.intent(&plan.operation, &plan.intent());
                }
                let expected: Vec<_> = (1..=count)
                    .map(|n| (op(n), RecoveryState::OriginalMissing))
                    .collect();
                let snapshot = scan(&f, None).unwrap();
                assert!(snapshot.complete);
                assert_eq!(records(&snapshot), expected);
                assert!(snapshot.diagnostics.is_empty());
                let before = ledger(&f);
                let head = Head(None);
                let writer =
                    HistoryWriter::new(&mut f.storage, &head, HistoryQuota { limit_bytes: 1 })
                        .unwrap();
                let mut all = Vec::new();
                let mut cursor = None;
                loop {
                    let page = writer.recover(cursor.as_ref());
                    assert!(page.diagnostics.is_empty());
                    assert_eq!(page.candidates.len(), (count as usize - all.len()).min(32));
                    all.extend(
                        page.candidates
                            .iter()
                            .map(|c| (c.operation.clone(), c.state)),
                    );
                    assert_eq!(
                        page.next_after,
                        (all.len() < count as usize).then(|| op(all.len() as u64))
                    );
                    cursor = page.next_after;
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(all, expected);
                assert!(ledger(&f) == before);
            }
        }

        #[test]
        fn er03_seven_states_match_handwritten_expectations_and_public_recover() {
            use RecoveryState::*;
            for state in [
                OriginalMissing,
                AssociationReady,
                PublishedUncommitted,
                AlreadyCommitted,
                PayloadMissing,
                Conflict,
                Damaged,
            ] {
                let mut f = Fixture::new();
                let plan = if state == PayloadMissing {
                    advice_plan(&f).1
                } else {
                    Plan::create(trial(1), op(1))
                };
                f.intent(&plan.operation, &plan.intent());
                let mut head = plan.base.clone();
                match state {
                    OriginalMissing | PayloadMissing => {}
                    AssociationReady => {
                        f.put_bytes(&plan.objects[0]);
                    }
                    PublishedUncommitted | AlreadyCommitted | Conflict | Damaged => {
                        f.objects(&plan);
                        match state {
                            AlreadyCommitted => head = Some(plan.root_ref()),
                            Conflict => head = Some(f.seed(&[trial(1)]).1),
                            Damaged => {
                                let mut bytes = plan.objects[0].clone();
                                bytes[0] ^= 1;
                                fs::write(f.path(&plan.refs()[0]), bytes).unwrap();
                            }
                            _ => {}
                        }
                    }
                }
                f.head(head.as_ref());
                let diagnostics = match state {
                    Conflict => vec![HistoryErrorKind::Conflict],
                    Damaged => vec![HistoryErrorKind::DamagedObject],
                    _ => vec![],
                };
                let before = ledger(&f);
                let public = old_view(&mut f, &ProgressHistoryHead);
                assert_eq!(public.candidates.len(), 1, "fixture for {state:?}");
                assert_eq!(public.candidates[0].state, state);
                assert_eq!(
                    public
                        .diagnostics
                        .iter()
                        .map(|e| e.kind)
                        .collect::<Vec<_>>(),
                    diagnostics
                );
                assert!(ledger(&f) == before);
                for _ in 0..2 {
                    let snapshot = scan(&f, head.as_ref()).unwrap();
                    assert!(
                        snapshot.complete,
                        "individual damage is not partial enumeration"
                    );
                    assert_eq!(records(&snapshot), vec![(op(1), state)]);
                    assert_eq!(kinds(&snapshot), diagnostics);
                }
            }
        }

        #[test]
        fn er04_invalid_names_and_intents_keep_healthy_records_and_diagnostic_order() {
            let mut f = Fixture::new();
            let healthy = Plan::create(trial(1), op(1));
            f.intent(&healthy.operation, &healthy.intent());
            fs::write(f.history().join("recovery/not-an-operation.json"), b"{}").unwrap();
            fs::write(f.intent_path(&op(2)), b"{broken").unwrap();
            let mut unsupported = Plan::create(trial(3), op(3)).intent();
            unsupported["schema_version"] = json!(2);
            f.intent(&op(3), &unsupported);
            let mut bad_hash = Plan::create(trial(4), op(4)).intent();
            bad_hash["request"] = json!(digest(b"not this request"));
            f.intent(&op(4), &bad_hash);
            let diagnostics = vec![
                HistoryErrorKind::InvalidDocument,
                HistoryErrorKind::InvalidDocument,
                HistoryErrorKind::UnsupportedVersion,
                HistoryErrorKind::RelationshipMismatch,
            ];
            let before = ledger(&f);
            let public = old_view(&mut f, &ProgressHistoryHead);
            assert_eq!(public.candidates.len(), 1);
            assert_eq!(
                public
                    .diagnostics
                    .iter()
                    .map(|e| e.kind)
                    .collect::<Vec<_>>(),
                diagnostics
            );
            assert!(ledger(&f) == before);
            let snapshot = scan(&f, None).unwrap();
            assert!(snapshot.complete);
            assert_eq!(
                records(&snapshot),
                vec![(op(1), RecoveryState::OriginalMissing)]
            );
            assert_eq!(kinds(&snapshot), diagnostics);
        }

        #[test]
        fn er05_invalid_intent_leaf_size_and_missing_base_preserve_diagnostics() {
            for mode in 0..3 {
                let f = Fixture::new();
                let plan = f.seeded_plan();
                let expected = match mode {
                    0 => {
                        fs::write(
                            f.intent_path(&plan.operation),
                            vec![b' '; recovery::INTENT_CAP + 1],
                        )
                        .unwrap();
                        HistoryErrorKind::LimitExceeded
                    }
                    1 => {
                        fs::remove_file(f.intent_path(&plan.operation)).unwrap();
                        fs::create_dir(f.intent_path(&plan.operation)).unwrap();
                        HistoryErrorKind::UnsafePath
                    }
                    _ => {
                        // Keep the current disk head empty so the absent *intent
                        // base* is an individual classification failure.
                        f.head(None);
                        fs::remove_file(f.path(plan.base.as_ref().unwrap().as_blob())).unwrap();
                        HistoryErrorKind::MissingObject
                    }
                };
                let head = if mode == 2 { None } else { plan.base.as_ref() };
                let snapshot = scan(&f, head).unwrap();
                assert!(snapshot.complete);
                assert_eq!(kinds(&snapshot), vec![expected]);
                assert_eq!(
                    records(&snapshot),
                    if mode == 2 {
                        vec![(op(1), RecoveryState::Damaged)]
                    } else {
                        vec![]
                    }
                );
            }
        }

        #[test]
        fn er06_real_read_denial_is_diagnosed_then_same_fixture_is_retryable() {
            for deny_intent in [true, false] {
                let f = Fixture::new();
                let plan = f.seeded_plan();
                let path = if deny_intent {
                    f.intent_path(&op(1))
                } else {
                    f.path(&plan.refs()[0])
                };
                let before = ledger(&f);
                let held = OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&path)
                    .unwrap();
                assert_eq!(
                    fs::read(&path).unwrap_err().raw_os_error(),
                    Some(32),
                    "fixture denial"
                );
                let guard = acquire_external_export().unwrap();
                let result =
                    HistoryWriter::recovery_for_export(&f.storage, plan.base.as_ref(), &guard);
                drop(held);
                assert!(ledger(&f) == before);
                let snapshot = result.unwrap();
                assert!(snapshot.complete);
                assert_eq!(kinds(&snapshot), vec![HistoryErrorKind::Io]);
                assert_eq!(
                    records(&snapshot),
                    if deny_intent {
                        vec![]
                    } else {
                        vec![(op(1), RecoveryState::Damaged)]
                    }
                );
                drop(guard);
                let retry = scan(&f, plan.base.as_ref()).unwrap();
                assert!(retry.complete);
                assert_eq!(
                    records(&retry),
                    vec![(op(1), RecoveryState::PublishedUncommitted)]
                );
                assert!(retry.diagnostics.is_empty());
            }
        }

        #[test]
        fn er07_expected_head_pending_and_unreadable_progress_refuse_without_rebase() {
            for mode in 0..7 {
                let f = Fixture::new();
                let plan = f.seeded_plan();
                let expected = match mode {
                    0 => {
                        f.head(None);
                        HistoryErrorKind::Conflict
                    }
                    1 => {
                        f.head(Some(&plan.root_ref()));
                        HistoryErrorKind::Conflict
                    }
                    2 => {
                        fs::write(f.storage.dir.join("progress.json"), b"{broken").unwrap();
                        HistoryErrorKind::InvalidDocument
                    }
                    3 => {
                        // Retain every required field so decoding reaches the
                        // unsupported-version check, as in the s03 head oracle.
                        let path = f.storage.dir.join("progress.json");
                        let raw = fs::read_to_string(&path).unwrap();
                        assert_eq!(raw.matches("\"version\":2").count(), 1);
                        assert_eq!(
                            ProgressHistoryHead.read_current(&f.storage).unwrap(),
                            plan.base
                        );
                        fs::write(path, raw.replace("\"version\":2", "\"version\":999")).unwrap();
                        HistoryErrorKind::UnsupportedVersion
                    }
                    4 => {
                        fs::write(
                            f.storage.dir.join("pending-material-commit.json"),
                            b"pending sentinel",
                        )
                        .unwrap();
                        HistoryErrorKind::PendingMaterial
                    }
                    5 => {
                        fs::create_dir(f.storage.dir.join("pending-material-commit.json")).unwrap();
                        HistoryErrorKind::UnsafePath
                    }
                    _ => HistoryErrorKind::Conflict,
                };
                let expected_root = if mode == 6 { None } else { plan.base.as_ref() };
                let result = scan(&f, expected_root);
                assert_eq!(
                    result.err().expect("must refuse snapshot").kind,
                    expected,
                    "mode {mode}"
                );
                assert!(
                    acquire_progress_write().is_ok(),
                    "read refusal must not write-block"
                );
            }
        }

        #[test]
        fn er08_custom_head_is_retained_by_old_recover_but_export_uses_disk() {
            let mut f = Fixture::new();
            let plan = Plan::create(trial(1), op(1));
            f.install(&plan);
            f.head(None);
            let before = ledger(&f);
            let public = old_view(&mut f, &Head(Some(plan.root_ref())));
            assert_eq!(public.candidates[0].state, RecoveryState::AlreadyCommitted);
            assert!(public.diagnostics.is_empty());
            assert!(ledger(&f) == before);
            let snapshot = scan(&f, None).unwrap();
            assert!(snapshot.complete);
            assert_eq!(
                records(&snapshot),
                vec![(op(1), RecoveryState::PublishedUncommitted)]
            );
            assert!(snapshot.diagnostics.is_empty());
            assert_eq!(
                scan(&f, Some(&plan.root_ref())).err().unwrap().kind,
                HistoryErrorKind::Conflict
            );
        }

        #[test]
        fn er09_write_block_allows_held_external_guard_scan_without_unblocking() {
            const CASE: &str = "audio_history::store::i2_publication_authority_tests::i3_export_recovery_tests::er09_write_block_allows_held_external_guard_scan_without_unblocking";
            isolated(CASE, || {
                let f = Fixture::new();
                let plan = f.seeded_plan();
                let before = ledger(&f);
                let write = acquire_progress_write().unwrap();
                write.block_writes();
                drop(write);
                assert_eq!(
                    acquire_progress_write().unwrap_err(),
                    ProgressGateError::WriteBlocked
                );
                for _ in 0..2 {
                    let guard = acquire_external_export().unwrap();
                    assert_eq!(
                        acquire_external_export().unwrap_err(),
                        ProgressGateError::Reentrant
                    );
                    let snapshot =
                        HistoryWriter::recovery_for_export(&f.storage, plan.base.as_ref(), &guard)
                            .unwrap();
                    assert!(snapshot.complete);
                    assert_eq!(
                        records(&snapshot),
                        vec![(op(1), RecoveryState::PublishedUncommitted)]
                    );
                    assert!(snapshot.diagnostics.is_empty());
                    assert!(ledger(&f) == before);
                    drop(guard);
                    assert_eq!(
                        acquire_progress_write().unwrap_err(),
                        ProgressGateError::WriteBlocked
                    );
                }
            });
        }

        #[test]
        fn er10_enumeration_errors_are_partial_and_preserve_all_12_diagnostic_kinds() {
            // These are injected enumeration outcomes, not claims of real OS
            // denial or of physically reaching the 100,001-entry boundary.
            use HistoryErrorKind::*;
            for kind in [
                InvalidDocument,
                UnsupportedVersion,
                MissingObject,
                DamagedObject,
                RelationshipMismatch,
                LimitExceeded,
                UnsafePath,
                Io,
                Conflict,
                Busy,
                PendingMaterial,
                QuotaExceeded,
            ] {
                let f = Fixture::new();
                let plan = f.seeded_plan();
                let before = ledger(&f);
                let enumeration_calls = Cell::new(0);
                let final_calls = Cell::new(0);
                let guard = acquire_external_export().unwrap();
                let snapshot = recovery_for_export_with(
                    &f.storage,
                    plan.base.as_ref(),
                    &guard,
                    |storage| {
                        enumeration_calls.set(enumeration_calls.get() + 1);
                        // A real record exists, but an unsuccessful whole
                        // enumeration provides no authority to invent a prefix.
                        assert_eq!(recovery::operations(storage).unwrap().0, vec![op(1)]);
                        Err(error(kind))
                    },
                    |_| final_calls.set(final_calls.get() + 1),
                )
                .unwrap();
                assert_eq!(enumeration_calls.get(), 1);
                assert_eq!(final_calls.get(), 1);
                assert!(!snapshot.complete);
                assert!(snapshot.records.is_empty());
                assert_eq!(kinds(&snapshot), vec![kind]);
                assert!(ledger(&f) == before);
            }
        }

        #[test]
        fn er11_final_head_and_pending_are_rechecked_for_complete_and_partial_scans() {
            for partial in [false, true] {
                for change in 0..3 {
                    let f = Fixture::new();
                    let plan = f.seeded_plan();
                    let before = ledger(&f);
                    let injected = RefCell::new(None);
                    let enumeration_calls = Cell::new(0);
                    let final_calls = Cell::new(0);
                    let guard = acquire_external_export().unwrap();
                    let result = recovery_for_export_with(
                        &f.storage,
                        plan.base.as_ref(),
                        &guard,
                        |storage| {
                            enumeration_calls.set(enumeration_calls.get() + 1);
                            if partial {
                                Err(error(HistoryErrorKind::Io))
                            } else {
                                recovery::operations(storage)
                            }
                        },
                        |storage| {
                            final_calls.set(final_calls.get() + 1);
                            match change {
                                0 => {}
                                1 => f.head(Some(&plan.root_ref())),
                                _ => fs::write(
                                    storage.dir.join("pending-material-commit.json"),
                                    b"injected pending sentinel",
                                )
                                .unwrap(),
                            }
                            *injected.borrow_mut() = Some(ledger(&f));
                        },
                    );
                    assert_eq!(enumeration_calls.get(), 1);
                    assert_eq!(final_calls.get(), 1);
                    assert_eq!(
                        ledger(&f),
                        injected.into_inner().unwrap(),
                        "no writes after observer's fixture change"
                    );
                    if change == 0 {
                        assert!(ledger(&f) == before);
                        let snapshot = result.unwrap();
                        assert_eq!(snapshot.complete, !partial);
                        assert_eq!(
                            records(&snapshot),
                            if partial {
                                vec![]
                            } else {
                                vec![(op(1), RecoveryState::PublishedUncommitted)]
                            }
                        );
                        assert_eq!(
                            kinds(&snapshot),
                            if partial {
                                vec![HistoryErrorKind::Io]
                            } else {
                                vec![]
                            }
                        );
                    } else {
                        assert_ne!(ledger(&f), before, "fixture change reached final check");
                        assert_eq!(
                            result
                                .err()
                                .expect("final inconsistency must reject even Partial")
                                .kind,
                            if change == 1 {
                                HistoryErrorKind::Conflict
                            } else {
                                HistoryErrorKind::PendingMaterial
                            }
                        );
                    }
                    drop(guard);
                    assert!(acquire_progress_write().is_ok());
                }
            }
        }

        #[test]
        fn er12_entry_refusals_never_reach_enumeration_or_final_observer() {
            for pending in [false, true] {
                let f = Fixture::new();
                let plan = f.seeded_plan();
                if pending {
                    fs::write(
                        f.storage.dir.join("pending-material-commit.json"),
                        b"existing pending",
                    )
                    .unwrap();
                } else {
                    f.head(Some(&plan.root_ref()));
                }
                let before = ledger(&f);
                let enumeration_calls = Cell::new(0);
                let final_calls = Cell::new(0);
                let guard = acquire_external_export().unwrap();
                let result = recovery_for_export_with(
                    &f.storage,
                    plan.base.as_ref(),
                    &guard,
                    |storage| {
                        enumeration_calls.set(enumeration_calls.get() + 1);
                        recovery::operations(storage)
                    },
                    |_| final_calls.set(final_calls.get() + 1),
                );
                assert_eq!(
                    result.err().expect("entry must reject").kind,
                    if pending {
                        HistoryErrorKind::PendingMaterial
                    } else {
                        HistoryErrorKind::Conflict
                    }
                );
                assert_eq!(enumeration_calls.get(), 0);
                assert_eq!(final_calls.get(), 0);
                assert!(ledger(&f) == before);
            }
        }
    }
    mod advice_mutation_tests {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/audio_history/advice_mutation_tests.rs"
        ));
    }
}
