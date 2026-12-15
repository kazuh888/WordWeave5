//! Local analysis has exactly one execution permit: a verified Running write.
//! The terminal write owns no decoder/backend and may be retried independently.

use super::*;
use acoustic_analysis::{
    analyze, praat, AnalysisError, AnalysisErrorKind as Kind, AnalysisLimits, AnalysisProfile,
    AnalysisRequest, AnalysisStatus, EngineIdentity, MissingPitchBackend, MonoPcm, PcmView,
    PitchBackend, PitchProfile, PitchTrack,
};
use qwen_audio::ErrorCode;
use std::{mem::size_of, os::windows::fs::OpenOptionsExt, sync::OnceLock, time::Instant};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
use super::local_tests::{event, LocalEvent};

const SCAN: usize = closure::DOCUMENT_CAP as usize;
// Room for the history reader's current asset, JSON and integrity checks.
// Only the single asset read overlaps the original in the 3GP callback.
pub(super) const HISTORY_IO: usize = 2 * SCAN + recovery::INTENT_CAP;
const PCM_CAP: usize = 11_520_000;
const REPORT: usize = closure::REPORT_CAP as usize;
// C1 streams WAV/hash. Allow both old/new stdout and stderr allocations
// during growth, plus scratch and the parsed pitch track.
const BACKEND_SCRATCH: usize = 3 * 1024 * 1024;

#[derive(Clone)]
pub struct JobControl {
    pub(super) generation: u64,
    retained: usize,
    pub(super) token: CancellationToken,
    cancel_commit: Arc<AtomicBool>,
}

impl JobControl {
    pub fn new(generation: u64, retained_audio_bytes: usize) -> Self {
        Self {
            generation,
            retained: retained_audio_bytes,
            token: CancellationToken::new(),
            cancel_commit: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancel_commit.store(true, Ordering::Release);
        self.token.cancel();
    }

    pub fn save_flag(&self) -> &AtomicBool {
        &self.cancel_commit
    }

    pub(super) fn same_job(&self, other: &Self) -> bool {
        self.generation == other.generation
            && Arc::ptr_eq(&self.cancel_commit, &other.cancel_commit)
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.save_flag().load(Ordering::Acquire) || self.token.is_cancelled()
    }

    pub(super) fn check(&self, deadline: Instant) -> Result<(), Kind> {
        if self.is_cancelled() {
            Err(Kind::Cancelled)
        } else if Instant::now() >= deadline {
            Err(Kind::TimedOut)
        } else {
            Ok(())
        }
    }

    pub(super) fn available(&self, held: &[usize]) -> Result<usize, Kind> {
        std::iter::once(&self.retained)
            .chain(held)
            .try_fold(AnalysisLimits::v1().max_buffer_bytes, |n, &bytes| {
                n.checked_sub(bytes).ok_or(Kind::ResourceLimit)
            })
    }

    pub fn admit_history_playback(
        &self,
        original: usize,
        derived_wav: usize,
        playback_wav: usize,
    ) -> Result<(), Kind> {
        self.available(&[original, derived_wav, playback_wav, playback_wav])
            .map(|_| ())
    }

    #[cfg(test)]
    fn observe(&self, phase: &'static str, held: &[(usize, usize)]) {
        let mut allocations = vec![(0, self.retained)];
        allocations.extend(held.iter().copied().filter(|&(_, n)| n != 0));
        event(LocalEvent::Buffers { phase, allocations });
    }
}

#[derive(Clone, Debug)]
pub enum LocalFailure {
    History(HistoryError),
    Unconfirmed(HistoryError),
    Decode(ErrorCode),
    Analysis(Kind),
    StopUnknown,
}

impl From<Kind> for LocalFailure {
    fn from(value: Kind) -> Self {
        Self::Analysis(value)
    }
}

impl From<HistoryError> for LocalFailure {
    fn from(value: HistoryError) -> Self {
        Self::History(value)
    }
}

#[derive(Clone, Copy)]
struct Evidence {
    stopped: bool,
    warning: bool,
}

pub struct LocalStop {
    pub cause: LocalFailure,
    evidence: Evidence,
    completion: Option<Box<LocalCompletion>>,
    retry: Option<Box<SaveAttempt>>,
}

impl LocalStop {
    pub fn running(&self) -> Option<&AnalysisRun> {
        self.completion.as_ref().map(|c| &c.running)
    }

