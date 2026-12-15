//! Explicit learning-data backup: deck, progress, source snapshots and all media originals.
mod export_v2;
mod restore_prepare;
mod v2;

pub use export_v2::{export_v2, ExportV2Report};

pub use v2::{
    verify_v2, BackupOmissions, RecoveryCoverage, RecoveryDiagnosticCode, RecoveryNotice,
    RecoveryNoticeState, RecoveryObservation, RuntimeObservation, VerifiedBackupV2,
};

use crate::{
    assets::{sha256, AssetRef, AssetStore},
    model::{self, Entry},
    store::{
        acquire_external_export, acquire_progress_write, atomic_write,
        create_external_directory_under_guard, read_progress_for_backup,
        write_external_file_under_guard, ExternalExportGuard, Progress, ProgressGateError,
        ProgressWriteGuard, Storage,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    deck_sha256: String,
    progress_sha256: String,
    assets: Vec<AssetRef>,
}
/// Read-only differences and conservative additional-file byte estimates.
#[derive(PartialEq, Eq)]
pub struct RestoreSummary {
    old_deck_count: Option<usize>,
    new_deck_count: usize,
    added_ids: Vec<String>,
    changed_ids: Vec<String>,
    removed_ids: Vec<String>,
    history_added: Vec<crate::audio_history::TrialId>,
    history_duplicates: Vec<crate::audio_history::TrialId>,
    history_next_count: u64,
    history_trash_count: u64,
    history_root_changed: bool,
    media_count: usize,
    media_missing_bytes: u64,
    omissions: Option<BackupOmissions>,
    history_quota: crate::audio_history::QuotaPlan,
    disk_upper_bytes: u64,
}
impl RestoreSummary {
    pub fn old_deck_count(&self) -> Option<usize> {
        self.old_deck_count
    }
    pub fn new_deck_count(&self) -> usize {
        self.new_deck_count
    }
    pub fn added_ids(&self) -> &[String] {
        &self.added_ids
    }
    pub fn changed_ids(&self) -> &[String] {
        &self.changed_ids
    }
    pub fn removed_ids(&self) -> &[String] {
        &self.removed_ids
    }
    pub fn history_added(&self) -> &[crate::audio_history::TrialId] {
        &self.history_added
    }
    pub fn history_duplicates(&self) -> &[crate::audio_history::TrialId] {
        &self.history_duplicates
    }
    pub fn history_next_count(&self) -> u64 {
        self.history_next_count
    }
    pub fn history_trash_count(&self) -> u64 {
        self.history_trash_count
    }
    pub fn history_root_changed(&self) -> bool {
        self.history_root_changed
    }
    pub fn media_count(&self) -> usize {
        self.media_count
    }
    pub fn media_missing_bytes(&self) -> u64 {
        self.media_missing_bytes
    }
    pub fn omissions(&self) -> Option<&BackupOmissions> {
        self.omissions.as_ref()
    }
    pub fn history_quota(&self) -> &crate::audio_history::QuotaPlan {
        &self.history_quota
    }
    pub fn disk_upper_bytes(&self) -> u64 {
        self.disk_upper_bytes
    }
}
pub struct Prepared {
    pub progress: Progress,
    pub deck: Vec<Entry>,
    pub path: PathBuf,
    assets: Vec<AssetRef>,
    preview: Option<restore_prepare::RestorePreview>,
    source: restore_prepare::SourceSeal,
}
#[derive(Clone, Copy)]
struct Limits {
    progress: u64,
    manifest: u64,
}
const DEFAULT_LIMITS: Limits = Limits {
    progress: crate::commit::PROGRESS_LIMIT,
    manifest: 8_000_000,
};

pub fn verify_references(root: &Path, progress: &Progress) -> Result<(), String> {
    let store = AssetStore::new(root.to_owned());
    let mut seen = std::collections::HashSet::new();
    for reference in referenced_assets(progress) {
        let reference = reference?;
        if seen.insert((reference.id.clone(), reference.kind, reference.bytes)) {
            store.read(reference)?;
        }
    }
    Ok(())
}

fn referenced_assets(progress: &Progress) -> impl Iterator<Item = Result<&AssetRef, String>> {
    let chats = progress.chats.iter().flat_map(|c| {
        c.draft_attachments
            .iter()
            .chain(c.exchanges.iter().flat_map(|e| e.attachments.iter()))
    });
    let sources = progress
        .material_sources
        .iter()
        .chain(progress.material_draft.iter().map(|d| &d.source))
        .flat_map(|s| {
            s.snapshots
                .iter()
                .flat_map(|s| s.exchange.attachments.iter())
        });
    chats.chain(sources).flat_map(|attachment| {
        std::iter::once(attachment.validate().map(|_| &attachment.original)).chain(
            attachment
                .image
                .iter()
                .chain(attachment.background.iter())
                .map(Ok),
        )
    })
}
pub fn export(root: &Path, dest: &Path, deck: &[Entry], progress: &Progress) -> Result<(), String> {
    export_with_limits(root, dest, deck, progress, DEFAULT_LIMITS)
}
fn export_with_limits(
    root: &Path,
    dest: &Path,
    deck: &[Entry],
    progress: &Progress,
    limits: Limits,
) -> Result<(), String> {
    let guard = acquire_external_export().map_err(ProgressGateError::message)?;
    #[cfg(all(test, windows))]
    i2_export_backup::observe_export(i2_export_backup::ExportStage::BeforeContent, dest, &guard);
    let deck = model::deck_text(deck);
    model::parse_deck(&deck)?;
    if deck.len() as u64 > crate::commit::DECK_LIMIT {
        return Err("バックアップの教材が大きすぎます。".into());
    }
    let bytes = legacy_export_bytes_under_guard(root, progress, limits.progress, &guard)?;
    verify_references(root, progress)?;
    let store = AssetStore::new(root.to_owned());
    let assets = store.inventory()?;
    let manifest = Manifest {
        version: 1,
        deck_sha256: sha256(deck.as_bytes())?,
        progress_sha256: sha256(&bytes)?,
        assets,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    if manifest_bytes.len() as u64 > limits.manifest {
        return Err("バックアップの管理情報が大きすぎます。".into());
    }
    // Never merge into or overwrite an existing backup directory.
    let dest = create_external_directory_under_guard(root, dest, &guard)?;
    #[cfg(all(test, windows))]
    i2_export_backup::observe_export(i2_export_backup::ExportStage::AfterDirectory, &dest, &guard);
    let target = AssetStore::new(dest.clone());
    for r in &manifest.assets {
        target.put(r.kind, &store.read(r)?)?;
    }
    write_external_file_under_guard(root, &dest.join("custom.tsv"), deck.as_bytes(), &guard)?;
    write_external_file_under_guard(root, &dest.join("progress.json"), &bytes, &guard)?;
    #[cfg(all(test, windows))]
    i2_export_backup::observe_export(i2_export_backup::ExportStage::BeforeManifest, &dest, &guard);
    write_external_file_under_guard(
        root,
        &dest.join("learning-backup.json"),
        &manifest_bytes,
        &guard,
    )
}
fn progress_bytes(progress: &Progress, limit: u64) -> Result<Vec<u8>, String> {
    progress.validate()?;
    let bytes = serde_json::to_vec_pretty(progress).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("バックアップの学習記録が大きすぎます。".into());
    }
    Ok(bytes)
}

fn legacy_progress_bytes(progress: &Progress, limit: u64) -> Result<Vec<u8>, String> {
    progress.validate()?;
    if progress.audio_history.is_some() {
        return Err("音声履歴を含むバックアップ形式には未対応です。".into());
    }
    // Project only an already typed value; raw input still uses strict decoding.
    let mut legacy = serde_json::to_value(progress).map_err(|e| e.to_string())?;
    let object = legacy.as_object_mut().ok_or("学習記録の形式が不正です。")?;
    object.insert("version".into(), serde_json::json!(1));
    object.remove("audio_history");
    let bytes = serde_json::to_vec_pretty(&legacy).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("バックアップの学習記録が大きすぎます。".into());
    }
    Ok(bytes)
}

