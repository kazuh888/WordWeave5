use super::{
    export_v2::{bounded_deck, bounded_progress_snapshot},
    v2::{read_v2_file, RestoreSourceParts},
    BackupOmissions, Limits, Manifest, Prepared, RestoreSummary,
};
use crate::{
    assets::{sha256, validate_asset_bytes, AssetRef},
    audio_history::{
        plan_restore_history_under_guard, read_backup_object, verify_backup_history, BlobRef,
        HistoryLimits, HistoryQuota, RestoreHistoryPlan, RootRef, Sha256,
    },
    commit::{
        capture_restore_base_under_guard, check_history_restore_sizes_under_guard,
        save_history_restore_under_guard, RestoreBase, RestoreMetadataSizes, RestoreMetadataStamp,
    },
    model::{self, Entry, Example, Replacement},
    store::{
        acquire_progress_write, observe_restore_target_under_guard, Progress, ProgressGateError,
        ProgressWriteGuard, RestoreTarget, Storage,
    },
};
use serde::{
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    path::{Path, PathBuf},
};

const CHANGED: &str = "復元の確認対象が変化しました。再確認してください。";
const INVALID: &str = "復元するバックアップの内容が不正です。";
const SIZE_ERROR: &str = "復元するデータの容量が上限を超えています。";
const MARKER: &str = "learning-backup.json";

#[derive(PartialEq, Eq)]
enum SourceFormat {
    V1,
    V2,
}

pub(super) struct SourceSeal {
    format: SourceFormat,
    original_path: PathBuf,
    absolute_path: PathBuf,
    marker: RestoreMetadataStamp,
    deck: RestoreMetadataStamp,
    progress: RestoreMetadataStamp,
    incoming: Option<RootRef>,
    omissions: Option<BackupOmissions>,
    limits: Limits,
}

impl SourceSeal {
    pub(super) fn is_legacy(&self) -> bool {
        self.format == SourceFormat::V1
    }

    fn matches(&self, other: &Self) -> bool {
        self.format == other.format
            && self.original_path.as_os_str() == other.original_path.as_os_str()
            && self.absolute_path == other.absolute_path
            && self.marker == other.marker
            && self.deck == other.deck
            && self.progress == other.progress
            && self.incoming == other.incoming
            && self.omissions == other.omissions
    }
}

pub(super) struct RestorePreview {
    pub(super) summary: RestoreSummary,
    source: SourceSeal,
    target_root: PathBuf,
    current_stamp: RestoreMetadataStamp,
    memory_stamp: RestoreMetadataStamp,
    sizes: RestoreMetadataSizes,
    history: RestoreHistoryPlan,
    media: Vec<MediaState>,
}

#[derive(PartialEq, Eq)]
struct MediaState {
    reference: AssetRef,
    present: bool,
    import: bool,
}

enum RestoreEvent<'a> {
    Prepared,
    PreviewReady,
    BeforeStage,
    AfterHistory(&'a BlobRef),
    AfterMedia(&'a AssetRef),
    BeforeMemory,
    AfterMemory,
    BeforeCommit,
}

enum CapacityPhase {
    Preview,
    BeforeStage,
}

pub(super) fn prepare(path: PathBuf, limits: Limits) -> Result<Prepared, String> {
    prepare_with_observer(path, limits, &mut |_| Ok(()))
}

fn prepare_with_observer<O>(
    path: PathBuf,
    limits: Limits,
    observer: &mut O,
) -> Result<Prepared, String>
where
    O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>,
{
    let absolute = std::path::absolute(&path).map_err(|error| error.to_string())?;
    let prepared = read_source(path, absolute, limits)?;
    let observed = observer(RestoreEvent::Prepared);
    // A callback error never bypasses the source's full post-check.
    drop(recheck_source_bytes(&prepared)?);
    observed?;
    Ok(prepared)
}

// Inspect version without losing duplicate object fields or changing the
// legacy decoder's positional-array and unknown-field acceptance.
struct ManifestVersion(u32);

impl<'de> Deserialize<'de> for ManifestVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct VersionVisitor;
        impl<'de> Visitor<'de> for VersionVisitor {
            type Value = ManifestVersion;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a backup manifest object or legacy sequence")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut version = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "version" {
                        if version.is_some() {
                            return Err(serde::de::Error::duplicate_field("version"));
                        }
                        version = Some(map.next_value::<u32>()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                version
                    .map(ManifestVersion)
                    .ok_or_else(|| serde::de::Error::missing_field("version"))
            }

            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                let version = seq
                    .next_element::<u32>()?
                    .ok_or_else(|| serde::de::Error::custom(INVALID))?;
                if version != 1 {
                    return Err(serde::de::Error::custom(INVALID));
                }
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(ManifestVersion(version))
            }
        }
        deserializer.deserialize_any(VersionVisitor)
    }
}

fn stamp(bytes: &[u8]) -> Result<RestoreMetadataStamp, String> {
    Ok(RestoreMetadataStamp {
        sha256: Sha256::parse(&sha256(bytes)?).map_err(|_| INVALID.to_owned())?,
        bytes: u64::try_from(bytes.len()).map_err(|_| SIZE_ERROR.to_owned())?,
    })
}

fn file_stamp(path: &Path, limit: u64) -> Result<RestoreMetadataStamp, String> {
    stamp(&read_v2_file(path, limit)?)
}

fn read_source(path: PathBuf, absolute: PathBuf, limits: Limits) -> Result<Prepared, String> {
    let marker_bytes = read_v2_file(&absolute.join(MARKER), limits.manifest)?;
    let marker = stamp(&marker_bytes)?;
    let ManifestVersion(version) =
        serde_json::from_slice(&marker_bytes).map_err(|error| error.to_string())?;
    match version {
        1 => {
            let manifest: Manifest =
                serde_json::from_slice(&marker_bytes).map_err(|error| error.to_string())?;
            drop(marker_bytes);
            let deck_bytes = read_v2_file(&absolute.join("custom.tsv"), crate::commit::DECK_LIMIT)?;
            let deck_stamp = stamp(&deck_bytes)?;
            if deck_stamp.sha256.as_str() != manifest.deck_sha256 {
                return Err(INVALID.into());
            }
            let deck = model::parse_deck(
                std::str::from_utf8(&deck_bytes).map_err(|error| error.to_string())?,
            )?;
            drop(deck_bytes);
            let progress_bytes = read_v2_file(&absolute.join("progress.json"), limits.progress)?;
            let progress_stamp = stamp(&progress_bytes)?;
            if progress_stamp.sha256.as_str() != manifest.progress_sha256 {
                return Err(INVALID.into());
            }
            let progress: Progress =
                serde_json::from_slice(&progress_bytes).map_err(|error| error.to_string())?;
            drop(progress_bytes);
            progress.validate()?;
            if progress.audio_history.is_some() {
                return Err("音声履歴を含むv1バックアップは復元できません。".into());
            }
            for reference in &manifest.assets {
                drop(read_source_media(&absolute, reference)?);
            }
            for reference in super::referenced_assets(&progress) {
                drop(read_source_media(&absolute, reference?)?);
            }
            Ok(Prepared {
                source: SourceSeal {
                    format: SourceFormat::V1,
                    original_path: path.clone(),
                    absolute_path: absolute,
                    marker,
                    deck: deck_stamp,
                    progress: progress_stamp,
                    incoming: None,
                    omissions: None,
                    limits,
                },
                path,
                deck,
                progress,
                assets: manifest.assets,
                preview: None,
            })
        }
        2 => {
            drop(marker_bytes);
            let RestoreSourceParts {
                source,
                manifest_sha256,
                deck_sha256,
                progress_sha256,
                deck,
                progress,
                history,
                assets,
                omissions,
            } = super::verify_v2(absolute)?.into_restore_parts();
            let final_marker = file_stamp(&source.join(MARKER), limits.manifest)?;
            let deck_stamp = file_stamp(&source.join("custom.tsv"), crate::commit::DECK_LIMIT)?;
            let progress_stamp = file_stamp(&source.join("progress.json"), limits.progress)?;
            if marker != final_marker
                || marker.sha256.as_str() != manifest_sha256
                || deck_stamp.sha256.as_str() != deck_sha256
                || progress_stamp.sha256.as_str() != progress_sha256
            {
                return Err(CHANGED.into());
            }
            Ok(Prepared {
                source: SourceSeal {
                    format: SourceFormat::V2,
                    original_path: path.clone(),
                    absolute_path: source,
                    marker,
                    deck: deck_stamp,
                    progress: progress_stamp,
                    incoming: history.reference().cloned(),
                    omissions: Some(omissions),
                    limits,
                },
                path,
                deck,
                progress,
                assets,
                preview: None,
            })
        }
        _ => Err("バックアップ形式が未対応です。".into()),
    }
}

fn read_source_media(source: &Path, reference: &AssetRef) -> Result<Vec<u8>, String> {
    reference.validate()?;
    let bytes = read_v2_file(
        &source.join("assets").join(reference.filename()),
        reference.bytes,
    )?;
    validate_asset_bytes(reference, &bytes)?;
    Ok(bytes)
}

fn progress_stamp(progress: &Progress) -> Result<RestoreMetadataStamp, String> {
    let bytes = bounded_progress_snapshot(
        progress,
        progress.audio_history.as_ref(),
        crate::commit::PROGRESS_LIMIT,
    )?;
    // Count bounded fields before the existing validator allocates subfields.
    progress.validate()?;
    stamp(&bytes)
}

fn recheck_source_bytes(prepared: &Prepared) -> Result<Prepared, String> {
    let source = &prepared.source;
    if prepared.path.as_os_str() != source.original_path.as_os_str() {
        return Err(CHANGED.into());
    }
    let fresh = read_source(
        source.original_path.clone(),
        source.absolute_path.clone(),
        source.limits,
    )?;
    if !source.matches(&fresh.source) || prepared.assets != fresh.assets {
        return Err(CHANGED.into());
    }
    Ok(fresh)
}

fn recheck_source(prepared: &Prepared) -> Result<Prepared, String> {
    let fresh = recheck_source_bytes(prepared)?;
    // Public fields can change after prepare returns. Only preview/new apply
    // need this normalized output bound; prepare seals the exact source bytes
    // and fully revalidates its closure without rejecting a legal v1 raw input.
    if !entries_equal(&prepared.deck, &fresh.deck)
        || progress_stamp(&prepared.progress)? != progress_stamp(&fresh.progress)?
    {
        return Err(CHANGED.into());
    }
    Ok(fresh)
}

// This entry does not preview or change the generic v1 raw-input contract.
#[cfg(feature = "early-trial")]
pub(super) fn recheck_trial_v1(prepared: &Prepared) -> Result<PathBuf, String> {
    if prepared.preview.is_some()
        || !prepared.source.is_legacy()
        || prepared.progress.audio_history.is_some()
    {
        return Err("試用版では音声履歴のない旧形式のバックアップだけを復元できます。".into());
    }
    let fresh = recheck_source(prepared)?;
    if !fresh.source.is_legacy() || fresh.progress.audio_history.is_some() {
        return Err(CHANGED.into());
    }
    Ok(fresh.source.absolute_path)
}

// TSV deliberately normalizes whitespace; it cannot seal public Entry fields.
fn entries_equal(left: &[Entry], right: &[Entry]) -> bool {
    fn entry_fields(entry: &Entry) -> ([&str; 14], &[String], &[Replacement], &[Example]) {
        let Entry {
            id,
            base,
            meaning,
            level,
            business,
            elevated,
            register,
            usage,
            context,
            example,
            translation,
            answers,
            question,
            explanation,
            tag,
            replacements,
            examples,
        } = entry;
        (
            [
                id,
                base,
                meaning,
                level,
                business,
                elevated,
                register,
                usage,
                context,
                example,
                translation,
                question,
                explanation,
                tag,
            ],
            answers,
            replacements,
            examples,
        )
    }
    fn replacement_fields(value: &Replacement) -> (&str, &str, &str) {
        let Replacement {
            phrase,
            meaning,
            conditions,
        } = value;
        (phrase, meaning, conditions)
    }
    fn example_fields(value: &Example) -> (&str, &str, &str) {
        let Example {
            english,
            japanese,
            note,
        } = value;
        (english, japanese, note)
    }
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            let (lf, la, lr, le) = entry_fields(left);
            let (rf, ra, rr, re) = entry_fields(right);
            lf == rf
                && la == ra
                && lr.len() == rr.len()
                && lr
                    .iter()
                    .map(replacement_fields)
                    .eq(rr.iter().map(replacement_fields))
                && le.len() == re.len()
                && le
                    .iter()
                    .map(example_fields)
                    .eq(re.iter().map(example_fields))
        })
}

pub(super) fn preview(
    prepared: Prepared,
    storage: &Storage,
    current: &Progress,
) -> Result<Prepared, String> {
    preview_with_hooks(prepared, storage, current, &mut |_| Ok(()), &mut |_, n| {
        Ok(n)
    })
}

fn preview_with_hooks<O, Q>(
    mut prepared: Prepared,
    storage: &Storage,
    current: &Progress,
    observer: &mut O,
    capacity: &mut Q,
) -> Result<Prepared, String>
where
    O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>,
    Q: FnMut(CapacityPhase, u64) -> Result<u64, String>,
{
    let guard = acquire_progress_write().map_err(ProgressGateError::message)?;
    // Target comes first: Base/P-H must never read through a changed relative
    // root, a renamed live lock, or a replacement target directory.
    let target = observe_restore_target_under_guard(storage, &guard)?;
    target.recheck()?;
    let captured = capture_restore_base_under_guard(storage, &guard);
    target.recheck()?;
    let base = captured?;
    let plan = build_plan(&prepared, storage, current, &guard, &base, &target)?;
    let actual = target.available_bytes()?;
    let mapped = capacity(CapacityPhase::Preview, actual);
    target.recheck()?;
    if mapped? < plan.summary.disk_upper_bytes {
        return Err("復元に必要な空き容量が不足しています。".into());
    }
    let observed = observer(RestoreEvent::PreviewReady);
    target.recheck()?;
    let checked = build_plan(&prepared, storage, current, &guard, &base, &target)?;
    if !plans_equal(&plan, &checked) {
        return Err(CHANGED.into());
    }
    observed?;
    prepared.preview = Some(plan);
    // All borrowed tokens, raw metadata and generated memory bytes end here.
    Ok(prepared)
}

pub(super) fn apply(
    prepared: Prepared,
    storage: &Storage,
    current: &Progress,
) -> Result<(Vec<Entry>, Progress), String> {
    apply_with_hooks(
        prepared,
        storage,
        current,
        &mut |_| Ok(()),
        &mut |_, n| Ok(n),
        save_history_restore_under_guard,
    )
}