    /// A cancellation/timeout that raced a confirmed Running commit.
    pub fn into_completion(self) -> Option<LocalCompletion> {
        self.completion.map(|c| *c)
    }

    /// Retry the same write/readback only. Even a successful retry is display-only.
    pub fn into_retry(self) -> Option<SaveAttempt> {
        self.retry.map(|a| *a)
    }

    pub fn stopped(&self) -> bool {
        self.evidence.stopped
    }

    pub fn cleanup_warning(&self) -> bool {
        self.evidence.warning
    }
}

pub struct StartedLocal {
    worker: HistoryWorker,
    saved: SavedTrial,
    running: AnalysisRun,
    control: JobControl,
    deadline: Instant,
    pcm: Vec<i16>,
    evidence: Evidence,
}

impl StartedLocal {
    pub fn saved(&self) -> &SavedTrial {
        &self.saved
    }

    pub fn run(&self) -> &AnalysisRun {
        &self.running
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

struct Encoded {
    run: AnalysisRun,
    payload: Arc<[u8]>,
}

pub struct LocalCompletion {
    saved: SavedTrial,
    running: AnalysisRun,
    control: JobControl,
    matched: bool,
    terminal: AnalysisRun,
    report: Option<AnalysisReport>,
    encoded: OnceLock<Encoded>,
    evidence: Evidence,
    storage_error: Option<HistoryError>,
    pub failure: Option<LocalFailure>,
}

impl LocalCompletion {
    pub fn generation(&self) -> u64 {
        self.control.generation
    }

    pub fn saved(&self) -> &SavedTrial {
        &self.saved
    }

    pub fn run(&self) -> &AnalysisRun {
        self.encoded.get().map_or(&self.terminal, |v| &v.run)
    }

    pub fn report(&self) -> Option<&AnalysisReport> {
        self.report.as_ref()
    }

    /// An observation at completion. A save-only retry rechecks storage.
    pub fn storage_error(&self) -> Option<&HistoryError> {
        self.storage_error.as_ref()
    }

    /// Cancellation can race a computed result still awaiting adoption by H.
    /// Preserve the measured end time. H uses a fresh flag for the terminal write.
    pub fn cancelled(&self, control: &JobControl) -> Result<Self, HistoryError> {
        conflict(
            self.matched
                && self.control.same_job(control)
                && control.token.is_cancelled()
                && self.report.is_some(),
        )?;
        if !self.stopped() {
            return Err(error(HistoryErrorKind::Busy));
        }
        let mut terminal = self.running.clone();
        terminal.ended_at = self.terminal.ended_at;
        terminal.state = AnalysisRunState::Cancelled;
        terminal.failure = Some(FailureCode {
            domain: FailureDomain::Analysis,
            code: "cancelled".into(),
        });
        Ok(Self {
            saved: self.saved.clone(),
            running: self.running.clone(),
            control: self.control.clone(),
            matched: true,
            terminal,
            report: None,
            encoded: OnceLock::new(),
            evidence: self.evidence,
            storage_error: self.storage_error.clone(),
            failure: Some(Kind::Cancelled.into()),
        })
    }

    fn check_adoption(&self) -> Result<(), HistoryError> {
        conflict(self.matched && (self.report.is_none() || !self.control.is_cancelled()))
    }

    pub fn stopped(&self) -> bool {
        self.evidence.stopped
    }

    pub fn cleanup_warning(&self) -> bool {
        self.evidence.warning
    }
}

fn host_digest(control: &JobControl, deadline: Instant) -> Result<Sha256, LocalFailure> {
    let path = std::env::current_exe().map_err(io_error)?;
    metadata(&path, false)?.ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
    // Pin a readable image against changes and replacement throughout the hash.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .map_err(io_error)?;
    let digest = crate::assets::sha256_stream(&mut file, || control.check(deadline).is_ok());
    control.check(deadline)?;
    let hash = digest.map_err(|_| error(HistoryErrorKind::Io))?;
    Ok(Sha256::parse(&hash).map_err(contract_error)?)
}

fn pcm_size(audio: &AudioSnapshot) -> Result<usize, Kind> {
    usize::try_from(audio.frames)
        .ok()
        .and_then(|n| n.checked_mul(usize::from(audio.channels)))
        .and_then(|n| n.checked_mul(size_of::<i16>()))
        .filter(|&n| n > 0 && n <= PCM_CAP)
        .ok_or(Kind::InvalidInput)
}

fn format_matches(format: AudioFormat, wire: &str) -> bool {
    matches!(
        (format, wire),
        (AudioFormat::Wav, "wav")
            | (AudioFormat::Mp3, "mp3")
            | (AudioFormat::Aac, "aac")
            | (AudioFormat::Amr, "amr")
            | (AudioFormat::ThreeGp | AudioFormat::ThreeGpp, "3gp")
    )
}

impl HistoryWorker {
    pub(super) fn work_root(&self, bytes: u64, entries: usize) -> Result<PathBuf, HistoryError> {
        recovery::guard(&self.storage)?;
        let work =
            std::path::absolute(self.storage.dir.join("audio-history/work")).map_err(io_error)?;
        let missing = metadata(&work, true)?.is_none();
        self.check_work_budget(bytes, entries + usize::from(missing))?;
        if missing {
            recovery::guard(&self.storage)?;
            fs::create_dir(&work).map_err(io_error)?;
        }
        recovery::guard(&self.storage)?;
        metadata(&work, true)?.ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        Ok(work)
    }

    fn decode_local(
        &self,
        saved: &SavedTrial,
        control: &JobControl,
        deadline: Instant,
        evidence: &mut Evidence,
    ) -> Result<(AnalysisRun, Vec<i16>), LocalFailure> {
        control.check(deadline)?;
        if praat::reap_unconfirmed() {
            evidence.stopped = false;
            return Err(LocalFailure::StopUnknown);
        }
        let audio = &saved.trial.input.audio;
        let size = pcm_size(audio)?;
        control.available(&[HISTORY_IO, size])?;
        let original = self.read_saved_original(saved)?;
        // read_saved_original has verified the complete closure and the exact
        // active head. Advancing it would invalidate unresolved terminal intents.
        control.available(&[original.capacity(), HISTORY_IO])?;
        let reader = HistoryReader::new(&self.storage);
        for id in saved.trial.analysis.keys() {
            control.check(deadline)?;
            if reader.read_analysis(saved.trial(), id)?.run.state == AnalysisRunState::Running {
                return Err(error(HistoryErrorKind::Busy).into());
            }
        }
        for id in saved.trial.advice.keys() {
            control.check(deadline)?;
            if reader.read_advice(saved.trial(), id)?.run.state == AdviceRunState::Sending {
                return Err(error(HistoryErrorKind::Busy).into());
            }
        }
        let length = original.len() as u64;
        related(length == audio.original.bytes)?;
        #[cfg(test)]
        control.observe("read", &[(original.as_ptr() as usize, original.capacity())]);

        let copy = matches!(audio.format, AudioFormat::ThreeGp | AudioFormat::ThreeGpp);
        let work = if copy {
            self.work_root(length, 2)?
        } else {
            self.check_work_budget(0, 0)?;
            std::path::absolute(self.storage.dir.join("audio-history/work")).map_err(io_error)?
        };
        let mut copy_failure = None;
        let mut copied = false;
        let mut allow_copy = |bytes: u64| {
            #[cfg(test)]
            event(LocalEvent::BeforeCopy { bytes });
            let check = || {
                related(copy && !copied && bytes == length && bytes == audio.original.bytes)?;
                self.check_work_budget(bytes, 0)
            };
            match check() {
                Ok(()) => {
                    copied = true;
                    true
                }
                Err(e) => {
                    copy_failure = Some(e);
                    false
                }
            }
        };
        control.check(deadline)?;
        let budget = control.available(&[])?;
        #[cfg(test)]
        event(LocalEvent::DecodeStart { deadline, budget });
        #[cfg(debug_assertions)]
        debug_worker::event(debug_worker::Event::Decode);
        let (decoded, stopped, warning) = AudioInput::decode_observed(
            original,
            &control.token,
            deadline,
            &work,
            budget,
            &mut allow_copy,
        );
        evidence.stopped &= stopped;
        evidence.warning |= warning;
        // Inventory the surviving files even after partial writes or decode failure.
        let residual = self.check_work_budget(0, 0);
        if !evidence.stopped {
            return Err(LocalFailure::StopUnknown);
        }
        if let Some(e) = copy_failure {
            return Err(e.into());
        }
        residual?;
        control.check(deadline)?;
        let (info, wire, bytes) = decoded.map_err(|e| LocalFailure::Decode(e.code()))?;
        related(
            copy == copied
                && format_matches(audio.format, wire)
                && info.byte_len as u64 == length
                && info.sample_rate == audio.rate
                && info.channels == audio.channels
                && info.frames == audio.frames
                && bytes.len() == size,
        )?;
        control.available(&[bytes.capacity(), size])?;
        #[cfg(test)]
        control.observe("decode", &[(bytes.as_ptr() as usize, bytes.capacity())]);
        let pcm_hash = hash_bytes(&bytes)?;
        let mut pcm = Vec::<i16>::new();
        pcm.try_reserve_exact(size / 2)
            .map_err(|_| Kind::ResourceLimit)?;
        let held = pcm.capacity().checked_mul(2).ok_or(Kind::ResourceLimit)?;
        control.available(&[bytes.capacity(), held])?;
        #[cfg(test)]
        control.observe(
            "convert",
            &[
                (bytes.as_ptr() as usize, bytes.capacity()),
                (pcm.as_ptr() as usize, held),
            ],
        );
        pcm.extend(
            bytes
                .chunks_exact(2)
                .map(|s| i16::from_le_bytes([s[0], s[1]])),
        );
        drop(bytes);
        control.check(deadline)?;
        control.available(&[held, HISTORY_IO])?;
        let (name, binary_sha256) = if wire == "wav" {
            (
                "qwen-audio/riff-pcm16",
                Some(host_digest(control, deadline)?),
            )
        } else {
            ("qwen-audio/ffprobe-ffmpeg", None)
        };
        let run = AnalysisRun {
            schema_version: 1,
            id: RunId::parse(&uuid::Uuid::new_v4().to_string()).map_err(contract_error)?,
            trial: saved.trial_id().clone(),
            audio: saved.audio_hash().clone(),
            pcm: pcm_hash,
            decoder: DecoderIdentity {
                name: name.into(),
                version: AudioInput::DECODER_VERSION.into(),
                binary_sha256,
            },
            profile: AnalysisProfile::v1(),
            state: AnalysisRunState::Running,
            started_at: recorded_now(),
            ended_at: None,
            result: None,
            failure: None,
        };
        Ok((run, pcm))
    }

    pub fn prepare_local(
        &mut self,
        saved: &SavedTrial,
        control: &JobControl,
    ) -> Result<StartedLocal, LocalStop> {
        let mut evidence = Evidence {
            stopped: true,
            warning: false,
        };
        let mut retry = None;
        let mut start = || -> Result<StartedLocal, LocalFailure> {
            let deadline = Instant::now()
                .checked_add(AnalysisLimits::v1().wall_time)
                .ok_or(Kind::ResourceLimit)?;
            #[cfg(test)]
            let deadline = local_tests::test_deadline().map_or(deadline, |d| d.min(deadline));
            let worker = HistoryWorker::for_store(&self.storage)?;
            let (running, pcm) = self.decode_local(saved, control, deadline, &mut evidence)?;
            control.check(deadline)?;
            let attempt = self.freeze_mutation(
                HistoryMutation::AddAnalysisRun {
                    target: saved.target.clone(),
                    run: running.clone(),
                },
                vec![],
            )?;
            control.check(deadline)?;
            let persisted = self.persist(&attempt, control.save_flag());
            evidence.warning |= persisted.cleanup_warning;
            let verified = match persisted.outcome {
                PersistOutcome::Committed(s) => s,
                PersistOutcome::CancelledBeforeCommit => return Err(Kind::Cancelled.into()),
                PersistOutcome::Failed(e) => {
                    retry = Some(Box::new(attempt));
                    return Err(e.into());
                }
                PersistOutcome::Unconfirmed(e) => {
                    retry = Some(Box::new(attempt));
                    return Err(LocalFailure::Unconfirmed(e));
                }
                PersistOutcome::AlreadyTerminal(_)
                | PersistOutcome::NeedsDuplicateConfirmation(_) => {
                    return Err(error(HistoryErrorKind::Conflict).into())
                }
            };
            related(verified.trial.input == saved.trial.input)?;
            #[cfg(test)]
            event(LocalEvent::RunningVerified);
            Ok(StartedLocal {
                worker,
                saved: verified,
                running,
                control: control.clone(),
                deadline,
                pcm,
                evidence,
            })
        };
        match start() {
            Ok(started) => match control.check(started.deadline) {
                Ok(()) => Ok(started),
                Err(kind) => Err(LocalStop {
                    cause: kind.into(),
                    evidence,
                    completion: Some(Box::new(started.finish(Err(kind.into()), true))),
                    retry: None,
                }),
            },
            Err(cause) => Err(LocalStop {
                cause,
                evidence,
                completion: None,
                retry,
            }),
        }
    }

    fn verify_running(
        &self,
        saved: &SavedTrial,
        run: &AnalysisRun,
    ) -> Result<SavedTrial, HistoryError> {
        conflict(saved.directory == self.storage.dir)?;
        let latest = self.load_saved(saved.trial_id())?;
        conflict(latest.target == saved.target && latest.trial.input == saved.trial.input)?;
        let view = HistoryReader::new(&self.storage).read_analysis(latest.trial(), &run.id)?;
        conflict(run.state == AnalysisRunState::Running && view.run == *run)?;
        Ok(latest)
    }

    pub fn terminal_attempt(
        &self,
        completion: &LocalCompletion,
    ) -> Result<SaveAttempt, HistoryError> {
        completion.check_adoption()?;
        if !completion.stopped() {
            return Err(error(HistoryErrorKind::Busy));
        }
        let latest = self.verify_running(&completion.saved, &completion.running)?;
        if completion.storage_error().is_some() {
            self.check_work_budget(0, 0)?;
        }
        completion.encode()?;
        let run = completion.run();
        related(
            run.ended_at
                .is_some_and(|end| end.utc_millis >= run.started_at.utc_millis),
        )?;
        let payloads = completion
            .encoded
            .get()
            .map(|e| e.payload.clone())
            .into_iter()
            .collect();
        let attempt = self.freeze_mutation(
            HistoryMutation::AddAnalysisRun {
                target: latest.target,
                run: run.clone(),
            },
            payloads,
        )?;
        conflict(attempt.base() == Some(&latest.root))?;
        completion.check_adoption()?;
        Ok(attempt)
    }
}

/// Recoverable initialization errors go through the existing pitch classifier.
/// The outer deadline remains authoritative even if analyze starts slightly later.
struct BoundedPitch<'a> {
    backend: Result<Box<dyn PitchBackend>, AnalysisError>,
    deadline: Instant,
    control: &'a JobControl,
    #[cfg(test)]
    pcm: &'a Vec<i16>,
}

impl PitchBackend for BoundedPitch<'_> {
    fn identity(&self) -> Option<EngineIdentity> {
        self.backend.as_ref().ok()?.identity()
    }

