use crate::{
    assets::{sha256, AssetKind, AssetRef, AssetStore},
    audio_history::{
        verify_backup_history, BlobRef, HistoryLimits, OperationId, RootRef, Sha256,
        VerifiedClosure, VerifiedHistorySnapshot,
    },
    model::{self, Entry},
    store::{decode_progress_for_material, Progress},
};
use serde::{
    de::{value::MapAccessDeserializer, value::StringDeserializer, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use std::{
    collections::HashSet,
    fmt, fs,
    io::Read,
    marker::PhantomData,
    path::{Path, PathBuf},
};

/// Read-only verified backup content. This value grants no restore authority.
pub struct VerifiedBackupV2 {
    source: PathBuf,
    manifest_sha256: String,
    content: VerifiedV2Content,
}

pub(super) struct VerifiedV2Content {
    deck_sha256: String,
    progress_sha256: String,
    deck: Vec<Entry>,
    progress: Progress,
    history: VerifiedHistorySnapshot,
    assets: Vec<AssetRef>,
    omissions: BackupOmissions,
}

pub(super) struct RestoreSourceParts {
    pub(super) source: PathBuf,
    pub(super) manifest_sha256: String,
    pub(super) deck_sha256: String,
    pub(super) progress_sha256: String,
    pub(super) deck: Vec<Entry>,
    pub(super) progress: Progress,
    pub(super) history: VerifiedHistorySnapshot,
    pub(super) assets: Vec<AssetRef>,
    pub(super) omissions: BackupOmissions,
}

impl VerifiedBackupV2 {
    pub(super) fn into_restore_parts(self) -> RestoreSourceParts {
        let VerifiedV2Content {
            deck_sha256,
            progress_sha256,
            deck,
            progress,
            history,
            assets,
            omissions,
        } = self.content;
        RestoreSourceParts {
            source: self.source,
            manifest_sha256: self.manifest_sha256,
            deck_sha256,
            progress_sha256,
            deck,
            progress,
            history,
            assets,
            omissions,
        }
    }

    pub fn deck(&self) -> &[Entry] {
        &self.content.deck
    }

    pub fn progress(&self) -> &Progress {
        &self.content.progress
    }

    pub fn history_root(&self) -> Option<&RootRef> {
        self.content.history.reference()
    }

    pub fn history_closure(&self) -> &VerifiedClosure {
        self.content.history.closure()
    }

    pub fn omissions(&self) -> &BackupOmissions {
        &self.content.omissions
    }

    pub fn media_count(&self) -> usize {
        self.content.assets.len()
    }
}

pub fn verify_v2(path: PathBuf) -> Result<VerifiedBackupV2, String> {
    verify_v2_with_observer(path, |_| {})
}

fn verify_v2_with_observer<F>(path: PathBuf, before_recheck: F) -> Result<VerifiedBackupV2, String>
where
    F: FnOnce(&Path),
{
    let source = std::path::absolute(path).map_err(|_| READ_FAILED.to_owned())?;
    let marker = source.join("learning-backup.json");
    let manifest_bytes = read_v2_file(&marker, MANIFEST_BYTE_LIMIT as u64)?;
    let manifest = decode_v2_manifest(&manifest_bytes)?;
    let content = verify_v2_content_with_recheck(&source, &manifest, || {
        before_recheck(&source);
        recheck_v2_file(&marker, MANIFEST_BYTE_LIMIT as u64, &manifest_bytes)
    })?;
    let manifest_sha256 = sha256(&manifest_bytes).map_err(|_| READ_FAILED.to_owned())?;
    Ok(VerifiedBackupV2 {
        source,
        manifest_sha256,
        content,
    })
}

const MANIFEST_BYTE_LIMIT: usize = 8_000_000;
const ITEM_LIMIT: usize = 100_000;
const INVALID_MANIFEST: &str = "バックアップv2のマニフェストが不正です。";
const INVALID_CONTENT: &str = "バックアップv2の内容が一致しないか、不正です。";
const UNSAFE_PATH: &str =
    "バックアップv2のパスが安全な通常ファイルまたはフォルダーではありません。";
const READ_FAILED: &str = "バックアップv2のファイルを読み取れません。";
const LIMIT_EXCEEDED: &str = "バックアップv2のファイルが読取上限を超えています。";
const SNAPSHOT_CHANGED: &str = "検証中にバックアップv2のファイルが変更されました。";

pub(super) fn verify_v2_content(
    path: &Path,
    manifest: &ManifestV2,
) -> Result<VerifiedV2Content, String> {
    verify_v2_content_with_recheck(path, manifest, || Ok(()))
}

fn verify_v2_content_with_recheck<F>(
    path: &Path,
    manifest: &ManifestV2,
    before_metadata_recheck: F,
) -> Result<VerifiedV2Content, String>
where
    F: FnOnce() -> Result<(), String>,
{
    validate_manifest(manifest)?;
    let deck_path = path.join("custom.tsv");
    let progress_path = path.join("progress.json");
    let deck_bytes = read_v2_file(&deck_path, crate::commit::DECK_LIMIT)?;
    let progress_bytes = read_v2_file(&progress_path, crate::commit::PROGRESS_LIMIT)?;
    let deck_sha256 = sha256(&deck_bytes).map_err(|_| READ_FAILED.to_owned())?;
    let progress_sha256 = sha256(&progress_bytes).map_err(|_| READ_FAILED.to_owned())?;
    if deck_sha256 != manifest.deck_sha256.as_str()
        || progress_sha256 != manifest.progress_sha256.as_str()
    {
        return Err(INVALID_CONTENT.to_owned());
    }
    let deck_text = std::str::from_utf8(&deck_bytes).map_err(|_| INVALID_CONTENT.to_owned())?;
    let deck = model::parse_deck(deck_text).map_err(|_| INVALID_CONTENT.to_owned())?;
    let (wire_version, progress) =
        decode_progress_for_material(&progress_bytes).map_err(|_| INVALID_CONTENT.to_owned())?;
    if wire_version != 2 || progress.audio_history != manifest.history.root {
        return Err(INVALID_CONTENT.to_owned());
    }

    let store = AssetStore::new(path.to_owned());
    let mut assets = Vec::with_capacity(manifest.assets.len());
    let mut declared = HashSet::new();
    for asset in &manifest.assets {
        // AssetStore validates format, length and hash. Check every component's
        // type as well; unrelated undeclared files are not inventoried.
        let reference = AssetRef {
            id: asset.id.clone(),
            kind: asset.kind,
            bytes: asset.bytes,
        };
        let asset_path = path.join("assets").join(reference.filename());
        check_v2_file(&asset_path, reference.bytes)?;
        store
            .read(&reference)
            .map_err(|_| INVALID_CONTENT.to_owned())?;
        declared.insert((asset.id.as_str(), asset.kind, asset.bytes));
        assets.push(reference);
    }
    for reference in super::referenced_assets(&progress) {
        let reference = reference.map_err(|_| INVALID_CONTENT.to_owned())?;
        if !declared.contains(&(reference.id.as_str(), reference.kind, reference.bytes)) {
            return Err(INVALID_CONTENT.to_owned());
        }
    }

    let total_bytes = manifest
        .history
        .objects
        .iter()
        .try_fold(0u64, |total, object| {
            total
                .checked_add(object.bytes)
                .ok_or_else(|| LIMIT_EXCEEDED.to_owned())
        })?;
    let history = verify_backup_history(
        path,
        manifest.history.root.as_ref(),
        HistoryLimits {
            max_nodes: ITEM_LIMIT,
            max_total_bytes: total_bytes.max(1),
        },
    )
    .map_err(|error| {
        format!(
            "バックアップv2の音声履歴を検証できません（{:?}）。",
            error.kind
        )
    })?;
    if history.closure().objects != manifest.history.objects
        || history.closure().total_bytes != total_bytes
    {
        return Err(INVALID_CONTENT.to_owned());
    }

    // Exactly one observer boundary, after content verification and before any
    // final metadata reread. The production observer never mutates the source.
    before_metadata_recheck()?;
    recheck_v2_file(&deck_path, crate::commit::DECK_LIMIT, &deck_bytes)?;
    recheck_v2_file(
        &progress_path,
        crate::commit::PROGRESS_LIMIT,
        &progress_bytes,
    )?;
    Ok(VerifiedV2Content {
        deck_sha256,
        progress_sha256,
        deck,
        progress,
        history,
        assets,
        omissions: manifest.omissions.clone(),
    })
}

fn check_v2_metadata(metadata: &fs::Metadata, directory: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(UNSAFE_PATH.to_owned());
        }
    }
    if metadata.file_type().is_symlink()
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(UNSAFE_PATH.to_owned());
    }
    Ok(())
}

