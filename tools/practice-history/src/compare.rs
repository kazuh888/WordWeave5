//! Runtime-only comparison contracts for explicitly selected history runs.
//!
//! Hosts establish saved state and verify referenced bytes before calling this module.

use std::collections::{BTreeMap, BTreeSet};

use acoustic_analysis::{AnalysisProfile, AnalysisReport, AnalysisStatus, Quality, SampleValue};

use crate::{
    AdviceAssessment, AdviceResult, AdviceRun, AdviceRunState, AnalysisRun, AnalysisRunState,
    AudioFormat, BlobRef, CaptureWarning, ContractError, ContractErrorCode, DecoderIdentity,
    MatchEvidence, PracticeClaim, RecordedAt, RunId, Sha256, SourceTag, TrialId, TrialRevision,
};

pub enum AnalysisRead<'a> {
    Available {
        run: &'a AnalysisRun,
        report: Option<&'a AnalysisReport>,
    },
    Unavailable,
}

pub struct SelectedAnalysis<'a> {
    pub id: &'a RunId,
    pub read: AnalysisRead<'a>,
}

pub enum AdviceRead {
    Available {
        run: AdviceRun,
        result: Option<AdviceResult>,
    },
    Unavailable,
}

pub struct EvidenceInput {
    pub id: RunId,
    pub read: AdviceRead,
}

pub struct TrialInput<'a> {
    pub trial: &'a TrialRevision,
    pub admitted_sequence: u64,
    pub analysis: Option<SelectedAnalysis<'a>>,
}