    fn extract(
        &self,
        mono: MonoPcm<'_>,
        profile: &PitchProfile,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<PitchTrack, AnalysisError> {
        #[cfg(test)]
        self.control.observe(
            "analyze",
            &[
                (
                    self.pcm.as_ptr() as usize,
                    self.pcm.capacity() * size_of::<i16>(),
                ),
                (
                    mono.samples.as_ptr() as usize,
                    std::mem::size_of_val(mono.samples),
                ),
            ],
        );
        self.control
            .check(self.deadline)
            .map_err(|kind| AnalysisError { kind })?;
        self.backend.as_ref().map_err(Clone::clone)?.extract(
            mono,
            profile,
            deadline.min(self.deadline),
            cancel,
        )
    }
}

impl StartedLocal {
    fn backend(
        &self,
        praat_path: Option<PathBuf>,
    ) -> Result<Result<Box<dyn PitchBackend>, AnalysisError>, LocalFailure> {
        let control = &self.control;
        let deadline = self.deadline;
        control.check(deadline)?;
        #[cfg(test)]
        event(LocalEvent::BackendInit { deadline });
        control.check(deadline)?;
        #[cfg(test)]
        if let Some(backend) = local_tests::test_backend() {
            return Ok(Ok(backend));
        }
        let Some(executable) = praat_path else {
            return Ok(Ok(Box::new(MissingPitchBackend)));
        };
        // C1 writes one 64-bit-float WAV and the embedded script. Account for
        // its version-probe directory separately from the extraction directory.
        let frames = self.saved.trial.input.audio.frames;
        let script = include_bytes!("../../../tools/acoustic-analysis/scripts/pitch.praat");
        let added = frames
            .checked_mul(8)
            .and_then(|n| n.checked_add(58 + script.len() as u64))
            .ok_or(Kind::ResourceLimit)?;
        let work_root = self.worker.work_root(added, 3)?;
        control.check(deadline)?;
        let config = praat::PraatConfig {
            executable,
            work_root,
        };
        let backend = praat::PraatBackend::new(config, deadline, &control.token);
        if praat::reap_unconfirmed() {
            return Err(LocalFailure::StopUnknown);
        }
        control.check(deadline)?;
        match backend {
            Ok(backend) => {
                // Account for any residue from --version before allowing extract.
                self.worker.check_work_budget(added, 3)?;
                Ok(Ok(Box::new(backend)))
            }
            Err(e)
                if matches!(
                    e.kind,
                    Kind::BackendUnavailable | Kind::BackendFailed | Kind::InvalidOutput
                ) =>
            {
                Ok(Err(e))
            }
            Err(e) => Err(e.kind.into()),
        }
    }