fn check_v2_directories(path: &Path) -> Result<(), String> {
    let absolute = std::path::absolute(path).map_err(|_| READ_FAILED.to_owned())?;
    for ancestor in absolute.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = fs::symlink_metadata(ancestor).map_err(|_| READ_FAILED.to_owned())?;
        check_v2_metadata(&metadata, true)?;
    }
    Ok(())
}

fn check_v2_file(path: &Path, limit: u64) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| UNSAFE_PATH.to_owned())?;
    check_v2_directories(parent)?;
    let metadata = fs::symlink_metadata(path).map_err(|_| READ_FAILED.to_owned())?;
    check_v2_metadata(&metadata, false)?;
    if metadata.len() > limit {
        return Err(LIMIT_EXCEEDED.to_owned());
    }
    Ok(())
}

fn open_v2_file(path: &Path, limit: u64) -> Result<fs::File, String> {
    check_v2_file(path, limit)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Open a replaced leaf itself rather than following a reparse target.
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).map_err(|_| READ_FAILED.to_owned())?;
    let opened = file.metadata().map_err(|_| READ_FAILED.to_owned())?;
    check_v2_metadata(&opened, false)?;
    if opened.len() > limit {
        return Err(LIMIT_EXCEEDED.to_owned());
    }
    check_v2_file(path, limit)?;
    Ok(file)
}

pub(super) fn read_v2_file(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = open_v2_file(path, limit)?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| READ_FAILED.to_owned())?;
    if bytes.len() as u64 > limit {
        return Err(LIMIT_EXCEEDED.to_owned());
    }
    Ok(bytes)
}