fn legacy_export_bytes_under_guard(
    root: &Path,
    candidate: &Progress,
    limit: u64,
    _guard: &ExternalExportGuard,
) -> Result<Vec<u8>, String> {
    if candidate.audio_history.is_some()
        || read_progress_for_backup(root)?.is_some_and(|progress| progress.audio_history.is_some())
    {
        return Err("音声履歴を含むバックアップ形式には未対応です。".into());
    }
    legacy_progress_bytes(candidate, limit)
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    if f.metadata().map_err(|e| e.to_string())?.len() > limit {
        return Err("バックアップが大きすぎます。".into());
    }
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("バックアップが大きすぎます。".into());
    }
    Ok(bytes)
}
pub fn prepare(path: PathBuf) -> Result<Prepared, String> {
    prepare_with_limits(path, DEFAULT_LIMITS)
}
fn prepare_with_limits(path: PathBuf, limits: Limits) -> Result<Prepared, String> {
    restore_prepare::prepare(path, limits)
}
/// Preserve unsaved drafts independently of the on-disk rollback copy.
pub fn preserve_current_progress(storage: &Storage, current: &Progress) -> Result<(), String> {
    let guard = acquire_progress_write().map_err(ProgressGateError::message)?;
    let snapshot_progress = current_snapshot_under_guard(storage, current, &guard)?;
    preserve_snapshot_under_guard(storage, &snapshot_progress, &guard)
}

