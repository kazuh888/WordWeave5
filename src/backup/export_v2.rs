//! Read-only snapshot export with a last, reconciled completion marker.

use super::{
    v2::{self, HistorySection, ManifestAssetRef, ManifestV2},
    BackupOmissions, RecoveryCoverage, RecoveryDiagnosticCode, RecoveryNotice, RecoveryNoticeState,
    RecoveryObservation, RuntimeObservation,
};
use crate::{
    assets::{sha256, AssetKind, AssetRef, AssetStore},
    audio_history::{
        read_backup_object, verify_backup_history, BlobRef, CommittedHistoryHead, HistoryError,
        HistoryErrorKind, HistoryLimits, HistoryWriter, RecoveryExportSnapshot, RecoveryState,
        RootRef, Sha256,
    },
    commit::{DECK_LIMIT, PROGRESS_LIMIT},
    model::{self, Entry},
    store::{
        acquire_external_export, decode_progress_for_material, plan_new_external_directory,
        write_new_external_file_under_guard, CreatedExternalDirectory, ExternalExportGuard,
        Progress, ProgressGateError, ProgressHistoryHead, Storage,
    },
};
use serde::{ser::SerializeStruct, Serialize, Serializer};
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const MANIFEST_LIMIT: u64 = 8_000_000;
const ITEM_LIMIT: usize = 100_000;
const MARKER: &str = "learning-backup.json";
const SIZE_ERROR: &str = "バックアップv2の出力サイズが上限を超えています。";
const CONTENT_ERROR: &str = "バックアップv2の内容が一致しないか、不正です。";

pub struct ExportV2Report {
    pub omissions: BackupOmissions,
    pub output_bytes: u64,
}

pub fn export_v2(
    storage: &Storage,
    dest: &Path,
    deck: &[Entry],
    candidate: &Progress,
) -> Result<ExportV2Report, String> {
    export_v2_with(
        storage,
        dest,
        deck,
        candidate,
        |value| value,
        Ok,
        Ok,
        &mut |_| Ok(()),
    )
}

fn export_v2_with<R, C, M, O>(
    storage: &Storage,
    dest: &Path,
    deck: &[Entry],
    candidate: &Progress,
    map_recovery: R,
    map_capacity: C,
    map_marker_success: M,
    observe: &mut O,
) -> Result<ExportV2Report, String>
where
    R: FnOnce(RecoveryObservation) -> RecoveryObservation,
    C: FnOnce(u64) -> Result<u64, String>,
    M: FnOnce(()) -> Result<(), String>,
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    // Keep this one guard through the final marker observation, including Err.
    let guard = acquire_external_export().map_err(ProgressGateError::message)?;
    observe(ExportEvent::Checkpoint {
        phase: ExportPhase::GuardHeld,
        relative: None,
    })?;
    let ExportPlan {
        deck_bytes,
        progress_bytes,
        manifest,
        manifest_bytes,
        output_bytes,
    } = prepare_plan(storage, deck, candidate, &guard, map_recovery)?;
    let snapshot_observation = observe(ExportEvent::Checkpoint {
        phase: ExportPhase::SnapshotReady,
        relative: None,
    });
    recheck_source(storage, manifest.history.root.as_ref())?;
    snapshot_observation?;

    let planned = plan_new_external_directory(&storage.dir, dest, &guard)?;
    let available = map_capacity(planned.available_bytes()?)?;
    if output_bytes > available {
        return Err("バックアップv2の出力に必要な空き容量がありません。".into());
    }
    let mut output = planned.create().map_err(incomplete)?;
    write_content(
        storage,
        &mut output,
        deck_bytes,
        progress_bytes,
        &manifest,
        observe,
    )
    .map_err(incomplete)?;

    // The helper's Result is retained, never propagated before reconciliation.
    let published = publish_marker_with(&output, &manifest_bytes, map_marker_success);
    let observed = observe(ExportEvent::Checkpoint {
        phase: ExportPhase::AfterMarkerPublish,
        relative: Some(Path::new(MARKER)),
    });
    let completion = output.with_checked_path(|path| {
        let marker = path.join(MARKER);
        match fs::symlink_metadata(&marker) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err("完了マーカーを読み取れません。".to_owned()),
            Ok(_) => {
                // The shared reader rejects non-files/reparse points and checks
                // exact bytes without keeping a second manifest-sized buffer.
                v2::recheck_v2_file(&marker, MANIFEST_LIMIT, &manifest_bytes)?;
                Ok(true)
            }
        }
    });
    match completion {
        Ok(true) => Ok(ExportV2Report {
            omissions: manifest.omissions,
            output_bytes,
        }),
        Ok(false) => Err("バックアップv2は未完了です。完了マーカーが存在しません。".into()),
        Err(error) => {
            let earlier = published.err().or_else(|| observed.err());
            Err(match earlier {
                Some(earlier) => {
                    format!("バックアップv2の出力結果は不明です。{error}（先行処理: {earlier}）")
                }
                None => format!("バックアップv2の出力結果は不明です。{error}"),
            })
        }
    }
}

fn write_content<O>(
    storage: &Storage,
    output: &mut CreatedExternalDirectory<'_>,
    deck_bytes: Vec<u8>,
    progress_bytes: Vec<u8>,
    manifest: &ManifestV2,
    observe: &mut O,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    checkpoint(output, observe, ExportPhase::DirectoryCreated, None)?;
    if !manifest.assets.is_empty() {
        create_child(output, observe, Path::new("assets"))?;
    }
    if !manifest.history.objects.is_empty() {
        create_child(output, observe, Path::new("audio-history"))?;
        create_child(output, observe, Path::new("audio-history/assets"))?;
    }
    for asset in &manifest.assets {
        let reference = AssetRef {
            id: asset.id.clone(),
            kind: asset.kind,
            bytes: asset.bytes,
        };
        copy_payload(&storage.dir, output, Payload::Asset(&reference), observe)?;
    }
    for reference in &manifest.history.objects {
        copy_payload(&storage.dir, output, Payload::History(reference), observe)?;
    }
    // Each fixed metadata buffer is consumed and released before the next one.
    publish_metadata(
        output,
        Path::new("custom.tsv"),
        deck_bytes,
        DECK_LIMIT,
        observe,
    )?;
    publish_metadata(
        output,
        Path::new("progress.json"),
        progress_bytes,
        PROGRESS_LIMIT,
        observe,
    )?;

    checkpoint(output, observe, ExportPhase::BeforeFinalValidation, None)?;
    // No mutation callback between this validation and the actual marker publish.
    output.with_checked_path(|path| {
        let verified = v2::verify_v2_content(path, manifest)?;
        drop(verified);
        recheck_source(storage, manifest.history.root.as_ref())?;
        output.recheck()?;
        match fs::symlink_metadata(path.join(MARKER)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("バックアップv2の完了マーカーを確認できません。".into()),
            Ok(_) => Err("バックアップv2の完了マーカーが既に存在します。".into()),
        }
    })?;

    Ok(())
}

fn incomplete(error: String) -> String {
    format!("バックアップv2は未完了です。{error}")
}

struct ExportPlan {
    deck_bytes: Vec<u8>,
    progress_bytes: Vec<u8>,
    manifest: ManifestV2,
    manifest_bytes: Vec<u8>,
    output_bytes: u64,
}

