//! Bounded navigation only. These rows carry no permission to write, resume
//! analysis or send. Resolve a selected run through the full inspection plan.
use super::*;
use std::{
    collections::BTreeMap,
    ops::Bound::{Included, Unbounded},
};

const PAGE: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OpenRunKind {
    Analysis,
    Advice,
}

#[derive(PartialEq)]
pub(super) enum InterruptedRun {
    Analysis(AnalysisRun),
    Advice(AdviceRun),
}

impl InterruptedRun {
    pub(super) fn read(
        reader: &HistoryReader<'_>,
        trial: &TrialRevision,
        id: &RunId,
    ) -> Result<Self, HistoryError> {
        match (
            trial.analysis.contains_key(id),
            trial.advice.contains_key(id),
        ) {
            (true, false) => {
                let run = reader.read_analysis(trial, id)?.run;
                conflict(run.state == AnalysisRunState::Running)?;
                Ok(Self::Analysis(run))
            }
            (false, true) => {
                let run = reader.read_advice(trial, id)?.run;
                conflict(run.state == AdviceRunState::Sending)?;
                Ok(Self::Advice(run))
            }
            (false, false) => Err(error(HistoryErrorKind::MissingObject)),
            (true, true) => Err(error(HistoryErrorKind::Conflict)),
        }
    }

    pub(super) fn id(&self) -> &RunId {
        match self {
            Self::Analysis(run) => &run.id,
            Self::Advice(run) => &run.id,
        }
    }

    pub(super) fn matches_terminal(
        &self,
        expected: &TrialTarget,
        mutation: &HistoryMutation,
    ) -> bool {
        match (self, mutation) {
            (Self::Analysis(old), HistoryMutation::AddAnalysisRun { target, run }) => {
                target == expected && old.id == run.id && run.state != AnalysisRunState::Running
            }
            (
                Self::Advice(old),
                HistoryMutation::AddAdviceRun { target, run }
                | HistoryMutation::CompleteAdviceRun { target, run },
            ) => target == expected && old.id == run.id && run.state != AdviceRunState::Sending,
            _ => false,
        }
    }

    pub(super) fn interrupt(&self, target: TrialTarget, at: RecordedAt) -> HistoryMutation {
        let failure = |domain| {
            Some(FailureCode {
                domain,
                code: "interrupted".into(),
            })
        };
        match self {
            Self::Analysis(old) => HistoryMutation::AddAnalysisRun {
                target,
                run: AnalysisRun {
                    state: AnalysisRunState::Interrupted,
                    ended_at: Some(at),
                    failure: failure(FailureDomain::Analysis),
                    result: None,
                    ..old.clone()
                },
            },
            Self::Advice(old) => HistoryMutation::AddAdviceRun {
                target,
                run: AdviceRun {
                    state: AdviceRunState::Interrupted,
                    send: SendCertainty::MayHaveBeenSent,
                    ended_at: Some(at),
                    failure: failure(FailureDomain::Advice),
                    result: None,
                    ..old.clone()
                },
            },
        }
    }
}

#[derive(Clone)]
pub struct OpenRun {
    pub kind: OpenRunKind,
    pub trial: TrialId,
    pub run: RunId,
}

#[derive(Clone)]
pub struct InterruptedCursor {
    directory: PathBuf,
    root: RootRef,
    trial: TrialId,
    // First unexamined run, or None at the beginning of a trial.
    start: Option<(OpenRunKind, RunId)>,
}

#[derive(Default)]
pub struct InterruptedPage {
    pub runs: Vec<OpenRun>,
    pub next: Option<InterruptedCursor>,
}

pub struct RecoveryOverview {
    pub page: RecoveryView,
    pub terminals: BTreeMap<OperationId, OpenRun>,
    approvals: BTreeMap<OperationId, RecoveryApproval>,
    root: Option<RootRef>,
    expired: BTreeMap<OperationId, ExpiredConfirmation>,
}

// Only a candidate from the scanned page can be selected. The original
// intent bytes, classified state and visible root must still agree on use.
#[derive(Clone)]
pub struct RecoveryApproval {
    directory: PathBuf,
    root: Option<RootRef>,
    candidate: RecoveryCandidate,
    digest: Sha256,
}

impl RecoveryApproval {
    pub fn candidate(&self) -> &RecoveryCandidate {
        &self.candidate
    }
}

impl RecoveryOverview {
    pub fn approval(&self, operation: &OperationId) -> Option<&RecoveryApproval> {
        self.approvals.get(operation)
    }

    pub fn expired_confirmation(&self, operation: &OperationId) -> Option<&ExpiredConfirmation> {
        self.expired.get(operation)
    }

    pub fn root(&self) -> Option<&RootRef> {
        self.root.as_ref()
    }
}