fn apply_with_hooks<O, Q, C>(
    prepared: Prepared,
    storage: &Storage,
    current: &Progress,
    observer: &mut O,
    capacity: &mut Q,
    commit: C,
) -> Result<(Vec<Entry>, Progress), String>
where
    O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>,
    Q: FnMut(CapacityPhase, u64) -> Result<u64, String>,
    C: FnOnce(&RestoreBase<'_, '_>, &str, &Progress, Option<&RootRef>) -> Result<Progress, String>,
{
    let preview = prepared
        .preview
        .as_ref()
        .ok_or_else(|| "復元前に差分を確認してください。".to_owned())?;
    let guard = acquire_progress_write().map_err(ProgressGateError::message)?;
    let mut target = observe_restore_target_under_guard(storage, &guard)?;
    let base = recheck_with_target(&target, || {
        capture_restore_base_under_guard(storage, &guard)
    })?;
    let plan = build_plan(&prepared, storage, current, &guard, &base, &target)?;
    // Retained garbage and free space are measured anew, but roots, missing
    // refs, media states and every metadata/memory byte remain the approved plan.
    if !plan_data_equal(preview, &plan) {
        return Err(CHANGED.into());
    }
    let state = ApplyState {
        prepared: &prepared,
        current,
        plan: &plan,
        base: &base,
        deck: String::from_utf8(bounded_deck(&prepared.deck)?)
            .map_err(|error| error.to_string())?,
        candidate: restore_candidate(prepared.progress.clone(), plan.history.next(), current)?,
    };
    let memory = restore_memory_bytes(current, &base)?;
    if stamp(&memory)? != plan.memory_stamp {
        return Err(CHANGED.into());
    }

    let observed = observer(RestoreEvent::BeforeStage);
    target.recheck()?;
    let checked = build_plan(&prepared, storage, current, &guard, &base, &target)?;
    if !plan_data_equal(&plan, &checked) {
        return Err(CHANGED.into());
    }
    let required = checked.summary.disk_upper_bytes;
    drop(checked);
    let actual = target.available_bytes()?;
    let mapped = capacity(CapacityPhase::BeforeStage, actual);
    target.recheck()?;
    if mapped? < required {
        return Err("復元に必要な空き容量が不足しています。".into());
    }
    observed?;

    let missing: BTreeSet<_> = plan
        .history
        .missing_objects()
        .iter()
        .map(|reference| &reference.sha256)
        .collect();
    let merged = plan
        .history
        .merged_bytes()
        .and_then(|_| plan.history.next().map(RootRef::as_blob));
    for reference in plan.history.incoming_objects() {
        if !missing.contains(&reference.sha256) || merged == Some(reference) {
            continue;
        }
        let bytes = recheck_with_target(&target, || {
            read_history_object(&plan.source.absolute_path, reference)
        })?;
        target.publish_history(reference, &bytes)?;
        let observed = observer(RestoreEvent::AfterHistory(reference));
        state.recheck_history(&target, reference, &bytes, true)?;
        observed?;
    }
    // The generated union root is not a source object and is always last.
    if let (Some(reference), Some(bytes)) = (merged, plan.history.merged_bytes()) {
        if missing.contains(&reference.sha256) {
            target.publish_history(reference, bytes)?;
            let observed = observer(RestoreEvent::AfterHistory(reference));
            state.recheck_history(&target, reference, bytes, false)?;
            observed?;
        }
    }
    for media in &plan.media {
        if media.present || !media.import {
            continue;
        }
        let bytes = recheck_with_target(&target, || {
            read_source_media(&plan.source.absolute_path, &media.reference)
        })?;
        target.publish_media(&media.reference, &bytes)?;
        let observed = observer(RestoreEvent::AfterMedia(&media.reference));
        state.recheck_media(&target, &media.reference, &bytes)?;
        observed?;
    }

    let observed = observer(RestoreEvent::BeforeMemory);
    state.recheck_staged(&target, None)?;
    observed?;
    target.preserve_memory(&memory)?;
    let observed = observer(RestoreEvent::AfterMemory);
    state.recheck_staged(&target, Some(&memory))?;
    observed?;
    let observed = observer(RestoreEvent::BeforeCommit);
    state.recheck_staged(&target, Some(&memory))?;
    observed?;
    // No P callback, rollback or cleanup is allowed after this handoff. R owns
    // pending publication, known/unknown failure and recovery from here on.
    let saved = commit(
        &base,
        &state.deck,
        &state.candidate,
        plan.source.incoming.as_ref(),
    )?;
    Ok((prepared.deck, saved))
}

fn recheck_with_target<T>(
    target: &RestoreTarget<'_, '_>,
    check: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    target.recheck()?;
    let checked = check();
    target.recheck()?;
    checked
}

fn read_history_object(source: &Path, reference: &BlobRef) -> Result<Vec<u8>, String> {
    read_backup_object(source, reference)
        .map_err(|error| format!("復元する音声履歴を確認できません（{:?}）。", error.kind))
}

fn restore_memory_bytes(current: &Progress, base: &RestoreBase<'_, '_>) -> Result<Vec<u8>, String> {
    // Share the bounded snapshot serializer with preview; current's possibly
    // stale root never becomes the memory recovery root.
    bounded_progress_snapshot(current, base.history_root(), crate::commit::PROGRESS_LIMIT)
}

fn restore_candidate(
    mut progress: Progress,
    next: Option<&RootRef>,
    current: &Progress,
) -> Result<Progress, String> {
    progress.audio_history = next.cloned();
    for (day, used) in &current.ai_calls {
        let stored = progress.ai_calls.entry(day.clone()).or_default();
        *stored = (*stored).max(*used);
    }
    // Bound subfields before P-M's validator allocates its temporary values.
    drop(bounded_progress_snapshot(
        &progress,
        progress.audio_history.as_ref(),
        crate::commit::PROGRESS_LIMIT,
    )?);
    Ok(progress)
}

struct ApplyState<'p, 's, 'g> {
    prepared: &'p Prepared,
    current: &'p Progress,
    plan: &'p RestorePreview,
    base: &'p RestoreBase<'s, 'g>,
    deck: String,
    candidate: Progress,
}