    fn analyze_once(&self, praat_path: Option<PathBuf>) -> Result<AnalysisReport, LocalFailure> {
        let control = &self.control;
        let deadline = self.deadline;
        control.check(deadline)?;
        if praat::reap_unconfirmed() {
            return Err(LocalFailure::StopUnknown);
        }
        self.worker.verify_running(&self.saved, &self.running)?;
        let audio = &self.saved.trial.input.audio;
        let pcm = PcmView::new(&self.pcm, audio.rate, audio.channels).map_err(|e| e.kind)?;
        let held = self
            .pcm
            .capacity()
            .checked_mul(size_of::<i16>())
            .ok_or(Kind::ResourceLimit)?;
        let mut limits = AnalysisLimits::v1();
        limits.max_buffer_bytes = control.available(&[held, BACKEND_SCRATCH])?;
        let mono = pcm
            .frames()
            .checked_mul(size_of::<f64>())
            .ok_or(Kind::ResourceLimit)?;
        if mono > limits.max_buffer_bytes {
            return Err(Kind::ResourceLimit.into());
        }
        let pitch = BoundedPitch {
            backend: self.backend(praat_path)?,
            deadline,
            control,
            #[cfg(test)]
            pcm: &self.pcm,
        };
        control.check(deadline)?;
        #[cfg(test)]
        event(LocalEvent::Analyze { deadline });
        control.check(deadline)?;
        limits.wall_time = deadline.saturating_duration_since(Instant::now());
        let request = AnalysisRequest {
            pcm,
            profile: &self.running.profile,
            limits: &limits,
        };
        #[cfg(debug_assertions)]
        debug_worker::event(debug_worker::Event::Analyze);
        let report = analyze(request, &pitch, &control.token).map_err(|e| e.kind)?;
        report.validate().map_err(|e| e.kind)?;
        Ok(report)
    }