fn prepare_plan<R>(
    storage: &Storage,
    deck: &[Entry],
    candidate: &Progress,
    guard: &ExternalExportGuard,
    map_recovery: R,
) -> Result<ExportPlan, String>
where
    R: FnOnce(RecoveryObservation) -> RecoveryObservation,
{
    let root = source_head(storage)?;
    let history = verify_backup_history(
        &storage.dir,
        root.as_ref(),
        HistoryLimits {
            max_nodes: ITEM_LIMIT,
            max_total_bytes: u64::MAX,
        },
    )
    .map_err(history_error)?;
    let objects = history.closure().objects.clone();
    drop(history);
    let recovery =
        HistoryWriter::recovery_for_export(storage, root.as_ref(), guard).map_err(history_error)?;
    let omissions = BackupOmissions {
        runtime: RuntimeObservation::NotObserved {},
        recovery: map_recovery(recovery_observation(recovery)),
    };

    let deck_bytes = bounded_deck(deck)?;
    // Count before asking the existing validator to serialize these subfields.
    // These are its existing limits, not new acceptance rules.
    json_count(&candidate.material_draft, false, 4_000_000)?;
    json_count(&candidate.chats, false, 20_000_000)?;
    let progress_bytes = bounded_json(
        &ProgressSnapshot {
            candidate,
            root: root.as_ref(),
        },
        PROGRESS_LIMIT,
    )?;
    let mut assets = AssetStore::new(storage.dir.clone()).inventory()?;
    assets.sort_by(|left, right| {
        (&left.id, asset_order(left.kind)).cmp(&(&right.id, asset_order(right.kind)))
    });
    {
        let (version, decoded) =
            decode_progress_for_material(&progress_bytes).map_err(history_error)?;
        if version != 2 || decoded.audio_history != root {
            return Err(CONTENT_ERROR.into());
        }
        let declared: HashSet<_> = assets
            .iter()
            .map(|asset| (asset.id.as_str(), asset.kind, asset.bytes))
            .collect();
        for reference in super::referenced_assets(&decoded) {
            let reference = reference?;
            if !declared.contains(&(reference.id.as_str(), reference.kind, reference.bytes)) {
                return Err(CONTENT_ERROR.into());
            }
        }
        // decoded contains the non-history candidate and is no longer needed.
    }
    let manifest = ManifestV2 {
        version: 2,
        deck_sha256: digest(&deck_bytes)?,
        progress_sha256: digest(&progress_bytes)?,
        assets: assets
            .into_iter()
            .map(|asset| ManifestAssetRef {
                id: asset.id,
                kind: asset.kind,
                bytes: asset.bytes,
            })
            .collect(),
        history: HistorySection { root, objects },
        omissions,
    };
    // The fixed manifest is counted without allocating before using V's codec.
    let manifest_length = json_count(&manifest, true, MANIFEST_LIMIT)?;
    let manifest_bytes = v2::encode_v2_manifest(&manifest)?;
    if manifest_bytes.len() as u64 != manifest_length {
        return Err(CONTENT_ERROR.into());
    }
    let output_bytes = checked_output_bytes(
        [
            deck_bytes.len() as u64,
            progress_bytes.len() as u64,
            manifest_length,
        ]
        .into_iter()
        .chain(manifest.assets.iter().map(|asset| asset.bytes))
        .chain(manifest.history.objects.iter().map(|object| object.bytes)),
    )?;
    Ok(ExportPlan {
        deck_bytes,
        progress_bytes,
        manifest,
        manifest_bytes,
        output_bytes,
    })
}

fn source_head(storage: &Storage) -> Result<Option<RootRef>, String> {
    if crate::commit::pending_checked(&storage.dir).map_err(|error| error.message())? {
        return Err("未完了の教材保存があります。バックアップv2を停止しました。".into());
    }
    ProgressHistoryHead
        .read_current(storage)
        .map_err(history_error)
}

fn recheck_source(storage: &Storage, expected: Option<&RootRef>) -> Result<(), String> {
    if source_head(storage)?.as_ref() != expected {
        return Err("保存済み音声履歴が変更されました。バックアップv2を停止しました。".into());
    }
    Ok(())
}

fn history_error(error: HistoryError) -> String {
    format!(
        "バックアップv2の音声履歴を検証できません（{:?}）。",
        error.kind
    )
}

fn digest(bytes: &[u8]) -> Result<Sha256, String> {
    Sha256::parse(&sha256(bytes)?).map_err(|_| CONTENT_ERROR.to_owned())
}

fn asset_order(kind: AssetKind) -> u8 {
    match kind {
        AssetKind::AudioWav => 0,
        AssetKind::ImagePng => 1,
        AssetKind::ImageBmp => 2,
        AssetKind::ImageGif => 3,
        AssetKind::ImageJpeg => 4,
        AssetKind::InkJson => 5,
        AssetKind::FileBlob => 6,
    }
}

fn recovery_observation(snapshot: RecoveryExportSnapshot) -> RecoveryObservation {
    RecoveryObservation::Observed {
        coverage: if snapshot.complete {
            RecoveryCoverage::Complete
        } else {
            RecoveryCoverage::Partial
        },
        items: snapshot
            .records
            .into_iter()
            .map(|record| RecoveryNotice {
                operation: record.operation,
                state: match record.state {
                    RecoveryState::AlreadyCommitted => RecoveryNoticeState::AlreadyCommitted,
                    RecoveryState::OriginalMissing => RecoveryNoticeState::OriginalMissing,
                    RecoveryState::AssociationReady => RecoveryNoticeState::AssociationReady,
                    RecoveryState::PayloadMissing => RecoveryNoticeState::PayloadMissing,
                    RecoveryState::PublishedUncommitted => {
                        RecoveryNoticeState::PublishedUncommitted
                    }
                    RecoveryState::Conflict => RecoveryNoticeState::Conflict,
                    RecoveryState::Damaged => RecoveryNoticeState::Damaged,
                },
            })
            .collect(),
        diagnostics: snapshot
            .diagnostics
            .into_iter()
            .map(|error| match error.kind {
                HistoryErrorKind::InvalidDocument => RecoveryDiagnosticCode::InvalidDocument,
                HistoryErrorKind::UnsupportedVersion => RecoveryDiagnosticCode::UnsupportedVersion,
                HistoryErrorKind::MissingObject => RecoveryDiagnosticCode::MissingObject,
                HistoryErrorKind::DamagedObject => RecoveryDiagnosticCode::DamagedObject,
                HistoryErrorKind::RelationshipMismatch => {
                    RecoveryDiagnosticCode::RelationshipMismatch
                }
                HistoryErrorKind::LimitExceeded => RecoveryDiagnosticCode::LimitExceeded,
                HistoryErrorKind::UnsafePath => RecoveryDiagnosticCode::UnsafePath,
                HistoryErrorKind::Io => RecoveryDiagnosticCode::Io,
                HistoryErrorKind::Conflict => RecoveryDiagnosticCode::Conflict,
                HistoryErrorKind::Busy => RecoveryDiagnosticCode::Busy,
                HistoryErrorKind::PendingMaterial => RecoveryDiagnosticCode::PendingMaterial,
                HistoryErrorKind::QuotaExceeded => RecoveryDiagnosticCode::QuotaExceeded,
            })
            .collect(),
    }
}

/// Borrows every non-history field; never clones or validates a stale candidate root.
struct ProgressSnapshot<'a> {
    candidate: &'a Progress,
    root: Option<&'a RootRef>,
}

impl Serialize for ProgressSnapshot<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Exhaustive destructuring makes a future Progress field a compile error
        // here rather than silently dropping it from backup. Match its field order.
        let Progress {
            version,
            settings,
            memories,
            reviews,
            suspended,
            deleted_entries,
            chat_action,
            ai_calls,
            study_seconds,
            deck_versions,
            writing_logs,
            japanese_drafts,
            chats,
            material_draft,
            material_sources,
            audio_history: _,
        } = self.candidate;
        let mut fields = serializer.serialize_struct("Progress", 16)?;
        fields.serialize_field("version", version)?;
        fields.serialize_field("settings", settings)?;
        fields.serialize_field("memories", memories)?;
        fields.serialize_field("reviews", reviews)?;
        fields.serialize_field("suspended", suspended)?;
        fields.serialize_field("deleted_entries", deleted_entries)?;
        fields.serialize_field("chat_action", chat_action)?;
        fields.serialize_field("ai_calls", ai_calls)?;
        fields.serialize_field("study_seconds", study_seconds)?;
        fields.serialize_field("deck_versions", deck_versions)?;
        fields.serialize_field("writing_logs", writing_logs)?;
        fields.serialize_field("japanese_drafts", japanese_drafts)?;
        fields.serialize_field("chats", chats)?;
        fields.serialize_field("material_draft", material_draft)?;
        fields.serialize_field("material_sources", material_sources)?;
        fields.serialize_field("audio_history", &self.root)?;
        fields.end()
    }
}

struct LimitedWriter<W> {
    inner: W,
    bytes: u64,
    limit: u64,
}

impl<W> LimitedWriter<W> {
    fn new(inner: W, limit: u64) -> Self {
        Self {
            inner,
            bytes: 0,
            limit,
        }
    }

    fn next_size(&self, length: u64) -> io::Result<u64> {
        self.bytes
            .checked_add(length)
            .filter(|&size| size <= self.limit)
            .ok_or_else(|| io::Error::other(SIZE_ERROR))
    }