pub fn prepare_trial<I>(input: TrialInput<'_>, evidence: I) -> Result<PreparedTrial, ContractError>
where
    I: IntoIterator<Item = EvidenceInput>,
{
    let trial = input.trial;
    trial.validate()?;
    if input.admitted_sequence == 0 {
        return Err(error(
            ContractErrorCode::InvalidValue,
            "compare.admitted_sequence",
        ));
    }
    let mut reasons = Vec::new();
    let mut key = CohortKey::from_trial(trial);
    let mut selected_run = None;
    let mut run_state = None;
    let mut values = None;
    let mut quality = Vec::new();
    match input.analysis {
        None => reasons.push(ExclusionReason::RunNotSelected),
        Some(selected) => {
            selected.id.validate()?;
            related(trial.analysis.contains_key(selected.id), "compare.analysis")?;
            selected_run = Some(selected.id.clone());
            match selected.read {
                AnalysisRead::Unavailable => reasons.push(ExclusionReason::AnalysisUnavailable),
                AnalysisRead::Available { run, report } => {
                    run.validate()?;
                    related(
                        selected.id == &run.id
                            && run.trial == trial.id
                            && run.audio == trial.input.audio.original.sha256,
                        "compare.analysis",
                    )?;
                    run_state = Some(run.state);
                    key.profile = Some(run.profile.clone());
                    key.decoder = Some(run.decoder.clone());
                    let failure = match run.state {
                        AnalysisRunState::Complete | AnalysisRunState::Partial => None,
                        AnalysisRunState::Running => Some(ExclusionReason::AnalysisRunning),
                        AnalysisRunState::Failed => Some(ExclusionReason::AnalysisFailed),
                        AnalysisRunState::Cancelled => Some(ExclusionReason::AnalysisCancelled),
                        AnalysisRunState::TimedOut => Some(ExclusionReason::AnalysisTimedOut),
                        AnalysisRunState::Interrupted => Some(ExclusionReason::AnalysisInterrupted),
                    };
                    if let Some(reason) = failure {
                        related(report.is_none(), "compare.analysis")?;
                        reasons.push(reason);
                    } else {
                        let report = report.ok_or_else(|| {
                            error(ContractErrorCode::ReferenceMismatch, "compare.analysis")
                        })?;
                        report.validate().map_err(|_| {
                            error(ContractErrorCode::InvalidValue, "compare.report")
                        })?;
                        related(
                            report.profile == run.profile
                                && report.sample_rate == trial.input.audio.rate
                                && report.channels == trial.input.audio.channels
                                && report.input_frames == trial.input.audio.frames
                                && matches!(
                                    (run.state, report.status),
                                    (AnalysisRunState::Complete, AnalysisStatus::Complete)
                                        | (AnalysisRunState::Partial, AnalysisStatus::Partial)
                                ),
                            "compare.analysis",
                        )?;
                        key.library = Some(report.library_version.clone());
                        key.metrics = Some(report.metrics_version.clone());
                        key.engine = report
                            .pitch_engine
                            .as_ref()
                            .map(|engine| {
                                Ok::<_, ContractError>(EngineConditions {
                                    identity: (!engine.name.trim().is_empty()
                                        && !engine.version.trim().is_empty())
                                    .then(|| (engine.name.clone(), engine.version.clone())),
                                    binary: engine
                                        .binary_sha256
                                        .as_deref()
                                        .map(Sha256::parse)
                                        .transpose()?,
                                    script: engine
                                        .script_sha256
                                        .as_deref()
                                        .map(Sha256::parse)
                                        .transpose()?,
                                })
                            })
                            .transpose()?;
                        let measures = &report.measures;
                        values = Some(ComparisonValues {
                            f0_median_hz: measures.pitch.median_hz.clone(),
                            f0_p10_hz: measures.pitch.p10_hz.clone(),
                            f0_p90_hz: measures.pitch.p90_hz.clone(),
                            f0_valid_fraction: measures.pitch.valid_frame_fraction.clone(),
                            rms_dbfs: measures.rms_dbfs.clone(),
                            duration_seconds: measures.duration_seconds,
                            low_seconds: measures.low_total_seconds,
                            low_fraction: measures.low_fraction,
                        });
                        quality = report.quality.clone();
                    }
                }
            }
        }
    }
    let (match_state, unavailable_evidence) = prepare_evidence(trial, evidence)?;
    if !unavailable_evidence.is_empty() {
        reasons.push(ExclusionReason::EvidenceUnavailable);
    }
    match match_state {
        MatchState::Unconfirmed => reasons.push(ExclusionReason::MatchUnconfirmed),
        MatchState::Mismatch => reasons.push(ExclusionReason::MatchMismatch),
        MatchState::Conflict => reasons.push(ExclusionReason::MatchConflict),
        _ => (),
    }
    let (performed_at, duplicate_confirmed) = match trial.claim {
        PracticeClaim::Reference => {
            reasons.push(ExclusionReason::ReferenceAudio);
            (None, None)
        }
        PracticeClaim::Practice {
            performed_at,
            duplicate_confirmed,
            ..
        } => (Some(performed_at), Some(duplicate_confirmed)),
    };
    if trial.trashed_at.is_some() {
        reasons.push(ExclusionReason::Trashed);
    }
    key.unknown_reasons(&mut reasons);
    reasons.sort_unstable();
    reasons.dedup();
    Ok(PreparedTrial {
        summary: TrialSummary {
            id: trial.id.clone(),
            admitted_sequence: input.admitted_sequence,
            created_at: trial.created_at,
            performed_at,
            original: trial.input.audio.original.clone(),
            selected_run,
            run_state,
            match_state,
            evidence: trial.match_evidence.clone(),
            unavailable_evidence,
            values,
            quality,
            capture_warnings: trial.input.audio.warnings.clone(),
            duplicate_confirmed,
            trashed: trial.trashed_at.is_some(),
        },
        key,
        reasons,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedTrial {
    summary: TrialSummary,
    key: CohortKey,
    reasons: Vec<ExclusionReason>,
}

impl PreparedTrial {
    pub fn summary(&self) -> &TrialSummary {
        &self.summary
    }

    pub fn cohort(&self) -> Option<&CohortKey> {
        self.key.complete().then_some(&self.key)
    }

    pub fn reasons(&self) -> &[ExclusionReason] {
        &self.reasons
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CohortKey {
    reference: Sha256,
    source: Option<SourceTag>,
    goal: Option<Sha256>,
    format: AudioFormat,
    rate: u32,
    channels: u16,
    capture: CaptureConditions,
    profile: Option<AnalysisProfile>,
    decoder: Option<DecoderIdentity>,
    library: Option<String>,
    metrics: Option<String>,
    engine: Option<EngineConditions>,
}

#[derive(Clone, Debug, PartialEq)]
struct CaptureConditions {
    device: Option<String>,
    distance: Option<String>,
    gain: Option<String>,
    environment: Option<String>,
    confirmed: bool,
    version: Sha256,
}

#[derive(Clone, Debug, PartialEq)]
struct EngineConditions {
    identity: Option<(String, String)>,
    binary: Option<Sha256>,
    script: Option<Sha256>,
}

fn error(code: ContractErrorCode, field: &'static str) -> ContractError {
    ContractError { code, field }
}

fn related(valid: bool, field: &'static str) -> Result<(), ContractError> {
    if valid {
        Ok(())
    } else {
        Err(error(ContractErrorCode::ReferenceMismatch, field))
    }
}

/// Reduces owned advice one item at a time; the index contains only IDs and masks.
fn prepare_evidence<I>(
    trial: &TrialRevision,
    evidence: I,
) -> Result<(MatchState, Vec<RunId>), ContractError>
where
    I: IntoIterator<Item = EvidenceInput>,
{
    let mut required: BTreeMap<&RunId, u8> = BTreeMap::new();
    let mut human = false;
    for source in &trial.match_evidence {
        let (id, variant) = match source {
            MatchEvidence::HumanConfirmed { .. } => {
                human = true;
                continue;
            }
            MatchEvidence::AiAssessed { run } => (run, 1),
            MatchEvidence::AiMismatch { run } => (run, 2),
            MatchEvidence::AiUnassessable { run } => (run, 4),
        };
        *required.entry(id).or_default() |= variant;
    }
    let mut seen = BTreeSet::new();
    let mut unavailable = Vec::new();
    let mut ai = false;
    let mut denial = false;
    for item in evidence {
        item.id.validate()?;
        if !seen.insert(item.id.clone()) {
            return Err(error(ContractErrorCode::Conflict, "compare.evidence"));
        }
        let variants = required
            .get(&item.id)
            .ok_or_else(|| error(ContractErrorCode::ReferenceMismatch, "compare.evidence"))?;
        match item.read {
            AdviceRead::Unavailable => unavailable.push(item.id),
            AdviceRead::Available { run, result } => {
                run.validate()?;
                related(
                    run.id == item.id
                        && run.trial == trial.id
                        && run.audio == trial.input.audio.original.sha256
                        && run.reference == trial.input.reference.sha256
                        && trial.advice.contains_key(&item.id),
                    "compare.evidence",
                )?;
                let result = result.ok_or_else(|| {
                    error(ContractErrorCode::ReferenceMismatch, "compare.evidence")
                })?;
                result.validate()?;
                let variant = match (run.state, result.assessment) {
                    (AdviceRunState::Assessed, AdviceAssessment::Assessed) => 1,
                    (AdviceRunState::ReferenceMismatch, AdviceAssessment::ReferenceMismatch) => 2,
                    (AdviceRunState::Unassessable, AdviceAssessment::Unassessable) => 4,
                    _ => 0,
                };
                related(variant != 0 && variant == *variants, "compare.evidence")?;
                related(
                    result.improvements.iter().all(|improvement| {
                        trial
                            .input
                            .reference
                            .text
                            .contains(&improvement.reference_excerpt)
                    }),
                    "compare.evidence",
                )?;
                ai |= variant == 1;
                denial |= variant == 2;
            }
        }
    }
    related(seen.len() == required.len(), "compare.evidence")?;
    unavailable.sort_unstable();
    let state = match (human, ai, denial) {
        (true, _, true) | (_, true, true) => MatchState::Conflict,
        (false, false, true) => MatchState::Mismatch,
        (true, true, false) => MatchState::HumanAndAi,
        (true, false, false) => MatchState::Human,
        (false, true, false) => MatchState::Ai,
        (false, false, false) => MatchState::Unconfirmed,
    };
    Ok((state, unavailable))
}

impl CohortKey {
    fn from_trial(trial: &TrialRevision) -> Self {
        let input = &trial.input;
        let capture = &input.capture;
        Self {
            reference: input.reference.sha256.clone(),
            source: input.reference.source.clone(),
            goal: input.goal.as_ref().map(|goal| goal.version.clone()),
            format: input.audio.format,
            rate: input.audio.rate,
            channels: input.audio.channels,
            capture: CaptureConditions {
                device: capture.device.clone(),
                distance: capture.distance.clone(),
                gain: capture.gain.clone(),
                environment: capture.environment.clone(),
                confirmed: capture.confirmed_at.is_some(),
                version: capture.version.clone(),
            },
            profile: None,
            decoder: None,
            library: None,
            metrics: None,
            engine: None,
        }
    }

    fn completeness(&self) -> [(Condition, bool); 14] {
        [
            (Condition::ReferenceSource, self.source.is_some()),
            (Condition::Library, self.library.is_some()),
            (Condition::Metrics, self.metrics.is_some()),
            (Condition::Profile, self.profile.is_some()),
            (
                Condition::Engine,
                self.engine
                    .as_ref()
                    .and_then(|e| e.identity.as_ref())
                    .is_some(),
            ),
            (
                Condition::EngineBinary,
                self.engine
                    .as_ref()
                    .and_then(|e| e.binary.as_ref())
                    .is_some(),
            ),
            (
                Condition::EngineScript,
                self.engine
                    .as_ref()
                    .and_then(|e| e.script.as_ref())
                    .is_some(),
            ),
            (Condition::Decoder, self.decoder.is_some()),
            (
                Condition::DecoderBinary,
                self.decoder
                    .as_ref()
                    .and_then(|d| d.binary_sha256.as_ref())
                    .is_some(),
            ),
            (Condition::CaptureConfirmation, self.capture.confirmed),
            (Condition::Device, self.capture.device.is_some()),
            (Condition::Distance, self.capture.distance.is_some()),
            (Condition::Gain, self.capture.gain.is_some()),
            (Condition::Environment, self.capture.environment.is_some()),
        ]
    }

    fn complete(&self) -> bool {
        self.completeness().into_iter().all(|(_, known)| known)
    }

    fn unknown_reasons(&self, reasons: &mut Vec<ExclusionReason>) {
        reasons.extend(
            self.completeness()
                .into_iter()
                .filter_map(|(condition, known)| {
                    // An absent engine has one diagnostic. Its optional hashes
                    // become separate conditions only when an engine is present.
                    let absent_engine_hash = self.engine.is_none()
                        && matches!(condition, Condition::EngineBinary | Condition::EngineScript);
                    (!known && !absent_engine_hash).then_some(ExclusionReason::Unknown(condition))
                }),
        );
    }

    fn differences(&self, target: &Self, reasons: &mut Vec<ExclusionReason>) {
        different(
            &self.reference,
            &target.reference,
            Condition::ReferenceText,
            reasons,
        );
        if let (Some(source), Some(other)) = (&self.source, &target.source) {
            if source.host != other.host || source.id != other.id {
                reasons.push(ExclusionReason::ReferenceSourceUnresolved);
            }
            different(
                &source.version,
                &other.version,
                Condition::ReferenceVersion,
                reasons,
            );
        }
        different(&self.goal, &target.goal, Condition::Goal, reasons);
        different(&self.format, &target.format, Condition::Format, reasons);
        different(&self.rate, &target.rate, Condition::Rate, reasons);
        different(
            &self.channels,
            &target.channels,
            Condition::Channels,
            reasons,
        );
        known_difference(&self.library, &target.library, Condition::Library, reasons);
        known_difference(&self.metrics, &target.metrics, Condition::Metrics, reasons);
        if let (Some(profile), Some(other)) = (&self.profile, &target.profile) {
            different(
                &profile.preprocessing,
                &other.preprocessing,
                Condition::Preprocessing,
                reasons,
            );
            if profile.schema_version != other.schema_version
                || profile.profile_id != other.profile_id
                || profile.energy != other.energy
                || profile.pitch != other.pitch
            {
                reasons.push(ExclusionReason::Different(Condition::Profile));
            }
        }
        if let (Some(engine), Some(other)) = (&self.engine, &target.engine) {
            known_difference(
                &engine.identity,
                &other.identity,
                Condition::Engine,
                reasons,
            );
            known_difference(
                &engine.binary,
                &other.binary,
                Condition::EngineBinary,
                reasons,
            );
            known_difference(
                &engine.script,
                &other.script,
                Condition::EngineScript,
                reasons,
            );
        }
        if let (Some(decoder), Some(other)) = (&self.decoder, &target.decoder) {
            if decoder.name != other.name || decoder.version != other.version {
                reasons.push(ExclusionReason::Different(Condition::Decoder));
            }
            known_difference(
                &decoder.binary_sha256,
                &other.binary_sha256,
                Condition::DecoderBinary,
                reasons,
            );
        }
        known_difference(
            &self.capture.device,
            &target.capture.device,
            Condition::Device,
            reasons,
        );
        known_difference(
            &self.capture.distance,
            &target.capture.distance,
            Condition::Distance,
            reasons,
        );
        known_difference(
            &self.capture.gain,
            &target.capture.gain,
            Condition::Gain,
            reasons,
        );
        known_difference(
            &self.capture.environment,
            &target.capture.environment,
            Condition::Environment,
            reasons,
        );
    }
}

fn different<T: PartialEq>(
    left: &T,
    right: &T,
    condition: Condition,
    reasons: &mut Vec<ExclusionReason>,
) {
    if left != right {
        reasons.push(ExclusionReason::Different(condition));
    }
}

fn known_difference<T: PartialEq>(
    left: &Option<T>,
    right: &Option<T>,
    condition: Condition,
    reasons: &mut Vec<ExclusionReason>,
) {
    if let (Some(left), Some(right)) = (left, right) {
        different(left, right, condition, reasons);
    }
}

type CaptureText<'a> = (&'a str, &'a str, &'a str, &'a str);

#[derive(Default)]
struct CaptureInventory<'a> {
    versions: BTreeMap<&'a Sha256, CaptureText<'a>>,
    contents: BTreeMap<CaptureText<'a>, &'a Sha256>,
}

impl<'a> CaptureInventory<'a> {
    fn add(&mut self, capture: &'a CaptureConditions) -> Result<(), ContractError> {
        if let (Some(device), Some(distance), Some(gain), Some(environment)) = (
            capture.device.as_deref(),
            capture.distance.as_deref(),
            capture.gain.as_deref(),
            capture.environment.as_deref(),
        ) {
            let text = (device, distance, gain, environment);
            if let Some(previous) = self.versions.insert(&capture.version, text) {
                related(previous == text, "compare.capture")?;
            }
            if let Some(previous) = self.contents.insert(text, &capture.version) {
                related(previous == &capture.version, "compare.capture")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchState {
    Unconfirmed,
    Human,
    Ai,
    HumanAndAi,
    Mismatch,
    Conflict,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComparisonValues {
    pub f0_median_hz: SampleValue,
    pub f0_p10_hz: SampleValue,
    pub f0_p90_hz: SampleValue,
    pub f0_valid_fraction: SampleValue,
    pub rms_dbfs: SampleValue,
    pub duration_seconds: f64,
    pub low_seconds: f64,
    pub low_fraction: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrialSummary {
    pub id: TrialId,
    pub admitted_sequence: u64,
    pub created_at: RecordedAt,
    pub performed_at: Option<RecordedAt>,
    pub original: BlobRef,
    pub selected_run: Option<RunId>,
    pub run_state: Option<AnalysisRunState>,
    pub match_state: MatchState,
    pub evidence: Vec<MatchEvidence>,
    pub unavailable_evidence: Vec<RunId>,
    pub values: Option<ComparisonValues>,
    pub quality: Vec<Quality>,
    pub capture_warnings: Vec<CaptureWarning>,
    pub duplicate_confirmed: Option<bool>,
    pub trashed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicateScope {
    Complete,
    Incomplete,
}

pub struct CompareRequest<'a> {
    pub cohort: Option<&'a CohortKey>,
    pub current: Option<&'a TrialId>,
    pub duplicate_scope: DuplicateScope,
}

pub fn compare<'a>(
    trials: &'a [PreparedTrial],
    request: CompareRequest<'_>,
) -> Result<Comparison<'a>, ContractError> {
    let mut ids = BTreeSet::new();
    let mut originals: BTreeMap<&Sha256, (u64, DuplicateSummary)> = BTreeMap::new();
    let mut captures = CaptureInventory::default();
    for trial in trials {
        let summary = trial.summary();
        if !ids.insert(&summary.id) {
            return Err(error(ContractErrorCode::Conflict, "compare.trial_id"));
        }
        let (bytes, duplicates) = originals.entry(&summary.original.sha256).or_insert((
            summary.original.bytes,
            DuplicateSummary {
                records_with_same_bytes: 0,
                unconfirmed_practice_records: 0,
            },
        ));
        related(*bytes == summary.original.bytes, "compare.original")?;
        duplicates.records_with_same_bytes += 1;
        if summary.duplicate_confirmed == Some(false) {
            duplicates.unconfirmed_practice_records += 1;
        }
        captures.add(&trial.key.capture)?;
    }
    if let Some(key) = request.cohort {
        captures.add(&key.capture)?;
    }

    let mut rows = BTreeMap::new();
    let mut practice = Vec::new();
    let mut reference = Vec::new();
    let mut excluded_count = 0;
    let mut reason_counts = BTreeMap::new();
    for trial in trials {
        let summary = trial.summary();
        let duplicates = originals[&summary.original.sha256].1;
        let mut reasons = trial.reasons.clone();
        if request.duplicate_scope == DuplicateScope::Incomplete {
            reasons.push(ExclusionReason::DuplicateScopeIncomplete);
        }
        if summary.duplicate_confirmed == Some(false)
            && duplicates.unconfirmed_practice_records >= 2
        {
            reasons.push(ExclusionReason::AmbiguousDuplicate);
        }
        match request.cohort {
            Some(key) => trial.key.differences(key, &mut reasons),
            None => reasons.push(ExclusionReason::NoCohortSelected),
        }
        reasons.sort_unstable();
        reasons.dedup();
        if !reasons.is_empty() {
            excluded_count += 1;
            for reason in &reasons {
                *reason_counts.entry(*reason).or_insert(0) += 1;
            }
        }
        match summary.performed_at {
            Some(at) => practice.push((at.utc_millis, summary.admitted_sequence, &summary.id)),
            None => reference.push((
                summary.created_at.utc_millis,
                summary.admitted_sequence,
                &summary.id,
            )),
        }
        rows.insert(
            summary.id.clone(),
            ComparedTrial {
                trial,
                reasons,
                duplicates,
            },
        );
    }
    practice.sort_unstable();
    reference.sort_unstable();
    let practice_order: Vec<_> = practice.into_iter().map(|(_, _, id)| id.clone()).collect();
    let reference_order = reference.into_iter().map(|(_, _, id)| id.clone()).collect();
    let points: Vec<_> = practice_order
        .iter()
        .filter(|id| rows[*id].reasons.is_empty())
        .cloned()
        .collect();
    let selection = match request.current {
        None => Selection::default(),
        Some(current) => {
            current.validate()?;
            let index = points
                .iter()
                .position(|id| id == current)
                .ok_or_else(|| error(ContractErrorCode::ReferenceMismatch, "compare.current"))?;
            Selection {
                first: points.first().cloned(),
                previous: index.checked_sub(1).map(|index| points[index].clone()),
                current: Some(current.clone()),
            }
        }
    };
    Ok(Comparison {
        rows,
        practice_order,
        reference_order,
        points,
        selection,
        excluded_count,
        reason_counts,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    ReferenceText,
    ReferenceVersion,
    ReferenceSource,
    Goal,
    Library,
    Metrics,
    Profile,
    Preprocessing,
    Engine,
    EngineBinary,
    EngineScript,
    Decoder,
    DecoderBinary,
    Format,
    Rate,
    Channels,
    CaptureConfirmation,
    Device,
    Distance,
    Gain,
    Environment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExclusionReason {
    ReferenceAudio,
    Trashed,
    RunNotSelected,
    AnalysisUnavailable,
    AnalysisRunning,
    AnalysisFailed,
    AnalysisCancelled,
    AnalysisTimedOut,
    AnalysisInterrupted,
    MatchUnconfirmed,
    MatchMismatch,
    MatchConflict,
    EvidenceUnavailable,
    Unknown(Condition),
    Different(Condition),
    ReferenceSourceUnresolved,
    AmbiguousDuplicate,
    DuplicateScopeIncomplete,
    NoCohortSelected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuplicateSummary {
    pub records_with_same_bytes: usize,
    pub unconfirmed_practice_records: usize,
}

#[derive(Debug, PartialEq)]
pub struct ComparedTrial<'a> {
    pub trial: &'a PreparedTrial,
    pub reasons: Vec<ExclusionReason>,
    pub duplicates: DuplicateSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Selection {
    pub first: Option<TrialId>,
    pub previous: Option<TrialId>,
    pub current: Option<TrialId>,
}

#[derive(Debug, PartialEq)]
pub struct Comparison<'a> {
    pub rows: BTreeMap<TrialId, ComparedTrial<'a>>,
    pub practice_order: Vec<TrialId>,
    pub reference_order: Vec<TrialId>,
    pub points: Vec<TrialId>,
    pub selection: Selection,
    pub excluded_count: usize,
    pub reason_counts: BTreeMap<ExclusionReason, usize>,
}
