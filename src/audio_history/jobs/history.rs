use super::{local, AdviceFailure, AudioFormat, JobControl, LocalFailure};
use qwen_audio::AudioInput;
use std::collections::BTreeMap;
use std::{sync::Arc, time::Instant};

use chrono::{FixedOffset, NaiveDate};

use super::{
    conflict, contract_error, error, related, HistoryMutation, HistoryRoot, HistoryWorker,
    ReadSession, SaveAttempt, SavedTrial, TrialTarget, ROOT_CAP,
};
use crate::audio_history::{
    compare::{
        compare, CohortKey, CompareRequest, DuplicateScope, DuplicateSummary, ExclusionReason,
        PreparedTrial, Selection, TrialSummary,
    },
    comparison_adapter::load_comparison_observed,
    store::{check_confirmation_intents, learner_confirmation},
    AdviceRunState, AdviceView, AnalysisRunState, AnalysisView, BlobRef, HistoryDiagnostic,
    HistoryError, HistoryErrorKind, HistoryReader, MatchEvidence, PracticeClaim, RecordedAt,
    Reflection, RootRef, RunId, Sha256, TrialId, TrialRevision,
};

#[derive(Clone, Debug, Default)]
pub struct HistoryQuery {
    pub display_generation: u64,
    pub selected: BTreeMap<TrialId, Option<RunId>>,
    pub baseline: Option<ComparisonBasis>,
    pub current: Option<TrialId>,
    pub detail: Option<DetailKey>,
    pub period: Option<HistoryPeriod>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComparisonBasis {
    pub trial: TrialId,
    pub run: RunId,
    pub cohort: CohortKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailKey {
    pub root: RootRef,
    pub target: TrialTarget,
    pub analysis: Option<RunId>,
    pub advice: Option<RunId>,
    pub reflection: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaselineIssue {
    MissingTrialOrRun,
    UnknownConditions,
    DifferentConditions,
}

#[derive(Clone, Debug)]
pub struct HistoryRow {
    pub target: TrialTarget,
    pub summary: TrialSummary,
    pub analysis_runs: Vec<RunId>,
    pub advice_runs: Vec<RunId>,
    pub cohort: Option<CohortKey>,
    pub reasons: Vec<ExclusionReason>,
    pub duplicates: DuplicateSummary,
    pub original_available: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryCounts {
    pub practice: usize,
    pub reference: usize,
    pub points: usize,
}

#[derive(Debug)]
pub struct HistoryViewModel {
    pub root: Option<RootRef>,
    pub display_generation: u64,
    pub selected: BTreeMap<TrialId, Option<RunId>>,
    pub baseline: Option<ComparisonBasis>,
    pub baseline_issue: Option<BaselineIssue>,
    pub current_unavailable: bool,
    pub detail: Option<DetailKey>,
    pub rows: BTreeMap<TrialId, HistoryRow>,
    pub practice_order: Vec<TrialId>,
    pub reference_order: Vec<TrialId>,
    pub points: Vec<TrialId>,
    pub selection: Selection,
    pub excluded_count: usize,
    pub reason_counts: BTreeMap<ExclusionReason, usize>,
    pub duplicate_scope: DuplicateScope,
    pub unavailable_trial_count: usize,
    pub session_budget_exhausted: bool,
    pub diagnostics: Vec<HistoryDiagnostic>,
    pub visible_practice: Vec<TrialId>,
    pub visible_reference: Vec<TrialId>,
    pub visible_points: Vec<TrialId>,
    pub outside_period: Selection,
    pub totals: HistoryCounts,
}

#[derive(Debug)]
pub struct HistoryDetail {
    pub key: DetailKey,
    pub trial: TrialRevision,
    pub original: Result<(), HistoryError>,
    pub analysis: Option<Result<AnalysisView, HistoryError>>,
    pub advice: Option<Result<AdviceView, HistoryError>>,
    pub reflection: Option<Result<Reflection, HistoryError>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryDateError {
    InvalidDate,
    InvalidTime,
    InvalidOffset,
    ReversedDates,
    OutOfRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryPeriod {
    start_utc_millis: i64,
    end_utc_millis: i64,
}

impl HistoryPeriod {
    pub fn from_dates(
        start: CalendarDate,
        end: CalendarDate,
        offset_minutes: i16,
    ) -> Result<Self, HistoryDateError> {
        let start = checked_date(start)?;
        let end = checked_date(end)?;
        if end < start {
            return Err(HistoryDateError::ReversedDates);
        }
        let offset = checked_offset(offset_minutes)?;
        let next = end.succ_opt().ok_or(HistoryDateError::OutOfRange)?;
        let start_utc_millis = local_timestamp(start, 0, 0, 0, offset)?;
        let end_utc_millis = local_timestamp(next, 0, 0, 0, offset)?;
        recorded_at(start_utc_millis, offset_minutes)?;
        let last_millis = end_utc_millis
            .checked_sub(1)
            .ok_or(HistoryDateError::OutOfRange)?;
        recorded_at(last_millis, offset_minutes)?;
        Ok(Self {
            start_utc_millis,
            end_utc_millis,
        })
    }

    pub fn utc_bounds(&self) -> (i64, i64) {
        (self.start_utc_millis, self.end_utc_millis)
    }

    fn contains(self, at: RecordedAt) -> bool {
        (self.start_utc_millis..self.end_utc_millis).contains(&at.utc_millis)
    }
}

pub fn practice_recorded_at(
    date: CalendarDate,
    hour: u32,
    minute: u32,
    second: u32,
    offset_minutes: i16,
) -> Result<RecordedAt, HistoryDateError> {
    let date = checked_date(date)?;
    let offset = checked_offset(offset_minutes)?;
    recorded_at(
        local_timestamp(date, hour, minute, second, offset)?,
        offset_minutes,
    )
}

fn checked_date(date: CalendarDate) -> Result<NaiveDate, HistoryDateError> {
    if !(1..=9999).contains(&date.year) {
        return Err(HistoryDateError::InvalidDate);
    }
    NaiveDate::from_ymd_opt(date.year, date.month, date.day).ok_or(HistoryDateError::InvalidDate)
}

fn checked_offset(minutes: i16) -> Result<FixedOffset, HistoryDateError> {
    FixedOffset::east_opt(i32::from(minutes) * 60).ok_or(HistoryDateError::InvalidOffset)
}

fn local_timestamp(
    date: NaiveDate,
    hour: u32,
    minute: u32,
    second: u32,
    offset: FixedOffset,
) -> Result<i64, HistoryDateError> {
    let local = date
        .and_hms_opt(hour, minute, second)
        .ok_or(HistoryDateError::InvalidTime)?;
    local
        .and_local_timezone(offset)
        .single()
        .map(|time| time.timestamp_millis())
        .ok_or(HistoryDateError::OutOfRange)
}

fn recorded_at(utc_millis: i64, offset_minutes: i16) -> Result<RecordedAt, HistoryDateError> {
    let at = RecordedAt {
        utc_millis,
        offset_minutes,
    };
    at.validate().map_err(|_| HistoryDateError::OutOfRange)?;
    Ok(at)
}

struct HistoryVersions {
    target: TrialTarget,
    analysis: Vec<RunId>,
    advice: Vec<RunId>,
    reflection_count: usize,
}

#[derive(Default)]
struct Inventory {
    versions: BTreeMap<TrialId, HistoryVersions>,
    selected: BTreeMap<TrialId, Option<RunId>>,
    requested: BTreeMap<TrialId, RunId>,
    diagnostics: Vec<HistoryDiagnostic>,
    budget_exhausted: bool,
}

fn inventory(
    reader: &HistoryReader<'_>,
    root: Option<&RootRef>,
    query: &HistoryQuery,
) -> Result<Inventory, HistoryError> {
    let mut inventory = Inventory::default();
    let Some(root) = root else {
        return Ok(inventory);
    };
    let mut session = ReadSession::new(reader);
    let document: HistoryRoot = session.document(root.as_blob(), ROOT_CAP)?;
    // Retain explicit choices whose trial still exists, even if its head is unreadable.
    inventory.selected.extend(
        query
            .selected
            .iter()
            .filter(|(id, _)| document.trials.contains_key(*id))
            .map(|(id, run)| (id.clone(), run.clone())),
    );
    for (id, head) in document.trials {
        let trial = match session.trial(&head.document, &id) {
            Ok(trial) => trial,
            Err(_) => {
                // I7 reports the original head diagnostic in its bounded traversal.
                if session.session_budget_exhausted() {
                    break;
                }
                continue;
            }
        };
        let choice = match query.selected.get(&id) {
            Some(Some(run)) if !trial.analysis.contains_key(run) => {
                inventory.diagnostics.push(HistoryDiagnostic {
                    trial: Some(id.clone()),
                    error: error(HistoryErrorKind::RelationshipMismatch),
                });
                None
            }
            Some(choice) => choice.clone(),
            None if trial.analysis.len() == 1 => trial.analysis.keys().next().cloned(),
            None => None,
        };
        if let Some(run) = &choice {
            inventory.requested.insert(id.clone(), run.clone());
        }
        inventory.selected.insert(id.clone(), choice);
        inventory.versions.insert(
            id.clone(),
            HistoryVersions {
                target: TrialTarget {
                    id,
                    expected: head.document,
                },
                analysis: trial.analysis.into_keys().collect(),
                advice: trial.advice.into_keys().collect(),
                reflection_count: trial.reflections.len(),
            },
        );
    }
    inventory.budget_exhausted = session.session_budget_exhausted();
    Ok(inventory)
}

fn resolve_basis(
    trials: &[PreparedTrial],
    basis: &ComparisonBasis,
) -> Result<ComparisonBasis, BaselineIssue> {
    let trial = trials
        .iter()
        .find(|trial| trial.summary().id == basis.trial)
        .ok_or(BaselineIssue::MissingTrialOrRun)?;
    let run = trial
        .summary()
        .selected_run
        .as_ref()
        .ok_or(BaselineIssue::MissingTrialOrRun)?;
    let cohort = trial.cohort().ok_or(BaselineIssue::UnknownConditions)?;
    if cohort != &basis.cohort {
        return Err(BaselineIssue::DifferentConditions);
    }
    Ok(ComparisonBasis {
        trial: basis.trial.clone(),
        run: run.clone(),
        cohort: cohort.clone(),
    })
}

pub(super) fn history_view_at(
    reader: &HistoryReader<'_>,
    root: Option<RootRef>,
    query: &HistoryQuery,
) -> Result<HistoryViewModel, HistoryError> {
    let Inventory {
        mut versions,
        selected,
        requested,
        mut diagnostics,
        budget_exhausted,
    } = inventory(reader, root.as_ref(), query)?;
    let (load, comparison_budget_exhausted) =
        load_comparison_observed(reader, root.as_ref(), &requested)?;
    diagnostics.extend(load.diagnostics);
    let (baseline, baseline_issue) = match query
        .baseline
        .as_ref()
        .map(|basis| resolve_basis(&load.trials, basis))
    {
        Some(Ok(basis)) => (Some(basis), None),
        Some(Err(issue)) => (None, Some(issue)),
        None => (None, None),
    };
    let cohort = baseline.as_ref().map(|basis| &basis.cohort);
    let mut comparison = compare(
        &load.trials,
        CompareRequest {
            cohort,
            current: None,
            duplicate_scope: load.duplicate_scope,
        },
    )
    .map_err(contract_error)?;
    let current = query
        .current
        .as_ref()
        .filter(|id| comparison.points.contains(id));
    if current.is_some() {
        comparison = compare(
            &load.trials,
            CompareRequest {
                cohort,
                current,
                duplicate_scope: load.duplicate_scope,
            },
        )
        .map_err(contract_error)?;
    }
    let detail = query
        .detail
        .as_ref()
        .filter(|key| {
            root.as_ref() == Some(&key.root)
                && versions.get(&key.target.id).is_some_and(|available| {
                    available.target == key.target
                        && key
                            .analysis
                            .as_ref()
                            .is_none_or(|run| available.analysis.contains(run))
                        && key
                            .advice
                            .as_ref()
                            .is_none_or(|run| available.advice.contains(run))
                        && key
                            .reflection
                            .is_none_or(|index| index < available.reflection_count)
                })
        })
        .cloned();
    let mut rows = BTreeMap::new();
    for (id, row) in comparison.rows {
        let available = versions
            .remove(&id)
            .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
        let original_available = *load
            .original_available
            .get(&id)
            .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
        rows.insert(
            id,
            HistoryRow {
                target: available.target,
                summary: row.trial.summary().clone(),
                analysis_runs: available.analysis,
                advice_runs: available.advice,
                cohort: row.trial.cohort().cloned(),
                reasons: row.reasons,
                duplicates: row.duplicates,
                original_available,
            },
        );
    }

    let date = |id: &TrialId| {
        let summary = &rows[id].summary;
        summary.performed_at.unwrap_or(summary.created_at)
    };
    let in_period = |id: &TrialId| query.period.is_none_or(|period| period.contains(date(id)));
    let visible = |order: &[TrialId]| {
        order
            .iter()
            .filter(|id| !rows[*id].summary.trashed && in_period(id))
            .cloned()
            .collect()
    };
    let outside = |role: &Option<TrialId>| role.as_ref().filter(|id| !in_period(id)).cloned();
    let totals = HistoryCounts {
        practice: comparison
            .practice_order
            .iter()
            .filter(|id| !rows[*id].summary.trashed)
            .count(),
        reference: comparison
            .reference_order
            .iter()
            .filter(|id| !rows[*id].summary.trashed)
            .count(),
        points: comparison.points.len(),
    };
    let visible_practice = visible(&comparison.practice_order);
    let visible_reference = visible(&comparison.reference_order);
    let visible_points = visible(&comparison.points);
    let outside_period = Selection {
        first: outside(&comparison.selection.first),
        previous: outside(&comparison.selection.previous),
        current: outside(&comparison.selection.current),
    };
    Ok(HistoryViewModel {
        root,
        display_generation: query.display_generation,
        selected,
        baseline,
        baseline_issue,
        current_unavailable: query.current.is_some() && current.is_none(),
        detail,
        rows,
        practice_order: comparison.practice_order,
        reference_order: comparison.reference_order,
        points: comparison.points,
        selection: comparison.selection,
        excluded_count: comparison.excluded_count,
        reason_counts: comparison.reason_counts,
        duplicate_scope: load.duplicate_scope,
        unavailable_trial_count: load.unavailable_trial_count,
        session_budget_exhausted: budget_exhausted || comparison_budget_exhausted,
        diagnostics,
        visible_practice,
        visible_reference,
        visible_points,
        outside_period,
        totals,
    })
}

impl HistoryWorker {
    pub fn history_view(&self, query: &HistoryQuery) -> Result<HistoryViewModel, HistoryError> {
        history_view_at(&HistoryReader::new(&self.storage), self.current()?, query)
    }

    pub fn history_detail(&self, key: &DetailKey) -> Result<HistoryDetail, HistoryError> {
        let reader = HistoryReader::new(&self.storage);
        let mut session = ReadSession::new(&reader);
        let document: HistoryRoot = session.document(key.root.as_blob(), ROOT_CAP)?;
        let head = document
            .trials
            .get(&key.target.id)
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        related(head.document == key.target.expected)?;
        let trial = session.trial(&head.document, &key.target.id)?;
        drop(document);
        let mut previous = session.previous(&trial)?;
        while let Some(revision) = previous {
            previous = session.previous(&revision)?;
        }
        let original = session.original(&trial.input.audio.original);
        let analysis = key
            .analysis
            .as_ref()
            .map(|run| session.analysis(&trial, run));
        let advice = key.advice.as_ref().map(|run| session.advice(&trial, run));
        let reflection = key.reflection.map(|index| {
            let reference = trial
                .reflections
                .get(index)
                .ok_or_else(|| error(HistoryErrorKind::RelationshipMismatch))?;
            session.reflection(&trial, reference)
        });
        Ok(HistoryDetail {
            key: key.clone(),
            trial,
            original,
            analysis,
            advice,
            reflection,
        })
    }
}

/// The playback owner supplies this identity only after validating audible
/// playback and an explicit confirmation for the current display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardOriginalTarget {
    pub root: RootRef,
    pub target: TrialTarget,
    pub original: BlobRef,
    pub reference: Sha256,
}

/// Recover the two adjacent revisions that bound the confirmed mutation.
pub(super) fn confirmation_revisions(
    reader: &HistoryReader<'_>,
    latest: &TrialRevision,
    target: &TrialTarget,
) -> Result<(TrialRevision, TrialRevision), HistoryError> {
    related(latest.id == target.id)?;
    let mut session = ReadSession::new(reader);
    let mut successor = latest.clone();
    loop {
        let previous = session
            .previous(&successor)?
            .ok_or_else(|| error(HistoryErrorKind::RelationshipMismatch))?;
        if successor.previous.as_ref() == Some(&target.expected) {
            return Ok((previous, successor));
        }
        successor = previous;
    }
}

impl HistoryWorker {
    pub fn practice_attempt(
        &self,
        saved: &SavedTrial,
        performed_at: RecordedAt,
        self_confirmed_at: Option<RecordedAt>,
        time_confirmed_at: Option<RecordedAt>,
    ) -> Result<SaveAttempt, HistoryError> {
        let (Some(self_speaker_confirmed_at), Some(time_confirmed_at)) =
            (self_confirmed_at, time_confirmed_at)
        else {
            return Err(error(HistoryErrorKind::InvalidDocument));
        };
        let claim = PracticeClaim::Practice {
            performed_at,
            self_speaker_confirmed_at,
            time_confirmed_at,
            duplicate_confirmed: false,
        };
        claim.validate().map_err(contract_error)?;
        conflict(saved.trial().claim == PracticeClaim::Reference)?;
        self.freeze_confirmation(
            saved,
            HistoryMutation::ConfirmPractice {
                target: saved.target().clone(),
                claim,
                duplicate: None,
            },
        )
    }

    pub fn match_attempt(
        &self,
        saved: &SavedTrial,
        heard: &HeardOriginalTarget,
        confirmed_at: RecordedAt,
    ) -> Result<SaveAttempt, HistoryError> {
        confirmed_at.validate().map_err(contract_error)?;
        conflict(
            &heard.root == saved.root()
                && &heard.target == saved.target()
                && heard.original == saved.trial().input.audio.original
                && &heard.reference == saved.reference_hash(),
        )?;
        self.freeze_confirmation(
            saved,
            HistoryMutation::AddMatchEvidence {
                target: saved.target().clone(),
                evidence: MatchEvidence::HumanConfirmed {
                    at: confirmed_at,
                    audio: heard.original.sha256.clone(),
                    reference: heard.reference.clone(),
                },
            },
        )
    }

    fn freeze_confirmation(
        &self,
        saved: &SavedTrial,
        mutation: HistoryMutation,
    ) -> Result<SaveAttempt, HistoryError> {
        conflict(
            saved.directory == self.storage.dir && self.current()?.as_ref() == Some(saved.root()),
        )?;
        let (latest, _) = self.read_saved(saved.trial_id(), false)?;
        conflict(
            latest.root() == saved.root()
                && latest.target() == saved.target()
                && latest.trial().input == saved.trial().input,
        )?;
        self.check_confirmation_idle(saved.root(), &mutation, None)?;
        let attempt = self.freeze_mutation(mutation, vec![])?;
        conflict(attempt.base() == Some(saved.root()))?;
        Ok(attempt)
    }

    pub(super) fn check_confirmation_idle(
        &self,
        root: &RootRef,
        mutation: &HistoryMutation,
        retry: Option<&SaveAttempt>,
    ) -> Result<(), HistoryError> {
        let confirmation =
            learner_confirmation(mutation).ok_or_else(|| error(HistoryErrorKind::Conflict))?;
        let target = confirmation.target;
        conflict(self.current()?.as_ref() == Some(root))?;
        let reader = HistoryReader::new(&self.storage);
        let mut session = ReadSession::new(&reader);
        let document: HistoryRoot = session.document(root.as_blob(), ROOT_CAP)?;
        conflict(
            document
                .trials
                .get(&target.id)
                .is_some_and(|head| head.document == target.expected),
        )?;
        let trial = session.trial(&target.expected, &target.id)?;
        conflict(trial.trashed_at.is_none())?;
        for run in trial.analysis.keys() {
            if session.analysis(&trial, run)?.run.state == AnalysisRunState::Running {
                return Err(error(HistoryErrorKind::Busy));
            }
        }
        for run in trial.advice.keys() {
            if session.advice(&trial, run)?.run.state == AdviceRunState::Sending {
                return Err(error(HistoryErrorKind::Busy));
            }
        }
        check_confirmation_intents(
            &self.storage,
            &reader,
            Some(root),
            &document,
            confirmation,
            retry.map(SaveAttempt::operation),
        )?;
        conflict(self.current()?.as_ref() == Some(root))
    }
}

pub struct PlaybackInputReport {
    pub audio: Result<Arc<AudioInput>, LocalFailure>,
    pub stopped: bool,
    pub cleanup_warning: bool,
}

impl HistoryWorker {
    pub fn playback_root_matches(&self, key: &DetailKey) -> Result<bool, HistoryError> {
        Ok(self.current()?.as_ref() == Some(&key.root))
    }

    pub fn playback_target(&self, key: &DetailKey) -> Result<HeardOriginalTarget, HistoryError> {
        conflict(self.playback_root_matches(key)?)?;
        let reader = HistoryReader::new(&self.storage);
        let mut session = ReadSession::new(&reader);
        let root: HistoryRoot = session.document(key.root.as_blob(), ROOT_CAP)?;
        let head = root
            .trials
            .get(&key.target.id)
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        conflict(head.document == key.target.expected)?;
        let trial = session.trial(&head.document, &key.target.id)?;
        conflict(trial.trashed_at.is_none())?;
        conflict(self.playback_root_matches(key)?)?;
        Ok(HeardOriginalTarget {
            root: key.root.clone(),
            target: key.target.clone(),
            original: trial.input.audio.original,
            reference: trial.input.reference.sha256,
        })
    }

    pub fn playback_input(&self, key: &DetailKey, control: &JobControl) -> PlaybackInputReport {
        self.playback_input_until(
            key,
            control,
            Instant::now() + acoustic_analysis::AnalysisLimits::v1().wall_time,
        )
    }

    pub fn playback_input_until(
        &self,
        key: &DetailKey,
        control: &JobControl,
        deadline: Instant,
    ) -> PlaybackInputReport {
        let mut stopped = true;
        let mut cleanup_warning = false;
        let audio = (|| {
            control.check(deadline)?;
            let target = self.playback_target(key)?;
            let max_original = usize::try_from(target.original.bytes)
                .map_err(|_| error(HistoryErrorKind::LimitExceeded))?;
            control.available(&[local::HISTORY_IO, max_original])?;
            let (saved, original) = self.read_saved(&key.target.id, false)?;
            conflict(saved.root() == &key.root && saved.target() == &key.target)?;
            related(
                saved.trial.input.audio.original == target.original
                    && saved.reference_hash() == &target.reference,
            )?;
            // `read_saved` is the strict implementation reused by
            // `read_saved_original`: same verified closure + exact bytes +
            // current root; return `original` here to avoid loading it twice.
            let decoded = self
                .decode_saved_audio_bytes(
                    &saved,
                    original,
                    control,
                    deadline,
                    &mut stopped,
                    &mut cleanup_warning,
                )
                .map_err(|cause| match cause {
                    AdviceFailure::History(error) => LocalFailure::History(error),
                    AdviceFailure::Unconfirmed(error) => LocalFailure::Unconfirmed(error),
                    AdviceFailure::Qwen(code) => LocalFailure::Decode(code),
                    AdviceFailure::StopUnknown => LocalFailure::StopUnknown,
                })?;
            let expected = &saved.trial.input.audio;
            let format = match expected.format {
                AudioFormat::Wav => "wav",
                AudioFormat::Mp3 => "mp3",
                AudioFormat::Aac => "aac",
                AudioFormat::Amr => "amr",
                AudioFormat::ThreeGp | AudioFormat::ThreeGpp => "3gp",
            };
            let info = decoded.info();
            related(
                decoded.wire_format() == format
                    && info.sample_rate == expected.rate
                    && info.channels == expected.channels
                    && info.frames == expected.frames,
            )?;
            control.check(deadline)?;
            conflict(self.playback_root_matches(key)?)?;
            let original = decoded.bytes();
            let wav = decoded.playback_wav();
            let separate_wav = if std::ptr::eq(original, wav) {
                0
            } else {
                wav.len()
            };
            // Decoding and temporary Vec/Arc overlaps have ended. Keep original
            // and derived bytes charged and admit both WinRT WAV copies before
            // constructing even the first one.
            control.admit_history_playback(original.len(), separate_wav, wav.len())?;
            Ok(Arc::new(decoded))
        })();
        PlaybackInputReport {
            audio,
            stopped,
            cleanup_warning,
        }
    }
}
