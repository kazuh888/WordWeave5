//! Read-only backup history snapshots and pure union planning.
//! Neither a verified snapshot nor a union plan authorizes history publication.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use crate::store::{ProgressGateError, ProgressHistoryHead, ProgressWriteGuard, Storage};

use super::{
    closure::{contract_error, error, related, verify_snapshot_roles, ReadSession, ROOT_CAP},
    hash_bytes, recovery, BlobRef, CommittedHistoryHead, HistoryError, HistoryErrorKind,
    HistoryLimits, HistoryQuota, HistoryReader, HistoryRoot, QuotaPlan, RootRef, Sha256, TrialId,
    VerifiedClosure,
};

pub(crate) struct VerifiedHistorySnapshot {
    reference: Option<RootRef>,
    document: Option<HistoryRoot>,
    closure: VerifiedClosure,
    root_referenced_as_payload: bool,
}

impl VerifiedHistorySnapshot {
    pub(crate) fn reference(&self) -> Option<&RootRef> {
        self.reference.as_ref()
    }

    pub(crate) fn document(&self) -> Option<&HistoryRoot> {
        self.document.as_ref()
    }

    pub(crate) fn closure(&self) -> &VerifiedClosure {
        &self.closure
    }
}

pub(crate) fn verify_backup_history(
    source: &Path,
    root: Option<&RootRef>,
    limits: HistoryLimits,
) -> Result<VerifiedHistorySnapshot, HistoryError> {
    let reader = HistoryReader::for_root(source, limits)?;
    let Some(reference) = root else {
        return Ok(VerifiedHistorySnapshot {
            reference: None,
            document: None,
            closure: VerifiedClosure {
                objects: Vec::new(),
                total_bytes: 0,
            },
            root_referenced_as_payload: false,
        });
    };
    let (document, closure, root_referenced_as_payload) =
        verify_snapshot_roles(&reader, reference)?;
    Ok(VerifiedHistorySnapshot {
        reference: Some(reference.clone()),
        document: Some(document),
        closure,
        root_referenced_as_payload,
    })
}

pub(crate) struct RestoreHistoryPlan {
    base: Option<RootRef>,
    incoming: Option<RootRef>,
    next: Option<RootRef>,
    incoming_objects: Vec<BlobRef>,
    missing_objects: Vec<BlobRef>,
    merged_bytes: Option<Vec<u8>>,
    quota: QuotaPlan,
    projected_warning: bool,
    diff: RestoreHistoryDiff,
}

pub(crate) struct RestoreHistoryDiff {
    added: Vec<TrialId>,
    duplicates: Vec<TrialId>,
    current_trials: u64,
    incoming_trials: u64,
    next_trials: u64,
    current_trash: u64,
    incoming_trash: u64,
    next_trash: u64,
}

impl RestoreHistoryPlan {
    pub(crate) fn base(&self) -> Option<&RootRef> {
        self.base.as_ref()
    }

    pub(crate) fn incoming(&self) -> Option<&RootRef> {
        self.incoming.as_ref()
    }

    pub(crate) fn next(&self) -> Option<&RootRef> {
        self.next.as_ref()
    }

    pub(crate) fn incoming_objects(&self) -> &[BlobRef] {
        &self.incoming_objects
    }

    pub(crate) fn missing_objects(&self) -> &[BlobRef] {
        &self.missing_objects
    }

    pub(crate) fn merged_bytes(&self) -> Option<&[u8]> {
        self.merged_bytes.as_deref()
    }

    pub(crate) fn quota(&self) -> &QuotaPlan {
        &self.quota
    }

    pub(crate) fn projected_warning(&self) -> bool {
        self.projected_warning
    }

    pub(crate) fn diff(&self) -> &RestoreHistoryDiff {
        &self.diff
    }
}

impl RestoreHistoryDiff {
    pub(crate) fn added(&self) -> &[TrialId] {
        &self.added
    }

    pub(crate) fn duplicates(&self) -> &[TrialId] {
        &self.duplicates
    }

    pub(crate) fn current_trials(&self) -> u64 {
        self.current_trials
    }

    pub(crate) fn incoming_trials(&self) -> u64 {
        self.incoming_trials
    }

    pub(crate) fn next_trials(&self) -> u64 {
        self.next_trials
    }

    pub(crate) fn current_trash(&self) -> u64 {
        self.current_trash
    }

    pub(crate) fn incoming_trash(&self) -> u64 {
        self.incoming_trash
    }

    pub(crate) fn next_trash(&self) -> u64 {
        self.next_trash
    }
}

pub(crate) fn plan_restore_history_under_guard(
    storage: &Storage,
    guard: &ProgressWriteGuard,
    source: &Path,
    incoming: Option<&RootRef>,
    quota: HistoryQuota,
) -> Result<RestoreHistoryPlan, HistoryError> {
    restore_planning_guard(storage, guard)?;
    if quota.limit_bytes == 0 {
        return Err(error(HistoryErrorKind::InvalidDocument));
    }
    let base = ProgressHistoryHead.read_current(storage)?;
    let result = (|| {
        // Product quota is a retained-byte limit, not a closure read budget.
        let limits = HistoryLimits {
            max_nodes: HistoryLimits::v1().max_nodes,
            max_total_bytes: u64::MAX,
        };
        let current = verify_backup_history(&storage.dir, base.as_ref(), limits)?;
        let incoming_snapshot = verify_backup_history(source, incoming, limits)?;
        let inventory = recovery::inventory(storage, quota)?;
        let union = plan_history_union(current.document(), incoming_snapshot.document())?;
        let (next, merged_bytes) = match &union.root {
            UnionRoot::KeepCurrent => (base.clone(), None),
            UnionRoot::UseIncoming => (incoming.cloned(), None),
            UnionRoot::Merged(document) => {
                document.validate().map_err(contract_error)?;
                let bytes = serde_json::to_vec(document)
                    .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
                let length = u64::try_from(bytes.len())
                    .map_err(|_| error(HistoryErrorKind::LimitExceeded))?;
                if length > ROOT_CAP {
                    return Err(error(HistoryErrorKind::LimitExceeded));
                }
                let next = RootRef::new(BlobRef {
                    sha256: hash_bytes(&bytes)?,
                    bytes: length,
                });
                next.validate().map_err(contract_error)?;
                merged_closure_count(&current, &incoming_snapshot, &next)?;
                (Some(next), Some(bytes))
            }
        };
        let (current_trials, current_trash, _) =
            count_snapshot_heads(&storage.dir, &current, &[], limits)?;
        let (incoming_trials, incoming_trash, added_trash) =
            count_snapshot_heads(source, &incoming_snapshot, &union.added, limits)?;
        let (next_trials, next_trash) = match union.root {
            UnionRoot::KeepCurrent => (current_trials, current_trash),
            UnionRoot::UseIncoming => (incoming_trials, incoming_trash),
            UnionRoot::Merged(_) => (
                recovery::add(
                    current_trials,
                    u64::try_from(union.added.len())
                        .map_err(|_| error(HistoryErrorKind::LimitExceeded))?,
                )?,
                recovery::add(current_trash, added_trash)?,
            ),
        };
        let incoming_objects = incoming_snapshot.closure.objects;
        let merged = if merged_bytes.is_some() {
            next.as_ref().map(RootRef::as_blob)
        } else {
            None
        };
        let (missing_objects, quota, _) =
            plan_restore_objects(&inventory, &incoming_objects, merged)?;
        let projected_warning =
            u128::from(quota.projected_bytes) * 5 >= u128::from(quota.before.limit_bytes) * 4;
        Ok(RestoreHistoryPlan {
            base: base.clone(),
            incoming: incoming.cloned(),
            next,
            incoming_objects,
            missing_objects,
            merged_bytes,
            quota,
            projected_warning,
            diff: RestoreHistoryDiff {
                added: union.added,
                duplicates: union.duplicates,
                current_trials,
                incoming_trials,
                next_trials,
                current_trash,
                incoming_trash,
                next_trash,
            },
        })
    })();
    // Recheck the same guard and strict head even when planning was rejected.
    restore_planning_guard(storage, guard)?;
    if ProgressHistoryHead.read_current(storage)? != base {
        return Err(error(HistoryErrorKind::Conflict));
    }
    result
}