impl HistoryWorker {
    pub fn interrupted_page(
        &self,
        cursor: Option<&InterruptedCursor>,
        cancel: &AtomicBool,
    ) -> Result<InterruptedPage, HistoryError> {
        let mut page = InterruptedPage::default();
        let Some(root) = self.current()? else {
            conflict(cursor.is_none())?;
            return Ok(page);
        };
        if let Some(c) = cursor {
            conflict(c.directory == self.storage.dir && c.root == root)?;
        }
        let reader = HistoryReader::new(&self.storage);
        let mut session = ReadSession::new(&reader);
        let document: HistoryRoot = session.document(root.as_blob(), ROOT_CAP)?;
        let mut remaining = PAGE;
        // Bound work even if a page contains only finished runs or no runs.
        let first = cursor.map_or(Unbounded, |c| Included(c.trial.clone()));
        'trials: for (id, head) in document.trials.range((first, Unbounded)) {
            if cancel.load(Ordering::Acquire) {
                return Ok(InterruptedPage::default());
            }
            let next = |start| InterruptedCursor {
                directory: self.storage.dir.clone(),
                root: root.clone(),
                trial: id.clone(),
                start,
            };
            if remaining == 0 {
                page.next = Some(next(None));
                break;
            }
            let trial = session.trial(&head.document, id)?;
            if trial.trashed_at.is_some() || (trial.analysis.is_empty() && trial.advice.is_empty())
            {
                remaining -= 1;
                continue;
            }
            let start = cursor
                .filter(|c| &c.trial == id)
                .and_then(|c| c.start.as_ref());
            let runs = trial
                .analysis
                .keys()
                .map(|k| (OpenRunKind::Analysis, k))
                .chain(trial.advice.keys().map(|k| (OpenRunKind::Advice, k)));
            for (kind, run) in runs {
                if start.is_some_and(|(k, r)| (kind, run) < (*k, r)) {
                    continue;
                }
                if cancel.load(Ordering::Acquire) {
                    return Ok(InterruptedPage::default());
                }
                if remaining == 0 {
                    page.next = Some(next(Some((kind, run.clone()))));
                    break 'trials;
                }
                remaining -= 1;
                let unfinished = match kind {
                    OpenRunKind::Analysis => {
                        session.analysis(&trial, run)?.run.state == AnalysisRunState::Running
                    }
                    OpenRunKind::Advice => {
                        session.advice(&trial, run)?.run.state == AdviceRunState::Sending
                    }
                };
                if unfinished {
                    page.runs.push(OpenRun {
                        kind,
                        trial: id.clone(),
                        run: run.clone(),
                    });
                }
            }
        }
        conflict(self.current()?.as_ref() == Some(&root))?;
        if cancel.load(Ordering::Acquire) {
            Ok(InterruptedPage::default())
        } else {
            Ok(page)
        }
    }

    pub fn recovery_overview(
        &mut self,
        after: Option<&OperationId>,
    ) -> Result<RecoveryOverview, HistoryError> {
        let root = self.current()?;
        let mut digests = BTreeMap::new();
        let mut expired = BTreeMap::new();
        let page = self
            .writer()?
            .scan_page(after, None, Some(&mut digests), Some(&mut expired));
        let mut terminals = BTreeMap::new();
        let mut approvals = BTreeMap::new();
        for c in &page.candidates {
            if matches!(c.state, RecoveryState::Conflict | RecoveryState::Damaged) {
                continue;
            }
            let (intent, bytes) = recovery::read_intent(&self.storage, &c.operation)?
                .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
            let digest = hash_bytes(&bytes)?;
            conflict(
                intent.operation == c.operation
                    && intent.request == c.request
                    && digests.get(&c.operation) == Some(&digest),
            )?;
            let mutation: HistoryMutation = serde_json::from_str(&intent.mutation_json)
                .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
            let target = match mutation {
                HistoryMutation::AddAnalysisRun { target, run }
                    if c.state != RecoveryState::AlreadyCommitted
                        && run.state != AnalysisRunState::Running =>
                {
                    related(target.id == run.trial)?;
                    OpenRun {
                        kind: OpenRunKind::Analysis,
                        trial: target.id,
                        run: run.id,
                    }
                }
                HistoryMutation::AddAdviceRun { target, run }
                | HistoryMutation::CompleteAdviceRun { target, run }
                    if c.state != RecoveryState::AlreadyCommitted
                        && run.state != AdviceRunState::Sending =>
                {
                    related(target.id == run.trial)?;
                    OpenRun {
                        kind: OpenRunKind::Advice,
                        trial: target.id,
                        run: run.id,
                    }
                }
                _ => {
                    if c.state != RecoveryState::PayloadMissing {
                        approvals.insert(
                            c.operation.clone(),
                            RecoveryApproval {
                                directory: self.storage.dir.clone(),
                                root: root.clone(),
                                candidate: c.clone(),
                                digest,
                            },
                        );
                    }
                    continue;
                }
            };
            conflict(terminals.insert(c.operation.clone(), target).is_none())?;
        }
        conflict(self.current()? == root)?;
        Ok(RecoveryOverview {
            page,
            terminals,
            approvals,
            root,
            expired,
        })
    }

    pub fn reviewed_recovery(
        &mut self,
        approval: &RecoveryApproval,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<SaveAttempt, HistoryError> {
        conflict(self.storage.dir == approval.directory)?;
        let review = ReviewedIntent {
            root: approval.root.clone(),
            candidate: approval.candidate.clone(),
            digest: approval.digest.clone(),
            resumed: Default::default(),
            issued: AtomicBool::new(false),
        };
        self.writer()?
            .check_review(&review)
            .map_err(|_| error(HistoryErrorKind::Conflict))?;
        let request = self.recovery_attempt(&review.candidate.operation, payloads);
        self.writer()?
            .check_review(&review)
            .map_err(|_| error(HistoryErrorKind::Conflict))?;
        let mut attempt = request?;
        conflict(attempt.request_hash() == &review.candidate.request)?;
        attempt.review = Some(Box::new(review));
        Ok(attempt)
    }
}