pub(super) fn recheck_v2_file(path: &Path, limit: u64, expected: &[u8]) -> Result<(), String> {
    // Compare exact bytes in bounded chunks; do not retain a second large raw.
    let mut file = open_v2_file(path, limit)?.take(limit + 1);
    let mut buffer = [0u8; 8192];
    let mut offset = 0usize;
    loop {
        let count = file.read(&mut buffer).map_err(|_| READ_FAILED.to_owned())?;
        if count == 0 {
            return if offset == expected.len() {
                Ok(())
            } else {
                Err(SNAPSHOT_CHANGED.to_owned())
            };
        }
        let end = offset + count;
        if expected.get(offset..end) != Some(&buffer[..count]) {
            return Err(SNAPSHOT_CHANGED.to_owned());
        }
        offset = end;
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ManifestV2 {
    pub(super) version: u32,
    pub(super) deck_sha256: Sha256,
    pub(super) progress_sha256: Sha256,
    #[serde(deserialize_with = "object_list")]
    pub(super) assets: Vec<ManifestAssetRef>,
    #[serde(deserialize_with = "object_only")]
    pub(super) history: HistorySection,
    #[serde(deserialize_with = "object_only")]
    pub(super) omissions: BackupOmissions,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ManifestAssetRef {
    pub(super) id: String,
    #[serde(deserialize_with = "string_only")]
    pub(super) kind: AssetKind,
    pub(super) bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HistorySection {
    #[serde(deserialize_with = "optional_object")]
    pub(super) root: Option<RootRef>,
    #[serde(deserialize_with = "object_list")]
    pub(super) objects: Vec<BlobRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupOmissions {
    #[serde(deserialize_with = "object_only")]
    pub runtime: RuntimeObservation,
    #[serde(deserialize_with = "object_only")]
    pub recovery: RecoveryObservation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeObservation {
    NotObserved {},
    Observed {
        unsaved_originals: u64,
        unsaved_results: u64,
        active_analysis: u64,
        active_advice: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecoveryObservation {
    NotObserved {},
    Observed {
        #[serde(deserialize_with = "string_only")]
        coverage: RecoveryCoverage,
        #[serde(deserialize_with = "object_list")]
        items: Vec<RecoveryNotice>,
        #[serde(deserialize_with = "string_list")]
        diagnostics: Vec<RecoveryDiagnosticCode>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryCoverage {
    Complete,
    Partial,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryNotice {
    pub operation: OperationId,
    #[serde(deserialize_with = "string_only")]
    pub state: RecoveryNoticeState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryNoticeState {
    AlreadyCommitted,
    OriginalMissing,
    AssociationReady,
    PayloadMissing,
    PublishedUncommitted,
    Conflict,
    Damaged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryDiagnosticCode {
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
}

// Preserve map entries (including duplicates) while forbidding serde's positional
// struct representation. The shared history DTOs retain their existing contracts.
struct ObjectOnly<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for ObjectOnly<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = ObjectOnly<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a named JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(ObjectOnly)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

fn object_only<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    ObjectOnly::deserialize(deserializer).map(|value| value.0)
}

fn optional_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::<ObjectOnly<T>>::deserialize(deserializer).map(|value| value.map(|value| value.0))
}

fn object_list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    struct ObjectsVisitor<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectsVisitor<T> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an array of named JSON objects")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = sequence.next_element::<ObjectOnly<T>>()? {
                values.push(value.0);
            }
            Ok(values)
        }
    }

    deserializer.deserialize_seq(ObjectsVisitor(PhantomData))
}

fn string_only<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    let value = String::deserialize(deserializer)?;
    T::deserialize(StringDeserializer::<D::Error>::new(value))
}

fn string_list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .into_iter()
        .map(|value| T::deserialize(StringDeserializer::<D::Error>::new(value)))
        .collect()
}

fn validate_manifest(manifest: &ManifestV2) -> Result<(), String> {
    let invalid = || INVALID_MANIFEST.to_owned();
    if manifest.version != 2
        || manifest.assets.len() > ITEM_LIMIT
        || manifest.history.objects.len() > ITEM_LIMIT
    {
        return Err(invalid());
    }
    manifest.deck_sha256.validate().map_err(|_| invalid())?;
    manifest.progress_sha256.validate().map_err(|_| invalid())?;

    let mut assets = HashSet::new();
    for asset in &manifest.assets {
        AssetRef {
            id: asset.id.clone(),
            kind: asset.kind,
            bytes: asset.bytes,
        }
        .validate()
        .map_err(|_| invalid())?;
        if !assets.insert((&asset.id, asset.kind)) {
            return Err(invalid());
        }
    }

    let objects = &manifest.history.objects;
    for object in objects {
        object.validate().map_err(|_| invalid())?;
    }
    if objects
        .windows(2)
        .any(|pair| pair[0].sha256 >= pair[1].sha256)
    {
        return Err(invalid());
    }
    match &manifest.history.root {
        None if !objects.is_empty() => return Err(invalid()),
        Some(root) => {
            root.validate().map_err(|_| invalid())?;
            if !objects.contains(root.as_blob()) {
                return Err(invalid());
            }
        }
        None => {}
    }

    if let RecoveryObservation::Observed {
        items, diagnostics, ..
    } = &manifest.omissions.recovery
    {
        if items.len() > ITEM_LIMIT || diagnostics.len() > ITEM_LIMIT {
            return Err(invalid());
        }
        for notice in items {
            notice.operation.validate().map_err(|_| invalid())?;
        }
        if items
            .windows(2)
            .any(|pair| pair[0].operation >= pair[1].operation)
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn decode_v2_manifest(bytes: &[u8]) -> Result<ManifestV2, String> {
    if bytes.len() > MANIFEST_BYTE_LIMIT {
        return Err(INVALID_MANIFEST.to_owned());
    }
    let manifest = serde_json::from_slice::<ObjectOnly<ManifestV2>>(bytes)
        .map_err(|_| INVALID_MANIFEST.to_owned())?
        .0;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub(super) fn encode_v2_manifest(manifest: &ManifestV2) -> Result<Vec<u8>, String> {
    validate_manifest(manifest)?;
    let bytes = serde_json::to_vec_pretty(manifest).map_err(|_| INVALID_MANIFEST.to_owned())?;
    if bytes.len() > MANIFEST_BYTE_LIMIT {
        return Err(INVALID_MANIFEST.to_owned());
    }
    Ok(bytes)
}

#[cfg(test)]
mod wire_contract_tests {
    // ACOUSTIC-HISTORY-001 / AH-AC16 / design-i3-verify §2, §6 (V1).
    // Independent raw fixtures: never normalize rejected JSON through Value.
    // This module intentionally precedes production types/module registration.
    use super::{decode_v2_manifest, encode_v2_manifest, ManifestV2};
    use serde_json::Value;
    use std::fmt::Write as _;

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const OP_A: &str = "00000000-0000-0000-0000-000000000001";
    const OP_B: &str = "00000000-0000-0000-0000-000000000002";
    const NOT_OBSERVED: &str = r#"{"status":"not_observed"}"#;
    const OBSERVED_ZERO: &str = r#"{"status":"observed","unsaved_originals":0,"unsaved_results":0,"active_analysis":0,"active_advice":0}"#;
    const EMPTY_HISTORY: &str = r#"{"root":null,"objects":[]}"#;
    const BYTE_CAP: usize = 8_000_000;
    const ITEM_CAP: usize = 100_000;

    fn raw(assets: &str, history: &str, runtime: &str, recovery: &str) -> String {
        format!(
            r#"{{"version":2,"deck_sha256":"{HASH_A}","progress_sha256":"{HASH_B}","assets":{assets},"history":{history},"omissions":{{"runtime":{runtime},"recovery":{recovery}}}}}"#
        )
    }

    fn minimal() -> String {
        raw("[]", EMPTY_HISTORY, NOT_OBSERVED, NOT_OBSERVED)
    }

    fn blob(hash: &str, bytes: u64) -> String {
        format!(r#"{{"sha256":"{hash}","bytes":{bytes}}}"#)
    }

    fn history(root: &str, objects: &str) -> String {
        format!(r#"{{"root":{root},"objects":{objects}}}"#)
    }

    fn asset(id: &str, kind: &str, bytes: u64) -> String {
        format!(r#"{{"id":"{id}","kind":"{kind}","bytes":{bytes}}}"#)
    }

    fn notice(operation: &str, state: &str) -> String {
        format!(r#"{{"operation":"{operation}","state":"{state}"}}"#)
    }

    fn recovery(coverage: &str, items: &str, diagnostics: &str) -> String {
        format!(
            r#"{{"status":"observed","coverage":"{coverage}","items":{items},"diagnostics":{diagnostics}}}"#
        )
    }

    fn changed(raw: &str, from: &str, to: &str) -> String {
        assert!(raw.contains(from), "fixture replacement target is absent");
        raw.replacen(from, to, 1)
    }

    fn decoded(raw: &str) -> ManifestV2 {
        decode_v2_manifest(raw.as_bytes()).unwrap_or_else(|error| {
            panic!(
                "valid synthetic manifest ({} bytes) rejected: {error}",
                raw.len()
            )
        })
    }

    fn rejected(raw: &str, case: &str) {
        assert!(decode_v2_manifest(raw.as_bytes()).is_err(), "{case}");
    }

    fn roundtrip(raw: &str) -> ManifestV2 {
        let expected: Value = serde_json::from_str(raw).expect("valid hand-written oracle");
        let document = decoded(raw);
        assert_eq!(serde_json::to_value(&document).unwrap(), expected);
        let encoded = encode_v2_manifest(&document).expect("valid manifest must encode");
        assert!(encoded.len() <= BYTE_CAP);
        let again = decode_v2_manifest(&encoded).expect("encoded manifest must decode");
        assert_eq!(serde_json::to_value(&again).unwrap(), expected);
        again
    }

    fn both_codecs_reject(raw: &str, case: &str) {
        // Deliberately bypass the codec validator to exercise encode separately.
        // This helper is only for structurally decodable, semantically invalid data.
        let document: ManifestV2 = serde_json::from_str(raw).expect("typed invalid fixture");
        rejected(raw, case);
        assert!(encode_v2_manifest(&document).is_err(), "encode: {case}");
    }

    fn rejected_shape(raw: &str, case: &str) {
        // Check JSON syntax without normalizing duplicate keys or replacing raw input.
        serde_json::from_str::<serde::de::IgnoredAny>(raw).expect("valid JSON shape fixture");
        rejected(raw, case);
    }

    #[test]
    fn named_structures_reject_positional_arrays_at_each_wire_location() {
        let root = blob(HASH_A, 1);
        let normal_history = history(&root, &format!("[{root}]"));
        let omissions = format!(r#"{{"runtime":{NOT_OBSERVED},"recovery":{NOT_OBSERVED}}}"#);
        let positional_manifest =
            format!(r#"[2,"{HASH_A}","{HASH_B}",[],{EMPTY_HISTORY},{omissions}]"#);
        let positional_omissions = format!("[{NOT_OBSERVED},{NOT_OBSERVED}]");
        let positional_ref = format!(r#"["{HASH_A}",1]"#);
        let positional_notice = format!(r#"[["{OP_A}","conflict"]]"#);
        let fixtures = [
            ("manifest", positional_manifest),
            (
                "history",
                raw("[]", "[null,[]]", NOT_OBSERVED, NOT_OBSERVED),
            ),
            (
                "asset",
                raw(
                    &format!(r#"[["{HASH_A}","audio_wav",1]]"#),
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
            ),
            (
                "root",
                raw(
                    "[]",
                    &history(&positional_ref, &format!("[{root}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
            ),
            (
                "object",
                raw(
                    "[]",
                    &history(&root, &format!("[{positional_ref}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
            ),
            (
                "omissions",
                changed(&minimal(), &omissions, &positional_omissions),
            ),
            (
                "notice",
                raw(
                    "[]",
                    &normal_history,
                    NOT_OBSERVED,
                    &recovery("complete", &positional_notice, "[]"),
                ),
            ),
        ];
        for (case, fixture) in fixtures {
            rejected_shape(&fixture, case);
        }
    }

    #[test]
    fn internally_tagged_observations_require_named_status_instead_of_position() {
        for runtime in [r#"["not_observed"]"#, r#"["observed",0,0,0,0]"#] {
            rejected_shape(
                &raw("[]", EMPTY_HISTORY, runtime, NOT_OBSERVED),
                "runtime positional tag",
            );
        }
        for observation in [r#"["not_observed"]"#, r#"["observed","complete",[],[]]"#] {
            rejected_shape(
                &raw("[]", EMPTY_HISTORY, NOT_OBSERVED, observation),
                "recovery positional tag",
            );
        }
    }

    #[test]
    fn string_enums_reject_externally_tagged_object_representations() {
        let asset = asset(HASH_A, "audio_wav", 1);
        let item = notice(OP_A, "conflict");
        let recovery = recovery("complete", &format!("[{item}]"), r#"["io"]"#);
        let fixtures = [
            (
                "asset kind",
                raw(
                    &format!(
                        "[{}]",
                        changed(
                            &asset,
                            r#""kind":"audio_wav""#,
                            r#""kind":{"audio_wav":null}"#
                        )
                    ),
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
            ),
            (
                "coverage",
                raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &changed(
                        &recovery,
                        r#""coverage":"complete""#,
                        r#""coverage":{"complete":null}"#,
                    ),
                ),
            ),
            (
                "notice state",
                raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &changed(
                        &recovery,
                        r#""state":"conflict""#,
                        r#""state":{"conflict":null}"#,
                    ),
                ),
            ),
            (
                "diagnostic",
                raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &changed(&recovery, r#"["io"]"#, r#"[{"io":null}]"#),
                ),
            ),
        ];
        for (case, fixture) in fixtures {
            rejected_shape(&fixture, case);
        }
    }

    #[test]
    fn named_fields_can_be_reordered_and_json_names_can_use_escapes() {
        let input = format!(
            r#"{{"omissions":{{"recovery":{{"diagnostics":[],"items":[],"coverage":"partial","status":"observed"}},"runtime":{{"active_advice":4,"active_analysis":3,"unsaved_results":2,"unsaved_originals":1,"\u0073tatus":"observed"}}}},"history":{{"objects":[],"root":null}},"assets":[],"progress_sha256":"{HASH_B}","deck_sha256":"{HASH_A}","version":2}}"#
        );
        roundtrip(&input);
    }

    #[test]
    fn escaped_field_names_do_not_hide_duplicate_status_or_root_fields() {
        for status in ["not_observed", "observed"] {
            let duplicate = format!(r#"{{"status":"not_observed","\u0073tatus":"{status}"}}"#);
            rejected_shape(
                &raw("[]", EMPTY_HISTORY, &duplicate, NOT_OBSERVED),
                "runtime escaped duplicate status",
            );
            rejected_shape(
                &raw("[]", EMPTY_HISTORY, NOT_OBSERVED, &duplicate),
                "recovery escaped duplicate status",
            );
        }
        rejected_shape(
            &raw(
                "[]",
                r#"{"root":null,"\u0072oot":null,"objects":[]}"#,
                NOT_OBSERVED,
                NOT_OBSERVED,
            ),
            "escaped duplicate root",
        );
    }

    #[test]
    fn not_observed_roundtrips_as_empty_structs_and_differs_from_observed_zero() {
        let unknown = roundtrip(&minimal());
        let observed = roundtrip(&raw(
            "[]",
            EMPTY_HISTORY,
            OBSERVED_ZERO,
            &recovery("complete", "[]", "[]"),
        ));
        assert_ne!(unknown.omissions.runtime, observed.omissions.runtime);
        assert_ne!(unknown.omissions.recovery, observed.omissions.recovery);
        assert_eq!(unknown.omissions.clone(), unknown.omissions);
    }

    #[test]
    fn runtime_not_observed_rejects_extra_fields_and_duplicate_tags_in_raw_json() {
        for bad in [
            r#"{"status":"not_observed","unsaved_originals":0}"#,
            r#"{"status":"not_observed","items":[]}"#,
            r#"{"status":"not_observed","extra":null}"#,
            r#"{"status":"not_observed","status":"not_observed"}"#,
            r#"{"status":"not_observed","status":"observed"}"#,
            r#"{"status":"not_observed","extra":0,"extra":0}"#,
        ] {
            rejected(&raw("[]", EMPTY_HISTORY, bad, NOT_OBSERVED), bad);
        }
    }

    #[test]
    fn recovery_not_observed_rejects_extra_fields_and_duplicate_tags_in_raw_json() {
        for bad in [
            r#"{"status":"not_observed","unsaved_results":0}"#,
            r#"{"status":"not_observed","items":[]}"#,
            r#"{"status":"not_observed","extra":null}"#,
            r#"{"status":"not_observed","status":"not_observed"}"#,
            r#"{"status":"not_observed","status":"observed"}"#,
            r#"{"status":"not_observed","extra":0,"extra":1}"#,
        ] {
            rejected(&raw("[]", EMPTY_HISTORY, NOT_OBSERVED, bad), bad);
        }
    }

    #[test]
    fn observation_tags_are_required_non_null_and_known() {
        for bad in [
            "null",
            "{}",
            r#"{"status":null}"#,
            r#"{"status":"unknown"}"#,
            r#"{"status":"Observed"}"#,
            r#"{"status":0}"#,
        ] {
            rejected(&raw("[]", EMPTY_HISTORY, bad, NOT_OBSERVED), bad);
            rejected(&raw("[]", EMPTY_HISTORY, NOT_OBSERVED, bad), bad);
        }
    }

    #[test]
    fn observed_runtime_requires_each_count_and_rejects_extra_or_duplicate_fields() {
        for field in [
            "unsaved_originals",
            "unsaved_results",
            "active_analysis",
            "active_advice",
        ] {
            let token = format!(",\"{field}\":0");
            for replacement in [
                String::new(),
                format!(",\"{field}\":null"),
                format!("{token}{token}"),
            ] {
                let bad = changed(OBSERVED_ZERO, &token, &replacement);
                rejected(&raw("[]", EMPTY_HISTORY, &bad, NOT_OBSERVED), field);
            }
        }
        for addition in [
            r#","extra":0"#,
            r#","status":"observed""#,
            r#","status":"not_observed""#,
        ] {
            let bad = format!("{}{addition}}}", &OBSERVED_ZERO[..OBSERVED_ZERO.len() - 1]);
            rejected(&raw("[]", EMPTY_HISTORY, &bad, NOT_OBSERVED), addition);
        }
    }

    #[test]
    fn observed_runtime_preserves_independent_u64_counts_without_summing_them() {
        let runtime = r#"{"status":"observed","unsaved_originals":18446744073709551615,"unsaved_results":2,"active_analysis":3,"active_advice":4}"#;
        roundtrip(&raw("[]", EMPTY_HISTORY, runtime, NOT_OBSERVED));
        for field in [
            "unsaved_originals",
            "unsaved_results",
            "active_analysis",
            "active_advice",
        ] {
            for invalid in ["-1", "1.5", "1.0", "18446744073709551616", "\"0\"", "true"] {
                let bad = changed(
                    OBSERVED_ZERO,
                    &format!("\"{field}\":0"),
                    &format!("\"{field}\":{invalid}"),
                );
                rejected(&raw("[]", EMPTY_HISTORY, &bad, NOT_OBSERVED), invalid);
            }
        }
    }

    #[test]
    fn observed_recovery_requires_fields_and_rejects_duplicates_extras_and_unknown_coverage() {
        let good = recovery("complete", "[]", "[]");
        for token in [
            r#","coverage":"complete""#,
            r#","items":[]"#,
            r#","diagnostics":[]"#,
        ] {
            for replacement in [String::new(), format!("{token}{token}")] {
                rejected(
                    &raw(
                        "[]",
                        EMPTY_HISTORY,
                        NOT_OBSERVED,
                        &changed(&good, token, &replacement),
                    ),
                    token,
                );
            }
        }
        for (from, to) in [
            (r#""coverage":"complete""#, r#""coverage":null"#),
            (r#""coverage":"complete""#, r#""coverage":"unknown""#),
            (r#""items":[]"#, r#""items":null"#),
            (r#""diagnostics":[]"#, r#""diagnostics":null"#),
            (
                r#""status":"observed""#,
                r#""status":"observed","status":"observed""#,
            ),
            (
                r#""status":"observed""#,
                r#""status":"observed","status":"not_observed""#,
            ),
            (r#""items":[]"#, r#""items":[],"extra":0"#),
        ] {
            rejected(
                &raw("[]", EMPTY_HISTORY, NOT_OBSERVED, &changed(&good, from, to)),
                to,
            );
        }
    }

    #[test]
    fn all_recovery_states_and_diagnostics_roundtrip_with_order_and_duplicates_preserved() {
        let states = [
            "already_committed",
            "original_missing",
            "association_ready",
            "payload_missing",
            "published_uncommitted",
            "conflict",
            "damaged",
        ];
        let items = states
            .iter()
            .enumerate()
            .map(|(i, state)| notice(&format!("00000000-0000-0000-0000-{i:012x}"), state))
            .collect::<Vec<_>>()
            .join(",");
        let diagnostics = r#"["invalid_document","unsupported_version","missing_object","damaged_object","relationship_mismatch","limit_exceeded","unsafe_path","io","conflict","busy","pending_material","quota_exceeded","io"]"#;
        for coverage in ["complete", "partial"] {
            roundtrip(&raw(
                "[]",
                EMPTY_HISTORY,
                OBSERVED_ZERO,
                &recovery(coverage, &format!("[{items}]"), diagnostics),
            ));
        }
    }

    #[test]
    fn recovery_notices_reject_unknown_states_invalid_ids_and_transport_payloads() {
        let good = notice(OP_A, "conflict");
        for bad in [
            changed(&good, r#""state":"conflict""#, r#""state":"running""#),
            changed(&good, r#""state":"conflict""#, r#""state":null"#),
            changed(&good, r#","state":"conflict""#, ""),
            changed(&good, &format!(r#""operation":"{OP_A}","#), ""),
            changed(
                &good,
                &format!(r#""operation":"{OP_A}""#),
                r#""operation":null"#,
            ),
        ] {
            rejected(
                &raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &recovery("complete", &format!("[{bad}]"), "[]"),
                ),
                "notice state",
            );
        }
        for field in ["operation", "state"] {
            let value = if field == "operation" {
                OP_A
            } else {
                "conflict"
            };
            let token = format!("\"{field}\":\"{value}\"");
            let bad = changed(&good, &token, &format!("{token},{token}"));
            rejected(
                &raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &recovery("complete", &format!("[{bad}]"), "[]"),
                ),
                field,
            );
        }
        for id in ["", "../operation", "00000000-0000-0000-0000-00000000000A"] {
            both_codecs_reject(
                &raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &recovery("complete", &format!("[{}]", notice(id, "conflict")), "[]"),
                ),
                "invalid operation",
            );
        }
        for field in [
            "path",
            "payload",
            "request_hash",
            "mutation_json",
            "planned_root",
            "resume_token",
            "secret",
        ] {
            let bad = changed(&good, "}", &format!(",\"{field}\":null}}"));
            rejected(
                &raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &recovery("partial", &format!("[{bad}]"), "[]"),
                ),
                field,
            );
        }
        rejected(
            &raw(
                "[]",
                EMPTY_HISTORY,
                NOT_OBSERVED,
                &recovery("partial", "[]", r#"["new_diagnostic"]"#),
            ),
            "unknown diagnostic",
        );
    }

    #[test]
    fn recovery_items_must_be_sorted_and_unique_even_if_states_differ() {
        let a = notice(OP_A, "conflict");
        let b = notice(OP_B, "damaged");
        roundtrip(&raw(
            "[]",
            EMPTY_HISTORY,
            NOT_OBSERVED,
            &recovery("partial", &format!("[{a},{b}]"), "[]"),
        ));
        for items in [
            format!("[{b},{a}]"),
            format!("[{a},{a}]"),
            format!("[{a},{}]", notice(OP_A, "damaged")),
        ] {
            both_codecs_reject(
                &raw(
                    "[]",
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    &recovery("partial", &items, "[]"),
                ),
                "notice order/duplicate",
            );
        }
    }

    #[test]
    fn manifest_and_history_fields_are_required_and_null_is_only_valid_for_root() {
        let fields = [
            r#""version":2,"#.to_owned(),
            format!(r#""deck_sha256":"{HASH_A}","#),
            format!(r#""progress_sha256":"{HASH_B}","#),
            r#""assets":[],"#.to_owned(),
            format!(r#""history":{EMPTY_HISTORY},"#),
        ];
        for token in &fields {
            rejected(&changed(&minimal(), token, ""), token);
            let (key, _) = token.split_once(':').unwrap();
            rejected(&changed(&minimal(), token, &format!("{key}:null,")), token);
        }
        let omissions =
            format!(r#","omissions":{{"runtime":{NOT_OBSERVED},"recovery":{NOT_OBSERVED}}}"#);
        rejected(&changed(&minimal(), &omissions, ""), "missing omissions");
        rejected(
            &changed(&minimal(), &omissions, r#","omissions":null"#),
            "null omissions",
        );
        for bad_history in [
            r#"{"objects":[]}"#,
            r#"{"root":null}"#,
            r#"{"root":null,"objects":null}"#,
            "null",
        ] {
            rejected(
                &raw("[]", bad_history, NOT_OBSERVED, NOT_OBSERVED),
                bad_history,
            );
        }
        for bad in [
            "{}",
            r#"{"runtime":{"status":"not_observed"}}"#,
            r#"{"recovery":{"status":"not_observed"}}"#,
            r#"{"runtime":null,"recovery":null}"#,
        ] {
            rejected(
                &changed(&minimal(), &omissions, &format!(",\"omissions\":{bad}")),
                bad,
            );
        }
    }

    #[test]
    fn duplicate_and_unknown_fields_are_rejected_at_every_structural_level() {
        let reference = blob(HASH_A, 1);
        let good = raw(
            &format!("[{}]", asset(HASH_A, "audio_wav", 1)),
            &history(&reference, &format!("[{reference}]")),
            NOT_OBSERVED,
            NOT_OBSERVED,
        );
        for (from, to) in [
            (
                r#""version":2"#.to_owned(),
                r#""version":2,"version":2"#.to_owned(),
            ),
            (
                format!(r#""deck_sha256":"{HASH_A}""#),
                format!(r#""deck_sha256":"{HASH_A}","deck_sha256":"{HASH_B}""#),
            ),
            (
                format!(r#""progress_sha256":"{HASH_B}""#),
                format!(r#""progress_sha256":"{HASH_B}","progress_sha256":"{HASH_B}""#),
            ),
            (
                r#""assets":["#.to_owned(),
                r#""assets":[],"assets":["#.to_owned(),
            ),
            (
                r#""history":{"#.to_owned(),
                format!(r#""history":{EMPTY_HISTORY},"history":{{"#),
            ),
            (
                r#""omissions":{"#.to_owned(),
                r#""extra":null,"omissions":{"#.to_owned(),
            ),
            (
                r#""root":{"#.to_owned(),
                r#""root":null,"root":{"#.to_owned(),
            ),
            (
                r#""objects":["#.to_owned(),
                r#""objects":[],"objects":["#.to_owned(),
            ),
            (
                r#""objects":["#.to_owned(),
                r#""extra":null,"objects":["#.to_owned(),
            ),
            (
                r#""runtime":{"#.to_owned(),
                format!(r#""runtime":{NOT_OBSERVED},"runtime":{{"#),
            ),
            (
                r#""recovery":{"#.to_owned(),
                format!(r#""recovery":{NOT_OBSERVED},"recovery":{{"#),
            ),
            (
                r#""runtime":{"#.to_owned(),
                r#""extra":null,"runtime":{"#.to_owned(),
            ),
        ] {
            rejected(&changed(&good, &from, &to), &from);
        }
        let omission_value = format!(r#"{{"runtime":{NOT_OBSERVED},"recovery":{NOT_OBSERVED}}}"#);
        rejected(
            &changed(
                &good,
                "\"omissions\":",
                &format!("\"omissions\":{omission_value},\"omissions\":"),
            ),
            "duplicate omissions",
        );
        for field in ["id", "kind", "bytes"] {
            let token = match field {
                "id" => format!(r#""id":"{HASH_A}""#),
                "kind" => r#""kind":"audio_wav""#.to_owned(),
                _ => r#""bytes":1"#.to_owned(),
            };
            rejected(&changed(&good, &token, &format!("{token},{token}")), field);
        }
        rejected(
            &changed(
                &good,
                r#""kind":"audio_wav""#,
                r#""kind":"audio_wav","payload":null"#,
            ),
            "asset payload",
        );
        for bad_ref in [
            changed(&reference, r#""bytes":1"#, r#""bytes":1,"bytes":1"#),
            changed(&reference, r#""bytes":1"#, r#""bytes":1,"path":"hidden""#),
            changed(&reference, "{", &format!(r#"{{"sha256":"{HASH_A}","#)),
        ] {
            rejected(
                &raw(
                    "[]",
                    &history(&bad_ref, &format!("[{reference}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "root fields",
            );
            rejected(
                &raw(
                    "[]",
                    &history(&reference, &format!("[{bad_ref}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "object fields",
            );
        }
    }

    #[test]
    fn unknown_versions_hashes_and_trailing_documents_are_rejected() {
        for version in [0, 1, 3, u32::MAX] {
            both_codecs_reject(
                &changed(
                    &minimal(),
                    "\"version\":2",
                    &format!("\"version\":{version}"),
                ),
                "version",
            );
        }
        for version in ["-1", "2.0", "4294967296", "\"2\""] {
            rejected(
                &changed(
                    &minimal(),
                    "\"version\":2",
                    &format!("\"version\":{version}"),
                ),
                "version type",
            );
        }
        for hash in [
            "".to_owned(),
            "a".repeat(63),
            "a".repeat(65),
            "A".repeat(64),
            "g".repeat(64),
        ] {
            both_codecs_reject(&changed(&minimal(), HASH_A, &hash), "deck hash");
            both_codecs_reject(&changed(&minimal(), HASH_B, &hash), "progress hash");
        }
        for suffix in ["{}", "null", "x"] {
            rejected(&format!("{}{suffix}", minimal()), "trailing document");
        }
        roundtrip(&format!(" \n{}\t\r\n", minimal()));
    }

    #[test]
    fn assets_allow_existing_kinds_unsorted_order_and_same_id_with_distinct_kinds() {
        let kinds = [
            "audio_wav",
            "image_png",
            "image_bmp",
            "image_gif",
            "image_jpeg",
            "ink_json",
            "file_blob",
        ];
        let assets = kinds
            .iter()
            .map(|kind| asset(HASH_B, kind, 1))
            .chain(std::iter::once(asset(
                HASH_A,
                "audio_wav",
                12 * 1024 * 1024,
            )))
            .collect::<Vec<_>>()
            .join(",");
        roundtrip(&raw(
            &format!("[{assets}]"),
            EMPTY_HISTORY,
            NOT_OBSERVED,
            NOT_OBSERVED,
        ));
    }

    #[test]
    fn assets_reject_invalid_refs_and_duplicate_id_kind_even_with_different_lengths() {
        for reference in [
            asset("../asset", "audio_wav", 1),
            asset(HASH_A, "audio_wav", 0),
            asset(HASH_A, "audio_wav", 12 * 1024 * 1024 + 1),
        ] {
            both_codecs_reject(
                &raw(
                    &format!("[{reference}]"),
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "asset validation",
            );
        }
        for bytes in [1, 2] {
            both_codecs_reject(
                &raw(
                    &format!(
                        "[{},{}]",
                        asset(HASH_A, "audio_wav", 1),
                        asset(HASH_A, "audio_wav", bytes)
                    ),
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "asset duplicate",
            );
        }
        rejected(
            &raw(
                &format!("[{}]", asset(HASH_A, "wav", 1)),
                EMPTY_HISTORY,
                NOT_OBSERVED,
                NOT_OBSERVED,
            ),
            "unknown kind",
        );
        let good = asset(HASH_A, "audio_wav", 1);
        for bad in [
            r#"{"kind":"audio_wav","bytes":1}"#.to_owned(),
            format!(r#"{{"id":"{HASH_A}","bytes":1}}"#),
            format!(r#"{{"id":"{HASH_A}","kind":"audio_wav"}}"#),
            changed(&good, "\"bytes\":1", "\"bytes\":-1"),
            changed(&good, "\"bytes\":1", "\"bytes\":18446744073709551616"),
        ] {
            rejected(
                &raw(
                    &format!("[{bad}]"),
                    EMPTY_HISTORY,
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "asset required/uint",
            );
        }
    }

    #[test]
    fn history_requires_root_membership_sorted_unique_objects_and_matching_lengths() {
        let a = blob(HASH_A, 1);
        let b = blob(HASH_B, 2);
        roundtrip(&raw(
            "[]",
            &history(&a, &format!("[{a},{b}]")),
            NOT_OBSERVED,
            NOT_OBSERVED,
        ));
        for bad in [
            history("null", &format!("[{a}]")),
            history(&a, "[]"),
            history(&a, &format!("[{b}]")),
            history(&a, &format!("[{b},{a}]")),
            history(&a, &format!("[{a},{a}]")),
            history(&a, &format!("[{},{}]", a, blob(HASH_A, 2))),
            history(&a, &format!("[{}]", blob(HASH_A, 2))),
        ] {
            both_codecs_reject(
                &raw("[]", &bad, NOT_OBSERVED, NOT_OBSERVED),
                "history membership/order",
            );
        }
    }

    #[test]
    fn root_and_blob_validation_enforce_distinct_byte_caps_and_canonical_hashes() {
        let root = blob(HASH_A, 8 * 1024 * 1024);
        let payload = blob(HASH_B, 12 * 1024 * 1024);
        roundtrip(&raw(
            "[]",
            &history(&root, &format!("[{root},{payload}]")),
            NOT_OBSERVED,
            NOT_OBSERVED,
        ));
        for root in [
            blob(HASH_A, 0),
            blob(HASH_A, 8 * 1024 * 1024 + 1),
            blob(&"A".repeat(64), 1),
        ] {
            both_codecs_reject(
                &raw(
                    "[]",
                    &history(&root, &format!("[{root}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "root validate",
            );
        }
        let root = blob(HASH_A, 1);
        for object in [
            blob(HASH_B, 0),
            blob(HASH_B, 12 * 1024 * 1024 + 1),
            blob(&"g".repeat(64), 1),
        ] {
            both_codecs_reject(
                &raw(
                    "[]",
                    &history(&root, &format!("[{root},{object}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "blob validate",
            );
        }
        for bad in [
            format!(r#"{{"sha256":"{HASH_A}"}}"#),
            r#"{"bytes":1}"#.to_owned(),
            changed(&root, "\"bytes\":1", "\"bytes\":1.5"),
            changed(&root, "\"bytes\":1", "\"bytes\":null"),
        ] {
            rejected(
                &raw(
                    "[]",
                    &history(&bad, &format!("[{root}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "root required/uint",
            );
            rejected(
                &raw(
                    "[]",
                    &history(&root, &format!("[{bad}]")),
                    NOT_OBSERVED,
                    NOT_OBSERVED,
                ),
                "blob required/uint",
            );
        }
    }

    #[test]
    fn decode_accepts_exact_byte_cap_and_rejects_one_more_byte() {
        let mut input = minimal().into_bytes();
        input.resize(BYTE_CAP, b' ');
        assert!(decode_v2_manifest(&input).is_ok(), "exact raw byte cap");
        input.push(b' ');
        assert!(decode_v2_manifest(&input).is_err(), "raw byte cap + 1");
    }

    #[test]
    fn recovery_item_count_accepts_exact_cap_and_rejects_one_more_under_byte_cap() {
        let mut items = String::from("[");
        for i in 0..ITEM_CAP {
            if i != 0 {
                items.push(',');
            }
            write!(
                items,
                r#"{{"operation":"00000000-0000-0000-0000-{i:012x}","state":"damaged"}}"#
            )
            .unwrap();
        }
        items.push(']');
        let input = raw(
            "[]",
            EMPTY_HISTORY,
            NOT_OBSERVED,
            &recovery("partial", &items, "[]"),
        );
        assert!(input.len() < BYTE_CAP);
        let document = decoded(&input);
        // Pretty output can exceed 8 MB even when compact input is legal.
        let pretty_len = serde_json::to_vec_pretty(&document).unwrap().len();
        assert!(
            pretty_len > BYTE_CAP,
            "fixture must reach encoded-byte limit"
        );
        assert!(
            encode_v2_manifest(&document).is_err(),
            "pretty output byte cap"
        );
        drop(document);
        drop(input);
        items.pop();
        write!(
            items,
            ",{}]",
            notice("00000000-0000-0000-0000-0000000186a0", "damaged")
        )
        .unwrap();
        let input = raw(
            "[]",
            EMPTY_HISTORY,
            NOT_OBSERVED,
            &recovery("partial", &items, "[]"),
        );
        assert!(
            input.len() < BYTE_CAP,
            "count failure must not be a byte failure"
        );
        both_codecs_reject(&input, "100001 recovery items");
    }

    #[test]
    fn diagnostics_count_accepts_exact_cap_preserves_duplicates_and_rejects_one_more() {
        let diagnostics = format!("[{}]", vec![r#""io""#; ITEM_CAP].join(","));
        let input = raw(
            "[]",
            EMPTY_HISTORY,
            NOT_OBSERVED,
            &recovery("complete", "[]", &diagnostics),
        );
        roundtrip(&input);
        let too_many = changed(&diagnostics, "]", r#", "io"]"#);
        let input = raw(
            "[]",
            EMPTY_HISTORY,
            NOT_OBSERVED,
            &recovery("complete", "[]", &too_many),
        );
        assert!(input.len() < BYTE_CAP);
        both_codecs_reject(&input, "100001 diagnostics");
    }

    #[test]
    fn typed_asset_and_object_counts_above_cap_cannot_encode() {
        // At 100000 valid 64-hex refs the 8 MB wire limit already dominates.
        // Avoid allocating giant raw JSON: construct typed refs through serde.
        let mut document: ManifestV2 = serde_json::from_str(&minimal()).unwrap();
        for i in 0..=ITEM_CAP {
            document
                .assets
                .push(serde_json::from_str(&asset(&format!("{i:064x}"), "file_blob", 1)).unwrap());
        }
        assert!(
            encode_v2_manifest(&document).is_err(),
            "asset count/byte caps"
        );
        document.assets.clear();
        let root = blob(&format!("{:064x}", 0), 1);
        document.history.root = Some(serde_json::from_str(&root).unwrap());
        for i in 0..=ITEM_CAP {
            document
                .history
                .objects
                .push(serde_json::from_str(&blob(&format!("{i:064x}"), 1)).unwrap());
        }
        assert!(
            encode_v2_manifest(&document).is_err(),
            "object count/byte caps"
        );
    }

    #[test]
    fn failed_decode_does_not_poison_retry_or_mutate_input() {
        let valid = minimal();
        let invalid = changed(&valid, "\"version\":2", "\"version\":99");
        let before = invalid.as_bytes().to_vec();
        rejected(&invalid, "first invalid attempt");
        assert_eq!(invalid.as_bytes(), before);
        roundtrip(&valid);
        rejected(&invalid, "repeat invalid attempt");
        roundtrip(&valid);
    }
}

#[cfg(all(test, windows))]
mod verification_snapshot_tests {
    // AH-AC16 / I3-V3 / design-i3-verify-notes §2. Independent minimal bundle;
    // inject only after validation, immediately before final raw rereads.
    use super::verify_v2_with_observer;
    use crate::{assets, model};
    use serde_json::json;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture {
        base: PathBuf,
        source: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "ww5-v3-snapshot-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&base).expect("unique isolated snapshot fixture");
            let source = base.join("source");
            fs::create_dir(&source).unwrap();
            fs::create_dir(base.join("host")).unwrap();
            // No Storage is open: app.lock is included without Windows OS33.
            fs::write(base.join("host/app.lock"), b"synthetic lock sentinel").unwrap();
            fs::write(base.join("host/record"), b"preserve adjacent host").unwrap();
            let progress=br#"{"version":2,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{},"audio_history":null}"#;
            let _: crate::store::Progress =
                serde_json::from_slice(progress).expect("typed fixture premise");
            model::parse_deck(model::BUILTIN_DECK).expect("deck fixture premise");
            fs::write(source.join("custom.tsv"), model::BUILTIN_DECK).unwrap();
            fs::write(source.join("progress.json"), progress).unwrap();
            let manifest = json!({"version":2,"deck_sha256":assets::sha256(model::BUILTIN_DECK.as_bytes()).unwrap(),"progress_sha256":assets::sha256(progress).unwrap(),"assets":[],"history":{"root":null,"objects":[]},"omissions":{"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}}});
            fs::write(
                source.join("learning-backup.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            Self { base, source }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }
    fn ledger(base: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for item in fs::read_dir(dir).unwrap() {
                let path = item.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert!(
                    !meta.file_type().is_symlink(),
                    "snapshot fixture contains no links"
                );
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if meta.is_dir() {
                    out.insert(relative, None);
                    visit(base, &path, out);
                } else {
                    out.insert(relative, Some(fs::read(path).unwrap()));
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(base, base, &mut result);
        result
    }
    fn replacing(file: &str) {
        let fixture = Fixture::new();
        let before = ledger(&fixture.base);
        let calls = Cell::new(0);
        let injected = RefCell::new(None);
        let result = verify_v2_with_observer(fixture.source.clone(), |source| {
            calls.set(calls.get() + 1);
            assert_eq!(source, fixture.source);
            let path = source.join(file);
            let original = fs::read(&path).unwrap();
            let mut altered = original.clone();
            altered.push(b'\n');
            // Same decoded value/deck, different exact bytes; do not update hashes.
            if file == "custom.tsv" {
                assert_eq!(
                    model::deck_text(
                        &model::parse_deck(std::str::from_utf8(&original).unwrap()).unwrap()
                    ),
                    model::deck_text(
                        &model::parse_deck(std::str::from_utf8(&altered).unwrap()).unwrap()
                    )
                );
            } else {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&original).unwrap(),
                    serde_json::from_slice::<serde_json::Value>(&altered).unwrap()
                );
            }
            fs::write(path, altered).unwrap();
            *injected.borrow_mut() = Some(ledger(&fixture.base));
        });
        assert_eq!(
            calls.get(),
            1,
            "observer must reach the final-recheck boundary exactly once"
        );
        let injected = injected
            .into_inner()
            .expect("injection must actually execute");
        assert_ne!(injected, before);
        assert!(
            result.is_err(),
            "exact raw replacement of {file} must be refused"
        );
        assert_eq!(
            ledger(&fixture.base),
            injected,
            "validator adds no writes after injection"
        );
    }
    #[test]
    fn manifest_equivalent_json_replacement_is_refused() {
        replacing("learning-backup.json");
    }
    #[test]
    fn deck_equivalent_text_replacement_is_refused() {
        replacing("custom.tsv");
    }
    #[test]
    fn progress_equivalent_json_replacement_is_refused() {
        replacing("progress.json");
    }
    #[test]
    fn unchanged_snapshot_calls_observer_once_and_preserves_all_bytes() {
        let fixture = Fixture::new();
        let before = ledger(&fixture.base);
        let calls = Cell::new(0);
        let result = verify_v2_with_observer(fixture.source.clone(), |source| {
            calls.set(calls.get() + 1);
            assert_eq!(source, fixture.source);
            assert_eq!(ledger(&fixture.base), before);
        });
        assert_eq!(calls.get(), 1);
        assert!(result.is_ok());
        assert_eq!(ledger(&fixture.base), before);
    }
    #[test]
    fn initial_content_damage_refuses_without_invoking_final_recheck_observer() {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("progress.json"), b"{}").unwrap();
        let before = ledger(&fixture.base);
        let calls = Cell::new(0);
        let result =
            verify_v2_with_observer(fixture.source.clone(), |_| calls.set(calls.get() + 1));
        assert!(result.is_err());
        assert_eq!(calls.get(), 0);
        assert_eq!(ledger(&fixture.base), before);
    }

    #[test]
    fn seven_asset_kinds_use_exact_handwritten_leaf_names_and_verify_real_files() {
        use crate::assets::{AssetKind, AssetRef};
        let fixture = Fixture::new();
        let asset_directory = fixture.source.join("assets");
        fs::create_dir(&asset_directory).unwrap();
        // Extension expectations come from the existing saved-file contract,
        // never from filename() or AssetStore::put when constructing the files.
        let cases: [(AssetKind, &str, &[u8]); 7] = [
            (AssetKind::AudioWav, "wav", b"RIFF\x04\0\0\0WAVE"),
            (
                AssetKind::ImagePng,
                "png",
                b"\x89PNG\r\n\x1a\nsynthetic png",
            ),
            (AssetKind::ImageBmp, "bmp", b"BMsynthetic bmp"),
            (AssetKind::ImageGif, "gif", b"GIF87asynthetic gif"),
            (AssetKind::ImageJpeg, "jpg", b"\xff\xd8\xffsynthetic jpeg"),
            (AssetKind::InkJson, "json", br#"{"strokes":[]}"#),
            (AssetKind::FileBlob, "bin", b"synthetic detached file"),
        ];
        let mut references = Vec::new();
        for (kind, extension, bytes) in cases {
            let reference = AssetRef {
                id: assets::sha256(bytes).unwrap(),
                kind,
                bytes: bytes.len() as u64,
            };
            reference
                .validate()
                .expect("valid handwritten asset reference");
            let expected_leaf = format!("{}.{extension}", reference.id);
            fs::write(asset_directory.join(&expected_leaf), bytes).unwrap();
            assert_eq!(
                reference.filename(),
                expected_leaf,
                "exact leaf for {kind:?}"
            );
            references.push(reference);
        }
        let marker = fixture.source.join("learning-backup.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        manifest["assets"] = serde_json::to_value(&references).unwrap();
        fs::write(marker, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let before = ledger(&fixture.base);
        let verified =
            super::verify_v2(fixture.source.clone()).expect("all seven exact asset leaves");
        assert_eq!(verified.media_count(), 7);
        assert_eq!(ledger(&fixture.base), before);
    }
}