    fn count(&mut self, length: u64) -> Result<(), String> {
        self.bytes = self.next_size(length).map_err(|error| error.to_string())?;
        Ok(())
    }
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let size = self.next_size(buffer.len() as u64)?;
        self.inner.write_all(buffer)?;
        self.bytes = size;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn json_count<T: Serialize + ?Sized>(value: &T, pretty: bool, limit: u64) -> Result<u64, String> {
    let mut writer = LimitedWriter::new(io::sink(), limit);
    if pretty {
        serde_json::to_writer_pretty(&mut writer, value)
    } else {
        serde_json::to_writer(&mut writer, value)
    }
    .map_err(|error| error.to_string())?;
    Ok(writer.bytes)
}

pub(super) fn bounded_progress_snapshot(
    candidate: &Progress,
    root: Option<&RootRef>,
    limit: u64,
) -> Result<Vec<u8>, String> {
    json_count(&candidate.material_draft, false, 4_000_000)?;
    json_count(&candidate.chats, false, 20_000_000)?;
    bounded_json(&ProgressSnapshot { candidate, root }, limit)
}

pub(super) fn bounded_json(value: &impl Serialize, limit: u64) -> Result<Vec<u8>, String> {
    let length = json_count(value, true, limit)?;
    let capacity = usize::try_from(length).map_err(|_| SIZE_ERROR.to_owned())?;
    let mut writer = LimitedWriter::new(Vec::with_capacity(capacity), length);
    serde_json::to_writer_pretty(&mut writer, value).map_err(|error| error.to_string())?;
    if writer.bytes != length {
        return Err(CONTENT_ERROR.into());
    }
    Ok(writer.inner)
}

pub(super) fn bounded_deck(deck: &[Entry]) -> Result<Vec<u8>, String> {
    // The empty deck is only the canonical header; no user-sized allocation.
    let mut count = LimitedWriter::new(io::sink(), DECK_LIMIT);
    count.count(model::deck_text(&[]).len() as u64)?;
    for entry in deck {
        // Replacing tab/CR/LF with ASCII space preserves their UTF-8 byte lengths.
        for field in [
            &entry.id,
            &entry.base,
            &entry.meaning,
            &entry.level,
            &entry.business,
            &entry.elevated,
            &entry.register,
            &entry.usage,
            &entry.context,
            &entry.example,
            &entry.translation,
            &entry.question,
            &entry.explanation,
            &entry.tag,
        ] {
            count.count(field.len() as u64)?;
        }
        for answer in &entry.answers {
            count.count(answer.len() as u64)?;
        }
        count.count(entry.answers.len().saturating_sub(1) as u64)?;
        count.count(14 + 1)?; // 15 base columns and the terminating newline.
        if !entry.replacements.is_empty() || !entry.examples.is_empty() {
            count.count(2)?;
            serde_json::to_writer(&mut count, &entry.replacements)
                .map_err(|error| error.to_string())?;
            serde_json::to_writer(&mut count, &entry.examples)
                .map_err(|error| error.to_string())?;
        }
    }
    let text = model::deck_text(deck);
    if text.len() as u64 != count.bytes {
        return Err(CONTENT_ERROR.into());
    }
    // This short-lived typed parse is the existing TSV acceptance boundary.
    drop(model::parse_deck(&text)?);
    Ok(text.into_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportPhase {
    GuardHeld,
    SnapshotReady,
    DirectoryCreated,
    BeforeChild,
    AfterChild,
    BeforeSourceRead,
    AfterSourceRead,
    BeforeFilePublish,
    AfterFilePublish,
    BeforeReadback,
    AfterReadback,
    BeforeFinalValidation,
    AfterMarkerPublish,
}

enum ExportEvent<'a> {
    Checkpoint {
        phase: ExportPhase,
        relative: Option<&'a Path>,
    },
    PayloadHeld {
        relative: &'a Path,
        len: usize,
        capacity: usize,
    },
    PayloadReleased {
        relative: &'a Path,
    },
}

fn checkpoint<O>(
    output: &CreatedExternalDirectory<'_>,
    observe: &mut O,
    phase: ExportPhase,
    relative: Option<&Path>,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    output.recheck()?;
    let result = observe(ExportEvent::Checkpoint { phase, relative });
    output.recheck()?;
    result
}

fn create_child<O>(
    output: &mut CreatedExternalDirectory<'_>,
    observe: &mut O,
    relative: &Path,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    checkpoint(output, observe, ExportPhase::BeforeChild, Some(relative))?;
    let created = output.create_child(relative);
    output.recheck()?;
    created?;
    checkpoint(output, observe, ExportPhase::AfterChild, Some(relative))
}

fn publish_file<O>(
    output: &CreatedExternalDirectory<'_>,
    relative: &Path,
    bytes: &[u8],
    observe: &mut O,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    checkpoint(
        output,
        observe,
        ExportPhase::BeforeFilePublish,
        Some(relative),
    )?;
    let published = write_new_external_file_under_guard(output, relative, bytes);
    output.recheck()?;
    published?;
    checkpoint(
        output,
        observe,
        ExportPhase::AfterFilePublish,
        Some(relative),
    )
}

fn with_payload<O>(
    output: &CreatedExternalDirectory<'_>,
    relative: &Path,
    bytes: Vec<u8>,
    observe: &mut O,
    use_bytes: impl FnOnce(&[u8], &mut O) -> Result<(), String>,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    let held = observe(ExportEvent::PayloadHeld {
        relative,
        len: bytes.len(),
        capacity: bytes.capacity(),
    });
    let operation = output
        .recheck()
        .and(held)
        .and_then(|()| use_bytes(&bytes, observe));
    // Even an observer or I/O failure must release the actual buffer first.
    drop(bytes);
    let released = observe(ExportEvent::PayloadReleased { relative });
    output.recheck()?;
    operation.and(released)
}

enum Payload<'a> {
    Asset(&'a AssetRef),
    History(&'a BlobRef),
}

impl Payload<'_> {
    fn relative(&self) -> PathBuf {
        match self {
            Self::Asset(reference) => Path::new("assets").join(reference.filename()),
            Self::History(reference) => {
                Path::new("audio-history/assets").join(format!("{}.bin", reference.sha256.as_str()))
            }
        }
    }

    fn read(&self, root: &Path) -> Result<Vec<u8>, String> {
        match self {
            Self::Asset(reference) => AssetStore::new(root.to_owned()).read(reference),
            Self::History(reference) => read_backup_object(root, reference).map_err(history_error),
        }
    }
}

fn copy_payload<O>(
    source: &Path,
    output: &CreatedExternalDirectory<'_>,
    payload: Payload<'_>,
    observe: &mut O,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    let relative = payload.relative();
    checkpoint(
        output,
        observe,
        ExportPhase::BeforeSourceRead,
        Some(&relative),
    )?;
    let read = payload.read(source);
    // Preserve a successful read until its actual drop/release is observed.
    // A failed read still runs the directory postcheck.
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) => {
            output.recheck()?;
            return Err(error);
        }
    };
    with_payload(output, &relative, bytes, observe, |bytes, observe| {
        checkpoint(
            output,
            observe,
            ExportPhase::AfterSourceRead,
            Some(&relative),
        )?;
        publish_file(output, &relative, bytes, observe)
    })?;
    output.with_checked_path(|path| {
        checkpoint(
            output,
            observe,
            ExportPhase::BeforeReadback,
            Some(&relative),
        )?;
        let bytes = payload.read(path)?;
        with_payload(output, &relative, bytes, observe, |_, observe| {
            checkpoint(output, observe, ExportPhase::AfterReadback, Some(&relative))
        })
    })
}

fn publish_metadata<O>(
    output: &CreatedExternalDirectory<'_>,
    relative: &Path,
    bytes: Vec<u8>,
    limit: u64,
    observe: &mut O,
) -> Result<(), String>
where
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
{
    publish_file(output, relative, &bytes, observe)?;
    output.with_checked_path(|path| {
        checkpoint(output, observe, ExportPhase::BeforeReadback, Some(relative))?;
        v2::recheck_v2_file(&path.join(relative), limit, &bytes)?;
        checkpoint(output, observe, ExportPhase::AfterReadback, Some(relative))
    })
}

fn checked_output_bytes(lengths: impl IntoIterator<Item = u64>) -> Result<u64, String> {
    lengths.into_iter().try_fold(0u64, |total, length| {
        total
            .checked_add(length)
            .ok_or_else(|| SIZE_ERROR.to_owned())
    })
}

fn publish_marker_with<M>(
    output: &CreatedExternalDirectory<'_>,
    bytes: &[u8],
    map_success: M,
) -> Result<(), String>
where
    M: FnOnce(()) -> Result<(), String>,
{
    write_new_external_file_under_guard(output, Path::new(MARKER), bytes).and_then(map_success)
}