impl ApplyState<'_, '_, '_> {
    fn recheck_current(&self) -> Result<(), String> {
        if progress_stamp(self.current)? != self.plan.current_stamp {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn recheck_sizes(&self) -> Result<(), String> {
        // P-M also performs the original RestoreBase's exact-byte CAS and
        // pending/guard check; metadata digests alone are not that authority.
        let sizes = check_history_restore_sizes_under_guard(
            self.base,
            &self.deck,
            &self.candidate,
            self.plan.source.incoming.as_ref(),
        )?;
        if sizes != self.plan.sizes {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn recheck_metadata(&self) -> Result<(), String> {
        let source = &self.plan.source;
        if file_stamp(&source.absolute_path.join(MARKER), source.limits.manifest)? != source.marker
            || file_stamp(
                &source.absolute_path.join("custom.tsv"),
                crate::commit::DECK_LIMIT,
            )? != source.deck
            || file_stamp(
                &source.absolute_path.join("progress.json"),
                source.limits.progress,
            )? != source.progress
        {
            return Err(CHANGED.into());
        }
        self.recheck_current()?;
        self.recheck_sizes()
    }

    fn recheck_history(
        &self,
        target: &RestoreTarget<'_, '_>,
        reference: &BlobRef,
        expected: &[u8],
        from_source: bool,
    ) -> Result<(), String> {
        recheck_with_target(target, || {
            self.recheck_metadata()?;
            if from_source
                && read_history_object(&self.plan.source.absolute_path, reference)? != expected
            {
                return Err(CHANGED.into());
            }
            if read_history_object(&self.plan.target_root, reference)? != expected {
                return Err(CHANGED.into());
            }
            Ok(())
        })
    }

    fn recheck_media(
        &self,
        target: &RestoreTarget<'_, '_>,
        reference: &AssetRef,
        expected: &[u8],
    ) -> Result<(), String> {
        recheck_with_target(target, || {
            self.recheck_metadata()?;
            if read_source_media(&self.plan.source.absolute_path, reference)? != expected
                || !target.check_media(reference, expected)?
            {
                return Err(CHANGED.into());
            }
            Ok(())
        })
    }

    fn recheck_staged(
        &self,
        target: &RestoreTarget<'_, '_>,
        memory: Option<&[u8]>,
    ) -> Result<(), String> {
        recheck_with_target(target, || {
            drop(recheck_source(self.prepared)?);
            self.recheck_current()?;
            let snapshot = verify_backup_history(
                &self.plan.target_root,
                self.plan.history.next(),
                HistoryLimits {
                    max_nodes: HistoryLimits::v1().max_nodes,
                    max_total_bytes: u64::MAX,
                },
            )
            .map_err(|error| format!("復元する音声履歴を確認できません（{:?}）。", error.kind))?;
            let verified: BTreeMap<_, _> = snapshot
                .closure()
                .objects
                .iter()
                .map(|reference| (&reference.sha256, reference.bytes))
                .collect();
            // Next verifies shared payloads once. The old/incoming root
            // documents can be absent from Next's closure but must survive too.
            for reference in self
                .plan
                .history
                .incoming_objects()
                .iter()
                .chain(self.plan.history.base().map(RootRef::as_blob))
            {
                match verified.get(&reference.sha256) {
                    Some(bytes) if *bytes == reference.bytes => {}
                    Some(_) => return Err(CHANGED.into()),
                    None => drop(read_history_object(&self.plan.target_root, reference)?),
                }
            }
            for media in &self.plan.media {
                let bytes = read_source_media(&self.plan.source.absolute_path, &media.reference)?;
                if !target.check_media(&media.reference, &bytes)? {
                    return Err(CHANGED.into());
                }
            }
            if let Some(bytes) = memory {
                target.recheck_memory(bytes)?;
            }
            self.recheck_sizes()
        })
    }
}

fn checked_disk_upper(parts: [u64; 7]) -> Result<u64, String> {
    parts.into_iter().try_fold(0u64, |sum, part| {
        sum.checked_add(part).ok_or_else(|| SIZE_ERROR.to_owned())
    })
}

fn build_plan(
    prepared: &Prepared,
    storage: &Storage,
    current: &Progress,
    guard: &ProgressWriteGuard,
    base: &RestoreBase<'_, '_>,
    target: &RestoreTarget<'_, '_>,
) -> Result<RestorePreview, String> {
    target.recheck()?;
    let result = (|| {
        let fresh = recheck_source(prepared)?;
        let current_stamp = progress_stamp(current)?;
        let history = plan_restore_history_under_guard(
            storage,
            guard,
            &fresh.source.absolute_path,
            fresh.source.incoming.as_ref(),
            HistoryQuota::v1(),
        )
        .map_err(|error| format!("復元する音声履歴を確認できません（{:?}）。", error.kind))?;
        if history.base() != base.history_root() {
            return Err(CHANGED.into());
        }
        let media = plan_media(&fresh, target)?;
        let memory_stamp = stamp(&restore_memory_bytes(current, base)?)?;
        let deck =
            String::from_utf8(bounded_deck(&fresh.deck)?).map_err(|error| error.to_string())?;
        let candidate = restore_candidate(fresh.progress, history.next(), current)?;
        let sizes = check_history_restore_sizes_under_guard(
            base,
            &deck,
            &candidate,
            fresh.source.incoming.as_ref(),
        )?;
        let media_missing_bytes =
            media
                .iter()
                .filter(|m| m.import && !m.present)
                .try_fold(0u64, |sum, m| {
                    sum.checked_add(m.reference.bytes)
                        .ok_or_else(|| SIZE_ERROR.to_owned())
                })?;
        let disk_upper_bytes = checked_disk_upper([
            history.quota().added_object_bytes,
            media_missing_bytes,
            memory_stamp.bytes,
            sizes.migration_upper_bytes,
            sizes.intent_bytes,
            sizes.deck.bytes,
            sizes.progress.bytes,
        ])?;
        let old = match base.deck_text() {
            Some("") => Some(Vec::new()),
            Some(text) => Some(model::parse_deck(text)?),
            None => None,
        };
        let (added_ids, changed_ids, removed_ids) =
            deck_diff(old.as_deref().unwrap_or(&[]), &fresh.deck)?;
        let summary = RestoreSummary {
            old_deck_count: old.as_ref().map(Vec::len),
            new_deck_count: fresh.deck.len(),
            added_ids,
            changed_ids,
            removed_ids,
            history_added: history.diff().added().to_vec(),
            history_duplicates: history.diff().duplicates().to_vec(),
            history_next_count: history.diff().next_trials(),
            history_trash_count: history.diff().next_trash(),
            history_root_changed: history.base() != history.next(),
            media_count: media.iter().filter(|m| m.import).count(),
            media_missing_bytes,
            omissions: fresh.source.omissions.clone(),
            history_quota: history.quota().clone(),
            disk_upper_bytes,
        };
        Ok(RestorePreview {
            summary,
            source: fresh.source,
            target_root: std::path::absolute(&storage.dir).map_err(|error| error.to_string())?,
            current_stamp,
            memory_stamp,
            sizes,
            history,
            media,
        })
    })();
    // Prioritize target invalidation even when a source/metadata read failed.
    target.recheck()?;
    result
}

fn plan_media(
    prepared: &Prepared,
    target: &RestoreTarget<'_, '_>,
) -> Result<Vec<MediaState>, String> {
    let mut plan = Vec::new();
    let mut seen = HashMap::new();
    for (reference, import) in prepared
        .assets
        .iter()
        .map(|r| (Ok(r), true))
        .chain(super::referenced_assets(&prepared.progress).map(|r| (r, false)))
    {
        let reference = reference?;
        let key = (reference.id.clone(), reference.kind);
        if let Some(bytes) = seen.insert(key, reference.bytes) {
            if bytes != reference.bytes {
                return Err(INVALID.into());
            }
            continue;
        }
        let bytes = read_source_media(&prepared.source.absolute_path, reference)?;
        let present = target.check_media(reference, &bytes)?;
        if !import && !present {
            return Err("目録外の参照媒体が復元先にありません。".into());
        }
        plan.push(MediaState {
            reference: reference.clone(),
            present,
            import,
        });
    }
    Ok(plan)
}

fn deck_diff(
    old: &[Entry],
    new: &[Entry],
) -> Result<(Vec<String>, Vec<String>, Vec<String>), String> {
    fn rows(deck: &[Entry]) -> BTreeMap<&str, &Entry> {
        deck.iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect()
    }
    let old = rows(old);
    let new = rows(new);
    let added = new
        .keys()
        .filter(|id| !old.contains_key(**id))
        .map(|id| (*id).to_owned())
        .collect();
    let mut changed = Vec::new();
    for (&id, &entry) in &new {
        if let Some(&previous) = old.get(id) {
            // Release each pair of rows immediately; do not duplicate entire
            // old/new metadata as another map of serialized bytes.
            if bounded_deck(std::slice::from_ref(previous))?
                != bounded_deck(std::slice::from_ref(entry))?
            {
                changed.push(id.to_owned());
            }
        }
    }
    let removed = old
        .keys()
        .filter(|id| !new.contains_key(**id))
        .map(|id| (*id).to_owned())
        .collect();
    Ok((added, changed, removed))
}

fn plans_equal(left: &RestorePreview, right: &RestorePreview) -> bool {
    plan_data_equal(left, right)
        && left.summary == right.summary
        && left.history.quota() == right.history.quota()
        && left.history.projected_warning() == right.history.projected_warning()
}

fn plan_data_equal(left: &RestorePreview, right: &RestorePreview) -> bool {
    let lh = &left.history;
    let rh = &right.history;
    left.source.matches(&right.source)
        && left.target_root == right.target_root
        && left.current_stamp == right.current_stamp
        && left.memory_stamp == right.memory_stamp
        && left.sizes == right.sizes
        && left.media == right.media
        && left.summary.disk_upper_bytes == right.summary.disk_upper_bytes
        && lh.base() == rh.base()
        && lh.incoming() == rh.incoming()
        && lh.next() == rh.next()
        && lh.incoming_objects() == rh.incoming_objects()
        && lh.missing_objects() == rh.missing_objects()
        && lh.merged_bytes() == rh.merged_bytes()
        && lh.diff().added() == rh.diff().added()
        && lh.diff().duplicates() == rh.diff().duplicates()
        && lh.diff().current_trials() == rh.diff().current_trials()
        && lh.diff().incoming_trials() == rh.diff().incoming_trials()
        && lh.diff().next_trials() == rh.diff().next_trials()
        && lh.diff().current_trash() == rh.diff().current_trash()
        && lh.diff().incoming_trash() == rh.diff().incoming_trash()
        && lh.diff().next_trash() == rh.diff().next_trash()
}

// P-V author-owned section only. Production declarations belong above this marker.
#[cfg(all(test, windows))]
mod pv_tests {
    use super::*;
    use crate::{
        assets::{sha256, AssetKind, AssetRef, AssetStore},
        audio_history::{BlobRef, RootRef, Sha256},
        backup::{self, export_v2::bounded_progress_snapshot},
        model,
        store::{
            acquire_progress_write,
            i2_gate_tests::{tree, Temp},
            Progress, Storage,
        },
    };
    use serde_json::{json, Value};
    use std::{
        fs,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    const FAULT: &str = "P-V independent observer fault";
    const MARKER: &str = "learning-backup.json";

    // Reuse the existing isolated temp/ledger; only the finite subprocess driver
    // is local because CWD and progress-gate state are process-global.
    fn run(case: &str, body: impl FnOnce()) {
        if std::env::var("WW5_PV_LIB_CHILD").as_deref() == Ok(case) {
            body();
            return;
        }
        let temp = Temp::new();
        let log = temp.root.join("child.log");
        let out = fs::File::create(&log).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                format!("backup::restore_prepare::pv_tests::{case}"),
                "--exact".into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ])
            .env("WW5_PV_LIB_CHILD", case)
            .stdout(Stdio::from(out.try_clone().unwrap()))
            .stderr(Stdio::from(out))
            .spawn()
            .unwrap();
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                let output = fs::read_to_string(&log).unwrap();
                assert!(status.success(), "{case}: {output}");
                assert!(
                    output.contains("1 passed"),
                    "child filter must run one case: {output}"
                );
                break;
            }
            if start.elapsed() > Duration::from_secs(45) {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "{case}: bounded child timed out: {}",
                    fs::read_to_string(&log).unwrap()
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn deck() -> Vec<model::Entry> {
        let mut values = model::parse_deck(model::BUILTIN_DECK).unwrap();
        values.truncate(2);
        values[0].meaning = "日本語 意味".into();
        values
    }
    fn history(base: &Path) -> RootRef {
        let bytes = br#"{"schema_version":1,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}}"#;
        let reference = BlobRef {
            sha256: Sha256::parse(&sha256(bytes).unwrap()).unwrap(),
            bytes: bytes.len() as u64,
        };
        fs::create_dir_all(base.join("audio-history/assets")).unwrap();
        fs::write(
            base.join("audio-history/assets")
                .join(format!("{}.bin", reference.sha256.as_str())),
            bytes,
        )
        .unwrap();
        RootRef::new(reference)
    }
    struct Fixture {
        storage: Storage,
        temp: Temp,
        source: PathBuf,
        manifest: Value,
        source_progress: Progress,
        current: Progress,
        version: u64,
    }
    impl Fixture {
        fn new(version: u64) -> Self {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("target")).unwrap();
            let source = temp.root.join("source");
            fs::create_dir(&source).unwrap();
            let text = model::deck_text(&deck());
            fs::write(source.join("custom.tsv"), &text).unwrap();
            fs::write(storage.dir.join("custom.tsv"), &text).unwrap();
            fs::write(
                storage.dir.join("progress.json"),
                serde_json::to_vec_pretty(&Progress::default()).unwrap(),
            )
            .unwrap();
            let mut current = Progress::default();
            current
                .japanese_drafts
                .insert("draft".into(), "未保存の日本語\r\n\t\\\"原稿".into());
            current.ai_calls.insert("2026-12-15".into(), 8);
            current.ai_calls.insert("2026-12-13".into(), 1);
            let mut source_progress = Progress::default();
            source_progress
                .japanese_drafts
                .insert("saved".into(), "保存済み日本語".into());
            source_progress.ai_calls.insert("2026-12-15".into(), 2);
            source_progress.ai_calls.insert("2026-12-14".into(), 4);
            let mut manifest = json!({"version":version,"deck_sha256":sha256(text.as_bytes()).unwrap(),"progress_sha256":"","assets":[]});
            if version == 2 {
                manifest["history"] = json!({"root":null,"objects":[]});
                manifest["omissions"] = json!({"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}});
            }
            let mut fixture = Self {
                storage,
                temp,
                source,
                manifest,
                source_progress,
                current,
                version,
            };
            fixture.sync();
            model::parse_deck(&fs::read_to_string(fixture.source.join("custom.tsv")).unwrap())
                .expect("independent deck fixture validation");
            serde_json::from_slice::<Progress>(
                &fs::read(fixture.source.join("progress.json")).unwrap(),
            )
            .unwrap()
            .validate()
            .expect("independent Progress fixture validation");
            if version == 2 {
                backup::verify_v2(fixture.source.clone())
                    .expect("existing V3 accepts the independent bundle");
            }
            fixture
        }
        fn sync(&mut self) {
            let mut progress = serde_json::to_value(&self.source_progress).unwrap();
            if self.version == 1 {
                progress["version"] = json!(1);
                progress.as_object_mut().unwrap().remove("audio_history");
            }
            let bytes = serde_json::to_vec(&progress).unwrap();
            self.manifest["progress_sha256"] = json!(sha256(&bytes).unwrap());
            fs::write(self.source.join("progress.json"), bytes).unwrap();
            self.marker();
        }
        fn marker(&self) {
            fs::write(
                self.source.join(MARKER),
                serde_json::to_vec(&self.manifest).unwrap(),
            )
            .unwrap();
        }
        fn prepared(&self) -> backup::Prepared {
            if self.version == 2 {
                backup::verify_v2(self.source.clone())
                    .expect("existing V3 accepts updated source fixture");
            }
            backup::prepare(self.source.clone()).expect("valid source fixture")
        }
        fn media(&mut self, kind: AssetKind, bytes: &[u8]) -> AssetRef {
            let reference = AssetStore::new(self.source.clone())
                .put(kind, bytes)
                .unwrap();
            self.manifest["assets"]
                .as_array_mut()
                .unwrap()
                .push(json!(reference));
            self.marker();
            reference
        }
        fn disk_expected(
            &self,
            candidate: &Progress,
            memory: &Progress,
            history_added: u64,
            media: u64,
        ) -> u64 {
            // Independent wire oracle: no P-M, production formatter, or capacity helper.
            let old_deck = fs::read_to_string(self.storage.dir.join("custom.tsv")).ok();
            let old_progress = fs::read_to_string(self.storage.dir.join("progress.json")).ok();
            let old: Option<Value> = old_progress
                .as_ref()
                .map(|s| serde_json::from_str(s).unwrap());
            let next_deck = model::deck_text(&deck());
            let next_progress = serde_json::to_string_pretty(candidate).unwrap();
            let intent = json!({"version":2,"kind":"history_restore", "transaction": {
                "old_deck":old_deck,"old_progress":old_progress,"deck":next_deck,"progress":next_progress
            },"history":{"base":old.as_ref().and_then(|p|p.get("audio_history")).cloned().unwrap_or(Value::Null),
                "incoming":self.source_progress.audio_history,"next":candidate.audio_history}});
            let migration = old
                .as_ref()
                .filter(|p| p["version"] == 1)
                .map_or(0, |_| old_progress.as_ref().unwrap().len() as u64);
            history_added
                + media
                + serde_json::to_vec_pretty(memory).unwrap().len() as u64
                + migration
                + serde_json::to_vec(&intent).unwrap().len() as u64
                + next_deck.len() as u64
                + next_progress.len() as u64
        }
        fn candidate(&self, root: Option<RootRef>) -> Progress {
            let mut candidate = self.source_progress.clone();
            candidate.audio_history = root;
            candidate.ai_calls = std::collections::BTreeMap::from([
                ("2026-12-13".into(), 1),
                ("2026-12-14".into(), 4),
                ("2026-12-15".into(), 8),
            ]);
            candidate
        }
    }
    fn stamp(actual: &crate::commit::RestoreMetadataStamp, expected: &[u8]) {
        assert_eq!(actual.bytes, expected.len() as u64);
        assert_eq!(actual.sha256.as_str(), sha256(expected).unwrap());
    }
    fn preview(f: &Fixture) -> backup::Prepared {
        preview_with_hooks(
            f.prepared(),
            &f.storage,
            &f.current,
            &mut |_| Ok(()),
            &mut |phase, bytes| {
                assert!(matches!(phase, CapacityPhase::Preview));
                assert!(bytes > 0, "real capacity must be acquired first");
                Ok(bytes)
            },
        )
        .expect("valid preview fixture")
    }

    #[test]
    fn pv01_prepare_observer_ok_err_and_metadata_media_changes_recheck() {
        run(
            "pv01_prepare_observer_ok_err_and_metadata_media_changes_recheck",
            || {
                for error in [false, true] {
                    for change in [
                        "none",
                        MARKER,
                        "custom.tsv",
                        "progress.json",
                        "media",
                        "history",
                    ] {
                        let mut f = Fixture::new(2);
                        let media = f.media(AssetKind::FileBlob, b"synthetic payload");
                        let root = history(&f.source);
                        f.source_progress.audio_history = Some(root.clone());
                        f.manifest["history"] = json!({"root":root,"objects":[root.as_blob()]});
                        f.sync();
                        let mut reached = 0;
                        let mut injected = None;
                        let result = prepare_with_observer(
                            f.source.clone(),
                            backup::DEFAULT_LIMITS,
                            &mut |event| {
                                assert!(matches!(event, RestoreEvent::Prepared));
                                reached += 1;
                                let path = match change {
                                    "none" => None,
                                    "media" => Some(
                                        f.source.join("assets").join(format!("{}.bin", media.id)),
                                    ),
                                    "history" => {
                                        Some(f.source.join("audio-history/assets").join(format!(
                                            "{}.bin",
                                            root.as_blob().sha256.as_str()
                                        )))
                                    }
                                    _ => Some(f.source.join(change)),
                                };
                                if let Some(path) = path {
                                    let mut bytes = fs::read(&path).unwrap();
                                    if change == "media" || change == "history" {
                                        bytes[0] ^= 1;
                                    } else {
                                        bytes.push(b' ');
                                    }
                                    fs::write(path, bytes).unwrap();
                                }
                                injected = Some(tree(&f.temp.root));
                                if error {
                                    Err(FAULT.into())
                                } else {
                                    Ok(())
                                }
                            },
                        );
                        assert_eq!(reached, 1, "fixture must reach Prepared");
                        if change != "none" {
                            assert_ne!(result.err().expect("source seal violation"), FAULT);
                        } else if error {
                            assert_eq!(result.err().unwrap(), FAULT);
                        } else {
                            assert!(result.is_ok());
                        }
                        assert_eq!(tree(&f.temp.root), injected.unwrap());
                    }
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv02_preview_observer_ok_err_rechecks_source_old_metadata_and_media() {
        run(
            "pv02_preview_observer_ok_err_rechecks_source_old_metadata_and_media",
            || {
                for error in [false, true] {
                    for change in [
                        "none",
                        "marker",
                        "source_progress",
                        "old_deck",
                        "old_progress",
                        "source_media",
                        "target_media",
                        "source_history",
                        "target_history",
                    ] {
                        let mut f = Fixture::new(2);
                        let media = f.media(AssetKind::FileBlob, b"synthetic payload");
                        AssetStore::new(f.storage.dir.clone())
                            .put(AssetKind::FileBlob, b"synthetic payload")
                            .unwrap();
                        let root = history(&f.source);
                        assert_eq!(history(&f.storage.dir), root);
                        f.source_progress.audio_history = Some(root.clone());
                        f.manifest["history"] = json!({"root":root,"objects":[root.as_blob()]});
                        f.sync();
                        fs::write(
                            f.storage.dir.join("progress.json"),
                            serde_json::to_vec_pretty(&Progress {
                                audio_history: Some(root.clone()),
                                ..Progress::default()
                            })
                            .unwrap(),
                        )
                        .unwrap();
                        let mut reached = 0;
                        let mut injected = None;
                        let result = preview_with_hooks(
                            f.prepared(),
                            &f.storage,
                            &f.current,
                            &mut |event| {
                                assert!(matches!(event, RestoreEvent::PreviewReady));
                                reached += 1;
                                let path = match change {
                                    "marker" => Some(f.source.join(MARKER)),
                                    "source_progress" => Some(f.source.join("progress.json")),
                                    "old_deck" => Some(f.storage.dir.join("custom.tsv")),
                                    "old_progress" => Some(f.storage.dir.join("progress.json")),
                                    "source_media" => Some(
                                        f.source.join("assets").join(format!("{}.bin", media.id)),
                                    ),
                                    "target_media" => Some(
                                        f.storage
                                            .dir
                                            .join("assets")
                                            .join(format!("{}.bin", media.id)),
                                    ),
                                    "source_history" => {
                                        Some(f.source.join("audio-history/assets").join(format!(
                                            "{}.bin",
                                            root.as_blob().sha256.as_str()
                                        )))
                                    }
                                    "target_history" => {
                                        Some(f.storage.dir.join("audio-history/assets").join(
                                            format!("{}.bin", root.as_blob().sha256.as_str()),
                                        ))
                                    }
                                    _ => None,
                                };
                                if let Some(path) = path {
                                    let mut bytes = fs::read(&path).unwrap();
                                    if change.ends_with("media") || change.ends_with("history") {
                                        bytes[0] ^= 1;
                                    } else {
                                        bytes.push(b' ');
                                    }
                                    fs::write(path, bytes).unwrap();
                                }
                                injected = Some(tree(&f.temp.root));
                                if error {
                                    Err(FAULT.into())
                                } else {
                                    Ok(())
                                }
                            },
                            &mut |_, bytes| Ok(bytes),
                        );
                        assert_eq!(reached, 1, "must reach complete preview plan");
                        if change != "none" {
                            assert_ne!(result.err().expect("seal violation"), FAULT);
                        } else if error {
                            assert_eq!(result.err().unwrap(), FAULT);
                        } else {
                            assert!(result.is_ok());
                        }
                        assert_eq!(tree(&f.temp.root), injected.unwrap());
                        drop(
                            acquire_progress_write()
                                .expect("rejected preview releases guard without blocking"),
                        );
                    }
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv03_preview_target_identity_recheck_precedes_observer_error_and_source_error() {
        run(
            "pv03_preview_target_identity_recheck_precedes_observer_error_and_source_error",
            || {
                for error in [false, true] {
                    let f = Fixture::new(2);
                    let backups = f.storage.dir.join("backups");
                    fs::create_dir(&backups).unwrap();
                    fs::write(backups.join("sentinel"), b"preserve").unwrap();
                    let mut injected = None;
                    let mut reached = 0;
                    let result = preview_with_hooks(
                        f.prepared(),
                        &f.storage,
                        &f.current,
                        &mut |event| {
                            assert!(matches!(event, RestoreEvent::PreviewReady));
                            reached += 1;
                            fs::rename(&backups, f.storage.dir.join("parked-backups"))
                                .expect("FIXTURE: real directory rename must succeed");
                            fs::create_dir(&backups).unwrap();
                            fs::write(backups.join("sentinel"), b"preserve").unwrap();
                            fs::write(
                                f.source.join(MARKER),
                                b"invalid source after identity change",
                            )
                            .unwrap();
                            injected = Some(tree(&f.temp.root));
                            if error {
                                Err(FAULT.into())
                            } else {
                                Ok(())
                            }
                        },
                        &mut |_, bytes| Ok(bytes),
                    );
                    assert_eq!(reached, 1);
                    let error = result.err().expect("changed target identity");
                    assert!(
                        error.contains("復元先"),
                        "target recheck must win before source/observer: {error}"
                    );
                    assert_eq!(tree(&f.temp.root), injected.unwrap());
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv04_capacity_equal_one_short_and_error_preserve_every_file() {
        run(
            "pv04_capacity_equal_one_short_and_error_preserve_every_file",
            || {
                for mode in [0, 1, 2] {
                    let f = Fixture::new(2);
                    let required = f.disk_expected(&f.candidate(None), &f.current, 0, 0);
                    let before = tree(&f.temp.root);
                    let mut q = 0;
                    let mut ready = 0;
                    let result = preview_with_hooks(
                        f.prepared(),
                        &f.storage,
                        &f.current,
                        &mut |event| {
                            assert!(matches!(event, RestoreEvent::PreviewReady));
                            ready += 1;
                            Ok(())
                        },
                        &mut |phase, actual| {
                            assert!(matches!(phase, CapacityPhase::Preview));
                            assert!(actual >= required, "fixture disk must have actual headroom");
                            q += 1;
                            match mode {
                                0 => Ok(required),
                                1 => Ok(required - 1),
                                _ => Err(FAULT.into()),
                            }
                        },
                    );
                    assert_eq!(q, 1);
                    assert_eq!(ready, usize::from(mode == 0));
                    if mode == 0 {
                        assert_eq!(
                            result
                                .unwrap()
                                .restore_summary()
                                .unwrap()
                                .disk_upper_bytes(),
                            required
                        );
                    } else if mode == 2 {
                        assert_eq!(result.err().unwrap(), FAULT);
                    } else {
                        assert!(result.is_err());
                    }
                    assert_eq!(tree(&f.temp.root), before);
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv05_capacity_ok_and_err_recheck_target_after_real_query() {
        run(
            "pv05_capacity_ok_and_err_recheck_target_after_real_query",
            || {
                for error in [false, true] {
                    let f = Fixture::new(2);
                    let backups = f.storage.dir.join("backups");
                    fs::create_dir(&backups).unwrap();
                    let mut injected = None;
                    let mut queries = 0;
                    let mut ready = 0;
                    let result = preview_with_hooks(
                        f.prepared(),
                        &f.storage,
                        &f.current,
                        &mut |_| {
                            ready += 1;
                            Ok(())
                        },
                        &mut |phase, actual| {
                            assert!(matches!(phase, CapacityPhase::Preview));
                            assert!(actual > 0);
                            queries += 1;
                            fs::rename(&backups, f.storage.dir.join("parked-backups"))
                                .expect("FIXTURE: real rename after real query");
                            fs::create_dir(&backups).unwrap();
                            injected = Some(tree(&f.temp.root));
                            if error {
                                Err(FAULT.into())
                            } else {
                                Ok(actual)
                            }
                        },
                    );
                    assert_eq!(queries, 1);
                    assert_eq!(ready, 0);
                    let error = result.err().expect("Q must not conceal changed identity");
                    assert!(error.contains("復元先"), "{error}");
                    assert_eq!(tree(&f.temp.root), injected.unwrap());
                }
            },
        );
    }

    #[test]
    fn pv06_checked_disk_upper_zero_exact_max_and_each_addition_overflow() {
        assert_eq!(checked_disk_upper([0; 7]).unwrap(), 0);
        assert_eq!(checked_disk_upper([2, 3, 5, 7, 11, 13, 17]).unwrap(), 58);
        assert_eq!(
            checked_disk_upper([u64::MAX - 6, 1, 1, 1, 1, 1, 1]).unwrap(),
            u64::MAX
        );
        for index in 1..7 {
            let mut terms = [0; 7];
            terms[0] = u64::MAX;
            terms[index] = 1;
            assert!(checked_disk_upper(terms).is_err(), "overflow at {index}");
        }
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv07_current_memory_candidate_exact_stamps_and_all_disk_terms() {
        run(
            "pv07_current_memory_candidate_exact_stamps_and_all_disk_terms",
            || {
                for legacy_disk in [false, true] {
                    let mut f = Fixture::new(2);
                    let base = if legacy_disk {
                        None
                    } else {
                        Some(history(&f.storage.dir))
                    };
                    let mut disk = serde_json::to_value(Progress {
                        audio_history: base.clone(),
                        ..Progress::default()
                    })
                    .unwrap();
                    if legacy_disk {
                        disk["version"] = json!(1);
                        disk.as_object_mut().unwrap().remove("audio_history");
                    }
                    fs::write(
                        f.storage.dir.join("progress.json"),
                        serde_json::to_vec_pretty(&disk).unwrap(),
                    )
                    .unwrap();
                    // A valid but unavailable stale UI reference is stamped, never read as authority.
                    f.current.audio_history = Some(RootRef::new(BlobRef {
                        sha256: Sha256::parse(&"a".repeat(64)).unwrap(),
                        bytes: 79,
                    }));
                    let media = f.media(AssetKind::FileBlob, b"missing media for disk sum");
                    let candidate = f.candidate(base.clone());
                    let mut memory = f.current.clone();
                    memory.audio_history = base;
                    let before = tree(&f.temp.root);
                    let prepared = preview(&f);
                    let plan = prepared.preview.as_ref().expect("private issued preview");
                    let current_bytes = serde_json::to_vec_pretty(&f.current).unwrap();
                    let memory_bytes = serde_json::to_vec_pretty(&memory).unwrap();
                    let candidate_bytes = serde_json::to_vec_pretty(&candidate).unwrap();
                    assert_ne!(current_bytes, memory_bytes);
                    stamp(&plan.current_stamp, &current_bytes);
                    stamp(&plan.memory_stamp, &memory_bytes);
                    stamp(&plan.sizes.progress, &candidate_bytes);
                    stamp(&plan.sizes.deck, model::deck_text(&deck()).as_bytes());
                    assert_eq!(
                        bounded_progress_snapshot(
                            &f.current,
                            memory.audio_history.as_ref(),
                            crate::commit::PROGRESS_LIMIT
                        )
                        .unwrap(),
                        memory_bytes
                    );
                    assert_eq!(
                        bounded_progress_snapshot(
                            &candidate,
                            candidate.audio_history.as_ref(),
                            crate::commit::PROGRESS_LIMIT
                        )
                        .unwrap(),
                        candidate_bytes
                    );
                    assert_eq!(
                        plan.sizes.migration_upper_bytes,
                        if legacy_disk {
                            fs::metadata(f.storage.dir.join("progress.json"))
                                .unwrap()
                                .len()
                        } else {
                            0
                        }
                    );
                    let required = f.disk_expected(&candidate, &memory, 0, media.bytes);
                    assert_eq!(
                        prepared.restore_summary().unwrap().disk_upper_bytes(),
                        required
                    );
                    assert_eq!(tree(&f.temp.root), before);
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv08_media_distinct_kind_duplicate_missing_and_present_accounting() {
        run(
            "pv08_media_distinct_kind_duplicate_missing_and_present_accounting",
            || {
                for present in [false, true] {
                    let mut f = Fixture::new(1);
                    let bytes = b"RIFF\x04\0\0\0WAVE";
                    let wav = f.media(AssetKind::AudioWav, bytes);
                    f.media(AssetKind::FileBlob, bytes);
                    f.manifest["assets"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(wav));
                    f.marker();
                    if present {
                        AssetStore::new(f.storage.dir.clone())
                            .put(AssetKind::AudioWav, bytes)
                            .unwrap();
                    }
                    let before = tree(&f.temp.root);
                    let prepared = preview(&f);
                    assert_eq!(prepared.media_count(), 3, "legacy manifest count unchanged");
                    let summary = prepared.restore_summary().unwrap();
                    assert_eq!(summary.media_count(), 2);
                    let missing = bytes.len() as u64 * if present { 1 } else { 2 };
                    assert_eq!(summary.media_missing_bytes(), missing);
                    assert_eq!(
                        summary.disk_upper_bytes(),
                        f.disk_expected(&f.candidate(None), &f.current, 0, missing)
                    );
                    assert!(summary.omissions().is_none());
                    assert_eq!(tree(&f.temp.root), before);
                }
                let mut f = Fixture::new(1);
                let mut other = f.media(AssetKind::FileBlob, b"same key");
                other.bytes += 1;
                f.manifest["assets"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(other));
                f.marker();
                let before = tree(&f.temp.root);
                assert!(backup::prepare(f.source.clone()).is_err());
                assert_eq!(tree(&f.temp.root), before);
            },
        );
    }

    #[test]
    fn pv09_small_prepare_limits_accept_exact_and_refuse_one_over_without_observer() {
        run(
            "pv09_small_prepare_limits_accept_exact_and_refuse_one_over_without_observer",
            || {
                for version in [1, 2] {
                    let f = Fixture::new(version);
                    let progress = fs::metadata(f.source.join("progress.json")).unwrap().len();
                    let manifest = fs::metadata(f.source.join(MARKER)).unwrap().len();
                    for limits in [
                        backup::Limits { progress, manifest },
                        backup::Limits {
                            progress: progress - 1,
                            manifest,
                        },
                        backup::Limits {
                            progress,
                            manifest: manifest - 1,
                        },
                    ] {
                        let before = tree(&f.temp.root);
                        let mut calls = 0;
                        let result = prepare_with_observer(f.source.clone(), limits, &mut |_| {
                            calls += 1;
                            Ok(())
                        });
                        let exact = limits.progress == progress && limits.manifest == manifest;
                        assert_eq!(result.is_ok(), exact);
                        assert_eq!(calls, usize::from(exact));
                        assert_eq!(tree(&f.temp.root), before);
                    }
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv10_relative_cwd_changes_reject_before_other_root_reads_absolute_root_survives() {
        run(
            "pv10_relative_cwd_changes_reject_before_other_root_reads_absolute_root_survives",
            || {
                struct Cwd(PathBuf);
                impl Drop for Cwd {
                    fn drop(&mut self) {
                        std::env::set_current_dir(&self.0).unwrap();
                    }
                }
                for absolute in [false, true] {
                    for error in [false, true] {
                        let f = Fixture::new(2);
                        let _cwd = Cwd(std::env::current_dir().unwrap());
                        let alternate = f.temp.root.join("alternate");
                        fs::create_dir(&alternate).unwrap();
                        fs::create_dir(alternate.join("target")).unwrap();
                        fs::write(
                            alternate.join("target/progress.json"),
                            b"must not parse this foreign root",
                        )
                        .unwrap();
                        std::env::set_current_dir(&f.temp.root).unwrap();
                        // Keep the same live Storage lock, only its original supplied representation differs.
                        let mut storage = f.storage;
                        if !absolute {
                            storage.dir = PathBuf::from("target");
                        }
                        let prepared = backup::prepare(f.source.clone()).unwrap();
                        let mut queries = 0;
                        let mut ready = 0;
                        let mut injected = None;
                        let result = preview_with_hooks(
                            prepared,
                            &storage,
                            &f.current,
                            &mut |_| {
                                ready += 1;
                                Ok(())
                            },
                            &mut |_, actual| {
                                queries += 1;
                                std::env::set_current_dir(&alternate).unwrap();
                                injected = Some(tree(&f.temp.root));
                                if error {
                                    Err(FAULT.into())
                                } else {
                                    Ok(actual)
                                }
                            },
                        );
                        assert_eq!(queries, 1, "initial relative source must be valid");
                        if !absolute {
                            let error = result.err().expect("relative CWD must be invalidated");
                            assert!(
                                error.contains("復元先"),
                                "target check before foreign JSON: {error}"
                            );
                            assert_eq!(ready, 0);
                        } else if error {
                            assert_eq!(result.err().unwrap(), FAULT);
                            assert_eq!(ready, 0);
                        } else {
                            assert!(result.is_ok());
                            assert_eq!(ready, 1);
                        }
                        assert_eq!(tree(&f.temp.root), injected.unwrap());
                        std::env::set_current_dir(&_cwd.0).unwrap();
                    }
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv11_history_missing_retained_quota_and_exact_disk_term_are_independent() {
        run(
            "pv11_history_missing_retained_quota_and_exact_disk_term_are_independent",
            || {
                for already_present in [false, true] {
                    let mut f = Fixture::new(2);
                    let incoming = history(&f.source);
                    f.source_progress.audio_history = Some(incoming.clone());
                    f.manifest["history"] = json!({"root":incoming,"objects":[incoming.as_blob()]});
                    f.sync();
                    fs::create_dir_all(f.storage.dir.join("audio-history/work/nested/empty"))
                        .unwrap();
                    fs::write(
                        f.storage.dir.join("audio-history/work/nested/retained"),
                        b"retained evidence",
                    )
                    .unwrap();
                    if already_present {
                        assert_eq!(history(&f.storage.dir), incoming);
                    }
                    let before = tree(&f.temp.root);
                    let prepared = preview(&f);
                    let summary = prepared.restore_summary().unwrap();
                    let added = if already_present {
                        0
                    } else {
                        incoming.as_blob().bytes
                    };
                    let retained = b"retained evidence".len() as u64
                        + if already_present {
                            incoming.as_blob().bytes
                        } else {
                            0
                        };
                    assert_eq!(summary.history_quota().before.retained_bytes, retained);
                    assert_eq!(
                        summary.history_quota().before.residual_bytes,
                        b"retained evidence".len() as u64
                    );
                    assert_eq!(summary.history_quota().added_object_bytes, added);
                    assert_eq!(summary.history_quota().projected_bytes, retained + added);
                    assert!(summary.history_root_changed());
                    assert!(
                        summary.history_added().is_empty(),
                        "empty incoming root has zero Trial additions but nonzero history bytes"
                    );
                    let candidate = f.candidate(Some(incoming));
                    assert_eq!(
                        summary.disk_upper_bytes(),
                        f.disk_expected(&candidate, &f.current, added, 0)
                    );
                    stamp(
                        &prepared.preview.as_ref().unwrap().sizes.progress,
                        &serde_json::to_vec_pretty(&candidate).unwrap(),
                    );
                    assert_eq!(tree(&f.temp.root), before);
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv12_media_present_missing_state_changes_reject_after_observer_ok_and_err() {
        run(
            "pv12_media_present_missing_state_changes_reject_after_observer_ok_and_err",
            || {
                for initially_present in [false, true] {
                    for error in [false, true] {
                        let mut f = Fixture::new(2);
                        let media = f.media(AssetKind::FileBlob, b"state transition payload");
                        // Keep the parent identity stable so this reaches media-state comparison.
                        fs::create_dir_all(f.storage.dir.join("assets")).unwrap();
                        let store = AssetStore::new(f.storage.dir.clone());
                        if initially_present {
                            store
                                .put(AssetKind::FileBlob, b"state transition payload")
                                .unwrap();
                        }
                        let mut injected = None;
                        let mut calls = 0;
                        let result = preview_with_hooks(
                            f.prepared(),
                            &f.storage,
                            &f.current,
                            &mut |event| {
                                assert!(matches!(event, RestoreEvent::PreviewReady));
                                calls += 1;
                                if initially_present {
                                    fs::remove_file(
                                        f.storage
                                            .dir
                                            .join("assets")
                                            .join(format!("{}.bin", media.id)),
                                    )
                                    .unwrap();
                                } else {
                                    assert_eq!(
                                        store
                                            .put(AssetKind::FileBlob, b"state transition payload")
                                            .unwrap(),
                                        media
                                    );
                                }
                                injected = Some(tree(&f.temp.root));
                                if error {
                                    Err(FAULT.into())
                                } else {
                                    Ok(())
                                }
                            },
                            &mut |_, bytes| Ok(bytes),
                        );
                        assert_eq!(calls, 1);
                        assert_ne!(
                            result
                                .err()
                                .expect("a different valid media plan requires another preview"),
                            FAULT
                        );
                        assert_eq!(tree(&f.temp.root), injected.unwrap());
                    }
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv13_target_capture_precedes_base_parse_and_capacity_and_guard_is_released() {
        run(
            "pv13_target_capture_precedes_base_parse_and_capacity_and_guard_is_released",
            || {
                let mut f = Fixture::new(2);
                let prepared = f.prepared();
                let foreign = f.temp.root.join("foreign");
                fs::create_dir(&foreign).unwrap();
                fs::write(
                    foreign.join("progress.json"),
                    b"invalid metadata must not be parsed",
                )
                .unwrap();
                f.storage.dir = foreign;
                let before = tree(&f.temp.root);
                let mut q = 0;
                let mut events = 0;
                let result = preview_with_hooks(
                    prepared,
                    &f.storage,
                    &f.current,
                    &mut |_| {
                        events += 1;
                        Ok(())
                    },
                    &mut |_, bytes| {
                        q += 1;
                        Ok(bytes)
                    },
                );
                let error = result
                    .err()
                    .expect("old live lock is not authority over another root");
                assert!(
                    error.contains("復元先"),
                    "target capture must precede foreign progress parse: {error}"
                );
                assert_eq!((q, events), (0, 0));
                assert_eq!(tree(&f.temp.root), before);
                drop(acquire_progress_write().expect("preflight refusal does not retain guard"));
            },
        );
    }

    #[test]
    fn pv14_v1_v2_unsafe_source_ancestor_refuse_before_prepared_observer() {
        run(
            "pv14_v1_v2_unsafe_source_ancestor_refuse_before_prepared_observer",
            || {
                for version in [1, 2] {
                    let mut f = Fixture::new(version);
                    let real = f.temp.root.join("source-real");
                    fs::rename(&f.source, &real).unwrap();
                    f.temp.junction(&f.source, &real);
                    assert!(
                        fs::read(f.source.join(MARKER)).is_ok(),
                        "fixture link actually resolves"
                    );
                    let before = tree(&f.temp.root);
                    let mut events = 0;
                    let result = prepare_with_observer(
                        f.source.clone(),
                        backup::DEFAULT_LIMITS,
                        &mut |_| {
                            events += 1;
                            Ok(())
                        },
                    );
                    assert!(result.is_err());
                    assert_eq!(events, 0);
                    assert_eq!(tree(&f.temp.root), before);
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn pv15_pending_or_invalid_current_refuses_before_capacity_and_retries_cleanly() {
        run(
            "pv15_pending_or_invalid_current_refuses_before_capacity_and_retries_cleanly",
            || {
                for pending in [false, true] {
                    let mut f = Fixture::new(2);
                    if pending {
                        fs::write(
                            f.storage.dir.join("pending-material-commit.json"),
                            b"invalid pending must not be recovered by preview",
                        )
                        .unwrap();
                    } else {
                        f.current.chats = (0..51)
                            .map(|n| {
                                let mut chat = crate::chat::Conversation::new();
                                chat.id = format!("synthetic-{n}");
                                chat
                            })
                            .collect();
                        assert!(
                            f.current.validate().is_err(),
                            "fixture exceeds active chat cap"
                        );
                    }
                    let before = tree(&f.temp.root);
                    for _ in 0..2 {
                        let mut q = 0;
                        let mut ready = 0;
                        assert!(preview_with_hooks(
                            f.prepared(),
                            &f.storage,
                            &f.current,
                            &mut |_| {
                                ready += 1;
                                Ok(())
                            },
                            &mut |_, actual| {
                                q += 1;
                                Ok(actual)
                            }
                        )
                        .is_err());
                        assert_eq!((q, ready), (0, 0));
                        assert_eq!(tree(&f.temp.root), before);
                        drop(
                            acquire_progress_write()
                                .expect("read-only refusal must release progress gate"),
                        );
                    }
                }
            },
        );
    }

    #[cfg(feature = "early-trial")]
    #[test]
    fn pv16_early_preview_refuses_before_capacity_observer_and_releases_guard() {
        run(
            "pv16_early_preview_refuses_before_capacity_observer_and_releases_guard",
            || {
                for version in [1, 2] {
                    let f = Fixture::new(version);
                    let prepared = f.prepared();
                    let before = tree(&f.temp.root);
                    let mut q = 0;
                    let mut events = 0;
                    assert!(preview_with_hooks(
                        prepared,
                        &f.storage,
                        &f.current,
                        &mut |_| {
                            events += 1;
                            Ok(())
                        },
                        &mut |_, bytes| {
                            q += 1;
                            Ok(bytes)
                        }
                    )
                    .is_err());
                    assert_eq!(
                        (q, events),
                        (0, 0),
                        "early target refusal must precede query/preview"
                    );
                    assert_eq!(tree(&f.temp.root), before);
                    drop(acquire_progress_write().expect("early refusal releases guard"));
                }
            },
        );
    }
}

// P-A author-owned section only. Keep the preceding production and pv_tests bytes unchanged.
// AH-AC14/15/16; design-i3-restore-preview.md sections 4-6.
#[cfg(all(test, windows, not(feature = "early-trial")))]
mod pa_tests {
    use super::*;
    use crate::{
        assets::{AssetKind, AssetStore},
        audio_history::{
            AudioFormat, AudioSnapshot, CaptureProfile, FrozenInput, HistoryRoot, Origin,
            PracticeClaim, RecordedAt, ReferenceSnapshot, TrialHead, TrialId, TrialRevision,
        },
        backup,
        commit::save_history_restore_under_guard,
        store::i2_gate_tests::{tree, Temp},
    };
    use serde_json::{json, Value};
    use std::{
        cell::{Cell, RefCell},
        fs,
        os::windows::fs::OpenOptionsExt,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    const FAULT: &str = "P-A independent observer fault";
    const PENDING: &str = "pending-material-commit.json";
    const CHILD: &str = "WW5_PA_PRIVATE_CHILD";
    const RECOVER: &str = "WW5_PA_PRIVATE_RECOVER_ROOT";
    type Ledger = BTreeMap<PathBuf, Vec<u8>>;

    // P-A fixture scheduling: one heavy real-filesystem fixture lineage at a time.
    // Acquire only in the parent run branch, before child/fixture creation. Child
    // bodies and nested recovery processes never acquire this parent-only lease.
    static FIXTURE_QUEUE: FixtureQueue = FixtureQueue::new();
    const FIXTURE_WAIT_LIMIT: Duration = Duration::from_secs(720);

    struct FixtureQueue {
        state: std::sync::Mutex<FixtureQueueState>,
    }

    struct FixtureQueueState {
        next: u64,
        acquired: u64,
        waiting: std::collections::VecDeque<(u64, Instant)>,
        owner: Option<u64>,
    }

    impl FixtureQueue {
        const fn new() -> Self {
            Self {
                state: std::sync::Mutex::new(FixtureQueueState {
                    next: 0,
                    acquired: 0,
                    waiting: std::collections::VecDeque::new(),
                    owner: None,
                }),
            }
        }

        fn register(&self, case: &str, limit: Duration) -> Ticket<'_> {
            // Include registration/lock contention in the absolute wait budget.
            let started = Instant::now();
            let deadline = started
                .checked_add(limit)
                .expect("fixture deadline overflow");
            let case = case.to_owned();
            let mut state = self.lock();
            let Some(id) = state.next.checked_add(1) else {
                drop(state);
                panic!("fixture registration sequence overflow");
            };
            state.waiting.push_back((id, deadline));
            state.next = id;
            // Establish cleanup before any diagnostic or other fallible work.
            let ticket = Ticket {
                queue: self,
                case,
                id,
                started,
                deadline,
                limit,
                acquisition: None,
            };
            drop(state);
            ticket.report("WAIT", Instant::now());
            ticket
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, FixtureQueueState> {
            // State mutations under this lock contain no callbacks or diagnostics.
            self.state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
        }
    }

    #[derive(Clone, Copy)]
    struct FixtureAcquisition {
        sequence: u64,
        at: Instant,
    }

    struct Ticket<'a> {
        queue: &'a FixtureQueue,
        case: String,
        id: u64,
        started: Instant,
        deadline: Instant,
        limit: Duration,
        acquisition: Option<FixtureAcquisition>,
    }

    impl Ticket<'_> {
        fn try_claim(&mut self) -> bool {
            self.try_claim_with_clock(Instant::now)
        }

        fn try_claim_with_clock(&mut self, clock: impl FnOnce() -> Instant) -> bool {
            let mut state = self.queue.lock();
            let now = clock();
            if self.acquisition.is_some() && state.owner == Some(self.id) {
                return true;
            }
            if now >= self.deadline {
                // Remove this ticket even when it is in the middle of the queue.
                state.waiting.retain(|(id, _)| *id != self.id);
                drop(state);
                panic!(
                    "{}: P-A fixture capacity wait exceeded {} seconds",
                    self.case,
                    self.limit.as_secs()
                );
            }
            while state
                .waiting
                .front()
                .is_some_and(|(_, until)| now >= *until)
            {
                state.waiting.pop_front();
            }
            if !state.waiting.iter().any(|(id, _)| *id == self.id) {
                drop(state);
                panic!("{}: P-A fixture ticket is no longer waiting", self.case);
            }
            if state.owner.is_some() || state.waiting.front().map(|(id, _)| *id) != Some(self.id) {
                return false;
            }
            let Some(sequence) = state.acquired.checked_add(1) else {
                drop(state);
                panic!("fixture acquisition sequence overflow");
            };
            state.waiting.pop_front();
            state.acquired = sequence;
            state.owner = Some(self.id);
            self.acquisition = Some(FixtureAcquisition { sequence, at: now });
            drop(state);
            self.report("ACQUIRED", now);
            true
        }

        fn wait(mut self) -> Self {
            loop {
                if self.try_claim() {
                    return self;
                }
                thread::sleep(
                    Duration::from_millis(20)
                        .min(self.deadline.saturating_duration_since(Instant::now())),
                );
            }
        }

        fn report(&self, event: &str, now: Instant) {
            self.report_to(event, now, &mut std::io::stderr().lock());
        }

        fn report_to(&self, event: &str, now: Instant, writer: &mut impl std::io::Write) {
            // Diagnostics must never strand a registered ticket or abort Drop.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (sequence, waited, held) = match self.acquisition {
                    Some(acquired) => (
                        acquired.sequence,
                        acquired.at.saturating_duration_since(self.started),
                        now.saturating_duration_since(acquired.at),
                    ),
                    None => (
                        0,
                        now.saturating_duration_since(self.started),
                        Duration::ZERO,
                    ),
                };
                let _ = writeln!(
                    writer,
                    "PA_FIXTURE_{event}:case={};ticket={};acquired={sequence};wait_millis={};hold_millis={};limit_seconds={}",
                    self.case, self.id, waited.as_millis(), held.as_millis(), self.limit.as_secs()
                );
            }));
        }
    }

    impl Drop for Ticket<'_> {
        fn drop(&mut self) {
            let mut state = self.queue.lock();
            let released = Instant::now();
            state.waiting.retain(|(id, _)| *id != self.id);
            if state.owner == Some(self.id) {
                state.owner = None;
            }
            drop(state);
            self.report("RELEASED", released);
        }
    }

    struct FixtureLease {
        _ticket: Ticket<'static>,
    }

    impl FixtureLease {
        fn acquire(case: &str) -> Self {
            Self {
                _ticket: FIXTURE_QUEUE.register(case, FIXTURE_WAIT_LIMIT).wait(),
            }
        }
    }
    // End P-A fixture scheduling.

    #[test]
    fn paf01_registered_waiter_cannot_be_overtaken_on_retry() {
        // I3-P-A-F acceptance (1): explicitly drive the interleaving on ONE local
        // instance of the same acquisition implementation used by parent run().
        // No sleeps, competing threads, global fixture, child, or real data.
        let queue = FixtureQueue::new();
        let mut holder = queue.register("H", FIXTURE_WAIT_LIMIT);
        assert!(holder.try_claim(), "H must own the otherwise empty fixture");

        let mut first = queue.register("A", FIXTURE_WAIT_LIMIT);
        assert!(!first.try_claim(), "A must wait while H owns the fixture");
        let mut later = queue.register("B", FIXTURE_WAIT_LIMIT);
        assert!(!later.try_claim(), "B must wait while H owns the fixture");

        drop(holder);
        // B alone retries after release; A remains registered but is not polled.
        assert!(
            !later.try_claim(),
            "FIFO violation: later B acquired ahead of registered waiting A"
        );
        assert!(first.try_claim(), "first registered A must acquire next");
        assert!(
            !later.try_claim(),
            "B cannot acquire while A owns the fixture"
        );
        drop(first);
        assert!(
            later.try_claim(),
            "B must acquire after A releases the fixture"
        );
    }

    #[test]
    fn paf02_dropped_head_and_middle_preserve_survivor_order() {
        let queue = FixtureQueue::new();
        let holder = queue.register("H", FIXTURE_WAIT_LIMIT).wait();
        let head = queue.register("cancel-head", FIXTURE_WAIT_LIMIT);
        let mut first = queue.register("A", FIXTURE_WAIT_LIMIT);
        let middle = queue.register("cancel-middle", FIXTURE_WAIT_LIMIT);
        let mut last = queue.register("B", FIXTURE_WAIT_LIMIT);
        drop(head);
        drop(middle);
        assert!(!first.try_claim());
        drop(holder);
        assert!(
            !last.try_claim(),
            "cancellation must preserve survivor FIFO"
        );
        assert!(first.try_claim());
        assert!(!last.try_claim());
        drop(first);
        assert!(last.try_claim());
    }

    #[test]
    fn paf03_waiter_and_owner_unwind_release_only_their_ticket() {
        let queue = FixtureQueue::new();
        let holder = queue.register("H", FIXTURE_WAIT_LIMIT).wait();
        let abandoned = queue.register("panic-waiter", FIXTURE_WAIT_LIMIT);
        let mut next = queue.register("next", FIXTURE_WAIT_LIMIT);
        assert!(std::panic::catch_unwind(move || {
            let _ticket = abandoned;
            panic!("synthetic waiting unwind");
        })
        .is_err());
        assert!(!next.try_claim(), "waiting unwind cannot release H");
        assert!(std::panic::catch_unwind(move || {
            let _ticket = holder;
            panic!("synthetic owner unwind");
        })
        .is_err());
        assert!(next.try_claim(), "owner unwind must allow next survivor");
    }

    #[test]
    fn paf04_absolute_deadline_rejects_middle_waiter_at_boundary_and_on_retry() {
        let queue = FixtureQueue::new();
        let holder = queue.register("H", FIXTURE_WAIT_LIMIT).wait();
        let mut first = queue.register("A", FIXTURE_WAIT_LIMIT);
        let mut expired = queue.register("middle", Duration::from_secs(1));
        let mut last = queue.register("B", FIXTURE_WAIT_LIMIT);
        let deadline = expired.deadline;
        assert!(!expired.try_claim_with_clock(|| deadline - Duration::from_nanos(1)));
        assert_eq!(
            expired.deadline, deadline,
            "failed claim cannot extend deadline"
        );
        for _ in 0..2 {
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    expired.try_claim_with_clock(|| deadline)
                }))
                .is_err(),
                "deadline equality must expire even a middle waiter"
            );
        }
        assert!(!queue.lock().waiting.iter().any(|(id, _)| *id == expired.id));
        drop(holder);
        assert!(!last.try_claim());
        assert!(first.try_claim());
        drop(expired);
        assert!(!last.try_claim(), "late expired Drop must not release A");
        drop(first);
        assert!(last.try_claim());
    }

    #[test]
    fn paf05_expired_head_is_pruned_and_cannot_reenter_or_release_new_owner() {
        let queue = FixtureQueue::new();
        let holder = queue.register("H", FIXTURE_WAIT_LIMIT).wait();
        let mut expired = queue.register("expired-head", Duration::from_secs(1));
        let mut next = queue.register("A", FIXTURE_WAIT_LIMIT);
        let mut last = queue.register("B", FIXTURE_WAIT_LIMIT);
        let boundary = expired.deadline;
        drop(holder);
        assert!(next.try_claim_with_clock(|| boundary));
        // Even a backwards synthetic clock cannot re-register a pruned ticket.
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            expired.try_claim_with_clock(|| boundary - Duration::from_nanos(1))
        }))
        .is_err());
        assert!(!last.try_claim_with_clock(|| boundary));
        drop(expired);
        assert!(!last.try_claim_with_clock(|| boundary));
        drop(next);
        assert!(last.try_claim_with_clock(|| boundary));
    }

    #[test]
    fn paf06_zero_budget_wait_unwinds_without_leaving_a_queue_gap() {
        let queue = FixtureQueue::new();
        assert!(
            std::panic::catch_unwind(|| { queue.register("zero", Duration::ZERO).wait() }).is_err()
        );
        let next = queue.register("next", FIXTURE_WAIT_LIMIT).wait();
        assert_eq!(queue.lock().owner, Some(next.id));
        assert!(queue.lock().waiting.is_empty());
        assert_eq!(FIXTURE_WAIT_LIMIT, Duration::from_secs(720));
    }

    #[test]
    fn paf07_acquisition_sequence_is_distinct_and_repeated_claim_is_idempotent() {
        let queue = FixtureQueue::new();
        let mut first = queue.register("A", FIXTURE_WAIT_LIMIT);
        let cancelled = queue.register("cancelled", FIXTURE_WAIT_LIMIT);
        let mut next = queue.register("B", FIXTURE_WAIT_LIMIT);
        drop(cancelled);
        assert!(first.try_claim());
        assert!(first.try_claim());
        assert_eq!(first.acquisition.unwrap().sequence, 1);
        assert_eq!(queue.lock().acquired, 1);
        drop(first);
        assert!(next.try_claim());
        assert_eq!((next.id, next.acquisition.unwrap().sequence), (3, 2));
        // Waiting deadlines do not revoke a fixture that is already owned.
        let deadline = next.deadline;
        assert!(next.try_claim_with_clock(|| deadline));
        assert_eq!(queue.lock().acquired, 2);
    }

    #[test]
    fn paf08_checked_sequence_overflow_preserves_owner_and_queue() {
        let queue = FixtureQueue::new();
        let holder = queue.register("H", FIXTURE_WAIT_LIMIT).wait();
        queue.lock().next = u64::MAX;
        assert!(
            std::panic::catch_unwind(|| { queue.register("overflow", FIXTURE_WAIT_LIMIT) })
                .is_err()
        );
        assert_eq!(queue.lock().next, u64::MAX);
        assert_eq!(queue.lock().owner, Some(holder.id));
        assert!(queue.lock().waiting.is_empty());
        drop(holder);
        assert!(queue.lock().owner.is_none());

        let queue = FixtureQueue::new();
        let ticket = queue.register("acquire-overflow", FIXTURE_WAIT_LIMIT);
        queue.lock().acquired = u64::MAX;
        assert!(std::panic::catch_unwind(move || ticket.wait()).is_err());
        assert_eq!(queue.lock().acquired, u64::MAX);
        assert!(queue.lock().owner.is_none());
        assert!(
            queue.lock().waiting.is_empty(),
            "overflow unwind must remove ticket"
        );
    }

    #[test]
    fn paf09_poison_recovery_preserves_owner_and_allows_release() {
        let queue = FixtureQueue::new();
        let holder = queue.register("H", FIXTURE_WAIT_LIMIT).wait();
        let mut next = queue.register("A", FIXTURE_WAIT_LIMIT);
        assert!(std::panic::catch_unwind(|| {
            let _state = queue.state.lock().unwrap();
            panic!("synthetic poison without state mutation");
        })
        .is_err());
        assert!(queue.state.is_poisoned());
        assert!(!next.try_claim());
        drop(holder);
        assert!(next.try_claim());
        drop(next);
        assert!(queue.lock().owner.is_none());
        assert!(queue.lock().waiting.is_empty());
    }

    #[test]
    fn paf10_diagnostic_errors_and_panics_preserve_waiter_and_owner() {
        struct BrokenDiagnostic(bool);
        impl std::io::Write for BrokenDiagnostic {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                if self.0 {
                    panic!("synthetic diagnostic panic");
                }
                Err(std::io::Error::other("synthetic diagnostic failure"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let queue = FixtureQueue::new();
        let mut first = queue.register("A", FIXTURE_WAIT_LIMIT);
        let mut next = queue.register("B", FIXTURE_WAIT_LIMIT);
        for panic in [false, true] {
            first.report_to("WAIT", first.started, &mut BrokenDiagnostic(panic));
        }
        assert!(!next.try_claim());
        assert!(first.try_claim());
        for panic in [false, true] {
            first.report_to("ACQUIRED", first.started, &mut BrokenDiagnostic(panic));
        }
        assert!(!next.try_claim());
        drop(first);
        assert!(next.try_claim());
        let mut output = Vec::new();
        next.report_to("ACQUIRED", next.acquisition.unwrap().at, &mut output);
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("PA_FIXTURE_ACQUIRED:case=B;ticket=2;acquired=2;"));
        assert!(output.contains(";hold_millis=0;limit_seconds=720"));
    }

    // Each lib test is a finite child process. The parent never changes CWD,
    // global writer state, or its own environment. Logs are outside fixture trees.
    fn child(case: &str, recovery: Option<&Path>) {
        let temp = Temp::new();
        let log = temp.root.join("child.log");
        let out = fs::File::create(&log).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                format!("backup::restore_prepare::pa_tests::{case}"),
                "--exact".into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ])
            .env(CHILD, case)
            .env_remove(RECOVER)
            .stdout(Stdio::from(out.try_clone().unwrap()))
            .stderr(Stdio::from(out));
        if let Some(root) = recovery {
            command.env(RECOVER, root);
        }
        let mut process = command.spawn().unwrap();
        let start = Instant::now();
        loop {
            if let Some(status) = process.try_wait().unwrap() {
                let output = fs::read_to_string(&log).unwrap();
                assert!(status.success(), "{case}: {output}");
                assert!(
                    output.contains("1 passed"),
                    "nonzero exact case required: {output}"
                );
                break;
            }
            if start.elapsed() > Duration::from_secs(90) {
                let _ = process.kill();
                let _ = process.wait();
                panic!(
                    "{case}: child timeout: {}",
                    fs::read_to_string(&log).unwrap()
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn run(case: &str, body: impl FnOnce()) {
        if std::env::var(CHILD).as_deref() == Ok(case) {
            body();
        } else {
            let _fixture = FixtureLease::acquire(case);
            child(case, None);
        }
    }
    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&sha256(bytes).unwrap()).unwrap()
    }
    fn blob(bytes: &[u8]) -> BlobRef {
        BlobRef {
            sha256: digest(bytes),
            bytes: bytes.len() as u64,
        }
    }
    fn object_path(base: &Path, r: &BlobRef) -> PathBuf {
        base.join("audio-history/assets")
            .join(format!("{}.bin", r.sha256.as_str()))
    }
    fn put(base: &Path, bytes: &[u8]) -> BlobRef {
        let r = blob(bytes);
        let path = object_path(base, &r);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        r
    }
    fn id(n: u64) -> TrialId {
        TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
    }
    fn trial(n: u64, original: BlobRef) -> TrialRevision {
        TrialRevision {
            schema_version: 1,
            id: id(n),
            revision: 1,
            previous: None,
            created_at: RecordedAt {
                utc_millis: 1_700_000_000_000,
                offset_minutes: 540,
            },
            input: FrozenInput {
                audio: AudioSnapshot {
                    original,
                    format: AudioFormat::Wav,
                    rate: 8000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![],
                },
                reference: ReferenceSnapshot {
                    text: "Synthetic".into(),
                    sha256: digest(b"Synthetic"),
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
    fn root(n: u64, head: BlobRef) -> HistoryRoot {
        HistoryRoot {
            schema_version: 1,
            revision: 1,
            next_save_sequence: 2,
            trials: BTreeMap::from([(
                id(n),
                TrialHead {
                    document: head,
                    admitted_sequence: 1,
                },
            )]),
            receipts: BTreeMap::new(),
        }
    }
    fn wire(progress: &Progress) -> Vec<u8> {
        serde_json::to_vec_pretty(progress).unwrap()
    }
    fn assert_gate_held() {
        assert!(
            matches!(acquire_progress_write(), Err(ProgressGateError::Reentrant)),
            "same real progress guard must remain held"
        );
    }
    fn assert_gate_released() {
        drop(acquire_progress_write().expect("writer guard released, unblocked"));
    }

    struct Fixture {
        // Storage is dropped before Temp removes its tree.
        storage: Storage,
        temp: Temp,
        source: PathBuf,
        current: Progress,
        candidate: Progress,
        memory: Progress,
        base: RootRef,
        incoming: RootRef,
        next: RootRef,
        merged: Vec<u8>,
        source_refs: Vec<BlobRef>,
        media: Vec<AssetRef>,
        present: AssetRef,
        deck: String,
        old_deck: Vec<u8>,
        old_progress: Vec<u8>,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("target")).unwrap();
            let source = temp.root.join("source");
            fs::create_dir(&source).unwrap();
            fs::create_dir(storage.dir.join("backups")).unwrap();
            fs::write(storage.dir.join("backups/keep.txt"), b"existing backup").unwrap();
            let old_audio = put(&storage.dir, b"synthetic old original");
            let old_trial = trial(1, old_audio);
            old_trial.validate().unwrap();
            let old_head = put(&storage.dir, &serde_json::to_vec(&old_trial).unwrap());
            let old_root = root(1, old_head);
            old_root.validate().unwrap();
            let base = RootRef::new(put(&storage.dir, &serde_json::to_vec(&old_root).unwrap()));
            put(&storage.dir, b"unreferenced retained history must survive");
            let incoming_audio = put(&source, b"synthetic incoming original");
            let incoming_trial = trial(2, incoming_audio.clone());
            incoming_trial.validate().unwrap();
            let incoming_head = put(&source, &serde_json::to_vec(&incoming_trial).unwrap());
            let incoming_root = root(2, incoming_head.clone());
            incoming_root.validate().unwrap();
            let incoming = RootRef::new(put(&source, &serde_json::to_vec(&incoming_root).unwrap()));
            // Hand-built union expectation: never call P-H/U to produce expected next.
            let mut merged_root = old_root;
            merged_root.revision = 2;
            merged_root.next_save_sequence = 3;
            merged_root.trials.insert(
                id(2),
                TrialHead {
                    document: incoming_head.clone(),
                    admitted_sequence: 2,
                },
            );
            merged_root.validate().unwrap();
            let merged = serde_json::to_vec(&merged_root).unwrap();
            let next = RootRef::new(blob(&merged));
            let mut source_refs = vec![incoming_audio, incoming_head, incoming.as_blob().clone()];
            source_refs.sort_by(|a, b| a.sha256.cmp(&b.sha256));
            let mut entries = model::parse_deck(model::BUILTIN_DECK).unwrap();
            entries.truncate(2);
            let old_deck = model::deck_text(&entries).into_bytes();
            entries[0].meaning = "復元する 日本語の意味".into();
            let deck = model::deck_text(&entries);
            fs::write(source.join("custom.tsv"), &deck).unwrap();
            fs::write(storage.dir.join("custom.tsv"), &old_deck).unwrap();
            let mut old = Progress::default();
            old.audio_history = Some(base.clone());
            old.japanese_drafts
                .insert("old".into(), "旧保存済み".into());
            let old_progress = wire(&old);
            fs::write(storage.dir.join("progress.json"), &old_progress).unwrap();
            let mut current = old.clone();
            current.audio_history = None; // deliberately stale UI root
            current
                .japanese_drafts
                .insert("unsaved".into(), "未保存\r\n\t\\\"日本語".into());
            current.ai_calls.insert("2026-12-15".into(), 8);
            let mut source_progress = Progress::default();
            source_progress.audio_history = Some(incoming.clone());
            source_progress
                .japanese_drafts
                .insert("incoming".into(), "取込済み原稿".into());
            source_progress.ai_calls.insert("2026-12-15".into(), 2);
            source_progress.ai_calls.insert("2026-12-14".into(), 4);
            let progress_bytes = wire(&source_progress);
            fs::write(source.join("progress.json"), &progress_bytes).unwrap();
            let media_store = AssetStore::new(source.clone());
            let present = media_store
                .put(AssetKind::FileBlob, b"existing exact media")
                .unwrap();
            AssetStore::new(storage.dir.clone())
                .put(AssetKind::FileBlob, b"existing exact media")
                .unwrap();
            let media = vec![
                media_store
                    .put(AssetKind::FileBlob, b"new media one")
                    .unwrap(),
                media_store
                    .put(AssetKind::FileBlob, b"new media two")
                    .unwrap(),
            ];
            let assets = vec![present.clone(), media[0].clone(), media[1].clone()];
            let manifest = json!({"version":2,"deck_sha256":sha256(deck.as_bytes()).unwrap(),
                "progress_sha256":sha256(&progress_bytes).unwrap(),"assets":assets,
                "history":{"root":incoming,"objects":source_refs},
                "omissions":{"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}}});
            fs::write(source.join(MARKER), serde_json::to_vec(&manifest).unwrap()).unwrap();
            backup::verify_v2(source.clone()).expect("FIXTURE: independent V3 validation");
            let mut candidate = source_progress;
            candidate.audio_history = Some(next.clone());
            candidate.ai_calls.insert("2026-12-15".into(), 8);
            let mut memory = current.clone();
            memory.audio_history = Some(base.clone());
            Self {
                storage,
                temp,
                source,
                current,
                candidate,
                memory,
                base,
                incoming,
                next,
                merged,
                source_refs,
                media,
                present,
                deck,
                old_deck,
                old_progress,
            }
        }
        fn preview(&self) -> Prepared {
            let before = tree(&self.temp.root);
            let p = backup::prepare(self.source.clone())
                .unwrap()
                .preview(&self.storage, &self.current)
                .expect("FIXTURE: valid completed P-V preview");
            assert_eq!(tree(&self.temp.root), before);
            assert_gate_released();
            p
        }
        fn old_metadata(&self) {
            assert_eq!(
                fs::read(self.storage.dir.join("custom.tsv")).unwrap(),
                self.old_deck
            );
            assert_eq!(
                fs::read(self.storage.dir.join("progress.json")).unwrap(),
                self.old_progress
            );
        }
        fn memory_paths(&self) -> Vec<PathBuf> {
            fs::read_dir(self.storage.dir.join("backups"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("progress-memory-before-restore-")
                })
                .collect()
        }
        fn memory_exact(&self) {
            let paths = self.memory_paths();
            assert!(!paths.is_empty(), "memory must be published before R");
            for p in paths {
                assert_eq!(fs::read(p).unwrap(), wire(&self.memory));
            }
        }
        fn staged_exact(&self) {
            for r in &self.source_refs {
                assert_eq!(
                    fs::read(object_path(&self.storage.dir, r)).unwrap(),
                    fs::read(object_path(&self.source, r)).unwrap()
                );
            }
            assert_eq!(
                fs::read(object_path(&self.storage.dir, self.next.as_blob())).unwrap(),
                self.merged
            );
            for r in self.media.iter().chain(std::iter::once(&self.present)) {
                assert_eq!(
                    fs::read(self.storage.dir.join("assets").join(r.filename())).unwrap(),
                    fs::read(self.source.join("assets").join(r.filename())).unwrap()
                );
            }
        }
        fn success(&self, result: Result<(Vec<Entry>, Progress), String>, c: &CommitObservation) {
            let (deck, progress) = result.expect("P-A real apply must succeed");
            assert_eq!(model::deck_text(&deck), self.deck);
            assert_eq!(wire(&progress), wire(&self.candidate));
            assert_eq!(*c.returned.borrow(), Some(Ok(wire(&progress))));
            assert_eq!(c.calls.get(), 1);
            assert_eq!(
                fs::read(self.storage.dir.join("custom.tsv")).unwrap(),
                self.deck.as_bytes()
            );
            assert_eq!(
                fs::read(self.storage.dir.join("progress.json")).unwrap(),
                wire(&progress)
            );
            assert!(!self.storage.dir.join(PENDING).exists());
            self.memory_exact();
            self.staged_exact();
            assert_gate_released();
        }
    }
    #[derive(Default)]
    struct CommitObservation {
        calls: Cell<usize>,
        returned: RefCell<Option<Result<Vec<u8>, String>>>,
    }
    // C is a forwarding observation of the real R call, never a substitute commit.
    fn apply<O, Q>(
        f: &Fixture,
        prepared: Prepared,
        observer: &mut O,
        capacity: &mut Q,
        c: &CommitObservation,
    ) -> Result<(Vec<Entry>, Progress), String>
    where
        O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>,
        Q: FnMut(CapacityPhase, u64) -> Result<u64, String>,
    {
        apply_with_hooks(
            prepared,
            &f.storage,
            &f.current,
            observer,
            capacity,
            |base, deck, candidate, incoming| {
                c.calls.set(c.calls.get() + 1);
                assert_eq!(c.calls.get(), 1);
                assert_gate_held();
                assert_eq!(base.history_root(), Some(&f.base));
                assert_eq!(base.deck_text().unwrap().as_bytes(), f.old_deck);
                assert_eq!(deck, f.deck);
                assert_eq!(wire(candidate), wire(&f.candidate));
                assert_eq!(incoming, Some(&f.incoming));
                f.memory_exact();
                f.staged_exact();
                f.old_metadata();
                let real = save_history_restore_under_guard(base, deck, candidate, incoming);
                *c.returned.borrow_mut() = Some(real.as_ref().map(wire).map_err(Clone::clone));
                real
            },
        )
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Point {
        BeforeStage,
        AfterHistory,
        AfterMedia,
        BeforeMemory,
        AfterMemory,
        BeforeCommit,
    }
    const POINTS: [Point; 6] = [
        Point::BeforeStage,
        Point::AfterHistory,
        Point::AfterMedia,
        Point::BeforeMemory,
        Point::AfterMemory,
        Point::BeforeCommit,
    ];
    fn point(event: &RestoreEvent<'_>) -> Point {
        match event {
            RestoreEvent::BeforeStage => Point::BeforeStage,
            RestoreEvent::AfterHistory(_) => Point::AfterHistory,
            RestoreEvent::AfterMedia(_) => Point::AfterMedia,
            RestoreEvent::BeforeMemory => Point::BeforeMemory,
            RestoreEvent::AfterMemory => Point::AfterMemory,
            RestoreEvent::BeforeCommit => Point::BeforeCommit,
            _ => panic!("prepare/preview event must not be replayed by apply"),
        }
    }
    fn no_more_writes(
        f: &Fixture,
        injected: Ledger,
        result: Result<(Vec<Entry>, Progress), String>,
        c: &CommitObservation,
    ) -> String {
        let error = result
            .err()
            .expect("failure must not become successful restore");
        assert_eq!(c.calls.get(), 0);
        assert!(c.returned.borrow().is_none());
        assert_eq!(
            tree(&f.temp.root),
            injected,
            "both trees, all staged files and memory survive without cleanup"
        );
        assert!(!f.storage.dir.join(PENDING).exists());
        assert_gate_released();
        error
    }
    fn preserve_existing(before: &Ledger, after: &Ledger) {
        for (path, bytes) in before {
            if path == Path::new("target/custom.tsv") || path == Path::new("target/progress.json") {
                continue;
            }
            assert_eq!(
                after.get(path),
                Some(bytes),
                "existing path preserved: {}",
                path.display()
            );
        }
    }

    #[test]
    fn pa01_real_guard_order_merged_last_real_r_once_and_returned_progress() {
        run(
            "pa01_real_guard_order_merged_last_real_r_once_and_returned_progress",
            || {
                let f = Fixture::new();
                let p = f.preview();
                let before = tree(&f.temp.root);
                let memory_input = wire(&f.current);
                let mut events = Vec::new();
                let mut histories = Vec::new();
                let mut media = Vec::new();
                let c = CommitObservation::default();
                let result = apply(
                    &f,
                    p,
                    &mut |event| {
                        assert_gate_held();
                        let at = point(&event);
                        events.push(at);
                        f.old_metadata();
                        assert!(!f.storage.dir.join(PENDING).exists());
                        match event {
                            RestoreEvent::AfterHistory(r) => {
                                assert!(media.is_empty(), "all history precedes first media");
                                let expected = if r == f.next.as_blob() {
                                    f.merged.clone()
                                } else {
                                    fs::read(object_path(&f.source, r)).unwrap()
                                };
                                assert_eq!(
                                    fs::read(object_path(&f.storage.dir, r)).unwrap(),
                                    expected
                                );
                                histories.push(r.clone());
                                assert!(f.memory_paths().is_empty());
                            }
                            RestoreEvent::AfterMedia(r) => {
                                assert_eq!(histories.last(), Some(f.next.as_blob()));
                                media.push(r.clone());
                                assert!(f.memory_paths().is_empty());
                            }
                            RestoreEvent::BeforeMemory => {
                                f.staged_exact();
                                assert!(f.memory_paths().is_empty());
                            }
                            RestoreEvent::AfterMemory | RestoreEvent::BeforeCommit => {
                                f.memory_exact()
                            }
                            _ => assert!(f.memory_paths().is_empty()),
                        }
                        Ok(())
                    },
                    &mut |phase, actual| {
                        assert!(matches!(phase, CapacityPhase::BeforeStage));
                        assert_gate_held();
                        assert!(actual > 0);
                        Ok(actual)
                    },
                    &c,
                );
                f.success(result, &c);
                let mut expected_history = f.source_refs.clone();
                expected_history.push(f.next.as_blob().clone());
                assert_eq!(
                    histories, expected_history,
                    "source refs first, incoming root included, merged root last"
                );
                assert_eq!(media, f.media, "present media reused without publish event");
                let mut expected = vec![Point::BeforeStage];
                expected.extend(vec![Point::AfterHistory; histories.len()]);
                expected.extend(vec![Point::AfterMedia; f.media.len()]);
                expected.extend([Point::BeforeMemory, Point::AfterMemory, Point::BeforeCommit]);
                assert_eq!(events, expected);
                assert_eq!(wire(&f.current), memory_input);
                assert_eq!(f.memory_paths().len(), 1);
                preserve_existing(&before, &tree(&f.temp.root));
            },
        );
    }

    fn observer_error_retry_group(case: &str, wanted: Point) {
        run(case, || {
            let occurrences = match wanted {
                Point::AfterHistory => 4,
                Point::AfterMedia => 2,
                _ => 1,
            };
            for occurrence in 1..=occurrences {
                eprintln!("PA_ROW_BEGIN:case={case};point={wanted:?};occurrence={occurrence};callback_error=true");
                let f = Fixture::new();
                let p = f.preview();
                let before = tree(&f.temp.root);
                let mut injected = None;
                let mut hits = 0;
                let c = CommitObservation::default();
                let result = apply(
                    &f,
                    p,
                    &mut |event| {
                        assert_gate_held();
                        if point(&event) == wanted {
                            hits += 1;
                            if hits == occurrence {
                                injected = Some(tree(&f.temp.root));
                                return Err(FAULT.into());
                            }
                        }
                        Ok(())
                    },
                    &mut |_, n| Ok(n),
                    &c,
                );
                assert_eq!(hits, occurrence, "{wanted:?} #{occurrence} must be reached");
                let snapshot = injected.unwrap();
                if wanted == Point::BeforeStage {
                    assert_eq!(snapshot, before);
                }
                assert_eq!(no_more_writes(&f, snapshot.clone(), result, &c), FAULT);
                f.old_metadata();
                let retry = f.preview();
                let retained: u64 = tree(&f.storage.dir.join("audio-history/assets"))
                    .values()
                    .map(|bytes| bytes.len() as u64)
                    .sum();
                assert_eq!(
                    retry
                        .restore_summary()
                        .unwrap()
                        .history_quota()
                        .before
                        .retained_bytes,
                    retained,
                    "next preview inventories retained objects from the failed apply"
                );
                let c = CommitObservation::default();
                let result = apply(&f, retry, &mut |_| Ok(()), &mut |_, n| Ok(n), &c);
                f.success(result, &c);
                preserve_existing(&snapshot, &tree(&f.temp.root));
                eprintln!("PA_ROW_END:case={case};point={wanted:?};occurrence={occurrence};callback_error=true");
            }
        });
    }
    #[test]
    fn pa02_before_stage_observer_error_retains_ledger_and_retry_succeeds() {
        observer_error_retry_group(
            "pa02_before_stage_observer_error_retains_ledger_and_retry_succeeds",
            Point::BeforeStage,
        );
    }
    #[test]
    fn pa02_after_history_observer_error_retains_ledger_and_retry_succeeds() {
        observer_error_retry_group(
            "pa02_after_history_observer_error_retains_ledger_and_retry_succeeds",
            Point::AfterHistory,
        );
    }
    #[test]
    fn pa02_after_media_observer_error_retains_ledger_and_retry_succeeds() {
        observer_error_retry_group(
            "pa02_after_media_observer_error_retains_ledger_and_retry_succeeds",
            Point::AfterMedia,
        );
    }
    #[test]
    fn pa02_before_memory_observer_error_retains_ledger_and_retry_succeeds() {
        observer_error_retry_group(
            "pa02_before_memory_observer_error_retains_ledger_and_retry_succeeds",
            Point::BeforeMemory,
        );
    }
    #[test]
    fn pa02_after_memory_observer_error_retains_ledger_and_retry_succeeds() {
        observer_error_retry_group(
            "pa02_after_memory_observer_error_retains_ledger_and_retry_succeeds",
            Point::AfterMemory,
        );
    }
    #[test]
    fn pa02_before_commit_observer_error_retains_ledger_and_retry_succeeds() {
        observer_error_retry_group(
            "pa02_before_commit_observer_error_retains_ledger_and_retry_succeeds",
            Point::BeforeCommit,
        );
    }

    fn replace_backups(f: &Fixture) {
        let live = f.storage.dir.join("backups");
        let parked = f.storage.dir.join("parked-backups");
        let bytes = tree(&live);
        fs::rename(&live, &parked).expect("FIXTURE: actual backups directory rename must succeed");
        fs::create_dir(&live).unwrap();
        for (name, contents) in bytes {
            fs::write(live.join(name), contents).unwrap();
        }
        assert_eq!(
            tree(&live),
            tree(&parked),
            "same contents, distinct directory objects"
        );
    }
    fn memory_identity_case(wanted: Point, replace: bool, error: bool) {
        let f = Fixture::new();
        let p = f.preview();
        let mut injected = None;
        let mut hits = 0;
        let c = CommitObservation::default();
        let result = apply(
            &f,
            p,
            &mut |event| {
                if point(&event) == wanted {
                    hits += 1;
                    f.memory_exact();
                    if replace {
                        replace_backups(&f);
                    }
                    injected = Some(tree(&f.temp.root));
                    if error {
                        return Err(FAULT.into());
                    }
                }
                Ok(())
            },
            &mut |_, n| Ok(n),
            &c,
        );
        assert_eq!(hits, 1);
        if !replace && !error {
            f.success(result, &c);
        } else {
            let message = no_more_writes(&f, injected.unwrap(), result, &c);
            f.old_metadata();
            if replace {
                assert!(
                    message.contains("復元先"),
                    "identity precedes observer: {message}"
                );
            } else {
                assert_eq!(message, FAULT);
            }
        }
    }
    #[test]
    fn pa03_after_memory_identity_ok_err_and_unchanged_ok_err() {
        run(
            "pa03_after_memory_identity_ok_err_and_unchanged_ok_err",
            || {
                for replace in [false, true] {
                    for error in [false, true] {
                        memory_identity_case(Point::AfterMemory, replace, error);
                    }
                }
            },
        );
    }
    #[test]
    fn pa04_before_commit_identity_ok_err_and_unchanged_ok_err() {
        run(
            "pa04_before_commit_identity_ok_err_and_unchanged_ok_err",
            || {
                for replace in [false, true] {
                    for error in [false, true] {
                        memory_identity_case(Point::BeforeCommit, replace, error);
                    }
                }
            },
        );
    }

    #[test]
    fn pa05_all_observers_target_identity_precedes_source_and_observer_errors() {
        run(
            "pa05_all_observers_target_identity_precedes_source_and_observer_errors",
            || {
                for wanted in POINTS {
                    for error in [false, true] {
                        let f = Fixture::new();
                        let p = f.preview();
                        let mut injected = None;
                        let mut hits = 0;
                        let c = CommitObservation::default();
                        let result = apply(
                            &f,
                            p,
                            &mut |event| {
                                if point(&event) == wanted {
                                    hits += 1;
                                    replace_backups(&f);
                                    fs::write(
                                        f.source.join(MARKER),
                                        b"invalid source as a lower-priority failure",
                                    )
                                    .unwrap();
                                    injected = Some(tree(&f.temp.root));
                                    if error {
                                        return Err(FAULT.into());
                                    }
                                }
                                Ok(())
                            },
                            &mut |_, n| Ok(n),
                            &c,
                        );
                        assert_eq!(hits, 1);
                        let message = no_more_writes(&f, injected.unwrap(), result, &c);
                        assert!(
                            message.contains("復元先"),
                            "{wanted:?}: target identity must win: {message}"
                        );
                        f.old_metadata();
                    }
                }
            },
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum Mutation {
        SourceMarker,
        SourceDeck,
        SourceProgress,
        OldDeck,
        OldProgress,
        SourceClosure,
        SourceMedia,
        CurrentHistory,
        StagedHistory,
        StagedMedia,
        ExistingMedia,
        Memory,
    }
    fn corrupt(path: PathBuf) {
        let mut bytes = fs::read(&path).expect("FIXTURE: victim must exist and be readable");
        assert!(!bytes.is_empty());
        bytes[0] ^= 1;
        fs::write(path, bytes).unwrap();
    }
    fn mutate(f: &Fixture, what: Mutation, event: &RestoreEvent<'_>) {
        match what {
            Mutation::SourceMarker => corrupt(f.source.join(MARKER)),
            Mutation::SourceDeck => corrupt(f.source.join("custom.tsv")),
            Mutation::SourceProgress => corrupt(f.source.join("progress.json")),
            Mutation::OldDeck => corrupt(f.storage.dir.join("custom.tsv")),
            Mutation::OldProgress => corrupt(f.storage.dir.join("progress.json")),
            Mutation::SourceClosure => {
                let r = match event {
                    RestoreEvent::AfterHistory(r) => *r,
                    _ => &f.source_refs[0],
                };
                corrupt(object_path(&f.source, r));
            }
            Mutation::SourceMedia => {
                let r = match event {
                    RestoreEvent::AfterMedia(r) => *r,
                    _ => &f.media[0],
                };
                corrupt(f.source.join("assets").join(r.filename()));
            }
            Mutation::CurrentHistory => corrupt(object_path(&f.storage.dir, f.base.as_blob())),
            Mutation::StagedHistory => {
                let r = match event {
                    RestoreEvent::AfterHistory(r) => *r,
                    _ => &f.source_refs[0],
                };
                corrupt(object_path(&f.storage.dir, r));
            }
            Mutation::StagedMedia => {
                let r = match event {
                    RestoreEvent::AfterMedia(r) => *r,
                    _ => &f.media[0],
                };
                corrupt(f.storage.dir.join("assets").join(r.filename()));
            }
            Mutation::ExistingMedia => {
                corrupt(f.storage.dir.join("assets").join(f.present.filename()))
            }
            Mutation::Memory => {
                let paths = f.memory_paths();
                assert_eq!(paths.len(), 1);
                corrupt(paths[0].clone());
            }
        }
    }
    fn mutation_case(wanted: Point, what: Mutation, error: bool) {
        let f = Fixture::new();
        let p = f.preview();
        let mut injected = None;
        let mut hits = 0;
        let c = CommitObservation::default();
        let result = apply(
            &f,
            p,
            &mut |event| {
                if point(&event) == wanted {
                    hits += 1;
                    mutate(&f, what, &event);
                    injected = Some(tree(&f.temp.root));
                    if error {
                        return Err(FAULT.into());
                    }
                }
                Ok(())
            },
            &mut |_, n| Ok(n),
            &c,
        );
        assert_eq!(hits, 1, "{wanted:?}/{what:?}");
        let message = no_more_writes(&f, injected.unwrap(), result, &c);
        assert_ne!(
            message, FAULT,
            "{wanted:?}/{what:?}: seal post-check must precede retained callback Err"
        );
    }
    fn mutation_group(case: &str, wanted: Point, mutations: &[Mutation]) {
        run(case, || {
            for &what in mutations {
                for error in [false, true] {
                    eprintln!("PA_ROW_BEGIN:case={case};point={wanted:?};mutation={what:?};callback_error={error}");
                    mutation_case(wanted, what, error);
                    eprintln!("PA_ROW_END:case={case};point={wanted:?};mutation={what:?};callback_error={error}");
                }
            }
        });
    }
    #[test]
    fn pa06_before_stage_source_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_before_stage_source_metadata_postchecks_ok_and_err",
            Point::BeforeStage,
            &[
                Mutation::SourceMarker,
                Mutation::SourceDeck,
                Mutation::SourceProgress,
            ],
        );
    }
    #[test]
    fn pa06_before_stage_old_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_before_stage_old_metadata_postchecks_ok_and_err",
            Point::BeforeStage,
            &[Mutation::OldDeck, Mutation::OldProgress],
        );
    }
    #[test]
    fn pa06_after_history_source_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_after_history_source_metadata_postchecks_ok_and_err",
            Point::AfterHistory,
            &[
                Mutation::SourceMarker,
                Mutation::SourceDeck,
                Mutation::SourceProgress,
            ],
        );
    }
    #[test]
    fn pa06_after_history_old_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_after_history_old_metadata_postchecks_ok_and_err",
            Point::AfterHistory,
            &[Mutation::OldDeck, Mutation::OldProgress],
        );
    }
    #[test]
    fn pa06_after_media_source_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_after_media_source_metadata_postchecks_ok_and_err",
            Point::AfterMedia,
            &[
                Mutation::SourceMarker,
                Mutation::SourceDeck,
                Mutation::SourceProgress,
            ],
        );
    }
    #[test]
    fn pa06_after_media_old_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_after_media_old_metadata_postchecks_ok_and_err",
            Point::AfterMedia,
            &[Mutation::OldDeck, Mutation::OldProgress],
        );
    }
    #[test]
    fn pa06_before_memory_source_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_before_memory_source_metadata_postchecks_ok_and_err",
            Point::BeforeMemory,
            &[
                Mutation::SourceMarker,
                Mutation::SourceDeck,
                Mutation::SourceProgress,
            ],
        );
    }
    #[test]
    fn pa06_before_memory_old_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_before_memory_old_metadata_postchecks_ok_and_err",
            Point::BeforeMemory,
            &[Mutation::OldDeck, Mutation::OldProgress],
        );
    }
    #[test]
    fn pa06_after_memory_source_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_after_memory_source_metadata_postchecks_ok_and_err",
            Point::AfterMemory,
            &[
                Mutation::SourceMarker,
                Mutation::SourceDeck,
                Mutation::SourceProgress,
            ],
        );
    }
    #[test]
    fn pa06_after_memory_old_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_after_memory_old_metadata_postchecks_ok_and_err",
            Point::AfterMemory,
            &[Mutation::OldDeck, Mutation::OldProgress],
        );
    }
    #[test]
    fn pa06_before_commit_source_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_before_commit_source_metadata_postchecks_ok_and_err",
            Point::BeforeCommit,
            &[
                Mutation::SourceMarker,
                Mutation::SourceDeck,
                Mutation::SourceProgress,
            ],
        );
    }
    #[test]
    fn pa06_before_commit_old_metadata_postchecks_ok_and_err() {
        mutation_group(
            "pa06_before_commit_old_metadata_postchecks_ok_and_err",
            Point::BeforeCommit,
            &[Mutation::OldDeck, Mutation::OldProgress],
        );
    }
    #[test]
    fn pa07_before_stage_source_and_existing_postchecks_ok_and_err() {
        mutation_group(
            "pa07_before_stage_source_and_existing_postchecks_ok_and_err",
            Point::BeforeStage,
            &[
                Mutation::SourceClosure,
                Mutation::SourceMedia,
                Mutation::CurrentHistory,
                Mutation::ExistingMedia,
            ],
        );
    }
    #[test]
    fn pa07_after_history_source_and_staged_postchecks_ok_and_err() {
        mutation_group(
            "pa07_after_history_source_and_staged_postchecks_ok_and_err",
            Point::AfterHistory,
            &[Mutation::SourceClosure, Mutation::StagedHistory],
        );
    }
    #[test]
    fn pa07_after_media_source_and_staged_postchecks_ok_and_err() {
        mutation_group(
            "pa07_after_media_source_and_staged_postchecks_ok_and_err",
            Point::AfterMedia,
            &[Mutation::SourceMedia, Mutation::StagedMedia],
        );
    }
    #[test]
    fn pa07_before_memory_source_and_current_history_postchecks_ok_and_err() {
        mutation_group(
            "pa07_before_memory_source_and_current_history_postchecks_ok_and_err",
            Point::BeforeMemory,
            &[
                Mutation::SourceClosure,
                Mutation::SourceMedia,
                Mutation::CurrentHistory,
            ],
        );
    }
    #[test]
    fn pa07_before_memory_staged_and_existing_postchecks_ok_and_err() {
        mutation_group(
            "pa07_before_memory_staged_and_existing_postchecks_ok_and_err",
            Point::BeforeMemory,
            &[
                Mutation::StagedHistory,
                Mutation::StagedMedia,
                Mutation::ExistingMedia,
            ],
        );
    }
    #[test]
    fn pa07_after_memory_source_and_current_history_postchecks_ok_and_err() {
        mutation_group(
            "pa07_after_memory_source_and_current_history_postchecks_ok_and_err",
            Point::AfterMemory,
            &[
                Mutation::SourceClosure,
                Mutation::SourceMedia,
                Mutation::CurrentHistory,
            ],
        );
    }
    #[test]
    fn pa07_after_memory_staged_and_existing_postchecks_ok_and_err() {
        mutation_group(
            "pa07_after_memory_staged_and_existing_postchecks_ok_and_err",
            Point::AfterMemory,
            &[
                Mutation::StagedHistory,
                Mutation::StagedMedia,
                Mutation::ExistingMedia,
            ],
        );
    }
    #[test]
    fn pa07_after_memory_memory_postchecks_ok_and_err() {
        mutation_group(
            "pa07_after_memory_memory_postchecks_ok_and_err",
            Point::AfterMemory,
            &[Mutation::Memory],
        );
    }
    #[test]
    fn pa07_before_commit_source_and_current_history_postchecks_ok_and_err() {
        mutation_group(
            "pa07_before_commit_source_and_current_history_postchecks_ok_and_err",
            Point::BeforeCommit,
            &[
                Mutation::SourceClosure,
                Mutation::SourceMedia,
                Mutation::CurrentHistory,
            ],
        );
    }
    #[test]
    fn pa07_before_commit_staged_and_existing_postchecks_ok_and_err() {
        mutation_group(
            "pa07_before_commit_staged_and_existing_postchecks_ok_and_err",
            Point::BeforeCommit,
            &[
                Mutation::StagedHistory,
                Mutation::StagedMedia,
                Mutation::ExistingMedia,
            ],
        );
    }
    #[test]
    fn pa07_before_commit_memory_postchecks_ok_and_err() {
        mutation_group(
            "pa07_before_commit_memory_postchecks_ok_and_err",
            Point::BeforeCommit,
            &[Mutation::Memory],
        );
    }

    #[test]
    fn pa08_capacity_real_query_exact_one_short_error_and_revoked_target() {
        run(
            "pa08_capacity_real_query_exact_one_short_error_and_revoked_target",
            || {
                for mode in 0..5 {
                    let f = Fixture::new();
                    let p = f.preview();
                    let required = p.restore_summary().unwrap().disk_upper_bytes();
                    assert!(required > 0);
                    let before = tree(&f.temp.root);
                    let mut injected = None;
                    let q = Cell::new(0);
                    let before_stage = Cell::new(0);
                    let c = CommitObservation::default();
                    let result = apply(
                        &f,
                        p,
                        &mut |event| {
                            if matches!(event, RestoreEvent::BeforeStage) {
                                before_stage.set(before_stage.get() + 1);
                            } else {
                                assert_eq!(
                                    mode, 0,
                                    "insufficient/Err/revoked capacity must stage nothing"
                                );
                            }
                            Ok(())
                        },
                        &mut |phase, actual| {
                            assert!(matches!(phase, CapacityPhase::BeforeStage));
                            assert_gate_held();
                            assert!(
                                actual >= required,
                                "FIXTURE: actual free space must suffice before mapped boundary"
                            );
                            assert_eq!(
                                before_stage.get(),
                                1,
                                "capacity query follows BeforeStage post-check"
                            );
                            q.set(q.get() + 1);
                            assert_eq!(tree(&f.temp.root), before);
                            if mode >= 3 {
                                replace_backups(&f);
                                injected = Some(tree(&f.temp.root));
                            }
                            match mode {
                                0 | 3 => Ok(required),
                                1 => Ok(required - 1),
                                _ => Err(FAULT.into()),
                            }
                        },
                        &c,
                    );
                    assert_eq!(q.get(), 1);
                    if mode == 0 {
                        f.success(result, &c);
                    } else {
                        let message = no_more_writes(&f, injected.unwrap_or(before), result, &c);
                        f.old_metadata();
                        if mode >= 3 {
                            assert!(
                                message.contains("復元先"),
                                "Q result must not hide invalidation: {message}"
                            );
                        } else if mode == 2 {
                            assert_eq!(message, FAULT);
                        } else {
                            assert_ne!(message, FAULT);
                        }
                    }
                }
            },
        );
    }

    #[test]
    fn pa09_stale_current_public_and_old_metadata_refuse_before_any_observer_or_q() {
        run(
            "pa09_stale_current_public_and_old_metadata_refuse_before_any_observer_or_q",
            || {
                for mode in 0..5 {
                    let mut f = Fixture::new();
                    let mut p = f.preview();
                    match mode {
                        0 => {
                            f.current
                                .japanese_drafts
                                .insert("changed".into(), "変更".into());
                        }
                        1 => {
                            p.path = f.source.join(".");
                        }
                        2 => {
                            // prepare's TSV canonicalizes tabs/newlines to spaces;
                            // the original fixture below has an actual space.
                            let original = p.deck[0].meaning.clone();
                            assert!(
                                original.contains(' '),
                                "FIXTURE: TSV-equivalent edit needs a space"
                            );
                            p.deck[0].meaning = original.replacen(' ', "\t", 1);
                            assert_eq!(model::deck_text(&p.deck), f.deck);
                        }
                        3 => {
                            p.progress
                                .japanese_drafts
                                .insert("changed".into(), "変更".into());
                        }
                        _ => {
                            fs::write(
                                f.storage.dir.join("progress.json"),
                                [f.old_progress.clone(), b" ".to_vec()].concat(),
                            )
                            .unwrap();
                        }
                    }
                    let before = tree(&f.temp.root);
                    let c = CommitObservation::default();
                    let result = apply(
                        &f,
                        p,
                        &mut |_| panic!("stale preflight must precede observer"),
                        &mut |_, _| panic!("stale preflight must precede Q"),
                        &c,
                    );
                    no_more_writes(&f, before, result, &c);
                }
            },
        );
    }

    #[test]
    fn pa10_preview_cancel_is_read_only_and_writer_reentrant_failure_retries() {
        run(
            "pa10_preview_cancel_is_read_only_and_writer_reentrant_failure_retries",
            || {
                let f = Fixture::new();
                let before = tree(&f.temp.root);
                drop(f.preview());
                assert_eq!(tree(&f.temp.root), before);
                assert_gate_released();
                let p = f.preview();
                let guard = acquire_progress_write().unwrap();
                let c = CommitObservation::default();
                let result = apply(
                    &f,
                    p,
                    &mut |_| panic!("busy writer: observer forbidden"),
                    &mut |_, _| panic!("busy writer: Q forbidden"),
                    &c,
                );
                assert!(result.is_err());
                assert_eq!(c.calls.get(), 0);
                assert_eq!(tree(&f.temp.root), before);
                drop(guard);
                assert_gate_released();
                let p = f.preview();
                let c = CommitObservation::default();
                let result = apply(&f, p, &mut |_| Ok(()), &mut |_, n| Ok(n), &c);
                f.success(result, &c);
            },
        );
    }

    #[test]
    fn pa11_real_r_metadata_collision_pending_exact_and_separate_process_recovery() {
        const CASE: &str =
            "pa11_real_r_metadata_collision_pending_exact_and_separate_process_recovery";
        run(CASE, || {
            if let Some(root) = std::env::var_os(RECOVER) {
                let root = PathBuf::from(root);
                let pending = fs::read(root.join(PENDING)).unwrap();
                let value: Value = serde_json::from_slice(&pending).unwrap();
                assert_eq!(value["kind"], "history_restore");
                let storage =
                    Storage::at(root.clone()).expect("fresh process reacquires real app lock");
                let saved = storage
                    .load()
                    .expect("existing production startup recovery completes");
                assert_eq!(
                    wire(&saved),
                    value["transaction"]["progress"]
                        .as_str()
                        .unwrap()
                        .as_bytes()
                );
                assert_eq!(
                    fs::read(root.join("custom.tsv")).unwrap(),
                    value["transaction"]["deck"].as_str().unwrap().as_bytes()
                );
                assert!(!root.join(PENDING).exists());
                assert!(
                    tree(&root).values().any(|bytes| bytes == &pending),
                    "exact pending archived, not lost"
                );
                let after = tree(&root);
                storage.load().unwrap();
                assert_eq!(tree(&root), after, "recovery retry no-op");
                return;
            }
            let f = Fixture::new();
            // Established before preview; read-only handle permits CAS/read and
            // denies rename/replace. No mutation is injected inside C.
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(f.storage.dir.join("custom.tsv"))
                .expect("FIXTURE: read-only share READ lock");
            assert_eq!(
                fs::read(f.storage.dir.join("custom.tsv")).unwrap(),
                f.old_deck
            );
            let p = f.preview();
            let before = tree(&f.temp.root);
            let source_before = tree(&f.source);
            let reached = RefCell::new(Vec::new());
            let c = CommitObservation::default();
            let result = apply(
                &f,
                p,
                &mut |event| {
                    reached.borrow_mut().push(point(&event));
                    Ok(())
                },
                &mut |_, n| Ok(n),
                &c,
            );
            let error = result
                .err()
                .expect("real OS metadata replacement must fail");
            assert_eq!(
                c.calls.get(),
                1,
                "FIXTURE: must reach real R, not preflight rejection"
            );
            assert_eq!(
                *c.returned.borrow(),
                Some(Err(error)),
                "P returns real R failure"
            );
            assert_eq!(reached.borrow().last(), Some(&Point::BeforeCommit));
            f.old_metadata();
            f.memory_exact();
            f.staged_exact();
            let pending =
                fs::read(f.storage.dir.join(PENDING)).expect("FIXTURE: real R pending must exist");
            let expected = json!({"version":2,"kind":"history_restore","transaction":{
                "old_deck":String::from_utf8(f.old_deck.clone()).unwrap(),
                "old_progress":String::from_utf8(f.old_progress.clone()).unwrap(),
                "deck":f.deck,"progress":String::from_utf8(wire(&f.candidate)).unwrap()},
                "history":{"base":f.base,"incoming":f.incoming,"next":f.next}});
            assert_eq!(serde_json::from_slice::<Value>(&pending).unwrap(), expected);
            // Match the specified compact envelope's member order, independently
            // of serde_json::Value map ordering (which is alphabetical).
            let transaction = &expected["transaction"];
            let expected_bytes = format!("{{\"version\":2,\"kind\":\"history_restore\",\"transaction\":{{\"old_deck\":{},\"old_progress\":{},\"deck\":{},\"progress\":{}}},\"history\":{{\"base\":{},\"incoming\":{},\"next\":{}}}}}",
                transaction["old_deck"], transaction["old_progress"], transaction["deck"], transaction["progress"],
                serde_json::to_string(&Some(&f.base)).unwrap(), serde_json::to_string(&Some(&f.incoming)).unwrap(),
                serde_json::to_string(&Some(&f.next)).unwrap()).into_bytes();
            assert_eq!(
                pending, expected_bytes,
                "exact pending bytes survive real-R failure"
            );
            assert_eq!(tree(&f.source), source_before);
            preserve_existing(&before, &tree(&f.temp.root));
            let after_failure = tree(&f.storage.dir);
            let root = f.storage.dir.clone();
            drop(lock);
            drop(f.storage);
            child(CASE, Some(&root));
            assert_eq!(
                fs::read(root.join("custom.tsv")).unwrap(),
                f.deck.as_bytes()
            );
            assert_eq!(
                fs::read(root.join("progress.json")).unwrap(),
                wire(&f.candidate)
            );
            for (path, bytes) in after_failure {
                if [
                    Path::new("custom.tsv"),
                    Path::new("progress.json"),
                    Path::new(PENDING),
                ]
                .contains(&path.as_path())
                {
                    continue;
                }
                assert_eq!(
                    tree(&root).get(&path),
                    Some(&bytes),
                    "recovery preserves all other paths"
                );
            }
            assert_eq!(tree(&f.source), source_before);
        });
    }

    fn completed_memory_group(case: &str, wanted: Point, mode: i32) {
        run(case, || {
            for callback_error in [false, true] {
                eprintln!("PA_ROW_BEGIN:case={case};point={wanted:?};mode={mode};callback_error={callback_error}");
                let f = Fixture::new();
                let p = f.preview();
                let mut injected = None;
                let mut hits = 0;
                let c = CommitObservation::default();
                let result = apply(
                    &f,
                    p,
                    &mut |event| {
                        if point(&event) == wanted {
                            hits += 1;
                            let paths = f.memory_paths();
                            assert_eq!(paths.len(), 1);
                            let original = &paths[0];
                            let bytes = fs::read(original).unwrap();
                            fs::rename(original, f.storage.dir.join("backups/parked-memory"))
                                .expect("FIXTURE: completed memory read handles must be closed");
                            match mode {
                                0 => fs::write(original, &bytes).unwrap(),
                                1 => assert!(!original.exists()),
                                _ => fs::create_dir(original).unwrap(),
                            }
                            injected = Some(tree(&f.temp.root));
                            if callback_error {
                                return Err(FAULT.into());
                            }
                        }
                        Ok(())
                    },
                    &mut |_, n| Ok(n),
                    &c,
                );
                assert_eq!(hits, 1);
                if mode == 0 && !callback_error {
                    f.success(result, &c);
                } else {
                    let message = no_more_writes(&f, injected.unwrap(), result, &c);
                    f.old_metadata();
                    if mode == 0 {
                        assert_eq!(message, FAULT, "completed memory seal is content-only");
                    } else {
                        assert_ne!(message, FAULT, "memory seal failure precedes callback Err");
                    }
                }
                eprintln!("PA_ROW_END:case={case};point={wanted:?};mode={mode};callback_error={callback_error}");
            }
        });
    }

    #[test]
    fn pa12_after_memory_same_bytes_replacement_ok_and_err() {
        completed_memory_group(
            "pa12_after_memory_same_bytes_replacement_ok_and_err",
            Point::AfterMemory,
            0,
        );
    }

    #[test]
    fn pa12_after_memory_missing_ok_and_err() {
        completed_memory_group(
            "pa12_after_memory_missing_ok_and_err",
            Point::AfterMemory,
            1,
        );
    }

    #[test]
    fn pa12_after_memory_directory_ok_and_err() {
        completed_memory_group(
            "pa12_after_memory_directory_ok_and_err",
            Point::AfterMemory,
            2,
        );
    }

    #[test]
    fn pa12_before_commit_same_bytes_replacement_ok_and_err() {
        completed_memory_group(
            "pa12_before_commit_same_bytes_replacement_ok_and_err",
            Point::BeforeCommit,
            0,
        );
    }

    #[test]
    fn pa12_before_commit_missing_ok_and_err() {
        completed_memory_group(
            "pa12_before_commit_missing_ok_and_err",
            Point::BeforeCommit,
            1,
        );
    }

    #[test]
    fn pa12_before_commit_directory_ok_and_err() {
        completed_memory_group(
            "pa12_before_commit_directory_ok_and_err",
            Point::BeforeCommit,
            2,
        );
    }
}