fn preserve_snapshot_under_guard(
    storage: &Storage,
    snapshot_progress: &Progress,
    _guard: &ProgressWriteGuard,
) -> Result<(), String> {
    let current_bytes = progress_bytes(snapshot_progress, DEFAULT_LIMITS.progress)?;
    let backups = storage.dir.join("backups");
    fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
    let snapshot = backups.join(format!(
        "progress-memory-before-restore-{}-{}.json",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    ));
    atomic_write(&snapshot, &current_bytes)
}

fn current_snapshot_under_guard(
    storage: &Storage,
    current: &Progress,
    guard: &ProgressWriteGuard,
) -> Result<Progress, String> {
    guard
        .ensure_writable()
        .map_err(ProgressGateError::message)?;
    if crate::commit::pending_checked(&storage.dir).map_err(|error| error.message())? {
        return Err("未完了の教材保存があります。学習記録の退避を停止しました。".into());
    }
    let latest_root = storage.read_progress()?.audio_history;
    if let Some(root) = &latest_root {
        crate::audio_history::HistoryReader::new(storage)
            .verify_closure(root)
            .map_err(|_| {
                "現在の音声履歴を確認できません。学習記録は変更していません。".to_owned()
            })?;
    }
    let mut snapshot = current.clone();
    snapshot.audio_history = latest_root;
    snapshot.validate()?;
    Ok(snapshot)
}
impl Prepared {
    pub fn is_legacy(&self) -> bool {
        self.source.is_legacy()
    }
    pub fn preview(self, storage: &Storage, current: &Progress) -> Result<Self, String> {
        restore_prepare::preview(self, storage, current)
    }
    pub fn restore_summary(&self) -> Option<&RestoreSummary> {
        self.preview.as_ref().map(|preview| &preview.summary)
    }
    pub fn media_count(&self) -> usize {
        self.assets.len()
    }
    pub fn restore(
        self,
        storage: &Storage,
        current: &Progress,
    ) -> Result<(Vec<Entry>, Progress), String> {
        if self.preview.is_some() {
            return restore_prepare::apply(self, storage, current);
        }
        // V2 never enters the legacy writer, even without incoming history.
        if !self.source.is_legacy() {
            return Err("復元前に差分を確認してください。".into());
        }
        let source = AssetStore::new(self.path);
        let mut progress = self.progress;
        prepare_legacy_restore(&source, &self.assets, &mut progress, current)?;
        preserve_current_progress(storage, current)?;
        copy_legacy_media(&source, &self.assets, storage, &progress)?;
        let progress =
            crate::commit::save_progress(&storage.dir, &model::deck_text(&self.deck), &progress)?;
        Ok((self.deck, progress))
    }

    /// The trial UI may neither import nor inherit a history root from disk.
    #[cfg(feature = "early-trial")]
    pub fn restore_trial_v1(
        self,
        storage: &Storage,
        current: &Progress,
    ) -> Result<(Vec<Entry>, Progress), String> {
        if current.audio_history.is_some() {
            return Err("音声履歴があるため、試用版では復元できません。".into());
        }
        // Hold the same writer exclusion from seal verification through final commit.
        let guard = acquire_progress_write().map_err(ProgressGateError::message)?;
        let source = AssetStore::new(restore_prepare::recheck_trial_v1(&self)?);
        let snapshot = current_snapshot_under_guard(storage, current, &guard)?;
        if snapshot.audio_history.is_some() {
            return Err("保存先に音声履歴があるため、試用版では復元できません。".into());
        }
        let mut progress = self.progress;
        prepare_legacy_restore(&source, &self.assets, &mut progress, current)?;
        preserve_snapshot_under_guard(storage, &snapshot, &guard)?;
        copy_legacy_media(&source, &self.assets, storage, &progress)?;
        let saved = crate::commit::save_trial_restore_under_guard(
            &storage.dir,
            &model::deck_text(&self.deck),
            &progress,
            &guard,
        )?;
        Ok((self.deck, saved))
    }
}

// Verify all immutable originals before writing the memory recovery copy.
fn prepare_legacy_restore(
    source: &AssetStore,
    assets: &[AssetRef],
    progress: &mut Progress,
    current: &Progress,
) -> Result<(), String> {
    // Restoring old data cannot replenish the locally counted generation allowance.
    for (day, used) in &current.ai_calls {
        let n = progress.ai_calls.entry(day.clone()).or_default();
        *n = (*n).max(*used);
    }
    for r in assets {
        source.read(r)?;
    }
    Ok(())
}