// Production coordinator is supplied by the independently assigned implementer.
#[cfg(all(test, windows))]
mod coordinator_tests {
    use super::{checked_output_bytes, export_v2_with, ExportEvent, ExportPhase};
    use crate::{
        assets::{self, AssetKind, AssetStore},
        audio_history::{BlobRef, RootRef, Sha256},
        backup::{self, ExportV2Report, RecoveryObservation},
        model::{self, Entry},
        store::{self, Progress, ProgressGateError, Storage},
    };
    use serde_json::{json, Value};
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        ffi::c_void,
        fs::{self, OpenOptions},
        io::Read,
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
            process::CommandExt,
        },
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::atomic::{AtomicU64, Ordering},
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    const MARKER: &str = "learning-backup.json";
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ww5-es-private-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fn ordinary(path: &Path) -> bool {
                fs::symlink_metadata(path).is_ok_and(|m| {
                    m.file_attributes() & 0x400 == 0
                        && (!m.is_dir()
                            || fs::read_dir(path).is_ok_and(|e| {
                                e.into_iter().all(|e| e.is_ok_and(|e| ordinary(&e.path())))
                            }))
                })
            }
            if ordinary(&self.0) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Identity {
        volume: u64,
        id: [u8; 16],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut c_void,
            class: i32,
            buffer: *mut c_void,
            length: u32,
        ) -> i32;
    }
    fn identity(path: &Path) -> Identity {
        let file = OpenOptions::new()
            .access_mode(0x80)
            .share_mode(7)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(path)
            .expect("FIXTURE_FAILURE: identity open");
        let mut id = Identity {
            volume: 0,
            id: [0; 16],
        };
        // SAFETY: valid live handle and initialized FileIdInfo buffer.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                18,
                (&mut id as *mut Identity).cast(),
                24,
            )
        };
        assert_ne!(
            ok,
            0,
            "FIXTURE_FAILURE: FileIdInfo: {}",
            std::io::Error::last_os_error()
        );
        id
    }
    #[derive(Debug, PartialEq, Eq)]
    enum Bytes {
        Dir(Identity),
        File(Identity, Vec<u8>),
        LockedEmptyFile(Identity),
    }
    type Ledger = BTreeMap<PathBuf, Bytes>;
    fn ledger(base: &Path) -> Ledger {
        fn walk(base: &Path, dir: &Path, out: &mut Ledger) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert_eq!(
                    meta.file_attributes() & 0x400,
                    0,
                    "unexpected fixture reparse"
                );
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if meta.is_dir() {
                    out.insert(relative, Bytes::Dir(identity(&path)));
                    walk(base, &path, out);
                } else if path.file_name().is_some_and(|n| n == "app.lock") {
                    assert_eq!(meta.len(), 0, "synthetic held app.lock remains empty");
                    out.insert(relative, Bytes::LockedEmptyFile(identity(&path)));
                } else {
                    out.insert(
                        relative,
                        Bytes::File(identity(&path), fs::read(path).unwrap()),
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        if base.exists() {
            walk(base, base, &mut out);
        }
        out
    }
    fn sha(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
    }
    fn deck() -> Vec<Entry> {
        model::parse_deck(model::BUILTIN_DECK).unwrap()
    }
    struct Fixture {
        storage: Storage,
        root: PathBuf,
        dest: PathBuf,
        temp: Temp,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = Temp::new();
            let root = temp.0.join("source");
            let dest = temp.0.join("export");
            let storage = Storage::at(root.clone()).unwrap();
            fs::write(root.join("sentinel"), b"synthetic source sentinel").unwrap();
            Self {
                storage,
                root,
                dest,
                temp,
            }
        }
        fn history(&self, padding: usize, revision: u64) -> RootRef {
            let mut bytes = serde_json::to_vec(&json!({"schema_version":1,"revision":revision,"next_save_sequence":1,"trials":{},"receipts":{}})).unwrap();
            if padding != 0 {
                assert!(bytes.len() <= padding);
                bytes.resize(padding, b' ');
            }
            let a = AssetStore::new(self.root.join("audio-history"))
                .put(AssetKind::FileBlob, &bytes)
                .unwrap();
            let r = RootRef::new(BlobRef {
                sha256: Sha256::parse(&a.id).unwrap(),
                bytes: a.bytes,
            });
            self.set_head(&r);
            r
        }
        fn set_head(&self, r: &RootRef) {
            fs::write(
                self.root.join("progress.json"),
                serde_json::to_vec(&Progress {
                    audio_history: Some(r.clone()),
                    ..Progress::default()
                })
                .unwrap(),
            )
            .unwrap();
        }
        fn media(&self, bytes: &[u8]) -> PathBuf {
            let a = AssetStore::new(self.root.clone())
                .put(AssetKind::FileBlob, bytes)
                .unwrap();
            PathBuf::from("assets").join(format!("{}.bin", a.id))
        }
        fn rich(&self) {
            self.history(0, 0);
            self.media(b"synthetic media");
        }
        fn export<O>(&self, observe: &mut O) -> Result<ExportV2Report, String>
        where
            O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>,
        {
            export_v2_with(
                &self.storage,
                &self.dest,
                &deck(),
                &Progress::default(),
                |r| r,
                Ok,
                Ok,
                observe,
            )
        }
    }
    fn marker(dest: &Path) -> Value {
        serde_json::from_slice(&fs::read(dest.join(MARKER)).unwrap()).unwrap()
    }
    fn logical_bytes(dest: &Path) -> u64 {
        fn visit(dir: &Path) -> u64 {
            fs::read_dir(dir)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    let m = e.metadata().unwrap();
                    if m.is_dir() {
                        visit(&e.path())
                    } else {
                        m.len()
                    }
                })
                .sum()
        }
        visit(dest)
    }
    fn assert_unpublished(f: &Fixture) {
        assert!(!f.dest.join(MARKER).exists());
        assert!(backup::verify_v2(f.dest.clone()).is_err());
    }

    #[test]
    fn e02_success_publishes_marker_last_and_matches_public_verification() {
        let f = Fixture::new();
        f.rich();
        let before = ledger(&f.root);
        let mut phases = vec![];
        let report = f
            .export(&mut |event| {
                if let ExportEvent::Checkpoint { phase, .. } = event {
                    if phase != ExportPhase::AfterMarkerPublish {
                        assert!(
                            !f.dest.join(MARKER).exists(),
                            "marker published early at {phase:?}"
                        );
                    }
                    phases.push(phase);
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(phases.first(), Some(&ExportPhase::GuardHeld));
        assert_eq!(phases.last(), Some(&ExportPhase::AfterMarkerPublish));
        assert_eq!(
            phases
                .iter()
                .filter(|&&p| p == ExportPhase::AfterMarkerPublish)
                .count(),
            1
        );
        let v = backup::verify_v2(f.dest.clone()).unwrap();
        assert_eq!(report.omissions, *v.omissions());
        assert_eq!(report.output_bytes, logical_bytes(&f.dest));
        assert_eq!(ledger(&f.root), before);
    }

    #[test]
    fn e04_partial_and_all_seven_states_twelve_diagnostics_survive_actual_marker_and_verify() {
        let states = [
            "already_committed",
            "original_missing",
            "association_ready",
            "payload_missing",
            "published_uncommitted",
            "conflict",
            "damaged",
        ];
        let diagnostics = [
            "invalid_document",
            "unsupported_version",
            "missing_object",
            "damaged_object",
            "relationship_mismatch",
            "limit_exceeded",
            "unsafe_path",
            "io",
            "conflict",
            "busy",
            "pending_material",
            "quota_exceeded",
        ];
        for coverage in ["partial", "complete"] {
            for empty in [true, false] {
                let f = Fixture::new();
                let before = ledger(&f.root);
                let calls = Cell::new(0);
                let items: Vec<_> = if empty {
                    vec![]
                } else {
                    states.iter().enumerate().map(|(i,state)| json!({"operation":format!("22222222-2222-4222-8222-{i:012x}"),"state":state})).collect()
                };
                let expected = json!({"status":"observed","coverage":coverage,"items":items,"diagnostics":diagnostics});
                let mapped: RecoveryObservation = serde_json::from_value(expected.clone()).unwrap();
                let report = export_v2_with(&f.storage, &f.dest, &deck(), &Progress::default(),
                    |real| { calls.set(calls.get()+1); assert_eq!(serde_json::to_value(real).unwrap(), json!({"status":"observed","coverage":"complete","items":[],"diagnostics":[]})); mapped },
                    Ok, Ok, &mut |_| Ok(())).unwrap();
                assert_eq!(calls.get(), 1);
                assert_eq!(
                    serde_json::to_value(&report.omissions.recovery).unwrap(),
                    expected
                );
                assert_eq!(marker(&f.dest)["omissions"]["recovery"], expected);
                assert_eq!(
                    report.omissions,
                    *backup::verify_v2(f.dest.clone()).unwrap().omissions()
                );
                assert_eq!(
                    marker(&f.dest)["omissions"]["runtime"],
                    json!({"status":"not_observed"})
                );
                assert_eq!(ledger(&f.root), before);
            }
        }
    }

    // Rename only an open directory with NO open descendants; all fixture I/O is closed first.
    fn swap_leaf(f: &Fixture, relative: &Path) {
        let path = f.dest.join(relative);
        let parked = f.temp.0.join("parked");
        let old_id = identity(&path);
        let entries: Vec<_> = fs::read_dir(&path)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                assert!(
                    e.file_type().unwrap().is_file(),
                    "FIXTURE_FAILURE: only a leaf directory may be swapped"
                );
                (e.file_name(), fs::read(e.path()).unwrap())
            })
            .collect();
        fs::rename(&path, &parked)
            .expect("FIXTURE_FAILURE: actual leaf directory rename must succeed");
        fs::create_dir(&path).unwrap();
        for (name, bytes) in entries {
            fs::write(path.join(name), bytes).unwrap();
        }
        fs::write(path.join("replacement-sentinel"), b"must remain").unwrap();
        assert_eq!(identity(&parked), old_id);
        assert_ne!(identity(&path), old_id);
    }

    #[test]
    fn e05_actual_root_and_leaf_swaps_refuse_without_writes_or_cleanup_after_injection() {
        let cases = [
            (ExportPhase::DirectoryCreated, "", None),
            (ExportPhase::BeforeChild, "", None),
            (
                ExportPhase::BeforeChild,
                "audio-history",
                Some("audio-history/assets"),
            ),
            (ExportPhase::AfterChild, "assets", Some("assets")),
            (
                ExportPhase::AfterChild,
                "audio-history",
                Some("audio-history"),
            ),
            (
                ExportPhase::AfterChild,
                "audio-history/assets",
                Some("audio-history/assets"),
            ),
            (ExportPhase::BeforeFilePublish, "assets", None),
            (ExportPhase::BeforeReadback, "audio-history/assets", None),
            (ExportPhase::AfterReadback, "assets", None),
            (ExportPhase::BeforeFinalValidation, "assets", None),
            (
                ExportPhase::BeforeFinalValidation,
                "audio-history/assets",
                None,
            ),
        ];
        for (phase, target, selected) in cases {
            for observer_err in [false, true] {
                let f = Fixture::new();
                f.rich();
                let before = ledger(&f.root);
                let mut injected = None;
                let result = f.export(&mut |event| {
                    if let ExportEvent::Checkpoint {
                        phase: current,
                        relative,
                    } = event
                    {
                        if injected.is_none()
                            && current == phase
                            && selected.is_none_or(|s| relative == Some(Path::new(s)))
                            && f.dest.join(target).is_dir()
                        {
                            swap_leaf(&f, Path::new(target));
                            injected = Some(ledger(&f.temp.0));
                            if observer_err {
                                return Err("synthetic observer failure after real swap".into());
                            }
                        }
                    }
                    Ok(())
                });
                assert!(
                    injected.is_some(),
                    "fixture event never reached: {phase:?}/{target}"
                );
                assert!(result.is_err(), "accepted replacement: {phase:?}/{target}");
                assert_eq!(
                    ledger(&f.temp.0),
                    injected.unwrap(),
                    "post-injection write/cleanup: {phase:?}/{target}"
                );
                assert_eq!(ledger(&f.root), before);
                assert_unpublished(&f);
            }
        }
    }

    #[test]
    fn e05_changed_head_or_pending_at_snapshot_and_final_validation_never_rebases() {
        for phase in [
            ExportPhase::SnapshotReady,
            ExportPhase::BeforeFinalValidation,
        ] {
            for pending in [false, true] {
                let f = Fixture::new();
                let original = f.history(0, 0);
                let alternate = f.history(0, 1);
                f.set_head(&original);
                let mut injected = None;
                let result = f.export(&mut |event| {
                    if let ExportEvent::Checkpoint { phase: p, .. } = event {
                        if p == phase {
                            if pending {
                                fs::write(
                                    f.root.join("pending-material-commit.json"),
                                    b"synthetic pending",
                                )
                                .unwrap();
                            } else {
                                f.set_head(&alternate);
                            }
                            injected = Some(ledger(&f.temp.0));
                        }
                    }
                    Ok(())
                });
                assert!(injected.is_some());
                assert!(result.is_err());
                assert_eq!(ledger(&f.temp.0), injected.unwrap());
                assert_unpublished(&f);
                if phase == ExportPhase::SnapshotReady {
                    assert!(!f.dest.exists());
                }
            }
        }
    }

    #[test]
    fn e05_final_content_corruption_refuses_even_when_each_file_was_previously_read_back() {
        for target in ["custom.tsv", "progress.json", "asset", "history"] {
            let f = Fixture::new();
            let root = f.history(0, 0);
            let media = f.media(b"media contents");
            let relative = match target {
                "asset" => media,
                "history" => PathBuf::from("audio-history/assets")
                    .join(format!("{}.bin", root.as_blob().sha256.as_str())),
                _ => PathBuf::from(target),
            };
            let before = ledger(&f.root);
            let mut injected = None;
            let result = f.export(&mut |event| {
                if let ExportEvent::Checkpoint {
                    phase: ExportPhase::BeforeFinalValidation,
                    ..
                } = event
                {
                    let path = f.dest.join(&relative);
                    let mut bytes = fs::read(&path).unwrap();
                    bytes[0] ^= 1;
                    fs::write(path, bytes).unwrap();
                    injected = Some(ledger(&f.temp.0));
                }
                Ok(())
            });
            assert!(result.is_err(), "accepted changed {target}");
            assert!(injected.is_some());
            assert_eq!(ledger(&f.temp.0), injected.unwrap());
            assert_eq!(ledger(&f.root), before);
            assert_unpublished(&f);
        }
    }

    #[test]
    fn e06_each_pre_marker_checkpoint_error_stops_and_preserves_then_rejects_same_directory_retry()
    {
        use ExportPhase::*;
        for phase in [
            GuardHeld,
            SnapshotReady,
            DirectoryCreated,
            BeforeChild,
            AfterChild,
            BeforeSourceRead,
            AfterSourceRead,
            BeforeFilePublish,
            AfterFilePublish,
            BeforeReadback,
            AfterReadback,
            BeforeFinalValidation,
        ] {
            let f = Fixture::new();
            f.rich();
            let before = ledger(&f.root);
            let mut injected = None;
            let mut live = 0;
            let result = f.export(&mut |event| {
                match event {
                    ExportEvent::PayloadHeld { .. } => live += 1,
                    ExportEvent::PayloadReleased { .. } => {
                        assert!(live > 0);
                        live -= 1;
                    }
                    ExportEvent::Checkpoint { phase: p, .. }
                        if p == phase && injected.is_none() =>
                    {
                        injected = Some(ledger(&f.temp.0));
                        return Err("synthetic pre-marker failure".into());
                    }
                    _ => {}
                }
                Ok(())
            });
            assert!(injected.is_some(), "missing boundary: {phase:?}");
            assert!(result.is_err(), "{phase:?}");
            assert_eq!(live, 0, "payload leak on {phase:?}");
            assert_eq!(ledger(&f.root), before);
            assert_eq!(ledger(&f.temp.0), injected.unwrap());
            assert_unpublished(&f);
            if f.dest.exists() {
                let output = ledger(&f.temp.0);
                assert!(f.export(&mut |_| Ok(())).is_err());
                assert_eq!(ledger(&f.temp.0), output);
            } else {
                f.export(&mut |_| Ok(()))
                    .expect("new destination retry after pre-create failure");
            }
        }
    }

    #[test]
    fn e06_metadata_boundaries_and_existing_leaf_intrusion_preserve_injected_bytes() {
        for target in ["custom.tsv", "progress.json"] {
            for phase in [
                ExportPhase::BeforeFilePublish,
                ExportPhase::AfterFilePublish,
                ExportPhase::BeforeReadback,
                ExportPhase::AfterReadback,
            ] {
                let f = Fixture::new();
                f.rich();
                let mut injected = None;
                let result = f.export(&mut |event| {
                    if let ExportEvent::Checkpoint { phase: p, relative } = event {
                        if p == phase && relative == Some(Path::new(target)) {
                            if phase == ExportPhase::BeforeFilePublish {
                                fs::write(f.dest.join(target), b"intruder bytes").unwrap();
                            }
                            injected = Some(ledger(&f.temp.0));
                            if phase != ExportPhase::BeforeFilePublish {
                                return Err("synthetic metadata fault".into());
                            }
                        }
                    }
                    Ok(())
                });
                assert!(
                    injected.is_some(),
                    "metadata event missing {target}/{phase:?}"
                );
                assert!(result.is_err());
                assert_eq!(ledger(&f.temp.0), injected.unwrap());
                assert_unpublished(&f);
            }
        }
    }

    #[test]
    fn e06_marker_helper_err_is_reconciled_after_real_publish_and_observer_is_still_called() {
        let f = Fixture::new();
        f.rich();
        let before = ledger(&f.root);
        let order = RefCell::new(Vec::new());
        let expected = RefCell::new(None);
        let report = export_v2_with(
            &f.storage,
            &f.dest,
            &deck(),
            &Progress::default(),
            |r| r,
            Ok,
            |()| {
                backup::verify_v2(f.dest.clone())
                    .expect("actual complete marker must precede mapped helper Err");
                *expected.borrow_mut() = Some(fs::read(f.dest.join(MARKER)).unwrap());
                order.borrow_mut().push("helper_err");
                Err("synthetic helper return error AFTER real successful publish".into())
            },
            &mut |event| {
                if let ExportEvent::Checkpoint {
                    phase: ExportPhase::AfterMarkerPublish,
                    ..
                } = event
                {
                    assert_eq!(*order.borrow(), vec!["helper_err"]);
                    order.borrow_mut().push("after_marker");
                }
                Ok(())
            },
        )
        .expect("exact real marker makes helper Err reconcilable");
        assert_eq!(*order.borrow(), vec!["helper_err", "after_marker"]);
        assert_eq!(
            fs::read(f.dest.join(MARKER)).unwrap(),
            expected.into_inner().unwrap()
        );
        assert_eq!(report.output_bytes, logical_bytes(&f.dest));
        assert_eq!(ledger(&f.root), before);
    }

    #[test]
    fn e06_marker_observer_err_alone_still_runs_exact_reconciliation() {
        let f = Fixture::new();
        f.rich();
        let before = ledger(&f.root);
        let helper = Cell::new(0);
        let observer = Cell::new(0);
        let mut expected = None;
        export_v2_with(
            &f.storage,
            &f.dest,
            &deck(),
            &Progress::default(),
            |r| r,
            Ok,
            |()| {
                helper.set(helper.get() + 1);
                Ok(())
            },
            &mut |event| {
                if let ExportEvent::Checkpoint {
                    phase: ExportPhase::AfterMarkerPublish,
                    ..
                } = event
                {
                    assert_eq!(helper.get(), 1);
                    observer.set(observer.get() + 1);
                    expected = Some(fs::read(f.dest.join(MARKER)).unwrap());
                    return Err("synthetic observer-only error".into());
                }
                Ok(())
            },
        )
        .expect("observer Err cannot hide exact published marker");
        assert_eq!(helper.get(), 1);
        assert_eq!(observer.get(), 1);
        assert_eq!(fs::read(f.dest.join(MARKER)).unwrap(), expected.unwrap());
        backup::verify_v2(f.dest.clone()).unwrap();
        assert_eq!(ledger(&f.root), before);
    }

    #[test]
    fn e06_after_marker_missing_third_bytes_directory_and_identity_change_are_distinct_failures() {
        for case in ["missing", "third", "directory", "identity"] {
            let f = Fixture::new();
            f.rich();
            let before = ledger(&f.root);
            let mut injected = None;
            let result = f.export(&mut |event| {
                if let ExportEvent::Checkpoint {
                    phase: ExportPhase::AfterMarkerPublish,
                    ..
                } = event
                {
                    let path = f.dest.join(MARKER);
                    assert!(path.is_file());
                    match case {
                        "missing" => fs::remove_file(path).unwrap(),
                        "third" => fs::write(path, b"third party marker").unwrap(),
                        "directory" => {
                            fs::remove_file(&path).unwrap();
                            fs::create_dir(path).unwrap();
                        }
                        "identity" => swap_leaf(&f, Path::new("assets")),
                        _ => unreachable!(),
                    }
                    injected = Some(ledger(&f.temp.0));
                    return Err("observer error must not skip reconciliation".into());
                }
                Ok(())
            });
            let err = match result {
                Ok(_) => panic!("accepted marker condition: {case}"),
                Err(e) => e,
            };
            assert!(injected.is_some());
            assert_eq!(ledger(&f.temp.0), injected.unwrap());
            assert_eq!(ledger(&f.root), before);
            if case == "missing" {
                assert!(
                    err.contains("未完了") && !err.contains("不明"),
                    "safe absence is incomplete: {err}"
                );
            } else {
                assert!(
                    err.contains("不明"),
                    "uncertain result must be distinguishable: {case}: {err}"
                );
            }
            if case == "identity" {
                backup::verify_v2(f.dest.clone()).expect(
                    "later standalone verify is separate from original-token identity refusal",
                );
            } else {
                assert!(backup::verify_v2(f.dest.clone()).is_err());
            }
        }
    }

    #[test]
    fn e05_source_changes_during_copy_are_rejected_without_modifying_either_ledger_further() {
        for remove in [false, true] {
            let f = Fixture::new();
            f.rich();
            let mut injected = None;
            let result = f.export(&mut |event| {
                if let ExportEvent::Checkpoint {
                    phase: ExportPhase::BeforeSourceRead,
                    relative: Some(relative),
                } = event
                {
                    if injected.is_none() {
                        let path = f.root.join(relative);
                        if remove {
                            fs::remove_file(&path).unwrap();
                        } else {
                            let mut bytes = fs::read(&path).unwrap();
                            bytes[0] ^= 1;
                            fs::write(path, bytes).unwrap();
                        }
                        injected = Some(ledger(&f.temp.0));
                    }
                }
                Ok(())
            });
            assert!(injected.is_some());
            assert!(result.is_err());
            assert_eq!(ledger(&f.temp.0), injected.unwrap());
            assert_unpublished(&f);
        }
    }

    #[test]
    fn e06_unreadable_marker_is_unknown_then_original_bytes_verify_after_handle_release() {
        let f = Fixture::new();
        f.rich();
        let mut held = None;
        let mut at_publish = None;
        let mut expected = None;
        let result = f.export(&mut |event| {
            if let ExportEvent::Checkpoint {
                phase: ExportPhase::AfterMarkerPublish,
                ..
            } = event
            {
                expected = Some(fs::read(f.dest.join(MARKER)).unwrap());
                at_publish = Some(ledger(&f.temp.0));
                held = Some(
                    OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(f.dest.join(MARKER))
                        .expect("FIXTURE_FAILURE: exclusive marker handle"),
                );
                assert!(
                    fs::read(f.dest.join(MARKER)).is_err(),
                    "FIXTURE_FAILURE: marker read must be denied while held"
                );
            }
            Ok(())
        });
        let err = match result {
            Ok(_) => panic!("unreadable marker accepted"),
            Err(e) => e,
        };
        assert!(err.contains("不明"), "{err}");
        assert!(held.is_some());
        drop(held);
        assert_eq!(ledger(&f.temp.0), at_publish.unwrap());
        assert_eq!(fs::read(f.dest.join(MARKER)).unwrap(), expected.unwrap());
        backup::verify_v2(f.dest.clone()).unwrap();
    }

    #[test]
    fn e06_existing_marker_before_final_validation_is_never_overwritten_or_cleaned() {
        let f = Fixture::new();
        f.rich();
        let mut injected = None;
        let result = f.export(&mut |event| {
            if let ExportEvent::Checkpoint {
                phase: ExportPhase::BeforeFinalValidation,
                ..
            } = event
            {
                fs::write(f.dest.join(MARKER), b"pre-existing marker sentinel").unwrap();
                injected = Some(ledger(&f.temp.0));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(injected.is_some());
        assert_eq!(ledger(&f.temp.0), injected.unwrap());
        assert!(backup::verify_v2(f.dest.clone()).is_err());
    }

    #[test]
    fn e06_real_marker_helper_error_never_calls_success_mapper_or_overwrites_leaf() {
        let f = Fixture::new();
        let guard = store::acquire_external_export().unwrap();
        let output = store::plan_new_external_directory(&f.root, &f.dest, &guard)
            .unwrap()
            .create()
            .unwrap();
        fs::write(f.dest.join(MARKER), b"existing marker sentinel").unwrap();
        let before = ledger(&f.temp.0);
        let calls = Cell::new(0);
        let result = super::publish_marker_with(&output, b"proposed marker", |()| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(calls.get(), 0);
        assert_eq!(ledger(&f.temp.0), before);
    }

    #[test]
    fn e06_payload_observer_errors_release_owned_bytes_and_stop_before_marker() {
        for fail_on_hold in [false, true] {
            let f = Fixture::new();
            f.rich();
            let before = ledger(&f.root);
            let mut live = 0;
            let mut failed = false;
            let result = f.export(&mut |event| {
                match event {
                    ExportEvent::PayloadHeld { .. } => {
                        live += 1;
                        if fail_on_hold && !failed {
                            failed = true;
                            return Err("synthetic hold observer error".into());
                        }
                    }
                    ExportEvent::PayloadReleased { .. } => {
                        assert!(live > 0);
                        live -= 1;
                        if !fail_on_hold && !failed {
                            failed = true;
                            return Err("synthetic release observer error".into());
                        }
                    }
                    _ => {}
                }
                Ok(())
            });
            assert!(failed);
            assert!(result.is_err());
            assert_eq!(live, 0);
            assert_eq!(ledger(&f.root), before);
            assert_unpublished(&f);
        }
    }

    #[test]
    fn e07_read_backup_object_checks_real_small_bytes_declared_length_and_12mib_cap() {
        let f = Fixture::new();
        let root = f.history(0, 0);
        let reference = root.as_blob();
        let path = f
            .root
            .join("audio-history/assets")
            .join(format!("{}.bin", reference.sha256.as_str()));
        let before = ledger(&f.temp.0);
        assert_eq!(
            crate::audio_history::read_backup_object(&f.root, reference).unwrap(),
            fs::read(path).unwrap()
        );
        let mut wrong = reference.clone();
        wrong.bytes += 1;
        assert!(crate::audio_history::read_backup_object(&f.root, &wrong).is_err());
        let too_large = BlobRef {
            sha256: sha(b"nonexistent oversized reference"),
            bytes: 12 * 1024 * 1024 + 1,
        };
        let error = crate::audio_history::read_backup_object(&f.root, &too_large).unwrap_err();
        assert_eq!(
            error.kind,
            crate::audio_history::HistoryErrorKind::LimitExceeded
        );
        assert_eq!(ledger(&f.temp.0), before);
    }

    #[test]
    fn e07_checked_sum_accepts_empty_and_max_but_refuses_overflow() {
        assert_eq!(checked_output_bytes([]).unwrap(), 0);
        assert_eq!(checked_output_bytes([u64::MAX]).unwrap(), u64::MAX);
        assert_eq!(checked_output_bytes([1, u64::MAX - 1]).unwrap(), u64::MAX);
        assert!(checked_output_bytes([u64::MAX, 1]).is_err());
    }

    #[test]
    fn e07_capacity_zero_short_exact_and_query_failure_are_checked_before_create() {
        let reference = Fixture::new();
        reference.rich();
        reference.export(&mut |_| Ok(())).unwrap();
        let required = logical_bytes(&reference.dest);
        for available in [
            Ok(0),
            Ok(required - 1),
            Ok(required),
            Err("synthetic capacity query failure".to_owned()),
        ] {
            let f = Fixture::new();
            f.rich();
            let before = ledger(&f.temp.0);
            let calls = Cell::new(0);
            let succeeds = available == Ok(required);
            let result = export_v2_with(
                &f.storage,
                &f.dest,
                &deck(),
                &Progress::default(),
                |r| r,
                |real| {
                    assert!(real >= required, "fixture disk lacks required space");
                    calls.set(calls.get() + 1);
                    available
                },
                Ok,
                &mut |_| Ok(()),
            );
            assert_eq!(calls.get(), 1);
            if succeeds {
                assert_eq!(result.unwrap().output_bytes, required);
                backup::verify_v2(f.dest.clone()).unwrap();
            } else {
                assert!(result.is_err());
                assert!(!f.dest.exists());
                assert_eq!(ledger(&f.temp.0), before);
            }
        }
    }

    #[test]
    fn e07_identical_hash_in_two_directories_counts_two_physical_files() {
        let f = Fixture::new();
        let root = f.history(0, 0);
        let relative = PathBuf::from("audio-history/assets")
            .join(format!("{}.bin", root.as_blob().sha256.as_str()));
        let bytes = fs::read(f.root.join(&relative)).unwrap();
        let media = f.media(&bytes);
        let report = f.export(&mut |_| Ok(())).unwrap();
        let m = marker(&f.dest);
        assert_eq!(m["history"]["objects"].as_array().unwrap().len(), 1);
        assert_eq!(m["assets"].as_array().unwrap().len(), 1);
        assert_eq!(fs::read(f.dest.join(relative)).unwrap(), bytes);
        assert_eq!(fs::read(f.dest.join(media)).unwrap(), bytes);
        assert_eq!(report.output_bytes, logical_bytes(&f.dest));
        assert_eq!(
            report.output_bytes,
            2 * bytes.len() as u64
                + fs::metadata(f.dest.join("custom.tsv")).unwrap().len()
                + fs::metadata(f.dest.join("progress.json")).unwrap().len()
                + fs::metadata(f.dest.join(MARKER)).unwrap().len()
        );
    }

    #[test]
    fn e08_common_gate_is_held_at_every_checkpoint_including_after_marker() {
        let f = Fixture::new();
        f.rich();
        let mut count = 0;
        f.export(&mut |event| {
            if let ExportEvent::Checkpoint { .. } = event {
                assert!(matches!(
                    store::acquire_progress_write(),
                    Err(ProgressGateError::Reentrant)
                ));
                assert!(matches!(
                    store::acquire_external_export(),
                    Err(ProgressGateError::Reentrant)
                ));
                count += 1;
            }
            Ok(())
        })
        .unwrap();
        assert!(count >= 14);
        assert!(store::acquire_progress_write().is_ok());
    }

    fn isolated(name: &str, body: impl FnOnce()) {
        let exact = format!("backup::export_v2::coordinator_tests::{name}");
        const ENV: &str = "WW5_ES_ISOLATED";
        if std::env::var(ENV).as_deref() == Ok(exact.as_str()) {
            body();
            println!("ES_CHILD_OK:{exact}");
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([&exact, "--exact", "--nocapture", "--test-threads=1"])
            .env(ENV, &exact)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.0)
            .creation_flags(0x08000000)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let drain = |mut pipe: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut out = String::new();
                pipe.read_to_string(&mut out).unwrap();
                out
            })
        };
        let out = drain(Box::new(stdout));
        let err = drain(Box::new(stderr));
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut timeout = false;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                timeout = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let status = child.wait().unwrap();
        let out = out.join().unwrap();
        let err = err.join().unwrap();
        assert!(
            !timeout,
            "FIXTURE_FAILURE: killed/reaped child timeout\n{out}\n{err}"
        );
        assert!(status.success(), "{out}\n{err}");
        assert!(
            out.contains("running 1 test")
                && out.contains("1 passed; 0 failed")
                && out.contains(&format!("ES_CHILD_OK:{exact}"))
        );
    }

    #[test]
    fn e08_write_block_allows_export_without_unblocking_normal_save() {
        isolated(
            "e08_write_block_allows_export_without_unblocking_normal_save",
            || {
                let f = Fixture::new();
                f.rich();
                let before = ledger(&f.root);
                let guard = store::acquire_progress_write().unwrap();
                guard.block_writes();
                drop(guard);
                f.export(&mut |_| Ok(())).unwrap();
                backup::verify_v2(f.dest.clone()).unwrap();
                assert!(matches!(
                    store::acquire_progress_write(),
                    Err(ProgressGateError::WriteBlocked)
                ));
                assert!(f.storage.save(&Progress::default()).is_err());
                assert_eq!(ledger(&f.root), before);
            },
        );
    }

    #[test]
    fn e04_recovery_count_limit_accepts_exact_100000_diagnostics_and_rejects_one_more() {
        for count in [100_000, 100_001] {
            let f = Fixture::new();
            let before = ledger(&f.temp.0);
            let recovery:RecoveryObservation=serde_json::from_value(json!({"status":"observed","coverage":"partial","items":[],"diagnostics":vec!["io";count]})).unwrap();
            let result = export_v2_with(
                &f.storage,
                &f.dest,
                &deck(),
                &Progress::default(),
                |_| recovery,
                Ok,
                Ok,
                &mut |_| Ok(()),
            );
            if count == 100_000 {
                result.unwrap();
                let m = marker(&f.dest);
                assert_eq!(
                    m["omissions"]["recovery"]["diagnostics"]
                        .as_array()
                        .unwrap()
                        .len(),
                    count
                );
                backup::verify_v2(f.dest.clone()).unwrap();
            } else {
                assert!(result.is_err());
                assert_eq!(ledger(&f.temp.0), before);
                assert!(!f.dest.exists());
            }
        }
    }

    // Independent wire oracle; key ordering cannot change pretty JSON byte length.
    fn manifest_value(recovery: Value) -> Value {
        json!({"version":2,"deck_sha256":assets::sha256(model::deck_text(&deck()).as_bytes()).unwrap(),
            "progress_sha256":assets::sha256(&serde_json::to_vec_pretty(&Progress::default()).unwrap()).unwrap(),
            "assets":[],"history":{"root":null,"objects":[]},
            "omissions":{"runtime":{"status":"not_observed"},"recovery":recovery}})
    }
    fn notices(count: usize) -> Vec<Value> {
        (0..count).map(|i|json!({"operation":format!("44444444-4444-4444-8444-{i:012x}"),"state":"damaged"})).collect()
    }
    fn recovery_value(items: Vec<Value>) -> Value {
        json!({"status":"observed","coverage":"complete","items":items,"diagnostics":[]})
    }
    #[test]
    fn e07_large_manifest_exact_8000000_bytes_accepts_and_one_more_refuses() {
        let first = serde_json::to_vec_pretty(&manifest_value(recovery_value(notices(1))))
            .unwrap()
            .len();
        let second = serde_json::to_vec_pretty(&manifest_value(recovery_value(notices(2))))
            .unwrap()
            .len();
        let stride = second - first;
        let count = 1 + (8_000_000 - first) / stride;
        assert!(
            count < 100_000,
            "fixture targets byte cap independently of count cap"
        );
        let remainder = 8_000_000 - (first + (count - 1) * stride);
        for extra in [0, 1] {
            let mut items = notices(count);
            // conflict is exactly one UTF-8 byte longer than damaged.
            for item in items.iter_mut().take(remainder + extra) {
                item["state"] = json!("conflict");
            }
            let recovery = recovery_value(items);
            assert_eq!(
                serde_json::to_vec_pretty(&manifest_value(recovery.clone()))
                    .unwrap()
                    .len(),
                8_000_000 + extra
            );
            let mapped: RecoveryObservation = serde_json::from_value(recovery).unwrap();
            let f = Fixture::new();
            let before = ledger(&f.temp.0);
            let result = export_v2_with(
                &f.storage,
                &f.dest,
                &deck(),
                &Progress::default(),
                |_| mapped,
                Ok,
                Ok,
                &mut |_| Ok(()),
            );
            if extra == 0 {
                result.unwrap();
                assert_eq!(fs::metadata(f.dest.join(MARKER)).unwrap().len(), 8_000_000);
                backup::verify_v2(f.dest.clone()).unwrap();
            } else {
                assert!(result.is_err());
                assert_eq!(ledger(&f.temp.0), before);
                assert!(!f.dest.exists());
            }
        }
        report_peak("manifest_exact_and_plus_one");
    }

    #[test]
    fn e07_root_limit_plus_one_refuses_before_output_creation() {
        let f = Fixture::new();
        f.history(8 * 1024 * 1024 + 1, 0);
        let before = ledger(&f.temp.0);
        assert!(f.export(&mut |_| Ok(())).is_err());
        assert!(!f.dest.exists());
        assert_eq!(ledger(&f.temp.0), before);
    }

    #[test]
    fn e07_large_max_root_and_three_max_payloads_hold_only_one_payload_at_a_time() {
        let f = Fixture::new();
        f.history(8 * 1024 * 1024, 0);
        for byte in [17, 29, 43] {
            f.media(&vec![byte; 12 * 1024 * 1024]);
        }
        fn digests(path: &Path) -> BTreeMap<PathBuf, (u64, String)> {
            fn walk(base: &Path, path: &Path, out: &mut BTreeMap<PathBuf, (u64, String)>) {
                for entry in fs::read_dir(path).unwrap() {
                    let entry = entry.unwrap();
                    let path = entry.path();
                    let meta = entry.metadata().unwrap();
                    if meta.is_dir() {
                        walk(base, &path, out);
                    } else {
                        let bytes = if entry.file_name() == "app.lock" {
                            assert_eq!(meta.len(), 0);
                            vec![]
                        } else {
                            fs::read(&path).unwrap()
                        };
                        out.insert(
                            path.strip_prefix(base).unwrap().to_owned(),
                            (meta.len(), assets::sha256(&bytes).unwrap()),
                        );
                    }
                }
            }
            let mut out = BTreeMap::new();
            walk(path, path, &mut out);
            out
        }
        let source_before = digests(&f.root);
        let mut live: Option<(PathBuf, usize)> = None;
        let mut peak_count = 0;
        let mut peak_capacity = 0;
        let mut peak_len = 0;
        let mut held = BTreeMap::<PathBuf, usize>::new();
        let mut released = 0;
        let report = f
            .export(&mut |event| {
                match event {
                    ExportEvent::PayloadHeld {
                        relative,
                        len,
                        capacity,
                    } => {
                        assert!(live.is_none(), "overlapping payload ownership");
                        assert!(capacity >= len);
                        assert!(
                            len <= 12 * 1024 * 1024,
                            "payload exceeds existing individual cap"
                        );
                        live = Some((relative.to_owned(), len));
                        peak_count = peak_count.max(1);
                        peak_capacity = peak_capacity.max(capacity);
                        peak_len = peak_len.max(len);
                        *held.entry(relative.to_owned()).or_default() += 1;
                    }
                    ExportEvent::PayloadReleased { relative } => {
                        let (path, _) = live.take().expect("release without owned payload");
                        assert_eq!(path, relative);
                        released += 1;
                    }
                    ExportEvent::Checkpoint {
                        phase: ExportPhase::BeforeReadback,
                        ..
                    } => assert!(
                        live.is_none(),
                        "copy buffer must be dropped before readback"
                    ),
                    _ => {}
                }
                Ok(())
            })
            .unwrap();
        assert!(live.is_none());
        assert_eq!(peak_count, 1);
        assert_eq!(peak_len, 12 * 1024 * 1024);
        assert_eq!(held.values().sum::<usize>(), released);
        for relative in fs::read_dir(f.root.join("assets"))
            .unwrap()
            .map(|e| PathBuf::from("assets").join(e.unwrap().file_name()))
        {
            assert_eq!(
                held.get(&relative),
                Some(&2),
                "one source buffer and one readback buffer per payload"
            );
        }
        assert_eq!(report.output_bytes, logical_bytes(&f.dest));
        backup::verify_v2(f.dest.clone()).unwrap();
        assert_eq!(digests(&f.root), source_before);
        println!("ES_PAYLOAD_PEAK live_count={peak_count} len={peak_len} capacity={peak_capacity} scope=coordinator_event_owned_vec_only");
        report_peak("root_8MiB_three_payloads_12MiB");
    }

    fn report_peak(case: &str) {
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            cb: u32,
            faults: u32,
            peak_working: usize,
            working: usize,
            peak_paged: usize,
            paged: usize,
            peak_nonpaged: usize,
            nonpaged: usize,
            pagefile: usize,
            peak_pagefile: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
        }
        #[link(name = "psapi")]
        extern "system" {
            fn GetProcessMemoryInfo(
                process: *mut c_void,
                counters: *mut Counters,
                size: u32,
            ) -> i32;
        }
        let mut counters = Counters::default();
        let size = std::mem::size_of::<Counters>() as u32;
        counters.cb = size;
        // SAFETY: this process pseudo-handle and initialized native counters buffer.
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
        assert_ne!(ok, 0, "FIXTURE_FAILURE: process counter query");
        println!("ES_PROCESS_PEAK case={case} working_set_bytes={} pagefile_bytes={} scope=whole_test_process",counters.peak_working,counters.peak_pagefile);
    }

    #[test]
    fn e08_poison_refuses_export_without_creating_destination() {
        isolated(
            "e08_poison_refuses_export_without_creating_destination",
            || {
                let f = Fixture::new();
                let before = ledger(&f.temp.0);
                assert!(std::thread::spawn(|| {
                    let _guard = store::acquire_progress_write().unwrap();
                    panic!("intentional isolated poison");
                })
                .join()
                .is_err());
                assert!(matches!(
                    store::acquire_external_export(),
                    Err(ProgressGateError::Poisoned)
                ));
                assert!(f.export(&mut |_| Ok(())).is_err());
                assert_eq!(ledger(&f.temp.0), before);
            },
        );
    }
}