fn restore_planning_guard(
    storage: &Storage,
    guard: &ProgressWriteGuard,
) -> Result<(), HistoryError> {
    guard.ensure_writable().map_err(|err| {
        error(match err {
            ProgressGateError::Reentrant => HistoryErrorKind::Busy,
            ProgressGateError::Poisoned | ProgressGateError::WriteBlocked => HistoryErrorKind::Io,
        })
    })?;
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

fn count_snapshot_heads(
    source: &Path,
    snapshot: &VerifiedHistorySnapshot,
    added: &[TrialId],
    limits: HistoryLimits,
) -> Result<(u64, u64, u64), HistoryError> {
    let Some(document) = snapshot.document() else {
        return Ok((0, 0, 0));
    };
    let reader = HistoryReader::for_root(source, limits)?;
    let mut session = ReadSession::new(&reader);
    let added: BTreeSet<_> = added.iter().collect();
    let mut trials = 0;
    let mut trash = 0;
    let mut added_trash = 0;
    for (id, head) in &document.trials {
        let trial = session.trial(&head.document, id)?;
        trials = recovery::add(trials, 1)?;
        if trial.trashed_at.is_some() {
            trash = recovery::add(trash, 1)?;
            if added.contains(id) {
                added_trash = recovery::add(added_trash, 1)?;
            }
        }
    }
    Ok((trials, trash, added_trash))
}

fn plan_restore_objects(
    inventory: &recovery::Inventory,
    incoming: &[BlobRef],
    merged: Option<&BlobRef>,
) -> Result<(Vec<BlobRef>, QuotaPlan, usize), HistoryError> {
    let mut required: BTreeMap<&Sha256, &BlobRef> = BTreeMap::new();
    for reference in incoming.iter().chain(merged) {
        reference.validate().map_err(contract_error)?;
        if let Some(existing) = required.insert(&reference.sha256, reference) {
            related(existing.bytes == reference.bytes)?;
        }
        if let Some(existing) = inventory.objects.get(&reference.sha256) {
            related(existing.bytes == reference.bytes)?;
        }
    }
    let mut missing = Vec::new();
    let mut added_object_bytes = 0;
    for reference in required.into_values() {
        if !inventory.objects.contains_key(&reference.sha256) {
            added_object_bytes = recovery::add(added_object_bytes, reference.bytes)?;
            missing.push(reference.clone());
        }
    }
    let projected_bytes = recovery::add(inventory.ledger.retained_bytes, added_object_bytes)?;
    let directory = usize::from(!missing.is_empty() && !inventory.assets_present);
    let projected_entries = inventory
        .entries
        .checked_add(missing.len())
        .and_then(|entries| entries.checked_add(directory))
        .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
    if projected_entries > recovery::ENTRY_CAP {
        return Err(error(HistoryErrorKind::LimitExceeded));
    }
    if projected_bytes > inventory.ledger.limit_bytes {
        return Err(error(HistoryErrorKind::QuotaExceeded));
    }
    Ok((
        missing,
        QuotaPlan {
            before: inventory.ledger.clone(),
            added_object_bytes,
            intent_delta_bytes: 0,
            projected_bytes,
        },
        projected_entries,
    ))
}

fn merged_closure_count(
    current: &VerifiedHistorySnapshot,
    incoming: &VerifiedHistorySnapshot,
    merged: &RootRef,
) -> Result<usize, HistoryError> {
    // Retain lengths even for excluded document roles so a peer's different
    // length for the same hash cannot be hidden by that exclusion.
    let mut objects: BTreeMap<&Sha256, (u64, bool)> = BTreeMap::new();
    let mut count = 0_usize;
    for snapshot in [current, incoming] {
        for reference in &snapshot.closure.objects {
            // Remove this snapshot's document-only root before union: a peer's
            // payload reference to the same bytes must remain in the set.
            let included = snapshot.root_referenced_as_payload
                || snapshot.reference().map(RootRef::as_blob) != Some(reference);
            insert_closure_reference(&mut objects, &mut count, reference, included)?;
        }
    }
    insert_closure_reference(&mut objects, &mut count, merged.as_blob(), true)?;
    Ok(count)
}

fn insert_closure_reference<'a>(
    objects: &mut BTreeMap<&'a Sha256, (u64, bool)>,
    count: &mut usize,
    reference: &'a BlobRef,
    included: bool,
) -> Result<(), HistoryError> {
    reference.validate().map_err(contract_error)?;
    let (bytes, counted) = objects
        .entry(&reference.sha256)
        .or_insert((reference.bytes, false));
    related(*bytes == reference.bytes)?;
    if included && !*counted {
        *count = count
            .checked_add(1)
            .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
        if *count > HistoryLimits::v1().max_nodes {
            return Err(error(HistoryErrorKind::LimitExceeded));
        }
        *counted = true;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnionRoot {
    KeepCurrent,
    UseIncoming,
    Merged(HistoryRoot),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryUnionPlan {
    pub root: UnionRoot,
    pub added: Vec<TrialId>,
    pub duplicates: Vec<TrialId>,
}

/// Plans a structurally validated union without reading objects or changing inputs.
/// Object bytes and their reference closure must be verified by the caller.
pub fn plan_history_union(
    current: Option<&HistoryRoot>,
    incoming: Option<&HistoryRoot>,
) -> Result<HistoryUnionPlan, HistoryError> {
    // Validate each root independently before even an adoption or no-op. A valid
    // peer must not repair an invalid receipt relationship or sequence.
    if let Some(current) = current {
        current.validate().map_err(contract_error)?;
    }
    if let Some(incoming) = incoming {
        incoming.validate().map_err(contract_error)?;
    }

    let Some(incoming) = incoming else {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::KeepCurrent,
            added: Vec::new(),
            duplicates: Vec::new(),
        });
    };
    let mut ordered_incoming: Vec<_> = incoming.trials.iter().collect();
    ordered_incoming.sort_by_key(|(id, head)| (head.admitted_sequence, *id));
    let Some(current) = current else {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::UseIncoming,
            added: ordered_incoming
                .into_iter()
                .map(|(id, _)| id.clone())
                .collect(),
            duplicates: Vec::new(),
        });
    };

    let mut additions = Vec::new();
    let mut duplicates = Vec::new();
    for (id, head) in ordered_incoming {
        match current.trials.get(id) {
            Some(existing) if existing.document != head.document => {
                return Err(error(HistoryErrorKind::Conflict));
            }
            Some(_) => duplicates.push(id.clone()),
            None => additions.push((id, head)),
        }
    }
    duplicates.sort();

    let mut new_receipts = Vec::new();
    for (id, receipt) in &incoming.receipts {
        match current.receipts.get(id) {
            Some(existing) if existing != receipt => {
                return Err(error(HistoryErrorKind::Conflict));
            }
            Some(_) => {}
            None => new_receipts.push((id, receipt)),
        }
    }

    // A no-op preserves the current reference, even at the counter limits.
    if additions.is_empty() && new_receipts.is_empty() {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::KeepCurrent,
            added: Vec::new(),
            duplicates,
        });
    }

    let revision = current
        .revision
        .max(incoming.revision)
        .checked_add(1)
        .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
    let mut merged = current.clone();
    merged.schema_version = 1;
    merged.revision = revision;
    let mut added = Vec::with_capacity(additions.len());
    for (id, head) in additions {
        let sequence = merged.next_save_sequence;
        merged.next_save_sequence = sequence
            .checked_add(1)
            .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
        let mut head = head.clone();
        head.admitted_sequence = sequence;
        merged.trials.insert(id.clone(), head);
        added.push(id.clone());
    }
    for (id, receipt) in new_receipts {
        merged.receipts.insert(id.clone(), receipt.clone());
    }
    merged.validate().map_err(contract_error)?;

    Ok(HistoryUnionPlan {
        root: UnionRoot::Merged(merged),
        added,
        duplicates,
    })
}

// ACOUSTIC-HISTORY-001 I3-V2; design-i3-verify §4/6 and verify-notes §1.
// Independent fixtures, expected closure inventory, and file/directory ledger.
#[cfg(all(test, windows))]
mod i3_v2_snapshot_tests {
    use super::verify_backup_history;
    use crate::assets;
    use crate::audio_history::{closure, *};
    use acoustic_analysis::{
        AnalysisProfile, AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure,
        SampleValue, TimedValue,
    };
    use serde::Serialize;
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    const MIB: usize = 1024 * 1024;
    const RAW: &[u8] = b"V2 synthetic original; never decoded or sent";
    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[derive(Debug, PartialEq, Eq)]
    enum Entry {
        Directory,
        File(Vec<u8>),
    }

    fn ledger(base: &Path) -> BTreeMap<PathBuf, Entry> {
        fn visit(base: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
            for child in fs::read_dir(path).unwrap() {
                let path = child.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                assert!(!metadata.file_type().is_symlink(), "fixture has no links");
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if metadata.is_dir() {
                    entries.insert(relative, Entry::Directory);
                    visit(base, &path, entries);
                } else {
                    assert!(metadata.is_file());
                    entries.insert(relative, Entry::File(fs::read(&path).unwrap()));
                }
            }
        }
        let mut entries = BTreeMap::new();
        visit(base, base, &mut entries);
        entries
    }

    struct Fixture {
        temp: PathBuf,
        source: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let temp = std::env::temp_dir().join(format!(
                "ww5-i3-v2-author-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&temp).expect("unique isolated fixture");
            let source = temp.join("source");
            fs::create_dir_all(source.join("audio-history/assets")).unwrap();
            fs::create_dir_all(source.join("audio-history/work/empty")).unwrap();
            fs::create_dir_all(source.join("audio-history/recovery")).unwrap();
            fs::write(
                source.join("audio-history/work/retained.tmp"),
                b"retain work",
            )
            .unwrap();
            fs::write(
                source.join("audio-history/recovery/pending.json"),
                b"not a recovery command",
            )
            .unwrap();
            fs::write(
                source.join("progress.json"),
                b"opaque source progress sentinel",
            )
            .unwrap();
            fs::write(
                source.join("custom.tsv"),
                b"opaque source teaching sentinel",
            )
            .unwrap();
            fs::create_dir_all(temp.join("existing-host/empty")).unwrap();
            fs::write(
                temp.join("existing-host/progress.json"),
                b"existing host progress",
            )
            .unwrap();
            fs::write(
                temp.join("existing-host/recording.bin"),
                b"preserve existing synthetic audio",
            )
            .unwrap();
            // No Storage::at/open and no held app.lock: the complete ledger can
            // read every fixture file on Windows without sharing violations.
            Self { temp, source }
        }

        fn path(&self, reference: &BlobRef) -> PathBuf {
            self.source
                .join("audio-history/assets")
                .join(format!("{}.bin", reference.sha256.as_str()))
        }

        fn put_bytes(&self, bytes: &[u8]) -> BlobRef {
            let reference = BlobRef {
                sha256: digest(bytes),
                bytes: bytes.len() as u64,
            };
            let path = self.path(&reference);
            if path.exists() {
                assert_eq!(fs::read(&path).unwrap(), bytes, "fixture collision");
            } else {
                fs::write(path, bytes).unwrap();
            }
            reference
        }

        fn put(&self, value: &impl Serialize) -> BlobRef {
            self.put_bytes(&serde_json::to_vec(value).unwrap())
        }

        fn padded(&self, value: &impl Serialize, size: usize) -> BlobRef {
            let mut bytes = serde_json::to_vec(value).unwrap();
            assert!(bytes.len() <= size);
            bytes.resize(size, b' ');
            self.put_bytes(&bytes)
        }

        fn root(&self, heads: &[(TrialId, BlobRef)]) -> (HistoryRoot, RootRef) {
            let document = HistoryRoot {
                schema_version: 1,
                revision: if heads.is_empty() { 0 } else { 7 },
                next_save_sequence: heads.len() as u64 + 1,
                trials: heads
                    .iter()
                    .enumerate()
                    .map(|(index, (id, document))| {
                        (
                            id.clone(),
                            TrialHead {
                                document: document.clone(),
                                admitted_sequence: index as u64 + 1,
                            },
                        )
                    })
                    .collect(),
                receipts: BTreeMap::new(),
            };
            document.validate().expect("handwritten root fixture");
            let reference = RootRef::new(self.put(&document));
            (document, reference)
        }

        fn one(&self, trial: &TrialRevision) -> (HistoryRoot, RootRef, BlobRef) {
            trial.validate().expect("handwritten trial fixture");
            let head = self.put(trial);
            let (document, reference) = self.root(&[(trial.id.clone(), head.clone())]);
            (document, reference, head)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Only this fixture's uniquely created directory is removed.
            let _ = fs::remove_dir_all(&self.temp);
        }
    }

    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
    }

    fn trial_id(n: u64) -> TrialId {
        TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
    }

    fn run_id(n: u64) -> RunId {
        RunId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
    }