fn copy_legacy_media(
    source: &AssetStore,
    assets: &[AssetRef],
    storage: &Storage,
    progress: &Progress,
) -> Result<(), String> {
    let target = AssetStore::new(storage.dir.clone());
    for r in assets {
        target.put(r.kind, &source.read(r)?)?;
    }
    verify_references(&storage.dir, progress)
}
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn refuses_backup_inside_original_assets_before_creating_anything() {
        let root = std::env::temp_dir().join(format!(
            "ww-backup-self-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
        let progress = Progress::default();
        assert!(export(&root, &root.join("assets"), &deck, &progress).is_err());
        assert!(!root.join("assets").exists());
        let store = AssetStore::new(root.clone());
        store
            .put(crate::assets::AssetKind::AudioWav, b"RIFF\x04\0\0\0WAVE")
            .unwrap();
        let dest = root.join("assets/nested-backup");
        assert!(export(&root, &dest, &deck, &progress).is_err());
        assert!(!dest.exists());
        assert_eq!(store.inventory().unwrap().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn memory_snapshot_rejects_invalid_or_oversized_progress() {
        let mut progress = Progress::default();
        let exact = serde_json::to_vec_pretty(&progress).unwrap().len() as u64;
        assert!(progress_bytes(&progress, exact - 1).is_err());
        assert!(progress_bytes(&progress, exact).is_ok());
        progress.settings.minutes = 0;
        assert!(progress_bytes(&progress, DEFAULT_LIMITS.progress).is_err());
    }
    #[test]
    fn restore_preserves_current_unsaved_draft_in_separate_recovery_file() {
        let root = std::env::temp_dir().join(format!(
            "ww-backup-memory-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        let dest = root.join("backup");
        let storage = Storage::at(root.join("restored")).unwrap();
        let deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
        let disk = Progress::default();
        storage.save(&disk).unwrap();
        export(&source, &dest, &deck, &disk).unwrap();
        let mut current = disk.clone();
        let mut chat = crate::chat::Conversation::new();
        chat.draft = "ディスクへ未保存の下書き".into();
        current.chats.push(chat);
        prepare(dest).unwrap().restore(&storage, &current).unwrap();
        let paths = fs::read_dir(storage.dir.join("backups"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("progress-memory-before-restore-")
            })
            .collect::<Vec<_>>();
        assert_eq!(paths.len(), 1);
        let saved: Progress = serde_json::from_slice(&fs::read(&paths[0]).unwrap()).unwrap();
        assert_eq!(saved.chats[0].draft, current.chats[0].draft);
        let disk_backups = fs::read_dir(storage.dir.join("backups"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("material-commit-")
            })
            .collect::<Vec<_>>();
        assert_eq!(disk_backups.len(), 1);
        let intent: serde_json::Value =
            serde_json::from_slice(&fs::read(&disk_backups[0]).unwrap()).unwrap();
        let old_disk: Progress =
            serde_json::from_str(intent["old_progress"].as_str().unwrap()).unwrap();
        assert!(old_disk.chats.is_empty());
        assert!(storage.load().unwrap().chats.is_empty());
        drop(storage);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn rejects_unrestorable_sizes_before_creating_destination() {
        let root = std::env::temp_dir().join(format!(
            "ww-backup-limits-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        let deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
        let progress = Progress::default();
        // AH-AC16: export emits legacy wire1, independently projected here.
        let mut legacy = serde_json::to_value(&progress).unwrap();
        legacy["version"] = serde_json::json!(1);
        legacy.as_object_mut().unwrap().remove("audio_history");
        let progress_bytes = serde_json::to_vec_pretty(&legacy).unwrap();
        for (name, limits) in [
            (
                "progress",
                Limits {
                    progress: progress_bytes.len() as u64 - 1,
                    manifest: 8_000_000,
                },
            ),
            (
                "manifest",
                Limits {
                    progress: 100_000_000,
                    manifest: 1,
                },
            ),
        ] {
            let dest = root.join(name);
            assert!(export_with_limits(&source, &dest, &deck, &progress, limits).is_err());
            assert!(!dest.exists());
        }
        let first = root.join("first");
        export(&source, &first, &deck, &progress).unwrap();
        let limits = Limits {
            progress: progress_bytes.len() as u64,
            manifest: fs::metadata(first.join("learning-backup.json"))
                .unwrap()
                .len(),
        };
        let exact = root.join("exact");
        export_with_limits(&source, &exact, &deck, &progress, limits).unwrap();
        assert!(prepare_with_limits(exact, limits).is_ok());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn i2b_legacy_escaped_bytes_exact_limit_and_memory_runtime2_are_distinct() {
        let temp = crate::store::i2_gate_tests::Temp::new();
        let source = temp.root.join("source");
        let mut progress = Progress::default();
        progress.settings.topic = "日本語\n\\引用\"\t".into();
        let deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
        let mut oracle = serde_json::to_value(&progress).unwrap();
        oracle["version"] = serde_json::json!(1);
        oracle.as_object_mut().unwrap().remove("audio_history");
        let bytes = serde_json::to_vec_pretty(&oracle).unwrap();
        let before = crate::store::i2_gate_tests::tree(&temp.root);
        let small = temp.root.join("small");
        assert!(export_with_limits(
            &source,
            &small,
            &deck,
            &progress,
            Limits {
                progress: bytes.len() as u64 - 1,
                manifest: 8_000_000
            }
        )
        .is_err());
        assert_eq!(crate::store::i2_gate_tests::tree(&temp.root), before);
        let exact = temp.root.join("exact");
        export_with_limits(
            &source,
            &exact,
            &deck,
            &progress,
            Limits {
                progress: bytes.len() as u64,
                manifest: 8_000_000,
            },
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(
                &fs::read(exact.join("progress.json")).unwrap()
            )
            .unwrap(),
            oracle
        );
        assert_eq!(
            fs::metadata(exact.join("progress.json")).unwrap().len(),
            bytes.len() as u64
        );
        let runtime = serde_json::to_vec_pretty(&progress).unwrap();
        assert!(progress_bytes(&progress, runtime.len() as u64 - 1).is_err());
        assert_eq!(
            progress_bytes(&progress, runtime.len() as u64).unwrap(),
            runtime
        );
    }
    #[test]
    fn backup_restores_detached_originals_and_rejects_corruption() {
        let root = std::env::temp_dir().join(format!(
            "ww-backup-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source");
        let dest = root.join("backup");
        let restored = root.join("restored");
        let store = AssetStore::new(source.clone());
        let original = store
            .put(crate::assets::AssetKind::AudioWav, b"RIFF\x04\0\0\0WAVE")
            .unwrap();
        let deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
        let progress = Progress::default();
        export(&source, &dest, &deck, &progress).unwrap();
        assert!(export(&source, &dest, &deck, &progress).is_err());
        let prepared = prepare(dest.clone()).unwrap();
        assert_eq!(prepared.media_count(), 1);
        let storage = Storage::at(restored.clone()).unwrap();
        prepared.restore(&storage, &progress).unwrap();
        assert_eq!(
            AssetStore::new(restored).read(&original).unwrap(),
            b"RIFF\x04\0\0\0WAVE"
        );
        fs::write(dest.join("progress.json"), b"corrupt").unwrap();
        assert!(prepare(dest).is_err());
        drop(storage);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(all(test, windows))]
mod i2_export_backup {
    use super::*;
    use crate::store::{
        acquire_external_export,
        i2_gate_tests::{tree, Temp},
        ExternalExportGuard,
    };
    use std::{
        cell::RefCell,
        collections::BTreeMap,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    const CHILD: &str = "WW5_BACKUP_DESTINATION_CHILD";

    // Approved H4 test seam. Production call sites belong to the implementer.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ExportStage {
        BeforeContent,
        AfterDirectory,
        BeforeManifest,
    }

    struct Scenario {
        stages: Vec<ExportStage>,
        expected_before_manifest: BTreeMap<PathBuf, Vec<u8>>,
        fail_media_directory: bool,
    }
    thread_local! {
        static SCENARIO: RefCell<Option<Scenario>> = const { RefCell::new(None) };
    }
    struct Registration;
    impl Registration {
        fn new(expected: BTreeMap<PathBuf, Vec<u8>>, fail_media_directory: bool) -> Self {
            SCENARIO.with(|slot| {
                let mut slot = slot
                    .try_borrow_mut()
                    .expect("recursive scenario registration");
                assert!(slot.is_none(), "nested scenario registration is forbidden");
                *slot = Some(Scenario {
                    stages: Vec::new(),
                    expected_before_manifest: expected,
                    fail_media_directory,
                });
            });
            Self
        }
        fn stages(&self) -> Vec<ExportStage> {
            SCENARIO.with(|slot| slot.borrow().as_ref().unwrap().stages.clone())
        }
    }
    impl Drop for Registration {
        fn drop(&mut self) {
            SCENARIO.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }

    const MEDIA_DIRECTORY_SENTINEL: &[u8] = b"synthetic fixture blocks assets directory creation";

    pub(super) fn observe_export(stage: ExportStage, dest: &Path, _guard: &ExternalExportGuard) {
        SCENARIO.with(|slot| {
            let mut slot = slot.try_borrow_mut().expect("recursive export observer is forbidden");
            let Some(scenario) = slot.as_mut() else { return };
            let expected_stage = match scenario.stages.len() {
                0 => ExportStage::BeforeContent,
                1 => ExportStage::AfterDirectory,
                2 => ExportStage::BeforeManifest,
                _ => panic!("scenario applies to exactly one export"),
            };
            assert_eq!(stage, expected_stage, "strict export observation order");
            assert!(matches!(acquire_progress_write(), Err(ProgressGateError::Reentrant)), "normal writer must share the export exclusion at {stage:?}");
            assert!(matches!(acquire_external_export(), Err(ProgressGateError::Reentrant)), "external writer must share the export exclusion at {stage:?}");
            scenario.stages.push(stage);
            match stage {
                ExportStage::BeforeContent => assert!(!dest.exists(), "no output before content snapshot"),
                ExportStage::AfterDirectory => {
                    assert!(dest.is_dir());
                    assert!(tree(dest).is_empty(), "directory observation must precede all payload writes");
                    if scenario.fail_media_directory {
                        fs::write(dest.join("assets"), MEDIA_DIRECTORY_SENTINEL).unwrap();
                        assert!(dest.join("assets").is_file(), "FIXTURE_FAILURE: assets obstacle is a normal file");
                    }
                }
                ExportStage::BeforeManifest => {
                    assert!(!scenario.fail_media_directory, "real media I/O failure must stop before marker");
                    assert!(!dest.join("learning-backup.json").exists());
                    assert_eq!(tree(dest), scenario.expected_before_manifest, "all media, deck and wire1 progress must be exact before the completion marker");
                }
            }
        });
    }

    // Global write-block/reentrancy state belongs only to a finite child.
    // Keep the fixture under a parent-owned directory even after a child kill.
    fn isolated(name: &str, body: impl FnOnce()) {
        let case = format!("backup::i2_export_backup::{name}");
        if std::env::var(CHILD).as_deref() == Ok(case.as_str()) {
            body();
            println!("WW5_BACKUP_CHILD_OK:{case}");
            return;
        }
        let temp = Temp::new();
        let fixture_root = temp.root.clone();
        eprintln!("WW5_BACKUP_FIXTURE_CREATED:{}", fixture_root.display());
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, &case)
            .env("WW5_I2_GATE_LIB_ROOT", &fixture_root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut timeout = false;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timeout = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!(
            "WW5_BACKUP_PARENT:{case}:pid={pid}:exit={}:timeout={timeout}\n{stdout}\n{stderr}",
            output.status
        );
        drop(temp);
        assert!(!fixture_root.exists(), "synthetic fixture cleanup failed");
        eprintln!("WW5_BACKUP_FIXTURE_REMOVED:{}", fixture_root.display());
        assert!(
            !timeout,
            "child killed/reaped after 20 seconds; not behavior success"
        );
        assert!(output.status.success(), "child behavior/fixture failure");
        assert!(
            stdout.contains("running 1 test")
                && stdout.contains("1 passed; 0 failed")
                && stdout.contains(&format!("WW5_BACKUP_CHILD_OK:{case}"))
        );
    }

    fn source(temp: &Temp) -> (PathBuf, Vec<Entry>, Progress) {
        let root = temp.root.join("source");
        fs::create_dir(&root).unwrap();
        let mut progress = Progress::default();
        progress.settings.topic = "write-block中も保持する日本語\\\"\n".into();
        fs::write(
            root.join("progress.json"),
            serde_json::to_vec_pretty(&progress).unwrap(),
        )
        .unwrap();
        fs::write(root.join("custom.tsv"), model::BUILTIN_DECK).unwrap();
        fs::create_dir(root.join("audio-history")).unwrap();
        fs::write(
            root.join("audio-history/sentinel"),
            b"unrelated immutable history bytes",
        )
        .unwrap();
        AssetStore::new(root.clone())
            .put(crate::assets::AssetKind::AudioWav, b"RIFF\x04\0\0\0WAVE")
            .unwrap();
        (
            root,
            model::parse_deck(model::BUILTIN_DECK).unwrap(),
            progress,
        )
    }

    #[test]
    fn d_b_write_block_allows_eligible_external_backup_without_unblocking() {
        isolated(
            "d_b_write_block_allows_eligible_external_backup_without_unblocking",
            || {
                let temp = Temp::new();
                let (root, deck, progress) = source(&temp);
                let before = tree(&root);
                let original = serde_json::to_value(&progress).unwrap();
                let guard = acquire_progress_write().unwrap();
                guard.block_writes();
                drop(guard);
                for name in ["external", "source-export"] {
                    let dest = temp.root.join(name);
                    let result = export(&root, &dest, &deck, &progress);
                    assert_eq!(tree(&root), before);
                    assert!(
                        matches!(
                            acquire_progress_write(),
                            Err(ProgressGateError::WriteBlocked)
                        ),
                        "external backup must not clear the write block, including failure"
                    );
                    assert!(result.is_ok(), "T08b eligible external backup must succeed while normal writes stay blocked: {result:?}");
                    let mut wire = original.clone();
                    wire["version"] = serde_json::json!(1);
                    wire.as_object_mut().unwrap().remove("audio_history");
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(
                            &fs::read(dest.join("progress.json")).unwrap()
                        )
                        .unwrap(),
                        wire
                    );
                    assert_eq!(
                        fs::read(dest.join("custom.tsv")).unwrap(),
                        model::deck_text(&deck).as_bytes()
                    );
                    assert_eq!(tree(&dest.join("assets")), tree(&root.join("assets")));
                    assert_eq!(prepare(dest).unwrap().media_count(), 1);
                }
                assert_eq!(serde_json::to_value(&progress).unwrap(), original);
            },
        );
    }

    #[test]
    fn d_b_write_block_still_checks_pending_history_and_corrupt_content() {
        isolated(
            "d_b_write_block_still_checks_pending_history_and_corrupt_content",
            || {
                let outer = Temp::new();
                let guard = acquire_progress_write().unwrap();
                guard.block_writes();
                drop(guard);
                for case in [
                    "pending",
                    "pending-directory",
                    "candidate-history",
                    "disk-history",
                    "broken-json",
                    "corrupt-media",
                ] {
                    let temp = Temp::new();
                    let (root, deck, mut progress) = source(&temp);
                    match case {
                        "pending" => fs::write(
                            root.join("pending-material-commit.json"),
                            b"must not recover",
                        )
                        .unwrap(),
                        "pending-directory" => {
                            fs::create_dir(root.join("pending-material-commit.json")).unwrap()
                        }
                        "candidate-history" | "disk-history" => {
                            let history =
                                crate::audio_history::RootRef::new(crate::audio_history::BlobRef {
                                    sha256: crate::audio_history::Sha256::parse(&"a".repeat(64))
                                        .unwrap(),
                                    bytes: 82,
                                });
                            if case == "candidate-history" {
                                progress.audio_history = Some(history);
                            } else {
                                let mut disk = progress.clone();
                                disk.audio_history = Some(history);
                                fs::write(
                                    root.join("progress.json"),
                                    serde_json::to_vec_pretty(&disk).unwrap(),
                                )
                                .unwrap();
                            }
                        }
                        "broken-json" => fs::write(root.join("progress.json"), b"{").unwrap(),
                        "corrupt-media" => {
                            let path = fs::read_dir(root.join("assets"))
                                .unwrap()
                                .next()
                                .unwrap()
                                .unwrap()
                                .path();
                            fs::write(path, b"same fixture, corrupt original").unwrap();
                        }
                        _ => unreachable!(),
                    }
                    let before = tree(&temp.root);
                    let dest = temp.root.join("export");
                    for _ in 0..2 {
                        let error = export(&root, &dest, &deck, &progress).expect_err(case);
                        assert_eq!(
                            tree(&temp.root),
                            before,
                            "{case}: rejected content cannot create a destination or change source"
                        );
                        assert!(matches!(
                            acquire_progress_write(),
                            Err(ProgressGateError::WriteBlocked)
                        ));
                        assert_ne!(error, ProgressGateError::WriteBlocked.message(), "{case}: external export must reach its content checks instead of the normal writer block");
                    }
                }
                drop(outer);
            },
        );
    }

    #[test]
    fn d_b_normal_and_external_guard_reentry_refuse_without_deadlock_or_writes() {
        isolated(
            "d_b_normal_and_external_guard_reentry_refuse_without_deadlock_or_writes",
            || {
                let temp = Temp::new();
                let (root, deck, progress) = source(&temp);
                let before = tree(&temp.root);
                let dest = temp.root.join("export");
                let normal = acquire_progress_write().unwrap();
                assert_eq!(
                    export(&root, &dest, &deck, &progress).unwrap_err(),
                    ProgressGateError::Reentrant.message()
                );
                drop(normal);
                let external = acquire_external_export().unwrap();
                assert_eq!(
                    export(&root, &dest, &deck, &progress).unwrap_err(),
                    ProgressGateError::Reentrant.message()
                );
                drop(external);
                assert_eq!(tree(&temp.root), before);
                export(&root, &dest, &deck, &progress).unwrap();
                assert_eq!(prepare(dest).unwrap().media_count(), 1);
                drop(acquire_progress_write().unwrap());
            },
        );
    }

    fn junction_refusal(target_is_protected: bool) {
        let mut temp = Temp::new();
        let (root, deck, progress) = source(&temp);
        let outside = temp.root.join("external");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"external sentinel").unwrap();
        let alias = temp.root.join("alias");
        let target = if target_is_protected { &root } else { &outside };
        temp.junction(&alias, target);
        assert_eq!(
            fs::canonicalize(&alias).unwrap(),
            fs::canonicalize(target).unwrap(),
            "FIXTURE_FAILURE: junction must resolve to intended directory"
        );
        let before = tree(&temp.root);
        for _ in 0..2 {
            let result = export(&root, &alias.join("new-backup"), &deck, &progress);
            assert!(
                result.is_err(),
                "T08 stable junction ancestor must be refused, even if its target is external"
            );
            assert_eq!(tree(&temp.root), before);
        }
    }

    #[test]
    fn d_b_protected_junction_ancestor_refuses_before_creation() {
        junction_refusal(true);
    }

    #[test]
    fn d_b_external_junction_ancestor_refuses_before_creation() {
        junction_refusal(false);
    }

    fn before_manifest(
        root: &Path,
        deck: &[Entry],
        progress: &Progress,
    ) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut expected = BTreeMap::from([
            (PathBuf::from("assets"), Vec::new()),
            (
                PathBuf::from("custom.tsv"),
                model::deck_text(deck).into_bytes(),
            ),
        ]);
        for (path, bytes) in tree(&root.join("assets")) {
            expected.insert(PathBuf::from("assets").join(path), bytes);
        }
        let mut wire = serde_json::to_value(progress).unwrap();
        wire["version"] = serde_json::json!(1);
        wire.as_object_mut().unwrap().remove("audio_history");
        expected.insert(
            PathBuf::from("progress.json"),
            serde_json::to_vec_pretty(&wire).unwrap(),
        );
        expected
    }

    #[test]
    fn d_b_guard_observations_cover_snapshot_directory_and_marker_last() {
        isolated(
            "d_b_guard_observations_cover_snapshot_directory_and_marker_last",
            || {
                let temp = Temp::new();
                let (root, deck, progress) = source(&temp);
                let before = tree(&root);
                let dest = temp.root.join("export");
                let expected = before_manifest(&root, &deck, &progress);
                let registration = Registration::new(expected.clone(), false);
                let result = export(&root, &dest, &deck, &progress);
                let stages = registration.stages();
                drop(registration);
                assert_eq!(tree(&root), before);
                assert!(result.is_ok(), "{result:?}");
                assert_eq!(
                    stages,
                    [
                        ExportStage::BeforeContent,
                        ExportStage::AfterDirectory,
                        ExportStage::BeforeManifest
                    ],
                    "missing observations cannot pass guard/marker acceptance"
                );
                let mut completed = tree(&dest);
                let manifest_bytes = completed
                    .remove(&PathBuf::from("learning-backup.json"))
                    .expect("completion marker");
                assert_eq!(completed, expected);
                let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
                assert_eq!(manifest["version"], 1);
                assert_eq!(
                    manifest["deck_sha256"],
                    sha256(&expected[Path::new("custom.tsv")]).unwrap()
                );
                assert_eq!(
                    manifest["progress_sha256"],
                    sha256(&expected[Path::new("progress.json")]).unwrap()
                );
                assert_eq!(prepare(dest).unwrap().media_count(), 1);
                drop(acquire_progress_write().unwrap());
            },
        );
    }

    #[test]
    fn d_b_real_media_io_failure_keeps_source_and_leaves_no_completion_marker() {
        isolated(
            "d_b_real_media_io_failure_keeps_source_and_leaves_no_completion_marker",
            || {
                let temp = Temp::new();
                let (root, deck, progress) = source(&temp);
                assert_eq!(
                    AssetStore::new(root.clone()).inventory().unwrap().len(),
                    1,
                    "FIXTURE_FAILURE: valid media is required to reach real put I/O"
                );
                let before = tree(&root);
                let dest = temp.root.join("export");
                let registration =
                    Registration::new(before_manifest(&root, &deck, &progress), true);
                let result = export(&root, &dest, &deck, &progress);
                let stages = registration.stages();
                drop(registration);
                assert_eq!(tree(&root), before);
                assert_eq!(
                    stages,
                    [ExportStage::BeforeContent, ExportStage::AfterDirectory],
                    "failure injection must be observed, not inferred from any Err"
                );
                assert!(
                    result.is_err(),
                    "real AssetStore directory/file collision must fail"
                );
                assert!(dest.is_dir(), "partial export is retained");
                assert_eq!(tree(&dest), BTreeMap::from([(PathBuf::from("assets"), MEDIA_DIRECTORY_SENTINEL.to_vec())]), "only the fixture-created obstacle may remain; no payload, temp or completion marker");
                drop(acquire_progress_write().unwrap());
                // Registration is gone on Err and the operation can be retried at a
                // fresh external destination without an injected obstacle.
                let retry = temp.root.join("retry");
                export(&root, &retry, &deck, &progress).unwrap();
                assert_eq!(prepare(retry).unwrap().media_count(), 1);
                assert_eq!(tree(&root), before);
            },
        );
    }
}
