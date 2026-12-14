use super::{
    export_v2::{bounded_deck, bounded_progress_snapshot},
    v2::{read_v2_file, RestoreSourceParts},
    BackupOmissions, Limits, Manifest, Prepared, RestoreSummary,
};
use crate::{
    assets::{sha256, validate_asset_bytes, AssetRef},
    audio_history::{
        plan_restore_history_under_guard, BlobRef, HistoryQuota, RestoreHistoryPlan, RootRef,
        Sha256,
    },
    commit::{
        capture_restore_base_under_guard, check_history_restore_sizes_under_guard, RestoreBase,
        RestoreMetadataSizes, RestoreMetadataStamp,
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
    collections::{BTreeMap, HashMap},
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
        let memory_stamp = stamp(&bounded_progress_snapshot(
            current,
            base.history_root(),
            crate::commit::PROGRESS_LIMIT,
        )?)?;
        let deck =
            String::from_utf8(bounded_deck(&fresh.deck)?).map_err(|error| error.to_string())?;
        let mut candidate = fresh.progress;
        candidate.audio_history = history.next().cloned();
        for (day, used) in &current.ai_calls {
            let stored = candidate.ai_calls.entry(day.clone()).or_default();
            *stored = (*stored).max(*used);
        }
        // Ensure subfield limits before P-M's shared serializer/validator.
        drop(bounded_progress_snapshot(
            &candidate,
            candidate.audio_history.as_ref(),
            crate::commit::PROGRESS_LIMIT,
        )?);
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
    let lh = &left.history;
    let rh = &right.history;
    left.source.matches(&right.source)
        && left.target_root == right.target_root
        && left.current_stamp == right.current_stamp
        && left.memory_stamp == right.memory_stamp
        && left.sizes == right.sizes
        && left.media == right.media
        && left.summary == right.summary
        && lh.base() == rh.base()
        && lh.incoming() == rh.incoming()
        && lh.next() == rh.next()
        && lh.incoming_objects() == rh.incoming_objects()
        && lh.missing_objects() == rh.missing_objects()
        && lh.merged_bytes() == rh.merged_bytes()
        && lh.quota() == rh.quota()
        && lh.projected_warning() == rh.projected_warning()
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