    fn at() -> RecordedAt {
        RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        }
    }

    fn trial(n: u64, original: BlobRef) -> TrialRevision {
        TrialRevision {
            schema_version: 1,
            id: trial_id(n),
            revision: 1,
            previous: None,
            created_at: at(),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original,
                    format: AudioFormat::Wav,
                    rate: 8_000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![CaptureWarning::PartialRecording],
                },
                reference: ReferenceSnapshot {
                    text: "Read this sentence.".into(),
                    sha256: digest(b"Read this sentence."),
                    source: None,
                },
                goal: Some(GoalSnapshot {
                    text: "Keep this goal".into(),
                    version: digest(b"Keep this goal"),
                }),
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

    fn report(rate: u32, dbfs: f64) -> AnalysisReport {
        // A handwritten one-frame report. No analyzer or audio decoder runs.
        let report = AnalysisReport {
            schema_version: 1,
            metrics_version: "acoustic-metrics-v1".into(),
            library_version: "0.1.0".into(),
            profile: AnalysisProfile::v1(),
            sample_rate: rate,
            channels: 1,
            input_frames: 1,
            pitch_engine: None,
            status: AnalysisStatus::Partial,
            measures: Measures {
                duration_seconds: 1.0 / f64::from(rate),
                rms_dbfs: SampleValue::Finite(dbfs),
                rms_frames: vec![TimedValue {
                    time_seconds: 0.5 / f64::from(rate),
                    value: SampleValue::Finite(dbfs),
                }],
                low_intervals: vec![],
                low_total_seconds: 0.0,
                low_fraction: 0.0,
                pitch: PitchMeasure {
                    frames: vec![],
                    median_hz: SampleValue::Missing(MissingReason::TooShort),
                    p10_hz: SampleValue::Missing(MissingReason::TooShort),
                    p90_hz: SampleValue::Missing(MissingReason::TooShort),
                    valid_frame_fraction: SampleValue::Missing(MissingReason::TooShort),
                },
            },
            quality: vec![],
        };
        report.validate().expect("handwritten report fixture");
        report
    }

    fn analysis(
        trial: &TrialRevision,
        n: u64,
        state: AnalysisRunState,
        result: Option<BlobRef>,
    ) -> AnalysisRun {
        let failed = matches!(
            state,
            AnalysisRunState::Failed
                | AnalysisRunState::Cancelled
                | AnalysisRunState::TimedOut
                | AnalysisRunState::Interrupted
        );
        let run = AnalysisRun {
            schema_version: 1,
            id: run_id(n),
            trial: trial.id.clone(),
            audio: trial.input.audio.original.sha256.clone(),
            pcm: digest(b"synthetic PCM identity"),
            decoder: DecoderIdentity {
                name: "fixture".into(),
                version: "1".into(),
                binary_sha256: None,
            },
            profile: AnalysisProfile::v1(),
            state,
            started_at: at(),
            ended_at: (state != AnalysisRunState::Running).then(at),
            result,
            failure: failed.then(|| FailureCode {
                domain: FailureDomain::Analysis,
                code: "fixture_failure".into(),
            }),
        };
        run.validate().expect("handwritten analysis run fixture");
        run
    }

    fn feedback(summary: &str) -> AdviceResult {
        let result = AdviceResult {
            schema_version: 1,
            assessment: AdviceAssessment::Assessed,
            heard_text: Some("Read this sentence.".into()),
            summary: summary.into(),
            strengths: vec![],
            improvements: vec![AdviceImprovement {
                reference_excerpt: "this sentence".into(),
                observation: "fixture observation".into(),
                practice: "Repeat once".into(),
            }],
            unassessable_reason: None,
            requested_model: "fixture".into(),
            requested_effort: "fixture".into(),
            actual_model: None,
            actual_effort: None,
            usage: None,
        };
        result
            .validate()
            .expect("handwritten advice result fixture");
        result
    }

    fn advice(
        trial: &TrialRevision,
        n: u64,
        state: AdviceRunState,
        send: SendCertainty,
        result: Option<BlobRef>,
    ) -> AdviceRun {
        let run = AdviceRun {
            schema_version: 1,
            id: run_id(n),
            trial: trial.id.clone(),
            audio: trial.input.audio.original.sha256.clone(),
            reference: trial.input.reference.sha256.clone(),
            confirmed_at: at(),
            confirmation: digest(b"synthetic confirmation"),
            destination: "https://fixture.invalid".into(),
            versions: AdviceVersions {
                provider: "fixture".into(),
                prompt: "1".into(),
                parser: "1".into(),
            },
            state,
            send,
            started_at: at(),
            ended_at: (state != AdviceRunState::Sending).then(at),
            result,
            failure: matches!(state, AdviceRunState::Failed | AdviceRunState::Interrupted).then(
                || FailureCode {
                    domain: FailureDomain::Advice,
                    code: "fixture_failure".into(),
                },
            ),
        };
        run.validate().expect("handwritten advice run fixture");
        run
    }

    fn expected_closure(references: &[BlobRef]) -> VerifiedClosure {
        let mut unique = BTreeMap::new();
        for reference in references {
            if let Some(old) = unique.insert(reference.sha256.clone(), reference.clone()) {
                assert_eq!(old, *reference, "oracle has no inconsistent length");
            }
        }
        let objects: Vec<BlobRef> = unique.into_values().collect();
        let total_bytes = objects.iter().map(|object| object.bytes).sum();
        VerifiedClosure {
            objects,
            total_bytes,
        }
    }

    struct Bundle {
        document: HistoryRoot,
        reference: RootRef,
        expected: VerifiedClosure,
        old_trial: BlobRef,
        old_analysis_result: BlobRef,
        old_advice_result: BlobRef,
        latest: TrialRevision,
    }

    fn rich_bundle(f: &Fixture) -> Bundle {
        let original = f.put_bytes(RAW);
        let mut old = trial(1, original.clone());
        let old_report = f.put(&report(8_000, -6.0));
        let old_analysis = f.put(&analysis(
            &old,
            1,
            AnalysisRunState::Partial,
            Some(old_report.clone()),
        ));
        old.analysis.insert(run_id(1), old_analysis.clone());
        let old_feedback = f.put(&feedback("old saved feedback"));
        let old_advice = f.put(&advice(
            &old,
            2,
            AdviceRunState::Assessed,
            SendCertainty::ResponseReceived,
            Some(old_feedback.clone()),
        ));
        old.advice.insert(run_id(2), old_advice.clone());
        let sending = f.put(&advice(
            &old,
            3,
            AdviceRunState::Sending,
            SendCertainty::MayHaveBeenSent,
            None,
        ));
        old.advice.insert(run_id(3), sending.clone());
        let old_note = Reflection {
            schema_version: 1,
            trial: old.id.clone(),
            at: at(),
            text: "old saved note".into(),
        };
        old_note.validate().unwrap();
        let old_note = f.put(&old_note);
        old.reflections.push(old_note.clone());
        old.validate().unwrap();
        let old_document = f.put(&old);

        let mut latest = old.clone();
        latest.revision = 2;
        latest.previous = Some(old_document.clone());
        latest.trashed_at = Some(at());
        latest.analysis.clear();
        latest.advice.clear();
        latest.reflections.clear();
        let new_report = f.put(&report(8_000, -5.0));
        let new_analysis = f.put(&analysis(
            &latest,
            1,
            AnalysisRunState::Partial,
            Some(new_report.clone()),
        ));
        latest.analysis.insert(run_id(1), new_analysis.clone());
        let new_feedback = f.put(&feedback("new saved feedback"));
        let new_advice = f.put(&advice(
            &latest,
            2,
            AdviceRunState::Assessed,
            SendCertainty::ResponseReceived,
            Some(new_feedback.clone()),
        ));
        latest.advice.insert(run_id(2), new_advice.clone());
        let new_note = Reflection {
            schema_version: 1,
            trial: latest.id.clone(),
            at: at(),
            text: "new saved note".into(),
        };
        new_note.validate().unwrap();
        let new_note = f.put(&new_note);
        latest.reflections.push(new_note.clone());

        let mut retained_runs = Vec::new();
        for (n, state) in [
            (4, AnalysisRunState::Failed),
            (5, AnalysisRunState::Cancelled),
            (6, AnalysisRunState::TimedOut),
            (7, AnalysisRunState::Interrupted),
            (8, AnalysisRunState::Running),
        ] {
            let reference = f.put(&analysis(&latest, n, state, None));
            latest.analysis.insert(run_id(n), reference.clone());
            retained_runs.push(reference);
        }
        for (n, state, send) in [
            (9, AdviceRunState::Failed, SendCertainty::NotSent),
            (
                10,
                AdviceRunState::Interrupted,
                SendCertainty::MayHaveBeenSent,
            ),
        ] {
            let reference = f.put(&advice(&latest, n, state, send, None));
            latest.advice.insert(run_id(n), reference.clone());
            retained_runs.push(reference);
        }
        latest.validate().unwrap();
        let latest_document = f.put(&latest);
        let peer = trial(2, original.clone());
        peer.validate().unwrap();
        let peer_document = f.put(&peer);
        let (mut document, _) = f.root(&[
            (latest.id.clone(), latest_document.clone()),
            (peer.id.clone(), peer_document.clone()),
        ]);
        document.receipts.insert(
            OperationId::parse("22222222-2222-4222-8222-000000000001").unwrap(),
            OperationReceipt {
                request: digest(b"saved receipt"),
                committed_revision: 6,
                affected: vec![peer.id, latest.id.clone()],
            },
        );
        document.validate().unwrap();
        // Pretty JSON is deliberate: the returned reference must retain exact
        // input bytes, not become a compact reserialization of the document.
        let reference = RootRef::new(f.put_bytes(&serde_json::to_vec_pretty(&document).unwrap()));
        let mut references = vec![
            reference.as_blob().clone(),
            original,
            old_report.clone(),
            old_analysis,
            old_feedback.clone(),
            old_advice,
            sending,
            old_note,
            old_document.clone(),
            new_report,
            new_analysis,
            new_feedback,
            new_advice,
            new_note,
            latest_document,
            peer_document,
        ];
        references.extend(retained_runs);
        let expected = expected_closure(&references);
        Bundle {
            document,
            reference,
            expected,
            old_trial: old_document,
            old_analysis_result: old_report,
            old_advice_result: old_feedback,
            latest,
        }
    }

    fn check_success(
        f: &Fixture,
        reference: &RootRef,
        document: &HistoryRoot,
        expected: &VerifiedClosure,
        limits: HistoryLimits,
    ) {
        let before = ledger(&f.temp);
        let original_reference = reference.clone();
        let result = verify_backup_history(&f.source, Some(reference), limits);
        assert_eq!(
            ledger(&f.temp),
            before,
            "success path must leave all source/host bytes and directories unchanged"
        );
        let snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(error) => panic!("valid snapshot rejected: {error:?}"),
        };
        assert_eq!(snapshot.reference(), Some(reference));
        assert_eq!(snapshot.document(), Some(document));
        assert_eq!(snapshot.closure(), expected);
        assert_eq!(*reference, original_reference);
        assert!(
            !f.source.join("app.lock").exists(),
            "verification does not open Storage"
        );
    }

    fn check_error(
        f: &Fixture,
        reference: &RootRef,
        kind: HistoryErrorKind,
        limits: HistoryLimits,
    ) {
        let before = ledger(&f.temp);
        let original_reference = reference.clone();
        let result = verify_backup_history(&f.source, Some(reference), limits);
        assert_eq!(
            ledger(&f.temp),
            before,
            "rejection must leave all source/host bytes and directories unchanged"
        );
        match result {
            Err(error) => assert_eq!(error.kind, kind),
            Ok(_) => panic!("invalid snapshot accepted"),
        }
        assert_eq!(*reference, original_reference);
        assert!(!f.source.join("app.lock").exists());
    }

    #[test]
    fn v2_handwritten_fixture_has_valid_dtos_and_exact_expected_objects() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        assert_eq!(bundle.document.validate(), Ok(()));
        assert_eq!(bundle.latest.validate(), Ok(()));
        assert_eq!(bundle.expected.objects.len(), 23);
        assert!(bundle.latest.trashed_at.is_some());
        assert!(bundle.expected.objects.contains(&bundle.old_trial));
        assert!(bundle
            .expected
            .objects
            .contains(&bundle.old_analysis_result));
        assert!(bundle.expected.objects.contains(&bundle.old_advice_result));
        for object in &bundle.expected.objects {
            let bytes = fs::read(f.path(object)).unwrap();
            assert_eq!(bytes.len() as u64, object.bytes);
            assert_eq!(digest(&bytes), object.sha256);
        }
        assert_eq!(
            bundle.expected.total_bytes,
            bundle.expected.objects.iter().map(|r| r.bytes).sum::<u64>()
        );
    }

    #[test]
    fn v2_none_allows_nonexistent_source_without_creating_anything() {
        let f = Fixture::new();
        let missing = f.temp.join("does-not-exist");
        let before = ledger(&f.temp);
        let snapshot = verify_backup_history(&missing, None, HistoryLimits::v1())
            .ok()
            .expect("None is empty");
        assert!(snapshot.reference().is_none());
        assert!(snapshot.document().is_none());
        assert_eq!(
            snapshot.closure(),
            &VerifiedClosure {
                objects: vec![],
                total_bytes: 0
            }
        );
        assert_eq!(ledger(&f.temp), before);
        assert!(!missing.exists());
    }

    #[test]
    fn v2_none_does_not_scan_existing_objects_or_recovery_work() {
        let f = Fixture::new();
        fs::write(
            f.source.join("audio-history/assets/not-a-hash.bin"),
            b"invalid unrelated object",
        )
        .unwrap();
        let before = ledger(&f.temp);
        let snapshot = verify_backup_history(
            &f.source,
            None,
            HistoryLimits {
                max_nodes: 1,
                max_total_bytes: 1,
            },
        )
        .ok()
        .expect("None is empty");
        assert!(snapshot.reference().is_none());
        assert!(snapshot.document().is_none());
        assert_eq!(
            snapshot.closure(),
            &VerifiedClosure {
                objects: vec![],
                total_bytes: 0
            }
        );
        assert_eq!(ledger(&f.temp), before);
    }

    #[test]
    fn v2_invalid_limits_are_rejected_for_none_and_some_without_io() {
        let f = Fixture::new();
        let missing = RootRef::new(BlobRef {
            sha256: digest(b"missing root"),
            bytes: 1,
        });
        for limits in [
            HistoryLimits {
                max_nodes: 0,
                max_total_bytes: 1,
            },
            HistoryLimits {
                max_nodes: 100_001,
                max_total_bytes: 1,
            },
            HistoryLimits {
                max_nodes: 1,
                max_total_bytes: 0,
            },
        ] {
            let before = ledger(&f.temp);
            let result = verify_backup_history(&f.temp.join("missing"), None, limits);
            match result {
                Err(error) => assert_eq!(error.kind, HistoryErrorKind::InvalidDocument),
                Ok(_) => panic!("None bypassed limit validation"),
            }
            assert_eq!(ledger(&f.temp), before);
            check_error(&f, &missing, HistoryErrorKind::InvalidDocument, limits);
        }
    }

    #[test]
    fn v2_empty_present_root_is_retained_and_counts_as_one_object() {
        let f = Fixture::new();
        let (document, reference) = f.root(&[]);
        let expected = expected_closure(&[reference.as_blob().clone()]);
        check_success(
            &f,
            &reference,
            &document,
            &expected,
            HistoryLimits {
                max_nodes: 1,
                max_total_bytes: expected.total_bytes,
            },
        );
    }

    #[test]
    fn v2_snapshot_retains_all_versions_trash_shared_audio_failed_unknown_and_cancelled_states() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        assert_ne!(
            bundle.reference.as_blob().sha256,
            digest(&serde_json::to_vec(&bundle.document).unwrap())
        );
        let unreferenced = f.put_bytes(b"unreferenced retained object");
        assert!(!bundle.expected.objects.contains(&unreferenced));
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_snapshot_tuple_and_existing_verify_match_the_independent_closure() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let reader = HistoryReader::for_root(&f.source, HistoryLimits::v1()).unwrap();
        let before = ledger(&f.temp);
        let (document, closure) =
            closure::verify_snapshot(&reader, &bundle.reference).expect("full snapshot");
        assert_eq!(document, bundle.document);
        assert_eq!(closure, bundle.expected);
        assert_eq!(
            reader.verify_closure(&bundle.reference).unwrap(),
            bundle.expected
        );
        assert_eq!(ledger(&f.temp), before);
    }

    #[test]
    fn v2_missing_previous_revision_is_not_partial_success() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_trial)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_analysis_result_in_previous_revision_rejects_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_analysis_result)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_advice_result_in_previous_revision_rejects_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_advice_result)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_original_is_not_a_readable_partial_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.latest.input.audio.original)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_root_is_rejected_without_creating_source() {
        let f = Fixture::new();
        let reference = RootRef::new(BlobRef {
            sha256: digest(b"missing"),
            bytes: 100,
        });
        check_error(
            &f,
            &reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_same_length_hash_damage_is_rejected() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let path = f.path(&bundle.old_advice_result);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        assert_eq!(bytes.len() as u64, bundle.old_advice_result.bytes);
        fs::write(path, bytes).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::DamagedObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_wrong_physical_length_is_rejected() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let path = f.path(&bundle.old_analysis_result);
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b' ');
        fs::write(path, bytes).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::DamagedObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_root_map_id_must_match_trial_document() {
        let f = Fixture::new();
        let t = trial(1, f.put_bytes(RAW));
        t.validate().unwrap();
        let (_, reference) = f.root(&[(trial_id(2), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_previous_revision_requires_exact_predecessor_and_unchanged_input() {
        for change in [0, 1, 2] {
            let f = Fixture::new();
            let old = trial(1, f.put_bytes(RAW));
            let mut next = old.clone();
            next.revision = 2;
            next.previous = Some(f.put(&old));
            match change {
                0 => next.revision = 3,
                1 => next.id = trial_id(2),
                _ => next.input.audio.frames = 2,
            }
            next.validate().unwrap();
            let (_, reference, _) = f.one(&next);
            check_error(
                &f,
                &reference,
                HistoryErrorKind::RelationshipMismatch,
                HistoryLimits::v1(),
            );
        }
    }

    #[test]
    fn v2_analysis_run_relationship_is_checked() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let mut run = analysis(&t, 1, AnalysisRunState::Running, None);
        run.trial = trial_id(2);
        run.validate().unwrap();
        t.analysis.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_individually_valid_report_must_match_trial_sample_rate() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let run = analysis(
            &t,
            1,
            AnalysisRunState::Partial,
            Some(f.put(&report(16_000, -6.0))),
        );
        t.analysis.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_advice_run_relationship_is_checked() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let mut run = advice(
            &t,
            1,
            AdviceRunState::Sending,
            SendCertainty::MayHaveBeenSent,
            None,
        );
        run.reference = digest(b"different reference");
        run.validate().unwrap();
        t.advice.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_reflection_relationship_is_checked() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let note = Reflection {
            schema_version: 1,
            trial: trial_id(2),
            at: at(),
            text: "different trial".into(),
        };
        note.validate().unwrap();
        t.reflections.push(f.put(&note));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_shared_hash_with_conflicting_lengths_is_rejected() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let first = trial(1, original.clone());
        let mut second = trial(2, original);
        second.input.audio.original.bytes += 1;
        first.validate().unwrap();
        second.validate().unwrap();
        let (_, reference) = f.root(&[
            (first.id.clone(), f.put(&first)),
            (second.id.clone(), f.put(&second)),
        ]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_unknown_root_and_trial_versions_are_rejected() {
        let f = Fixture::new();
        let (mut document, _) = f.root(&[]);
        document.schema_version = 2;
        assert_eq!(
            document.validate().unwrap_err().code,
            ContractErrorCode::UnknownVersion
        );
        let reference = RootRef::new(f.put(&document));
        check_error(
            &f,
            &reference,
            HistoryErrorKind::UnsupportedVersion,
            HistoryLimits::v1(),
        );
        let mut t = trial(1, f.put_bytes(RAW));
        t.schema_version = 2;
        let (_, reference) = f.root(&[(t.id.clone(), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::UnsupportedVersion,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_hash_valid_unknown_root_field_and_malformed_json_are_rejected() {
        let f = Fixture::new();
        let (document, _) = f.root(&[]);
        let mut wire = serde_json::to_value(&document).unwrap();
        wire["unknown"] = serde_json::json!(true);
        let reference = RootRef::new(f.put(&wire));
        check_error(
            &f,
            &reference,
            HistoryErrorKind::InvalidDocument,
            HistoryLimits::v1(),
        );
        let malformed = RootRef::new(f.put_bytes(b"{not valid JSON}"));
        check_error(
            &f,
            &malformed,
            HistoryErrorKind::InvalidDocument,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_exact_node_and_distinct_byte_limits_accept_shared_original_once() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let original = &bundle.latest.input.audio.original;
        assert_eq!(
            bundle
                .expected
                .objects
                .iter()
                .filter(|object| *object == original)
                .count(),
            1
        );
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits {
                max_nodes: bundle.expected.objects.len(),
                max_total_bytes: bundle.expected.total_bytes,
            },
        );
    }

    #[test]
    fn v2_one_less_node_budget_rejects_full_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits {
                max_nodes: bundle.expected.objects.len() - 1,
                max_total_bytes: bundle.expected.total_bytes,
            },
        );
    }

    #[test]
    fn v2_one_less_total_byte_budget_rejects_full_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits {
                max_nodes: bundle.expected.objects.len(),
                max_total_bytes: bundle.expected.total_bytes - 1,
            },
        );
    }

    #[test]
    fn v2_read_budget_above_two_gib_is_not_treated_as_application_quota() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits {
                max_nodes: 100_000,
                max_total_bytes: u64::MAX,
            },
        );
    }

    fn missing_blob(label: &[u8], bytes: u64) -> BlobRef {
        BlobRef {
            sha256: digest(label),
            bytes,
        }
    }

    #[test]
    fn v2_root_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let reference = RootRef::new(missing_blob(
            b"oversized missing root",
            (8 * MIB + 1) as u64,
        ));
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_trial_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let (_, reference) = f.root(&[(
            trial_id(1),
            missing_blob(b"oversized missing trial", 256 * 1024 + 1),
        )]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_original_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let t = trial(
            1,
            missing_blob(b"oversized missing original", (6 * MIB + 1) as u64),
        );
        assert_eq!(
            t.validate().unwrap_err().code,
            ContractErrorCode::LimitExceeded
        );
        let (_, reference) = f.root(&[(t.id.clone(), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_report_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let run = analysis(
            &t,
            1,
            AnalysisRunState::Partial,
            Some(missing_blob(
                b"oversized missing report",
                (2 * MIB + 1) as u64,
            )),
        );
        t.analysis.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_generic_document_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        t.analysis.insert(
            run_id(1),
            missing_blob(b"oversized missing run", (12 * MIB + 1) as u64),
        );
        assert_eq!(
            t.validate().unwrap_err().code,
            ContractErrorCode::LimitExceeded
        );
        let (_, reference) = f.root(&[(t.id.clone(), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_exact_root_cap_is_accepted_and_retains_padded_reference() {
        let f = Fixture::new();
        let (document, _) = f.root(&[]);
        let reference = RootRef::new(f.padded(&document, 8 * MIB));
        let expected = expected_closure(&[reference.as_blob().clone()]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_trial_cap_is_accepted() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let t = trial(1, original.clone());
        t.validate().unwrap();
        let head = f.padded(&t, 256 * 1024);
        let (document, reference) = f.root(&[(t.id, head.clone())]);
        let expected = expected_closure(&[reference.as_blob().clone(), head, original]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_original_cap_is_accepted_without_audio_decode() {
        let f = Fixture::new();
        let original = f.put_bytes(&vec![b'x'; 6 * MIB]);
        let t = trial(1, original.clone());
        let (document, reference, head) = f.one(&t);
        let expected = expected_closure(&[reference.as_blob().clone(), head, original]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_report_cap_is_accepted() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let mut t = trial(1, original.clone());
        let report = f.padded(&report(8_000, -6.0), 2 * MIB);
        let run = analysis(&t, 1, AnalysisRunState::Partial, Some(report.clone()));
        let run_ref = f.put(&run);
        t.analysis.insert(run.id, run_ref.clone());
        let (document, reference, head) = f.one(&t);
        let expected =
            expected_closure(&[reference.as_blob().clone(), head, original, report, run_ref]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_generic_document_cap_is_accepted() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let mut t = trial(1, original.clone());
        let run = analysis(&t, 1, AnalysisRunState::Running, None);
        let run_ref = f.padded(&run, 12 * MIB);
        t.analysis.insert(run.id, run_ref.clone());
        let (document, reference, head) = f.one(&t);
        let expected = expected_closure(&[reference.as_blob().clone(), head, original, run_ref]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_existing_verify_and_snapshot_return_same_failure_classification() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_analysis_result)).unwrap();
        let reader = HistoryReader::for_root(&f.source, HistoryLimits::v1()).unwrap();
        let before = ledger(&f.temp);
        assert_eq!(
            closure::verify_snapshot(&reader, &bundle.reference)
                .unwrap_err()
                .kind,
            HistoryErrorKind::MissingObject
        );
        assert_eq!(
            reader.verify_closure(&bundle.reference).unwrap_err().kind,
            HistoryErrorKind::MissingObject
        );
        assert_eq!(ledger(&f.temp), before);
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_rejected_missing_object_can_be_retried_after_external_restoration() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let path = f.path(&bundle.old_analysis_result);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
        fs::write(path, original).unwrap();
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits::v1(),
        );
    }
}

// I3-P-H independent acceptance: no writer, analyzer, network or learner data.
#[cfg(all(test, windows))]
pub(super) mod i3_restore_plan_tests {
    use super::*;
    use crate::audio_history::{recovery, *};
    use crate::store::{acquire_progress_write, Progress, Storage};
    use serde::Serialize;
    use std::{
        collections::BTreeMap,
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);
    pub(crate) struct Fixture {
        pub storage: Storage,
        pub source: PathBuf,
        pub temp: PathBuf,
        _cleanup: Cleanup,
    }
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl Fixture {
        pub fn new() -> Self {
            let temp = std::env::temp_dir().join(format!(
                "ww5-ph-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&temp).unwrap();
            let storage = Storage::at(temp.join("target")).unwrap();
            let source = temp.join("source");
            fs::create_dir(&source).unwrap();
            Self {
                storage,
                source,
                _cleanup: Cleanup(temp.clone()),
                temp,
            }
        }
        pub fn current(&self, reference: Option<&RootRef>) {
            let progress = Progress {
                audio_history: reference.cloned(),
                ..Progress::default()
            };
            fs::write(
                self.storage.dir.join("progress.json"),
                serde_json::to_vec(&progress).unwrap(),
            )
            .unwrap();
        }
        pub fn plan(
            &self,
            incoming: Option<&RootRef>,
            limit: u64,
        ) -> Result<RestoreHistoryPlan, HistoryError> {
            let guard = acquire_progress_write().unwrap();
            let before = ledger(&self.temp);
            let result = plan_restore_history_under_guard(
                &self.storage,
                &guard,
                &self.source,
                incoming,
                HistoryQuota { limit_bytes: limit },
            );
            let writable = guard.ensure_writable();
            drop(guard);
            assert_eq!(
                ledger(&self.temp),
                before,
                "planning, including rejection, preserves every readable byte and directory"
            );
            assert_eq!(writable, Ok(()), "planning must not poison normal saves");
            result
        }
    }
    pub(crate) fn ledger(base: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert!(!meta.file_type().is_symlink());
                let key = path.strip_prefix(base).unwrap().to_owned();
                if meta.is_dir() {
                    out.insert(key, None);
                    visit(base, &path, out);
                } else if path.file_name().unwrap() == "app.lock" {
                    // Windows lock bytes cannot be opened while Storage owns it.
                    out.insert(key, Some(meta.len().to_le_bytes().to_vec()));
                } else {
                    out.insert(key, Some(fs::read(path).unwrap()));
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(base, base, &mut result);
        result
    }
    pub(crate) fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&crate::assets::sha256(bytes).unwrap()).unwrap()
    }
    pub(crate) fn id(n: u64) -> TrialId {
        TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
    }
    fn operation(n: u64) -> OperationId {
        OperationId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
    }
    pub(crate) fn at() -> RecordedAt {
        RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        }
    }
    pub(crate) fn object_path(base: &Path, r: &BlobRef) -> PathBuf {
        base.join("audio-history/assets")
            .join(format!("{}.bin", r.sha256.as_str()))
    }
    pub(crate) fn put_bytes(base: &Path, bytes: &[u8]) -> BlobRef {
        let r = BlobRef {
            sha256: digest(bytes),
            bytes: bytes.len() as u64,
        };
        let path = object_path(base, &r);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if path.exists() {
            assert_eq!(fs::read(&path).unwrap(), bytes);
        } else {
            fs::write(path, bytes).unwrap();
        }
        r
    }
    pub(crate) fn put(base: &Path, value: &impl Serialize) -> BlobRef {
        put_bytes(base, &serde_json::to_vec(value).unwrap())
    }
    pub(crate) fn trial(n: u64, original: BlobRef) -> TrialRevision {
        let capture = CaptureProfile {
            device: None,
            distance: None,
            gain: None,
            environment: None,
            confirmed_at: None,
            version: digest(br#"{"device":null,"distance":null,"gain":null,"environment":null}"#),
        };
        TrialRevision {
            schema_version: 1,
            id: id(n),
            revision: 1,
            previous: None,
            created_at: at(),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original,
                    format: AudioFormat::Wav,
                    rate: 8_000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![CaptureWarning::PartialRecording],
                },
                reference: ReferenceSnapshot {
                    text: "Synthetic reference".into(),
                    sha256: digest(b"Synthetic reference"),
                    source: None,
                },
                goal: Some(GoalSnapshot {
                    text: "Synthetic goal".into(),
                    version: digest(b"Synthetic goal"),
                }),
                capture,
            },
            claim: PracticeClaim::Reference,
            match_evidence: vec![],
            analysis: BTreeMap::new(),
            advice: BTreeMap::new(),
            reflections: vec![],
            trashed_at: None,
        }
    }
    pub(crate) fn root(heads: &[(u64, BlobRef, u64)], revision: u64, next: u64) -> HistoryRoot {
        let r = HistoryRoot {
            schema_version: 1,
            revision,
            next_save_sequence: next,
            trials: heads
                .iter()
                .map(|(n, r, seq)| {
                    (
                        id(*n),
                        TrialHead {
                            document: r.clone(),
                            admitted_sequence: *seq,
                        },
                    )
                })
                .collect(),
            receipts: BTreeMap::new(),
        };
        r.validate().expect("FIXTURE: root DTO");
        r
    }
    fn refs(mut refs: Vec<BlobRef>) -> Vec<BlobRef> {
        refs.sort_by(|a, b| a.sha256.cmp(&b.sha256));
        refs.dedup();
        refs
    }
    fn bytes(refs: &[BlobRef]) -> u64 {
        refs.iter().map(|r| r.bytes).sum()
    }
    fn reject(result: Result<RestoreHistoryPlan, HistoryError>, kind: HistoryErrorKind) {
        assert_eq!(
            result
                .err()
                .expect("must reject before any publication")
                .kind,
            kind
        );
    }
    fn assert_diff(
        p: &RestoreHistoryPlan,
        counts: [u64; 6],
        added: &[TrialId],
        duplicate: &[TrialId],
    ) {
        let d = p.diff();
        assert_eq!(
            [
                d.current_trials(),
                d.incoming_trials(),
                d.next_trials(),
                d.current_trash(),
                d.incoming_trash(),
                d.next_trash()
            ],
            counts
        );
        assert_eq!(d.added(), added);
        assert_eq!(d.duplicates(), duplicate);
    }
    fn receipt(request: &[u8], affected: Vec<TrialId>) -> OperationReceipt {
        OperationReceipt {
            request: digest(request),
            committed_revision: 1,
            affected,
        }
    }

    #[test]
    fn h01_none_keeps_current_and_does_not_create_history_or_source() {
        let f = Fixture::new();
        fs::remove_dir(&f.source).unwrap();
        let p = f.plan(None, 1_000).unwrap();
        assert!(p.base().is_none() && p.incoming().is_none() && p.next().is_none());
        assert!(
            p.incoming_objects().is_empty()
                && p.missing_objects().is_empty()
                && p.merged_bytes().is_none()
        );
        assert_diff(&p, [0; 6], &[], &[]);
        assert_eq!(p.quota().projected_bytes, 0);
        let r = RootRef::new(put(&f.storage.dir, &root(&[], 0, 1)));
        f.current(Some(&r));
        let p = f.plan(None, 10_000).unwrap();
        assert_eq!(p.base(), Some(&r));
        assert_eq!(p.next(), Some(&r));
        assert_eq!(p.quota().added_object_bytes, 0);
        assert_eq!(p.quota().projected_bytes, r.as_blob().bytes);
    }

    #[test]
    fn h01_adoption_retains_exact_padded_root_and_noop_retains_source_root_as_missing() {
        let f = Fixture::new();
        let raw = put_bytes(&f.source, b"shared synthetic original");
        let head = put(&f.source, &trial(2, raw.clone()));
        let doc = root(&[(2, head.clone(), 1)], 3, 2);
        let mut encoded = serde_json::to_vec_pretty(&doc).unwrap();
        encoded.extend_from_slice(b"\n  ");
        let incoming = RootRef::new(put_bytes(&f.source, &encoded));
        let expected = refs(vec![raw.clone(), head.clone(), incoming.as_blob().clone()]);
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert_eq!(p.incoming(), Some(&incoming));
        assert_eq!(p.next(), Some(&incoming));
        assert!(p.merged_bytes().is_none());
        assert_eq!(p.incoming_objects(), expected);
        assert_eq!(p.missing_objects(), expected);
        assert_diff(&p, [0, 1, 1, 0, 0, 0], &[id(2)], &[]);
        put_bytes(&f.storage.dir, b"shared synthetic original");
        put(&f.storage.dir, &trial(2, raw));
        let current = RootRef::new(put(&f.storage.dir, &doc));
        f.current(Some(&current));
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert_eq!(p.next(), Some(&current));
        assert!(p.merged_bytes().is_none());
        assert_eq!(p.incoming_objects(), expected);
        assert_eq!(p.missing_objects(), &[incoming.as_blob().clone()]);
        assert_diff(&p, [1, 1, 1, 0, 0, 0], &[], &[id(2)]);
    }

    #[test]
    fn h01_merge_uses_handwritten_order_sequences_bytes_hash_and_duplicate_ids() {
        let f = Fixture::new();
        let raw = put_bytes(&f.source, b"shared");
        put_bytes(&f.storage.dir, b"shared");
        let a = put(&f.source, &trial(9, raw.clone()));
        put(&f.storage.dir, &trial(9, raw.clone()));
        let b = put(&f.source, &trial(7, raw.clone()));
        let c = put(&f.source, &trial(3, raw.clone()));
        let current = RootRef::new(put(&f.storage.dir, &root(&[(9, a.clone(), 4)], 8, 10)));
        f.current(Some(&current));
        let incoming = RootRef::new(put(
            &f.source,
            &root(
                &[(3, c.clone(), 2), (7, b.clone(), 1), (9, a.clone(), 3)],
                12,
                4,
            ),
        ));
        let expected_doc = root(
            &[(9, a.clone(), 4), (7, b.clone(), 10), (3, c.clone(), 11)],
            13,
            12,
        );
        let encoded = serde_json::to_vec(&expected_doc).unwrap();
        let expected_next = RootRef::new(BlobRef {
            sha256: digest(&encoded),
            bytes: encoded.len() as u64,
        });
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert_eq!(p.base(), Some(&current));
        assert_eq!(p.next(), Some(&expected_next));
        assert_eq!(p.merged_bytes(), Some(encoded.as_slice()));
        assert_eq!(
            p.incoming_objects(),
            refs(vec![
                raw,
                a,
                b.clone(),
                c.clone(),
                incoming.as_blob().clone()
            ])
        );
        let missing = refs(vec![
            b,
            c,
            incoming.as_blob().clone(),
            expected_next.as_blob().clone(),
        ]);
        assert_eq!(p.missing_objects(), missing);
        assert_eq!(p.quota().added_object_bytes, bytes(&missing));
        assert_eq!(p.quota().intent_delta_bytes, 0);
        assert_diff(&p, [1, 3, 3, 0, 0, 0], &[id(7), id(3)], &[id(9)]);
    }

    #[test]
    fn h01_receipt_only_merge_and_conflicting_receipts_or_trials_reject_atomically() {
        let f = Fixture::new();
        let raw = put_bytes(&f.source, b"original");
        put_bytes(&f.storage.dir, b"original");
        let t = trial(1, raw);
        let head = put(&f.source, &t);
        put(&f.storage.dir, &t);
        let mut current_doc = root(&[(1, head.clone(), 1)], 1, 2);
        current_doc
            .receipts
            .insert(operation(1), receipt(b"one", vec![id(1)]));
        let current = RootRef::new(put(&f.storage.dir, &current_doc));
        f.current(Some(&current));
        let mut incoming_doc = current_doc.clone();
        incoming_doc
            .receipts
            .insert(operation(2), receipt(b"two", vec![id(1)]));
        let incoming = RootRef::new(put(&f.source, &incoming_doc));
        let mut expected = incoming_doc.clone();
        expected.revision = 2;
        let encoded = serde_json::to_vec(&expected).unwrap();
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert_eq!(p.merged_bytes(), Some(encoded.as_slice()));
        assert_diff(&p, [1, 1, 1, 0, 0, 0], &[], &[id(1)]);
        assert_eq!(
            p.missing_objects(),
            refs(vec![
                incoming.as_blob().clone(),
                BlobRef {
                    sha256: digest(&encoded),
                    bytes: encoded.len() as u64
                }
            ])
        );
        incoming_doc
            .receipts
            .insert(operation(1), receipt(b"different", vec![id(1)]));
        reject(
            f.plan(Some(&RootRef::new(put(&f.source, &incoming_doc))), 100_000),
            HistoryErrorKind::Conflict,
        );
        let mut changed = t;
        changed.trashed_at = Some(at());
        let conflict = root(&[(1, put(&f.source, &changed), 1)], 1, 2);
        reject(
            f.plan(Some(&RootRef::new(put(&f.source, &conflict))), 100_000),
            HistoryErrorKind::Conflict,
        );
    }

    // A real valid retained intent, not an arbitrary JSON file accepted as bytes.
    pub(crate) fn retained_intent(base: &Path) -> u64 {
        let original = put_bytes(base, b"retained recovery original");
        let t = trial(88, original.clone());
        let mutation = HistoryMutation::CreateTrial {
            id: t.id,
            created_at: t.created_at,
            input: t.input,
            claim: t.claim,
            duplicate: None,
        };
        let mutation_json = serde_json::to_string(&mutation).unwrap();
        let planned = RootRef::new(BlobRef {
            sha256: digest(b"unpublished root"),
            bytes: 16,
        });
        let intent = recovery::RecoveryIntent {
            schema_version: 1,
            operation: operation(88),
            request: digest(mutation_json.as_bytes()),
            mutation_json,
            base: None,
            planned_root: planned.clone(),
            planned_objects: vec![original, planned.as_blob().clone()],
        };
        let encoded = intent.encode().expect("FIXTURE: valid unresolved intent");
        let dir = base.join("audio-history/recovery");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{}.json", operation(88).as_str())),
            &encoded,
        )
        .unwrap();
        encoded.len() as u64
    }

    #[test]
    fn h03_retained_inventory_counts_unreferenced_recovery_nested_work_and_reuses_objects() {
        let f = Fixture::new();
        let intent_bytes = retained_intent(&f.storage.dir);
        let unused = put_bytes(&f.storage.dir, b"unreferenced retained object");
        fs::create_dir_all(f.storage.dir.join("audio-history/work/nested/empty")).unwrap();
        fs::write(
            f.storage.dir.join("audio-history/work/nested/job"),
            b"12345",
        )
        .unwrap();
        fs::write(
            f.storage.dir.join("audio-history/assets/.tmp-existing"),
            b"1234567",
        )
        .unwrap();
        let incoming = RootRef::new(put(&f.source, &root(&[], 0, 1)));
        let before_objects = unused.bytes + b"retained recovery original".len() as u64;
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert_eq!(p.quota().before.object_bytes, before_objects);
        assert_eq!(p.quota().before.recovery_bytes, intent_bytes);
        assert_eq!(p.quota().before.residual_bytes, 12);
        assert_eq!(
            p.quota().before.retained_bytes,
            before_objects + intent_bytes + 12
        );
        assert_eq!(
            p.quota().projected_bytes,
            before_objects + intent_bytes + 12 + incoming.as_blob().bytes
        );
        assert_eq!(p.missing_objects(), &[incoming.as_blob().clone()]);
        put(&f.storage.dir, &root(&[], 0, 1));
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert!(p.missing_objects().is_empty());
        assert_eq!(p.quota().added_object_bytes, 0);
    }

    #[test]
    fn h04_real_quota_below_equal_above_and_warning_boundary_and_drop_retry() {
        let f = Fixture::new();
        let r = RootRef::new(put(&f.source, &root(&[], 0, 1)));
        let size = r.as_blob().bytes;
        for limit in [size + 1, size] {
            let p = f.plan(Some(&r), limit).unwrap();
            assert_eq!(p.quota().projected_bytes, size);
        }
        reject(f.plan(Some(&r), size - 1), HistoryErrorKind::QuotaExceeded);
        reject(f.plan(Some(&r), 0), HistoryErrorKind::InvalidDocument);
        // A preview is cancellable by dropping it. Retrying creates no objects.
        let before = ledger(&f.temp);
        drop(f.plan(Some(&r), size).unwrap());
        drop(f.plan(Some(&r), size).unwrap());
        assert_eq!(ledger(&f.temp), before);
        let g = Fixture::new();
        fs::create_dir_all(g.storage.dir.join("audio-history/work")).unwrap();
        for (retained, warning) in [(79, false), (80, true)] {
            fs::write(
                g.storage.dir.join("audio-history/work/retained"),
                vec![b'x'; retained],
            )
            .unwrap();
            let p = g.plan(None, 100).unwrap();
            assert_eq!(p.projected_warning(), warning);
            assert_eq!(p.quota().before.warning, warning);
        }
        fs::write(
            g.storage.dir.join("audio-history/work/retained"),
            vec![b'x'; 101],
        )
        .unwrap();
        reject(g.plan(None, 100), HistoryErrorKind::QuotaExceeded);
    }

    fn synthetic_inventory(
        retained: u64,
        limit: u64,
        entries: usize,
        assets: bool,
    ) -> recovery::Inventory {
        recovery::Inventory {
            ledger: QuotaLedger {
                object_bytes: 0,
                recovery_bytes: 0,
                residual_bytes: retained,
                retained_bytes: retained,
                limit_bytes: limit,
                warning: u128::from(retained) * 5 >= u128::from(limit) * 4,
            },
            objects: BTreeMap::new(),
            entries,
            assets_present: assets,
        }
    }
    fn synthetic_blob(n: u64, len: u64) -> BlobRef {
        BlobRef {
            sha256: Sha256::parse(&format!("{n:064x}")).unwrap(),
            bytes: len,
        }
    }

    #[test]
    fn h04_arithmetic_distinct_lengths_all_collision_paths_and_u64_overflow() {
        let a = synthetic_blob(1, 3);
        let b = synthetic_blob(1, 4);
        let c = synthetic_blob(2, 7);
        let mut inventory = synthetic_inventory(2, 100, 0, false);
        let (missing, p, entries) =
            plan_restore_objects(&inventory, &[a.clone(), a.clone(), c.clone()], Some(&a)).unwrap();
        assert_eq!(missing, vec![a.clone(), c.clone()]);
        assert_eq!(p.added_object_bytes, 10);
        assert_eq!(p.projected_bytes, 12);
        assert_eq!(p.before, inventory.ledger);
        assert_eq!(p.intent_delta_bytes, 0);
        assert_eq!(entries, 3);
        for (incoming, merged) in [
            (vec![a.clone(), b.clone()], None),
            (vec![a.clone()], Some(b.clone())),
        ] {
            assert_eq!(
                plan_restore_objects(&inventory, &incoming, merged.as_ref())
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::RelationshipMismatch
            );
        }
        inventory.objects.insert(a.sha256.clone(), a.clone());
        for (incoming, merged) in [(vec![b.clone()], None), (vec![], Some(b))] {
            assert_eq!(
                plan_restore_objects(&inventory, &incoming, merged.as_ref())
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::RelationshipMismatch
            );
        }
        let (missing, p, _) = plan_restore_objects(&inventory, &[a.clone()], Some(&a)).unwrap();
        assert!(missing.is_empty());
        assert_eq!(p.added_object_bytes, 0);
        assert_eq!(
            plan_restore_objects(
                &synthetic_inventory(u64::MAX, u64::MAX, 0, true),
                &[a],
                None
            )
            .unwrap_err()
            .kind,
            HistoryErrorKind::LimitExceeded,
            "valid reference plus retained u64::MAX exercises arithmetic overflow"
        );
        // Oversized references fail validation; this is not a sum-overflow test.
        assert_eq!(
            plan_restore_objects(
                &synthetic_inventory(0, u64::MAX, 0, true),
                &[synthetic_blob(3, u64::MAX)],
                None
            )
            .unwrap_err()
            .kind,
            HistoryErrorKind::LimitExceeded
        );
        let mut invalid = synthetic_blob(4, 1);
        invalid.bytes = 0;
        assert_eq!(
            plan_restore_objects(&synthetic_inventory(0, 100, 0, true), &[invalid], None)
                .unwrap_err()
                .kind,
            HistoryErrorKind::InvalidDocument
        );
    }

    #[test]
    fn h08_projected_entries_boundary_assets_directory_distinct_leaf_and_overflow() {
        let a = synthetic_blob(1, 1);
        let b = synthetic_blob(2, 1);
        for (present, start, expected) in [
            (true, 99_999, 100_000),
            (false, 99_998, 100_000),
            (false, 0, 2),
        ] {
            let inv = synthetic_inventory(0, 100, start, present);
            assert_eq!(
                plan_restore_objects(&inv, &[a.clone(), a.clone()], Some(&a))
                    .unwrap()
                    .2,
                expected
            );
        }
        for (present, start) in [
            (true, 100_000),
            (false, 99_999),
            (true, usize::MAX),
            (false, usize::MAX - 1),
        ] {
            assert_eq!(
                plan_restore_objects(
                    &synthetic_inventory(0, 100, start, present),
                    &[a.clone()],
                    None
                )
                .unwrap_err()
                .kind,
                HistoryErrorKind::LimitExceeded
            );
        }
        assert_eq!(
            plan_restore_objects(
                &synthetic_inventory(0, 100, 99_998, true),
                &[a.clone()],
                Some(&b)
            )
            .unwrap()
            .2,
            100_000
        );
        let mut inv = synthetic_inventory(1, 100, 100_000, true);
        inv.objects.insert(a.sha256.clone(), a.clone());
        assert_eq!(
            plan_restore_objects(&inv, &[a.clone()], Some(&a))
                .unwrap()
                .2,
            100_000
        );
        assert_eq!(
            plan_restore_objects(&synthetic_inventory(0, 100, 0, false), &[], None)
                .unwrap()
                .2,
            0
        );
    }

    #[test]
    fn h05_pending_regular_unsafe_type_bad_progress_unknown_inventory_and_bad_recovery() {
        for case in 0..5 {
            let f = Fixture::new();
            let expected = match case {
                0 => {
                    fs::write(
                        f.storage.dir.join("pending-material-commit.json"),
                        b"pending",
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
                    fs::create_dir(f.storage.dir.join("audio-history")).unwrap();
                    fs::write(f.storage.dir.join("audio-history/unknown"), b"retain").unwrap();
                    HistoryErrorKind::InvalidDocument
                }
                _ => {
                    fs::create_dir_all(f.storage.dir.join("audio-history/recovery")).unwrap();
                    fs::write(
                        f.storage.dir.join(format!(
                            "audio-history/recovery/{}.json",
                            operation(1).as_str()
                        )),
                        b"{}",
                    )
                    .unwrap();
                    HistoryErrorKind::InvalidDocument
                }
            };
            reject(f.plan(None, 100_000), expected);
        }
    }

    #[test]
    fn h05_source_and_target_damage_reject_even_for_none_and_repair_allows_retry() {
        for target in [false, true] {
            let f = Fixture::new();
            let base = if target { &f.storage.dir } else { &f.source };
            let raw = put_bytes(base, b"original");
            let head = put(base, &trial(1, raw.clone()));
            let r = RootRef::new(put(base, &root(&[(1, head, 1)], 1, 2)));
            if target {
                f.current(Some(&r));
            }
            let original = fs::read(object_path(base, &raw)).unwrap();
            fs::write(object_path(base, &raw), vec![b'X'; original.len()]).unwrap();
            reject(
                f.plan((!target).then_some(&r), 100_000),
                HistoryErrorKind::DamagedObject,
            );
            fs::remove_file(object_path(base, &raw)).unwrap();
            reject(
                f.plan((!target).then_some(&r), 100_000),
                HistoryErrorKind::MissingObject,
            );
            fs::write(object_path(base, &raw), original).unwrap();
            f.plan((!target).then_some(&r), 100_000).unwrap();
        }
    }

    #[test]
    fn h05_write_block_is_rejected_in_isolated_process_without_reset() {
        const EXACT:&str="audio_history::backup::i3_restore_plan_tests::h05_write_block_is_rejected_in_isolated_process_without_reset";
        const ENV: &str = "WW5_PH_BLOCK_CHILD";
        if std::env::var(ENV).as_deref() == Ok(EXACT) {
            let f = Fixture::new();
            let guard = acquire_progress_write().unwrap();
            guard.block_writes();
            let before = ledger(&f.temp);
            reject(
                plan_restore_history_under_guard(
                    &f.storage,
                    &guard,
                    &f.source,
                    None,
                    HistoryQuota::v1(),
                ),
                HistoryErrorKind::Io,
            );
            assert_eq!(ledger(&f.temp), before);
            assert_eq!(
                guard.ensure_writable(),
                Err(crate::store::ProgressGateError::WriteBlocked)
            );
            println!("PH_BLOCK_REACHED");
            return;
        }
        use std::{
            os::windows::process::CommandExt,
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        let f = Fixture::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([EXACT, "--exact", "--nocapture", "--test-threads=1"])
            .env(ENV, EXACT)
            .env("WW5_I2_GATE_LIB_ROOT", &f.temp)
            .creation_flags(0x08000000)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                child.kill().unwrap();
                panic!("isolated write-block test timeout");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("PH_BLOCK_REACHED"));
    }

    fn synthetic_snapshot(
        root: BlobRef,
        payload: Vec<BlobRef>,
        role: bool,
    ) -> VerifiedHistorySnapshot {
        let mut all = payload;
        all.push(root.clone());
        let all = refs(all);
        VerifiedHistorySnapshot {
            reference: Some(RootRef::new(root)),
            document: Some(self::root(&[], 0, 1)),
            closure: VerifiedClosure {
                total_bytes: bytes(&all),
                objects: all,
            },
            root_referenced_as_payload: role,
        }
    }
    #[test]
    fn h07_merged_closure_synthetic_exact_limit_one_over_and_length_collision() {
        // Synthetic reference sets, not 100,000 real files or a verified DTO graph.
        let current = synthetic_snapshot(
            synthetic_blob(200_000, 1),
            (1..=50_000).map(|n| synthetic_blob(n, 1)).collect(),
            false,
        );
        let incoming = synthetic_snapshot(
            synthetic_blob(200_001, 1),
            (50_000..=99_999).map(|n| synthetic_blob(n, 1)).collect(),
            false,
        );
        let merged = RootRef::new(synthetic_blob(200_002, 1));
        assert!(
            current.closure.objects.len() < 100_000 && incoming.closure.objects.len() < 100_000
        );
        assert_eq!(
            merged_closure_count(&current, &incoming, &merged).unwrap(),
            100_000
        );
        let mut over = incoming;
        over.closure.objects.push(synthetic_blob(100_000, 1));
        over.closure.total_bytes += 1;
        assert_eq!(
            merged_closure_count(&current, &over, &merged)
                .unwrap_err()
                .kind,
            HistoryErrorKind::LimitExceeded
        );
        let a = synthetic_snapshot(synthetic_blob(10, 1), vec![synthetic_blob(1, 1)], false);
        let b = synthetic_snapshot(synthetic_blob(11, 1), vec![synthetic_blob(1, 2)], false);
        assert_eq!(
            merged_closure_count(&a, &b, &RootRef::new(synthetic_blob(12, 1)))
                .unwrap_err()
                .kind,
            HistoryErrorKind::RelationshipMismatch
        );
    }
    #[test]
    fn h07_root_document_exclusion_is_per_snapshot_and_preserves_payload_roles() {
        let a = synthetic_blob(10, 1);
        let b = synthetic_blob(11, 1);
        let shared = synthetic_blob(1, 1);
        let merged = RootRef::new(synthetic_blob(12, 1));
        let left = synthetic_snapshot(a.clone(), vec![shared.clone()], false);
        let right = synthetic_snapshot(b.clone(), vec![shared.clone(), a.clone()], false);
        assert_eq!(
            merged_closure_count(&left, &right, &merged).unwrap(),
            3,
            "cross-root payload must survive"
        );
        let right = synthetic_snapshot(b, vec![shared.clone()], false);
        assert_eq!(
            merged_closure_count(&left, &right, &merged).unwrap(),
            2,
            "document-only roots are replaced even in receipt-only merge"
        );
        let left = synthetic_snapshot(a, vec![shared], true);
        assert_eq!(
            merged_closure_count(&left, &right, &merged).unwrap(),
            3,
            "same-snapshot payload role must survive"
        );
    }
    #[test]
    fn h07_real_v2_cross_root_original_survives_merge_and_does_not_publish() {
        let f = Fixture::new();
        let empty = root(&[], 0, 1);
        let current = RootRef::new(put(&f.storage.dir, &empty));
        f.current(Some(&current));
        let original = put(&f.source, &empty);
        assert_eq!(&original, current.as_blob());
        let head = put(&f.source, &trial(5, original.clone()));
        let incoming = RootRef::new(put(&f.source, &root(&[(5, head.clone(), 1)], 1, 2)));
        let current_snapshot =
            verify_backup_history(&f.storage.dir, Some(&current), HistoryLimits::v1()).unwrap();
        let incoming_snapshot =
            verify_backup_history(&f.source, Some(&incoming), HistoryLimits::v1()).unwrap();
        let p = f.plan(Some(&incoming), 100_000).unwrap();
        assert_eq!(
            merged_closure_count(&current_snapshot, &incoming_snapshot, p.next().unwrap()).unwrap(),
            3
        );
        assert_eq!(
            p.incoming_objects(),
            refs(vec![original, head.clone(), incoming.as_blob().clone()])
        );
        assert_eq!(
            p.missing_objects(),
            refs(vec![
                head,
                incoming.as_blob().clone(),
                p.next().unwrap().as_blob().clone()
            ])
        );
    }

    fn rich_history(base: &Path) -> (RootRef, Vec<BlobRef>, Vec<BlobRef>) {
        use acoustic_analysis::{
            AnalysisProfile, AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure,
            SampleValue, TimedValue,
        };
        let original = put_bytes(base, b"rich synthetic original");
        let mut references = vec![original.clone()];
        let mut old_payloads = Vec::new();
        let mut head = None;
        let mut previous = None;
        for revision in [1, 2] {
            let mut t = trial(1, original.clone());
            t.revision = revision;
            t.previous = previous.clone();
            // Old trash must not inflate current trash. Current head is live.
            t.trashed_at = (revision == 1).then(at);
            let report = AnalysisReport {
                schema_version: 1,
                metrics_version: "acoustic-metrics-v1".into(),
                library_version: "0.1.0".into(),
                profile: AnalysisProfile::v1(),
                sample_rate: 8_000,
                channels: 1,
                input_frames: 1,
                pitch_engine: None,
                status: AnalysisStatus::Partial,
                measures: Measures {
                    duration_seconds: 1.0 / 8000.0,
                    rms_dbfs: SampleValue::Finite(-6.0 - revision as f64),
                    rms_frames: vec![TimedValue {
                        time_seconds: 0.5 / 8000.0,
                        value: SampleValue::Finite(-6.0 - revision as f64),
                    }],
                    low_intervals: vec![],
                    low_total_seconds: 0.0,
                    low_fraction: 0.0,
                    pitch: PitchMeasure {
                        frames: vec![],
                        median_hz: SampleValue::Missing(MissingReason::TooShort),
                        p10_hz: SampleValue::Missing(MissingReason::TooShort),
                        p90_hz: SampleValue::Missing(MissingReason::TooShort),
                        valid_frame_fraction: SampleValue::Missing(MissingReason::TooShort),
                    },
                },
                quality: vec![],
            };
            report.validate().expect("FIXTURE report");
            let report_ref = put(base, &report);
            references.push(report_ref.clone());
            let advice_result = AdviceResult {
                schema_version: 1,
                assessment: AdviceAssessment::Assessed,
                heard_text: Some("Synthetic reference".into()),
                summary: format!("saved revision {revision}"),
                strengths: vec![],
                improvements: vec![],
                unassessable_reason: None,
                requested_model: "fixture".into(),
                requested_effort: "fixture".into(),
                actual_model: None,
                actual_effort: None,
                usage: None,
            };
            advice_result.validate().expect("FIXTURE advice result");
            let advice_ref = put(base, &advice_result);
            references.push(advice_ref.clone());
            if revision == 1 {
                old_payloads.extend([report_ref.clone(), advice_ref.clone()]);
            }
            for (n, state) in [
                (1, AnalysisRunState::Partial),
                (2, AnalysisRunState::Running),
                (3, AnalysisRunState::Cancelled),
                (4, AnalysisRunState::Failed),
            ] {
                let run = AnalysisRun {
                    schema_version: 1,
                    id: RunId::parse(&format!("22222222-2222-4222-8222-{n:012x}")).unwrap(),
                    trial: t.id.clone(),
                    audio: original.sha256.clone(),
                    pcm: digest(b"synthetic PCM"),
                    decoder: DecoderIdentity {
                        name: "fixture".into(),
                        version: "1".into(),
                        binary_sha256: None,
                    },
                    profile: AnalysisProfile::v1(),
                    state,
                    started_at: at(),
                    ended_at: (state != AnalysisRunState::Running).then(at),
                    result: (state == AnalysisRunState::Partial).then(|| report_ref.clone()),
                    failure: matches!(
                        state,
                        AnalysisRunState::Cancelled | AnalysisRunState::Failed
                    )
                    .then(|| FailureCode {
                        domain: FailureDomain::Analysis,
                        code: "fixture".into(),
                    }),
                };
                run.validate().expect("FIXTURE analysis run");
                let r = put(base, &run);
                t.analysis.insert(run.id, r.clone());
                references.push(r);
            }
            for (n, state, send) in [
                (5, AdviceRunState::Assessed, SendCertainty::ResponseReceived),
                (6, AdviceRunState::Sending, SendCertainty::MayHaveBeenSent),
                (
                    7,
                    AdviceRunState::Interrupted,
                    SendCertainty::MayHaveBeenSent,
                ),
            ] {
                let run = AdviceRun {
                    schema_version: 1,
                    id: RunId::parse(&format!("22222222-2222-4222-8222-{n:012x}")).unwrap(),
                    trial: t.id.clone(),
                    audio: original.sha256.clone(),
                    reference: t.input.reference.sha256.clone(),
                    confirmed_at: at(),
                    confirmation: digest(b"synthetic confirmation"),
                    destination: "https://fixture.invalid".into(),
                    versions: AdviceVersions {
                        provider: "fixture".into(),
                        prompt: "1".into(),
                        parser: "1".into(),
                    },
                    state,
                    send,
                    started_at: at(),
                    ended_at: (state != AdviceRunState::Sending).then(at),
                    result: (state == AdviceRunState::Assessed).then(|| advice_ref.clone()),
                    failure: (state == AdviceRunState::Interrupted).then(|| FailureCode {
                        domain: FailureDomain::Advice,
                        code: "fixture".into(),
                    }),
                };
                run.validate().expect("FIXTURE advice run");
                let r = put(base, &run);
                t.advice.insert(run.id, r.clone());
                references.push(r);
            }
            let note = Reflection {
                schema_version: 1,
                trial: t.id.clone(),
                at: at(),
                text: format!("saved reflection {revision}"),
            };
            note.validate().unwrap();
            let note = put(base, &note);
            t.reflections.push(note.clone());
            references.push(note.clone());
            t.validate().expect("FIXTURE trial");
            let r = put(base, &t);
            references.push(r.clone());
            if revision == 1 {
                old_payloads.extend([note, r.clone()]);
            }
            previous = Some(r.clone());
            head = Some(r);
        }
        let mut peer = trial(2, original);
        peer.trashed_at = Some(at());
        let peer = put(base, &peer);
        references.push(peer.clone());
        let document = root(&[(1, head.unwrap(), 1), (2, peer, 2)], 2, 3);
        let r = RootRef::new(put_bytes(
            base,
            &serde_json::to_vec_pretty(&document).unwrap(),
        ));
        references.push(r.as_blob().clone());
        (r, refs(references), old_payloads)
    }

    #[test]
    fn h02_all_versions_reflections_running_sending_unknown_cancelled_and_head_trash_are_preserved()
    {
        let f = Fixture::new();
        let (incoming, expected, _) = rich_history(&f.source);
        let p = f.plan(Some(&incoming), 1_000_000).unwrap();
        assert_eq!(p.next(), Some(&incoming));
        assert_eq!(p.incoming_objects(), expected);
        assert_eq!(p.missing_objects(), expected);
        assert_eq!(p.quota().added_object_bytes, bytes(&expected));
        assert_diff(&p, [0, 2, 2, 0, 1, 1], &[id(1), id(2)], &[]);
        let raw = put_bytes(&f.storage.dir, b"another synthetic original");
        let mut current_trial = trial(3, raw);
        current_trial.trashed_at = Some(at());
        let head = put(&f.storage.dir, &current_trial);
        let current = RootRef::new(put(&f.storage.dir, &root(&[(3, head, 1)], 1, 2)));
        f.current(Some(&current));
        let p = f.plan(Some(&incoming), 1_000_000).unwrap();
        assert_diff(&p, [1, 2, 3, 1, 1, 2], &[id(1), id(2)], &[]);
        let mut missing = expected.clone();
        missing.push(p.next().unwrap().as_blob().clone());
        assert_eq!(p.missing_objects(), refs(missing));
        // Current and incoming have the same two heads: old trash remains excluded.
        for r in &expected {
            put_bytes(
                &f.storage.dir,
                &fs::read(object_path(&f.source, r)).unwrap(),
            );
        }
        f.current(Some(&incoming));
        let p = f.plan(Some(&incoming), 1_000_000).unwrap();
        assert_diff(&p, [2, 2, 2, 1, 1, 1], &[], &[id(1), id(2)]);
        assert!(p.missing_objects().is_empty());
        assert!(p.merged_bytes().is_none());
    }

    #[test]
    fn h02_each_old_result_reflection_and_previous_revision_is_required_and_retry_is_readonly() {
        let f = Fixture::new();
        let (incoming, expected, old) = rich_history(&f.source);
        for r in old {
            let path = object_path(&f.source, &r);
            let saved = fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            reject(
                f.plan(Some(&incoming), 1_000_000),
                HistoryErrorKind::MissingObject,
            );
            fs::write(&path, vec![b'X'; saved.len()]).unwrap();
            reject(
                f.plan(Some(&incoming), 1_000_000),
                HistoryErrorKind::DamagedObject,
            );
            fs::write(&path, saved).unwrap();
            assert_eq!(
                f.plan(Some(&incoming), 1_000_000)
                    .unwrap()
                    .incoming_objects(),
                expected
            );
        }
    }

    #[test]
    fn h04_projected_warning_uses_added_bytes_without_overwriting_before_warning() {
        let f = Fixture::new();
        let r = RootRef::new(put(&f.source, &root(&[], 0, 1)));
        let limit = r.as_blob().bytes * 5;
        fs::create_dir_all(f.storage.dir.join("audio-history/work")).unwrap();
        for (retained, warning) in [
            (r.as_blob().bytes * 3 - 1, false),
            (r.as_blob().bytes * 3, true),
        ] {
            fs::write(
                f.storage.dir.join("audio-history/work/retained"),
                vec![b'x'; retained as usize],
            )
            .unwrap();
            let p = f.plan(Some(&r), limit).unwrap();
            assert!(!p.quota().before.warning);
            assert_eq!(p.projected_warning(), warning);
        }
    }
}