    fn finish(
        self,
        result: Result<AnalysisReport, LocalFailure>,
        matched: bool,
    ) -> LocalCompletion {
        let mut terminal = self.running.clone();
        terminal.ended_at = Some(recorded_now());
        let (report, failure) = match result {
            Ok(report) => {
                terminal.state = match report.status {
                    AnalysisStatus::Complete => AnalysisRunState::Complete,
                    AnalysisStatus::Partial => AnalysisRunState::Partial,
                };
                (Some(report), None)
            }
            Err(cause) => {
                let (state, code) = match &cause {
                    LocalFailure::Analysis(Kind::Cancelled) => {
                        (AnalysisRunState::Cancelled, "cancelled")
                    }
                    LocalFailure::Analysis(Kind::TimedOut) => {
                        (AnalysisRunState::TimedOut, "timed_out")
                    }
                    LocalFailure::Analysis(Kind::ResourceLimit) => {
                        (AnalysisRunState::Failed, "resource_limit")
                    }
                    LocalFailure::Analysis(Kind::InvalidInput) => {
                        (AnalysisRunState::Failed, "invalid_input")
                    }
                    LocalFailure::Analysis(Kind::UnsupportedProfile) => {
                        (AnalysisRunState::Failed, "unsupported_profile")
                    }
                    LocalFailure::StopUnknown => (AnalysisRunState::Failed, "stop_unknown"),
                    _ => (AnalysisRunState::Failed, "analysis_failed"),
                };
                terminal.state = state;
                terminal.failure = Some(FailureCode {
                    domain: FailureDomain::Analysis,
                    code: code.into(),
                });
                (None, Some(cause))
            }
        };
        let mut completion = LocalCompletion {
            saved: self.saved,
            running: self.running,
            control: self.control,
            matched,
            terminal,
            report,
            encoded: OnceLock::new(),
            evidence: self.evidence,
            storage_error: None,
            failure,
        };
        // Keep the computed report on encoding/hash failure. terminal_attempt
        // retries only this step if no immutable payload was produced.
        completion.storage_error = completion.encode().err();
        completion
    }
}

pub fn measure_local(
    mut started: StartedLocal,
    praat_path: Option<PathBuf>,
    control: &JobControl,
) -> LocalCompletion {
    let matched = started.control.same_job(control);
    let used_praat = praat_path.is_some();
    let result = if matched {
        started.analyze_once(praat_path)
    } else {
        Err(error(HistoryErrorKind::Conflict).into())
    };
    // Mono and backend buffers have been dropped by analyze_once. Release the
    // interleaved PCM before the final inventory or serializing any report.
    drop(std::mem::take(&mut started.pcm));
    started.evidence.stopped &= !praat::reap_unconfirmed();
    if used_praat {
        started.evidence.warning |= praat::take_praat_cleanup_warning();
    }
    #[cfg(test)]
    if let Some((stopped, warning)) = local_tests::test_stop_evidence() {
        started.evidence.stopped &= stopped;
        started.evidence.warning |= warning;
    }
    let residual = started.worker.check_work_budget(0, 0);
    #[cfg(test)]
    event(LocalEvent::Finish);
    let result = if !started.evidence.stopped {
        Err(LocalFailure::StopUnknown)
    } else if let Err(kind) = started.control.check(started.deadline) {
        Err(kind.into())
    } else {
        result
    };
    let mut completion = started.finish(result, matched);
    // A failed inventory blocks persistence, not the completed calculation.
    // Keep the exact payload and retry storage verification without reanalysis.
    if let Err(e) = residual {
        completion.storage_error = Some(e);
    }
    completion
}

impl LocalCompletion {
    fn encode(&self) -> Result<(), HistoryError> {
        let Some(report) = &self.report else {
            return Ok(());
        };
        if self.encoded.get().is_some() {
            return Ok(());
        }
        results::check_analysis_result(self.saved.trial(), &self.terminal, report)?;
        let limit = || error(HistoryErrorKind::LimitExceeded);
        // No geometric JSON growth. The report and bounded writer coexist
        // with the immutable save payload only during this conversion.
        let measures = &report.measures;
        let held = [
            vector_allocation(&measures.rms_frames)?,
            vector_allocation(&measures.low_intervals)?,
            vector_allocation(&measures.pitch.frames)?,
            vector_allocation(&report.quality)?,
        ];
        let vectors = held
            .iter()
            .try_fold(0_usize, |sum, &(_, n)| sum.checked_add(n))
            .ok_or_else(limit)?;
        self.control
            .available(&[vectors, REPORT, REPORT, HISTORY_IO])
            .map_err(|_| limit())?;
        let mut json = Vec::<u8>::new();
        json.try_reserve_exact(REPORT).map_err(|_| limit())?;
        self.control
            .available(&[vectors, json.capacity(), REPORT, HISTORY_IO])
            .map_err(|_| limit())?;
        json.resize(REPORT, 0);
        let mut writer = &mut json[..];
        serde_json::to_writer(&mut writer, report).map_err(|_| limit())?;
        let len = REPORT - writer.len();
        let payload: Arc<[u8]> = Arc::from(&json[..len]);
        #[cfg(test)]
        {
            let mut actual = held.to_vec();
            actual.push((json.as_ptr() as usize, json.capacity()));
            actual.push((payload.as_ptr() as usize, payload.len()));
            self.control.observe("json", &actual);
        }
        drop(json);
        let mut run = self.terminal.clone();
        run.result = Some(BlobRef {
            sha256: hash_bytes(&payload)?,
            bytes: len as u64,
        });
        run.validate().map_err(contract_error)?;
        self.encoded
            .set(Encoded { run, payload })
            .map_err(|_| error(HistoryErrorKind::Conflict))
    }
}

fn vector_allocation<T>(v: &Vec<T>) -> Result<(usize, usize), HistoryError> {
    let bytes = v
        .capacity()
        .checked_mul(size_of::<T>())
        .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
    Ok((v.as_ptr() as usize, bytes))
}
