use super::{
    material_metadata_matches, pending_checked, read_recovery_bytes,
    recover_with_limits_and_faults_under_guard, recovery_error_message, recovery_incomplete,
    recovery_unknown, Intent, Limits, PendingCheckError, DEFAULT_LIMITS, PENDING,
};
use crate::audio_history::{
    plan_history_union, verify_backup_history, BlobRef, ContractError, ContractErrorCode,
    HistoryError, HistoryErrorKind, HistoryLimits, RootRef, Sha256, UnionRoot,
};
use crate::store::{
    atomic_write, decode_progress_for_material, preserve_v1_before_v2_under_guard,
    NoProgressFaults, Progress, ProgressCheckpoint, ProgressFaults, ProgressGateError,
    ProgressWriteGuard, Storage,
};
use serde::{
    de::{value::MapAccessDeserializer, IgnoredAny, MapAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use std::{fmt, io, marker::PhantomData, path::Path};

pub(crate) struct RestoreBase<'s, 'g> {
    storage: &'s Storage,
    guard: &'g ProgressWriteGuard,
    old_deck: Option<String>,
    old_progress: Option<String>,
    root: Option<RootRef>,
    // A shared reference to a MutexGuard can be Send even though the guard is
    // not. Keep both the token and references to it on the capturing thread.
    _thread_bound: PhantomData<std::rc::Rc<()>>,
}

impl RestoreBase<'_, '_> {
    pub(crate) fn history_root(&self) -> Option<&RootRef> {
        self.root.as_ref()
    }

    fn recheck_before_publication(&self, limits: Limits) -> Result<(), String> {
        self.guard
            .ensure_writable()
            .map_err(ProgressGateError::message)?;
        if pending_checked(&self.storage.dir).map_err(PendingCheckError::message)? {
            return Err("保存途中の教材更新があります。復旧後に再確認してください。".into());
        }
        if !material_metadata_matches(
            &self.storage.dir,
            limits,
            self.old_deck.as_deref().map(str::as_bytes),
            self.old_progress.as_deref().map(str::as_bytes),
        )
        .map_err(recovery_error_message)?
        {
            return Err("復元前に元ファイルが変化しました。再確認してください。".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoreMetadataStamp {
    pub(crate) sha256: Sha256,
    pub(crate) bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoreMetadataSizes {
    pub(crate) old_deck: Option<RestoreMetadataStamp>,
    pub(crate) old_progress: Option<RestoreMetadataStamp>,
    pub(crate) deck: RestoreMetadataStamp,
    pub(crate) progress: RestoreMetadataStamp,
    pub(crate) intent_bytes: u64,
    pub(crate) migration_upper_bytes: u64,
}

impl RestoreBase<'_, '_> {
    pub(crate) fn deck_text(&self) -> Option<&str> {
        self.old_deck.as_deref()
    }
}

pub(crate) fn check_history_restore_sizes_under_guard(
    base: &RestoreBase<'_, '_>,
    deck: &str,
    candidate: &Progress,
    incoming: Option<&RootRef>,
) -> Result<RestoreMetadataSizes, String> {
    check_history_restore_sizes_with_limits(base, deck, candidate, incoming, DEFAULT_LIMITS)
}

fn check_history_restore_sizes_with_limits(
    base: &RestoreBase<'_, '_>,
    deck: &str,
    candidate: &Progress,
    incoming: Option<&RootRef>,
    limits: Limits,
) -> Result<RestoreMetadataSizes, String> {
    base.recheck_before_publication(limits)?;
    let progress = serialize_restore_progress(candidate, limits.progress)?;
    let transaction = RestoreTransactionRef {
        old_deck: base.old_deck.as_deref(),
        old_progress: base.old_progress.as_deref(),
        deck,
        progress: &progress,
    };
    let proof = RestoreProof {
        base: base.root.clone(),
        incoming: incoming.cloned(),
        next: candidate.audio_history.clone(),
    };
    check_transaction_limits(transaction, limits)?;
    let old_wire =
        validate_restore_metadata_ref(transaction, &proof).map_err(recovery_error_message)?;
    // Only metadata is checked here: incoming/next may not have been staged.
    // Count the save formatter's exact output without allocating an envelope.
    let intent_bytes = write_restore_pending_ref(&mut io::sink(), transaction, &proof, limits)?;
    Ok(RestoreMetadataSizes {
        old_deck: transaction
            .old_deck
            .map(restore_metadata_stamp)
            .transpose()?,
        old_progress: transaction
            .old_progress
            .map(restore_metadata_stamp)
            .transpose()?,
        deck: restore_metadata_stamp(transaction.deck)?,
        progress: restore_metadata_stamp(transaction.progress)?,
        intent_bytes,
        migration_upper_bytes: transaction
            .old_progress
            .filter(|_| old_wire == Some(1))
            .map_or(0, |raw| raw.len() as u64),
    })
}

fn restore_metadata_stamp(raw: &str) -> Result<RestoreMetadataStamp, String> {
    let hash = crate::assets::sha256(raw.as_bytes())
        .map_err(|_| "復元する記録のハッシュを計算できません。".to_owned())?;
    Ok(RestoreMetadataStamp {
        sha256: Sha256::parse(&hash)
            .map_err(|_| "復元する記録のハッシュを確認できません。".to_owned())?,
        bytes: raw.len() as u64,
    })
}

fn validate_restore_metadata_ref(
    transaction: RestoreTransactionRef<'_>,
    proof: &RestoreProof,
) -> Result<Option<u32>, HistoryError> {
    crate::model::parse_deck(transaction.deck)
        .map_err(|_| history_error(HistoryErrorKind::InvalidDocument))?;
    let (wire, next_root) = decode_progress_for_material(transaction.progress.as_bytes())
        .map(|(wire, progress)| (wire, progress.audio_history))?;
    if wire != 2 {
        return Err(history_error(HistoryErrorKind::UnsupportedVersion));
    }
    let old = transaction
        .old_progress
        .map(|raw| {
            decode_progress_for_material(raw.as_bytes())
                .map(|(wire, progress)| (wire, progress.audio_history))
        })
        .transpose()?;
    let old_root = old.as_ref().and_then(|(_, history)| history.as_ref());
    if old_root != proof.base.as_ref() || next_root.as_ref() != proof.next.as_ref() {
        return Err(history_error(HistoryErrorKind::RelationshipMismatch));
    }
    for reference in [&proof.base, &proof.incoming, &proof.next]
        .into_iter()
        .flatten()
    {
        reference.validate().map_err(contract_error)?;
    }
    Ok(old.map(|(wire, _)| wire))
}

fn write_restore_pending_ref<W: io::Write>(
    writer: &mut W,
    transaction: RestoreTransactionRef<'_>,
    proof: &RestoreProof,
    limits: Limits,
) -> Result<u64, String> {
    check_transaction_limits(transaction, limits)?;
    for reference in [&proof.base, &proof.incoming, &proof.next]
        .into_iter()
        .flatten()
    {
        reference
            .validate()
            .map_err(|_| "復元する音声履歴の参照が不正です。".to_owned())?;
    }
    let envelope = RestoreEnvelopeRef {
        version: 2,
        kind: "history_restore",
        transaction,
        history: RestoreHistoryRef {
            base: proof.base.as_ref(),
            incoming: proof.incoming.as_ref(),
            next: proof.next.as_ref(),
        },
    };
    let mut counted = BoundedCounter {
        writer,
        written: 0,
        limit: limits.intent,
    };
    serde_json::to_writer(&mut counted, &envelope)
        .map_err(|_| "復元記録を保存上限内で出力できません。".to_owned())?;
    Ok(counted.written)
}

struct BoundedCounter<'a, W> {
    writer: &'a mut W,
    written: u64,
    limit: u64,
}

impl<W: io::Write> io::Write for BoundedCounter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        u64::try_from(bytes.len())
            .ok()
            .and_then(|length| self.written.checked_add(length))
            .filter(|next| *next <= self.limit)
            .ok_or_else(|| io::Error::other("History restore intent exceeds byte limit"))?;
        // Reject an oversized chunk before forwarding it, but count only what
        // the underlying writer accepted. write_all retries short writes.
        let accepted = self.writer.write(bytes)?;
        if accepted > bytes.len() {
            return Err(io::Error::other("Writer reported an invalid byte count"));
        }
        self.written = self
            .written
            .checked_add(accepted as u64)
            .ok_or_else(|| io::Error::other("History restore byte count overflow"))?;
        Ok(accepted)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

pub(crate) fn capture_restore_base_under_guard<'s, 'g>(
    storage: &'s Storage,
    guard: &'g ProgressWriteGuard,
) -> Result<RestoreBase<'s, 'g>, String> {
    capture_restore_base_with_limits(storage, guard, DEFAULT_LIMITS)
}

fn capture_restore_base_with_limits<'s, 'g>(
    storage: &'s Storage,
    guard: &'g ProgressWriteGuard,
    limits: Limits,
) -> Result<RestoreBase<'s, 'g>, String> {
    guard
        .ensure_writable()
        .map_err(ProgressGateError::message)?;
    if pending_checked(&storage.dir).map_err(PendingCheckError::message)? {
        return Err("保存途中の教材更新があります。復旧後に再確認してください。".into());
    }
    let old_deck = read_recovery_bytes(&storage.dir.join("custom.tsv"), limits.deck)
        .map_err(recovery_error_message)?
        .map(String::from_utf8)
        .transpose()
        .map_err(|_| "旧教材の文字コードが不正です。元ファイルは変更していません。")?;
    let old_progress = read_recovery_bytes(&storage.dir.join("progress.json"), limits.progress)
        .map_err(recovery_error_message)?
        .map(String::from_utf8)
        .transpose()
        .map_err(|_| "旧学習記録の文字コードが不正です。元ファイルは変更していません。")?;
    let root = old_progress
        .as_deref()
        .map(|raw| decode_progress_for_material(raw.as_bytes()).map(|(_, p)| p.audio_history))
        .transpose()
        .map_err(recovery_error_message)?
        .flatten();
    verify_backup_history(
        &storage.dir,
        root.as_ref(),
        HistoryLimits {
            max_nodes: 100_000,
            max_total_bytes: u64::MAX,
        },
    )
    .map_err(recovery_error_message)?;
    Ok(RestoreBase {
        storage,
        guard,
        old_deck,
        old_progress,
        root,
        _thread_bound: PhantomData,
    })
}

pub(crate) fn save_history_restore_under_guard(
    base: &RestoreBase<'_, '_>,
    deck: &str,
    candidate: &Progress,
    incoming: Option<&RootRef>,
) -> Result<Progress, String> {
    save_history_restore_with_publisher(
        base,
        deck,
        candidate,
        incoming,
        DEFAULT_LIMITS,
        &NoProgressFaults,
        atomic_write,
    )
}

fn save_history_restore_with_publisher<P>(
    base: &RestoreBase<'_, '_>,
    deck: &str,
    candidate: &Progress,
    incoming: Option<&RootRef>,
    limits: Limits,
    faults: &dyn ProgressFaults,
    publish_intent: P,
) -> Result<Progress, String>
where
    P: FnOnce(&Path, &[u8]) -> Result<(), String>,
{
    if cfg!(feature = "early-trial") {
        return Err("音声履歴の復元は早期試用では実行できません。".into());
    }
    base.recheck_before_publication(limits)?;
    let root = &base.storage.dir;
    let guard = base.guard;
    let progress = serialize_restore_progress(candidate, limits.progress)?;
    let transaction = RestoreTransactionRef {
        old_deck: base.old_deck.as_deref(),
        old_progress: base.old_progress.as_deref(),
        deck,
        progress: &progress,
    };
    let proof = RestoreProof {
        base: base.root.clone(),
        incoming: incoming.cloned(),
        next: candidate.audio_history.clone(),
    };
    check_transaction_limits(transaction, limits)?;
    validate_restore_authority_ref(root, transaction, &proof).map_err(recovery_error_message)?;
    let bytes = encode_restore_pending_ref(transaction, &proof, limits)
        .map_err(|_| "復元記録を保存上限内で作成できません。元ファイルは変更していません。")?;

    // M can retain a verified backup even when it fails. Before publication,
    // reread the original snapshot and authority without creating a new block.
    let migration = preserve_v1_before_v2_under_guard(
        root,
        transaction.old_progress.map(str::as_bytes),
        2,
        limits.progress,
        guard,
        faults,
    );
    if let Err(error) = migration {
        base.recheck_before_publication(limits)?;
        validate_restore_authority_ref(root, transaction, &proof)
            .map_err(recovery_error_message)?;
        return Err(error.message());
    }
    let before = faults.check(ProgressCheckpoint::BeforeMaterialIntent);
    base.recheck_before_publication(limits)?;
    validate_restore_authority_ref(root, transaction, &proof).map_err(recovery_error_message)?;
    before.map_err(|_| recovery_incomplete())?;

    let pending_path = root.join(PENDING);
    let _publication = publish_intent(&pending_path, &bytes);
    let after = faults.check(ProgressCheckpoint::AfterMaterialIntent);
    let published = (|| {
        let actual = read_recovery_bytes(&pending_path, limits.intent)?;
        let old_matches = material_metadata_matches(
            root,
            limits,
            transaction.old_deck.map(str::as_bytes),
            transaction.old_progress.map(str::as_bytes),
        )?;
        Ok::<_, HistoryError>((actual, old_matches))
    })();
    match published {
        Ok((Some(actual), true)) if actual == bytes => {}
        Ok((None, true)) => return Err(recovery_incomplete()),
        _ => return Err(recovery_unknown(guard)),
    }
    validate_restore_authority_ref(root, transaction, &proof)
        .map_err(|_| recovery_unknown(guard))?;
    after.map_err(|_| recovery_incomplete())?;
    // The replay reads the original envelope itself. Do not retain a second
    // potentially 350 MB buffer through the shared recovery loop.
    drop(bytes);
    recover_with_limits_and_faults_under_guard(root, limits, guard, faults)?;

    // A missing pending file alone is not completion. Return a fresh decode of
    // the actual new Progress, only after both exact metadata and closure checks.
    let finished = (|| {
        if read_recovery_bytes(&pending_path, limits.intent)?.is_some() {
            return Err(history_error(HistoryErrorKind::Conflict));
        }
        let actual_deck = read_recovery_bytes(&root.join("custom.tsv"), limits.deck)?;
        if actual_deck.as_deref() != Some(transaction.deck.as_bytes()) {
            return Err(history_error(HistoryErrorKind::Conflict));
        }
        drop(actual_deck);
        let actual_progress = read_recovery_bytes(&root.join("progress.json"), limits.progress)?
            .ok_or_else(|| history_error(HistoryErrorKind::MissingObject))?;
        if actual_progress.as_slice() != transaction.progress.as_bytes() {
            return Err(history_error(HistoryErrorKind::Conflict));
        }
        validate_restore_authority_ref(root, transaction, &proof)?;
        decode_progress_for_material(&actual_progress).map(|(_, saved)| saved)
    })();
    finished.map_err(|_| recovery_unknown(guard))
}

fn serialize_restore_progress(candidate: &Progress, limit: u64) -> Result<String, String> {
    if candidate.version != 2 {
        return Err("復元する学習記録のデータ版に対応していません。".into());
    }
    let mut writer = LimitedWriter {
        bytes: Vec::new(),
        limit,
    };
    // Structural validation follows via the strict Progress reader. Bounding
    // serialization first avoids unbounded serialization of caller-owned data.
    serde_json::to_writer_pretty(&mut writer, candidate)
        .map_err(|_| "復元する学習記録を保存上限内で作成できません。".to_owned())?;
    String::from_utf8(writer.bytes)
        .map_err(|_| "復元する学習記録の文字コードが不正です。".to_owned())
}

pub(super) enum DecodedPending {
    Material(Intent),
    HistoryRestore {
        transaction: Intent,
        proof: RestoreProof,
    },
}

pub(super) struct RestoreProof {
    base: Option<RootRef>,
    incoming: Option<RootRef>,
    next: Option<RootRef>,
}

impl DecodedPending {
    pub(super) fn transaction(&self) -> &Intent {
        match self {
            Self::Material(transaction) | Self::HistoryRestore { transaction, .. } => transaction,
        }
    }

    pub(super) fn restore_proof(&self) -> Option<&RestoreProof> {
        match self {
            Self::Material(_) => None,
            Self::HistoryRestore { proof, .. } => Some(proof),
        }
    }
}

// A derived struct also accepts a positional sequence. This wrapper restricts
// only the dedicated wire to named objects, leaving the legacy reader intact.
struct Named<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Named<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NamedVisitor<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for NamedVisitor<T> {
            type Value = Named<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a named object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Named)
            }
        }
        deserializer.deserialize_map(NamedVisitor(PhantomData))
    }
}

// deserialize_with deliberately makes a nullable field mandatory: serde's
// implicit default for a missing Option is not part of the dedicated wire.
fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreEnvelope {
    version: u32,
    kind: String,
    transaction: Named<RestoreTransaction>,
    history: Named<RestoreHistory>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreTransaction {
    #[serde(deserialize_with = "required_nullable")]
    old_deck: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    old_progress: Option<String>,
    deck: String,
    progress: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreHistory {
    #[serde(deserialize_with = "required_nullable")]
    base: Option<Named<RestoreReference>>,
    #[serde(deserialize_with = "required_nullable")]
    incoming: Option<Named<RestoreReference>>,
    #[serde(deserialize_with = "required_nullable")]
    next: Option<Named<RestoreReference>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreReference {
    sha256: String,
    bytes: u64,
}

fn decode_reference(value: Option<Named<RestoreReference>>) -> Result<Option<RootRef>, String> {
    value
        .map(|Named(value)| {
            let reference = RootRef::new(BlobRef {
                sha256: Sha256::parse(&value.sha256).map_err(|e| format!("{e:?}"))?,
                bytes: value.bytes,
            });
            reference.validate().map_err(|e| format!("{e:?}"))?;
            Ok(reference)
        })
        .transpose()
}

struct ReservedKeys(bool);

impl<'de> Deserialize<'de> for ReservedKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeysVisitor;
        impl<'de> Visitor<'de> for KeysVisitor {
            type Value = ReservedKeys;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a pending intent object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut reserved = false;
                while let Some(key) = map.next_key::<String>()? {
                    reserved |=
                        matches!(key.as_str(), "version" | "kind" | "transaction" | "history");
                    // Scan the original raw stream without duplicating large
                    // transaction values or erasing duplicate keys via Value.
                    map.next_value::<IgnoredAny>()?;
                }
                Ok(ReservedKeys(reserved))
            }
        }
        deserializer.deserialize_map(KeysVisitor)
    }
}

pub(super) fn decode_pending(bytes: &[u8]) -> Result<DecodedPending, String> {
    let first = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
    let dedicated = if first == Some(b'{') {
        serde_json::from_slice::<ReservedKeys>(bytes)
            .map_err(|e| e.to_string())?
            .0
    } else {
        false
    };
    if !dedicated {
        return serde_json::from_slice(bytes)
            .map(DecodedPending::Material)
            .map_err(|e| e.to_string());
    }
    let Named(envelope) =
        serde_json::from_slice::<Named<RestoreEnvelope>>(bytes).map_err(|e| e.to_string())?;
    if envelope.version != 2 || envelope.kind != "history_restore" {
        return Err("Unsupported history restore intent version or kind".into());
    }
    let transaction = envelope.transaction.0;
    let history = envelope.history.0;
    Ok(DecodedPending::HistoryRestore {
        transaction: Intent {
            old_deck: transaction.old_deck,
            old_progress: transaction.old_progress,
            deck: transaction.deck,
            progress: transaction.progress,
        },
        proof: RestoreProof {
            base: decode_reference(history.base)?,
            incoming: decode_reference(history.incoming)?,
            next: decode_reference(history.next)?,
        },
    })
}

#[derive(Serialize)]
struct RestoreEnvelopeRef<'a> {
    version: u32,
    kind: &'static str,
    transaction: RestoreTransactionRef<'a>,
    history: RestoreHistoryRef<'a>,
}

// Borrowed metadata is shared by the existing R1 entry points and R3. A token
// keeps its exact originals; constructing an envelope does not clone them.
#[derive(Clone, Copy, Serialize)]
struct RestoreTransactionRef<'a> {
    old_deck: Option<&'a str>,
    old_progress: Option<&'a str>,
    deck: &'a str,
    progress: &'a str,
}

impl<'a> From<&'a Intent> for RestoreTransactionRef<'a> {
    fn from(intent: &'a Intent) -> Self {
        Self {
            old_deck: intent.old_deck.as_deref(),
            old_progress: intent.old_progress.as_deref(),
            deck: &intent.deck,
            progress: &intent.progress,
        }
    }
}

#[derive(Serialize)]
struct RestoreHistoryRef<'a> {
    base: Option<&'a RootRef>,
    incoming: Option<&'a RootRef>,
    next: Option<&'a RootRef>,
}

struct LimitedWriter {
    bytes: Vec<u8>,
    limit: u64,
}

impl io::Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .and_then(|length| u64::try_from(length).ok())
            .filter(|length| *length <= self.limit)
            .ok_or_else(|| io::Error::other("History restore intent exceeds byte limit"))?;
        // Reject the entire chunk before reserving or extending the Vec.
        self.bytes
            .try_reserve(bytes.len())
            .map_err(io::Error::other)?;
        self.bytes.extend_from_slice(bytes);
        debug_assert_eq!(self.bytes.len() as u64, next);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_restore_pending(
    transaction: &Intent,
    proof: &RestoreProof,
    limits: Limits,
) -> Result<Vec<u8>, String> {
    encode_restore_pending_ref(transaction.into(), proof, limits)
}

fn check_transaction_limits(
    transaction: RestoreTransactionRef<'_>,
    limits: Limits,
) -> Result<(), String> {
    for (value, cap) in [
        (Some(transaction.deck), limits.deck),
        (transaction.old_deck, limits.deck),
        (Some(transaction.progress), limits.progress),
        (transaction.old_progress, limits.progress),
    ] {
        if value.is_some_and(|value| value.len() as u64 > cap) {
            return Err("復元する教材・学習記録が保存上限を超えています。".into());
        }
    }
    Ok(())
}

fn encode_restore_pending_ref(
    transaction: RestoreTransactionRef<'_>,
    proof: &RestoreProof,
    limits: Limits,
) -> Result<Vec<u8>, String> {
    let mut writer = LimitedWriter {
        bytes: Vec::new(),
        limit: limits.intent,
    };
    write_restore_pending_ref(&mut writer, transaction, proof, limits)?;
    Ok(writer.bytes)
}

fn history_error(kind: HistoryErrorKind) -> HistoryError {
    HistoryError { kind }
}

fn contract_error(error: ContractError) -> HistoryError {
    history_error(match error.code {
        ContractErrorCode::UnknownVersion => HistoryErrorKind::UnsupportedVersion,
        ContractErrorCode::LimitExceeded => HistoryErrorKind::LimitExceeded,
        ContractErrorCode::ReferenceMismatch => HistoryErrorKind::RelationshipMismatch,
        ContractErrorCode::Conflict => HistoryErrorKind::Conflict,
        _ => HistoryErrorKind::InvalidDocument,
    })
}

pub(super) fn validate_restore_authority(
    root: &Path,
    transaction: &Intent,
    proof: &RestoreProof,
) -> Result<(), HistoryError> {
    validate_restore_authority_ref(root, transaction.into(), proof)
}

fn validate_restore_authority_ref(
    root: &Path,
    transaction: RestoreTransactionRef<'_>,
    proof: &RestoreProof,
) -> Result<(), HistoryError> {
    validate_restore_metadata_ref(transaction, proof)?;
    let limits = HistoryLimits {
        max_nodes: 100_000,
        max_total_bytes: u64::MAX,
    };
    let base = verify_backup_history(root, proof.base.as_ref(), limits)?;
    // Reuse only a snapshot verified in this invocation, with an identical
    // reference. Every distinct root is checked in the same local store.
    let incoming = if proof.incoming == proof.base {
        None
    } else {
        Some(verify_backup_history(
            root,
            proof.incoming.as_ref(),
            limits,
        )?)
    };
    let incoming = incoming.as_ref().unwrap_or(&base);
    if proof.next != proof.base && proof.next != proof.incoming {
        verify_backup_history(root, proof.next.as_ref(), limits)?;
    }
    let plan = plan_history_union(base.document(), incoming.document())?;
    let matches = match plan.root {
        UnionRoot::KeepCurrent => proof.next == proof.base,
        UnionRoot::UseIncoming => proof.next == proof.incoming,
        UnionRoot::Merged(document) => {
            let bytes = serde_json::to_vec(&document)
                .map_err(|_| history_error(HistoryErrorKind::InvalidDocument))?;
            let hash =
                crate::assets::sha256(&bytes).map_err(|_| history_error(HistoryErrorKind::Io))?;
            let reference = RootRef::new(BlobRef {
                sha256: Sha256::parse(&hash).map_err(contract_error)?,
                bytes: bytes.len() as u64,
            });
            reference.validate().map_err(contract_error)?;
            proof.next.as_ref() == Some(&reference)
        }
    };
    if !matches {
        return Err(history_error(HistoryErrorKind::RelationshipMismatch));
    }
    Ok(())
}

// ACOUSTIC-HISTORY-001 / AH-AC15, AH-AC16 / I3-R1.
// Independently authored wire, encoder, and restore-authority regression tests.
// Test author owns this cfg(test) module; R2 replay and R3 publication are separate.
#[cfg(all(test, windows))]
mod i3_r1_tests {
    use super::*;
    use crate::audio_history::*;
    use crate::commit::{Intent, Limits, DEFAULT_LIMITS};
    use crate::{assets, model};
    use acoustic_analysis::{
        AnalysisProfile, AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure,
        SampleValue, TimedValue,
    };
    use serde::Serialize;
    use std::{
        collections::BTreeMap,
        fs,
        os::windows::fs::MetadataExt,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    const TRANSACTION: &str = r#"{"old_deck":null,"old_progress":null,"deck":"d","progress":"p"}"#;
    const HISTORY: &str = r#"{"base":null,"incoming":null,"next":null}"#;
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn envelope(transaction: &str, history: &str) -> String {
        format!(
            r#"{{"version":2,"kind":"history_restore","transaction":{transaction},"history":{history}}}"#
        )
    }
    fn minimal() -> String {
        envelope(TRANSACTION, HISTORY)
    }
    fn root_raw(hash: &str, bytes: &str) -> String {
        format!(r#"{{"sha256":"{hash}","bytes":{bytes}}}"#)
    }
    fn history_with(field: &str, value: &str) -> String {
        HISTORY.replace(
            &format!(r#""{field}":null"#),
            &format!(r#""{field}":{value}"#),
        )
    }
    fn reject_raw(raw: &str, label: &str) {
        if label != "trailing JSON" {
            assert!(
                serde_json::from_str::<serde_json::Value>(raw).is_ok(),
                "malformed fixture JSON, not a behavior failure: {label}: {raw}"
            );
        }
        for attempt in 0..2 {
            assert!(
                decode_pending(raw.as_bytes()).is_err(),
                "{label}, attempt {attempt}: {raw}"
            );
        }
    }
    fn proof(
        base: Option<RootRef>,
        incoming: Option<RootRef>,
        next: Option<RootRef>,
    ) -> RestoreProof {
        RestoreProof {
            base,
            incoming,
            next,
        }
    }
    fn assert_transaction(actual: &Intent, expected: &Intent) {
        assert_eq!(actual.old_deck, expected.old_deck);
        assert_eq!(actual.old_progress, expected.old_progress);
        assert_eq!(actual.deck, expected.deck);
        assert_eq!(actual.progress, expected.progress);
    }

    // R1-W01: raw positive controls, strict new shape, old reader rejection.
    #[test]
    fn w01_new_raw_all_none_and_valid_ref_boundaries_decode_as_restore() {
        for raw in [minimal(), format!(" \r\n{}\t", minimal())] {
            let decoded = decode_pending(raw.as_bytes()).unwrap();
            assert!(matches!(decoded, DecodedPending::HistoryRestore { .. }));
            let p = decoded.restore_proof().unwrap();
            assert!(p.base.is_none() && p.incoming.is_none() && p.next.is_none());
            assert_transaction(
                decoded.transaction(),
                &Intent {
                    old_deck: None,
                    old_progress: None,
                    deck: "d".into(),
                    progress: "p".into(),
                },
            );
            assert!(
                serde_json::from_slice::<Intent>(raw.as_bytes()).is_err(),
                "old reader must refuse new wire"
            );
        }
        for field in ["base", "incoming", "next"] {
            for bytes in [1, 8 * 1024 * 1024] {
                let raw = envelope(
                    TRANSACTION,
                    &history_with(field, &root_raw(HASH, &bytes.to_string())),
                );
                let decoded = decode_pending(raw.as_bytes()).unwrap();
                let p = decoded.restore_proof().unwrap();
                let actual = match field {
                    "base" => &p.base,
                    "incoming" => &p.incoming,
                    _ => &p.next,
                };
                assert_eq!(actual.as_ref().unwrap().as_blob().bytes, bytes);
                assert_eq!(actual.as_ref().unwrap().as_blob().sha256.as_str(), HASH);
            }
        }
    }

    #[test]
    fn w02_new_named_objects_reject_positional_arrays_at_every_level() {
        for raw in [
            format!(r#"[2,"history_restore",{TRANSACTION},{HISTORY}]"#),
            envelope(r#"[null,null,"d","p"]"#, HISTORY),
            envelope(TRANSACTION, "[null,null,null]"),
            envelope(
                TRANSACTION,
                &history_with("base", &format!(r#"["{HASH}",1]"#)),
            ),
            envelope(
                TRANSACTION,
                &history_with("incoming", &format!(r#"["{HASH}",1]"#)),
            ),
            envelope(
                TRANSACTION,
                &history_with("next", &format!(r#"["{HASH}",1]"#)),
            ),
        ] {
            reject_raw(&raw, "new positional shape");
        }
    }

    #[test]
    fn w03_every_new_field_is_required_including_null_options() {
        for (object, fields) in [
            (
                minimal(),
                vec![
                    r#""version":2,"#.to_owned(),
                    r#""kind":"history_restore","#.to_owned(),
                    format!(r#""transaction":{TRANSACTION},"#),
                    format!(",\"history\":{HISTORY}"),
                ],
            ),
            (
                TRANSACTION.to_owned(),
                vec![
                    r#""old_deck":null,"#.to_owned(),
                    r#""old_progress":null,"#.to_owned(),
                    r#""deck":"d","#.to_owned(),
                    ",\"progress\":\"p\"".to_owned(),
                ],
            ),
            (
                HISTORY.to_owned(),
                vec![
                    r#""base":null,"#.to_owned(),
                    r#""incoming":null,"#.to_owned(),
                    ",\"next\":null".to_owned(),
                ],
            ),
        ] {
            for fragment in fields {
                assert!(object.contains(&fragment), "fixture fragment: {fragment}");
                let malformed = object.replacen(&fragment, "", 1);
                let raw = if object == TRANSACTION {
                    envelope(&malformed, HISTORY)
                } else if object == HISTORY {
                    envelope(TRANSACTION, &malformed)
                } else {
                    malformed
                };
                reject_raw(&raw, "required field");
            }
        }
        for field in ["base", "incoming", "next"] {
            for malformed in [format!(r#"{{"sha256":"{HASH}"}}"#), r#"{"bytes":1}"#.into()] {
                reject_raw(
                    &envelope(TRANSACTION, &history_with(field, &malformed)),
                    "required reference field",
                );
            }
        }
    }

    #[test]
    fn w04_duplicates_unknowns_and_reserved_mixtures_never_fall_back() {
        for member in [
            r#""version":2"#,
            r#""kind":"history_restore""#,
            &format!(r#""transaction":{TRANSACTION}"#),
            &format!(r#""history":{HISTORY}"#),
            r#""extra":null"#,
        ] {
            let raw = minimal();
            reject_raw(
                &format!("{{{member},{}", &raw[1..]),
                "duplicate or unknown top field",
            );
        }
        for member in [
            r#""old_deck":null"#,
            r#""old_progress":null"#,
            r#""deck":"d""#,
            r#""progress":"p""#,
            r#""extra":null"#,
        ] {
            reject_raw(
                &envelope(&format!("{{{member},{}", &TRANSACTION[1..]), HISTORY),
                "transaction duplicate/unknown",
            );
        }
        for member in [
            r#""base":null"#,
            r#""incoming":null"#,
            r#""next":null"#,
            r#""extra":null"#,
        ] {
            reject_raw(
                &envelope(TRANSACTION, &format!("{{{member},{}", &HISTORY[1..])),
                "history duplicate/unknown",
            );
        }
        for field in ["base", "incoming", "next"] {
            for member in [
                format!(r#""sha256":"{HASH}""#),
                r#""bytes":1"#.into(),
                r#""extra":null"#.into(),
            ] {
                let valid = root_raw(HASH, "1");
                let malformed = format!("{{{member},{}", &valid[1..]);
                reject_raw(
                    &envelope(TRANSACTION, &history_with(field, &malformed)),
                    "reference duplicate/unknown",
                );
            }
        }
        for reserved in ["version", "kind", "transaction", "history"] {
            for raw in [
                format!("{{\"{reserved}\":null,{}", &TRANSACTION[1..]),
                format!(
                    "{},\"{reserved}\":null}}",
                    &TRANSACTION[..TRANSACTION.len() - 1]
                ),
            ] {
                assert!(
                    serde_json::from_str::<Intent>(&raw).is_ok(),
                    "legacy permissive positive control"
                );
                reject_raw(&raw, "reserved field prevents fallback");
            }
        }
        for member in [
            r#""old_deck":null"#,
            r#""old_progress":null"#,
            r#""deck":"d""#,
            r#""progress":"p""#,
        ] {
            reject_raw(&format!("{{{member},{}", &minimal()[1..]), "mixed new/old");
        }
        reject_raw(
            &minimal().replace(r#""version":2"#, r#""version":2,"ver\u0073ion":2"#),
            "escaped duplicate key",
        );
        reject_raw(
            &format!("{{\"ver\\u0073ion\":null,{}", &TRANSACTION[1..]),
            "escaped reserved key",
        );
    }

    #[test]
    fn w05_new_version_kind_types_and_trailing_json_are_strict() {
        for value in ["1", "3", "2.0", "2e0", "-2", "null", "true", r#""2""#] {
            reject_raw(
                &minimal().replace(r#""version":2"#, &format!(r#""version":{value}"#)),
                "version",
            );
        }
        for value in [
            r#""material""#,
            r#""HistoryRestore""#,
            "null",
            "2",
            r#"{"history_restore":null}"#,
        ] {
            reject_raw(
                &minimal().replace(r#""kind":"history_restore""#, &format!(r#""kind":{value}"#)),
                "kind",
            );
        }
        for value in ["null", "true", "1", r#""object""#] {
            reject_raw(&envelope(value, HISTORY), "transaction type");
            reject_raw(&envelope(TRANSACTION, value), "history type");
        }
        for field in ["old_deck", "old_progress", "deck", "progress"] {
            let from = if field.starts_with("old_") {
                format!(r#""{field}":null"#)
            } else {
                format!(r#""{field}":"{}""#, if field == "deck" { "d" } else { "p" })
            };
            reject_raw(
                &envelope(
                    &TRANSACTION.replace(&from, &format!(r#""{field}":42"#)),
                    HISTORY,
                ),
                "transaction field type",
            );
        }
        for (field, value) in [("deck", "d"), ("progress", "p")] {
            reject_raw(
                &envelope(
                    &TRANSACTION.replace(
                        &format!(r#""{field}":"{value}""#),
                        &format!(r#""{field}":null"#),
                    ),
                    HISTORY,
                ),
                "required string cannot be null",
            );
        }
        for suffix in ["{}", "null", " []", " garbage"] {
            reject_raw(&(minimal() + suffix), "trailing JSON");
        }
    }

    #[test]
    fn w06_each_reference_requires_valid_hash_and_integer_length() {
        for field in ["base", "incoming", "next"] {
            for malformed in [
                "true",
                "1",
                r#""reference""#,
                r#"{"sha256":1,"bytes":1}"#,
                r#"{"sha256":null,"bytes":1}"#,
            ] {
                reject_raw(
                    &envelope(TRANSACTION, &history_with(field, malformed)),
                    "invalid reference type",
                );
            }
            for hash in [
                "".to_owned(),
                "a".repeat(63),
                "a".repeat(65),
                "A".repeat(64),
                "g".repeat(64),
                "日".repeat(64),
            ] {
                reject_raw(
                    &envelope(TRANSACTION, &history_with(field, &root_raw(&hash, "1"))),
                    "invalid root hash",
                );
            }
            for length in [
                "0",
                "8388609",
                "-1",
                "1.0",
                "1e0",
                "18446744073709551616",
                r#""1""#,
                "null",
                "true",
            ] {
                reject_raw(
                    &envelope(TRANSACTION, &history_with(field, &root_raw(HASH, length))),
                    "invalid root length",
                );
            }
        }
    }

    #[test]
    fn w07_legacy_object_array_options_unknown_fields_and_exact_strings_survive() {
        for raw in [
            r#"{"old_deck":" old\r\n","old_progress":" {\"version\":1} ","deck":"new\n","progress":" p "}"#,
            r#"[" old\r\n"," {\"version\":1} ","new\n"," p "]"#,
            TRANSACTION,
            r#"[null,null,"d","p"]"#,
            r#"{"deck":"d","progress":"p"}"#,
            r#"{"deck":"d","progress":"p","unreserved":{"anything":true}}"#,
        ] {
            let expected: Intent = serde_json::from_str(raw).unwrap();
            let decoded = decode_pending(raw.as_bytes()).unwrap();
            assert!(matches!(decoded, DecodedPending::Material(_)));
            assert!(decoded.restore_proof().is_none());
            assert_transaction(decoded.transaction(), &expected);
        }
        for raw in [
            r#"[null,null,"d"]"#,
            r#"[null,null,"d","p",null]"#,
            r#"[null,null,5,"p"]"#,
            r#"[{},null,"d","p"]"#,
            r#"{"deck":"d"}"#,
            r#"{"deck":"d","deck":"x","progress":"p"}"#,
        ] {
            assert!(
                serde_json::from_str::<Intent>(raw).is_err(),
                "legacy invalid fixture"
            );
            reject_raw(raw, "legacy invalid shape");
        }
    }

    fn encoder_input() -> Intent {
        Intent {
            old_deck: Some("日\"\n".into()),
            old_progress: Some("\\\t\u{1}".into()),
            deck: "字".into(),
            progress: " p\r ".into(),
        }
    }
    const ENCODED: &str = r#"{"version":2,"kind":"history_restore","transaction":{"old_deck":"日\"\n","old_progress":"\\\t\u0001","deck":"字","progress":" p\r "},"history":{"base":null,"incoming":null,"next":null}}"#;

    #[test]
    fn e01_encoder_matches_independent_compact_escaped_bytes_and_preserves_sources() {
        let f = Fixture::new();
        let before = ledger(&f.root);
        let tx = encoder_input();
        let original = serde_json::to_vec(&tx).unwrap();
        let p = proof(None, None, None);
        let actual = encode_restore_pending(&tx, &p, DEFAULT_LIMITS).unwrap();
        assert_eq!(actual, ENCODED.as_bytes());
        let decoded = decode_pending(&actual).unwrap();
        assert_transaction(decoded.transaction(), &tx);
        assert!(decoded.restore_proof().is_some());
        assert_eq!(serde_json::to_vec(&tx).unwrap(), original);
        assert!(p.base.is_none() && p.incoming.is_none() && p.next.is_none());
        assert_eq!(ledger(&f.root), before);
    }

    #[test]
    fn e02_final_escaped_envelope_cap_accepts_exact_and_refuses_one_less_and_zero() {
        let f = Fixture::new();
        let before = ledger(&f.root);
        let tx = encoder_input();
        let p = proof(None, None, None);
        let cap = ENCODED.len() as u64;
        assert_eq!(
            encode_restore_pending(
                &tx,
                &p,
                Limits {
                    intent: cap,
                    ..DEFAULT_LIMITS
                }
            )
            .unwrap(),
            ENCODED.as_bytes()
        );
        for intent in [0, cap - 1] {
            assert!(encode_restore_pending(
                &tx,
                &p,
                Limits {
                    intent,
                    ..DEFAULT_LIMITS
                }
            )
            .is_err());
            assert_eq!(ledger(&f.root), before);
        }
        assert_eq!(
            encode_restore_pending(
                &tx,
                &p,
                Limits {
                    intent: cap,
                    ..DEFAULT_LIMITS
                }
            )
            .unwrap(),
            ENCODED.as_bytes()
        );
    }

    #[test]
    fn e03_each_old_new_field_cap_counts_utf8_bytes_before_escaping() {
        for slot in 0..4 {
            let mut tx = Intent {
                old_deck: None,
                old_progress: None,
                deck: String::new(),
                progress: String::new(),
            };
            match slot {
                0 => tx.old_deck = Some("日\"\n".into()),
                1 => tx.deck = "日\"\n".into(),
                2 => tx.old_progress = Some("日\"\n".into()),
                _ => tx.progress = "日\"\n".into(),
            }
            let p = proof(None, None, None);
            for cap in [5, 4] {
                let limits = if slot < 2 {
                    Limits {
                        deck: cap,
                        ..DEFAULT_LIMITS
                    }
                } else {
                    Limits {
                        progress: cap,
                        ..DEFAULT_LIMITS
                    }
                };
                assert_eq!(
                    encode_restore_pending(&tx, &p, limits).is_ok(),
                    cap == 5,
                    "slot {slot}, UTF8 cap {cap}"
                );
            }
        }
        let tx = Intent {
            old_deck: Some(String::new()),
            old_progress: Some(String::new()),
            deck: String::new(),
            progress: String::new(),
        };
        assert!(encode_restore_pending(
            &tx,
            &proof(None, None, None),
            Limits {
                deck: 0,
                progress: 0,
                ..DEFAULT_LIMITS
            }
        )
        .is_ok());
    }

    #[test]
    fn e04_encoder_validates_all_reference_values_without_claiming_authority() {
        for slot in 0..3 {
            for bytes in [0, 8 * 1024 * 1024 + 1] {
                let reference = RootRef::new(BlobRef {
                    sha256: Sha256::parse(HASH).unwrap(),
                    bytes,
                });
                let mut p = proof(None, None, None);
                match slot {
                    0 => p.base = Some(reference),
                    1 => p.incoming = Some(reference),
                    _ => p.next = Some(reference),
                }
                assert!(
                    encode_restore_pending(&encoder_input(), &p, DEFAULT_LIMITS).is_err(),
                    "slot {slot}"
                );
            }
            let invalid_sha: Sha256 =
                serde_json::from_str(&format!("\"{}\"", "A".repeat(64))).unwrap();
            let mut p = proof(None, None, None);
            let reference = RootRef::new(BlobRef {
                sha256: invalid_sha,
                bytes: 1,
            });
            assert!(reference.validate().is_err());
            match slot {
                0 => p.base = Some(reference),
                1 => p.incoming = Some(reference),
                _ => p.next = Some(reference),
            }
            assert!(encode_restore_pending(&encoder_input(), &p, DEFAULT_LIMITS).is_err());
        }
        let absent = RootRef::new(BlobRef {
            sha256: Sha256::parse(HASH).unwrap(),
            bytes: 1,
        });
        let p = proof(None, Some(absent), None);
        let encoded = encode_restore_pending(&encoder_input(), &p, DEFAULT_LIMITS).unwrap();
        let decoded = decode_pending(&encoded).unwrap();
        assert_eq!(decoded.restore_proof().unwrap().incoming, p.incoming);
        let f = Fixture::new();
        let tx = transaction(None, None);
        check_authority(&f, &tx, &p, false);
    }

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture {
        root: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "ww5-r1-author-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).expect("unique isolated fixture");
            for dir in [
                "audio-history/assets",
                "audio-history/work/empty",
                "audio-history/recovery",
                "migration/empty",
                "archive/empty",
                "neighbor",
            ] {
                fs::create_dir_all(root.join(dir)).unwrap();
            }
            for (name, data) in [
                ("custom.tsv", b"synthetic old deck".as_slice()),
                ("progress.json", b"synthetic old progress"),
                (
                    "pending-material-commit.json",
                    b"synthetic pending sentinel",
                ),
                ("migration/original-v1.json", b"synthetic v1 exact bytes"),
                ("archive/previous.json", b"synthetic archive"),
                ("neighbor/ink", b"synthetic preserved ink"),
            ] {
                fs::write(root.join(name), data).unwrap();
            }
            Self { root }
        }
        fn put_bytes(&self, data: &[u8]) -> BlobRef {
            let reference = BlobRef {
                sha256: digest(data),
                bytes: data.len() as u64,
            };
            let path = self.path(&reference);
            if path.exists() {
                assert_eq!(fs::read(path).unwrap(), data);
            } else {
                fs::write(path, data).unwrap();
            }
            reference
        }
        fn put(&self, value: &impl Serialize) -> BlobRef {
            self.put_bytes(&serde_json::to_vec(value).unwrap())
        }
        fn path(&self, reference: &BlobRef) -> PathBuf {
            self.root
                .join("audio-history/assets")
                .join(format!("{}.bin", reference.sha256.as_str()))
        }
        fn root_ref(&self, value: &HistoryRoot) -> RootRef {
            value.validate().expect("valid handwritten root");
            RootRef::new(self.put(value))
        }
        fn pretty_root(&self, value: &HistoryRoot) -> RootRef {
            value.validate().unwrap();
            let raw = format!(" \r\n{}\n", serde_json::to_string_pretty(value).unwrap());
            RootRef::new(self.put_bytes(raw.as_bytes()))
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fn safe(dir: &Path) -> bool {
                let Ok(meta) = fs::symlink_metadata(dir) else {
                    return false;
                };
                if meta.file_attributes() & 0x400 != 0 {
                    return false;
                }
                if !meta.is_dir() {
                    return true;
                }
                let Ok(entries) = fs::read_dir(dir) else {
                    return false;
                };
                entries
                    .into_iter()
                    .all(|item| item.map(|item| safe(&item.path())).unwrap_or(false))
            }
            if safe(&self.root) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }
    }
    #[derive(Debug, PartialEq, Eq)]
    enum Entry {
        Directory,
        File(Vec<u8>),
    }
    fn ledger(root: &Path) -> BTreeMap<PathBuf, Entry> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Entry>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert_eq!(
                    meta.file_attributes() & 0x400,
                    0,
                    "fixture must not contain reparse points"
                );
                let rel = path.strip_prefix(root).unwrap().to_owned();
                if meta.is_dir() {
                    out.insert(rel, Entry::Directory);
                    walk(root, &path, out);
                } else {
                    out.insert(rel, Entry::File(fs::read(path).unwrap()));
                }
            }
        }
        let mut result = BTreeMap::new();
        walk(root, root, &mut result);
        result
    }
    fn digest(data: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(data).unwrap()).unwrap()
    }
    fn id(n: u64) -> TrialId {
        TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
    }
    fn run_id(n: u64) -> RunId {
        RunId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
    }
    fn operation(n: u64) -> OperationId {
        OperationId::parse(&format!("22222222-2222-4222-8222-{n:012x}")).unwrap()
    }
    fn at() -> RecordedAt {
        RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        }
    }
    fn root(revision: u64, next: u64, heads: &[(u64, u64, BlobRef)]) -> HistoryRoot {
        HistoryRoot {
            schema_version: 1,
            revision,
            next_save_sequence: next,
            trials: heads
                .iter()
                .map(|(n, sequence, document)| {
                    (
                        id(*n),
                        TrialHead {
                            document: document.clone(),
                            admitted_sequence: *sequence,
                        },
                    )
                })
                .collect(),
            receipts: BTreeMap::new(),
        }
    }
    fn receipt(n: u64, revision: u64, affected: &[u64]) -> OperationReceipt {
        OperationReceipt {
            request: digest(format!("synthetic request {n}").as_bytes()),
            committed_revision: revision,
            affected: affected.iter().map(|n| id(*n)).collect(),
        }
    }
    fn progress(reference: Option<&RootRef>, version: u32) -> String {
        let history = if version == 1 {
            String::new()
        } else {
            format!(
                ",\"audio_history\":{}",
                serde_json::to_string(&reference).unwrap()
            )
        };
        format!(
            r#"{{"version":{version},"settings":{{}},"memories":{{}},"reviews":[],"suspended":[],"ai_calls":{{}},"study_seconds":{{}}{history}}}"#
        )
    }
    fn transaction(base: Option<&RootRef>, next: Option<&RootRef>) -> Intent {
        Intent {
            old_deck: Some("old bytes are intentionally not a valid deck".into()),
            old_progress: Some(progress(base, 2)),
            deck: model::BUILTIN_DECK.into(),
            progress: progress(next, 2),
        }
    }
    fn check_authority(f: &Fixture, tx: &Intent, p: &RestoreProof, success: bool) {
        let before = ledger(&f.root);
        let input = serde_json::to_vec(tx).unwrap();
        let refs = (p.base.clone(), p.incoming.clone(), p.next.clone());
        for attempt in 0..2 {
            let result = validate_restore_authority(&f.root, tx, p);
            assert_eq!(
                ledger(&f.root),
                before,
                "validation/retry must preserve every file and empty dir"
            );
            assert_eq!(serde_json::to_vec(tx).unwrap(), input);
            assert_eq!((p.base.clone(), p.incoming.clone(), p.next.clone()), refs);
            assert_eq!(
                result.is_ok(),
                success,
                "attempt {attempt}, actual {result:?}"
            );
        }
    }
    fn verify_fixture(f: &Fixture, reference: &RootRef) -> VerifiedClosure {
        let before = ledger(&f.root);
        let value = verify_backup_history(
            &f.root,
            Some(reference),
            HistoryLimits {
                max_nodes: 100_000,
                max_total_bytes: u64::MAX,
            },
        )
        .expect("fixture must independently pass actual V2 closure validation");
        assert_eq!(ledger(&f.root), before);
        value.closure().clone()
    }
    fn trial(n: u64, original: BlobRef) -> TrialRevision {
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
                    text: "Read this.".into(),
                    sha256: digest(b"Read this."),
                    source: None,
                },
                goal: Some(GoalSnapshot {
                    text: "Synthetic goal".into(),
                    version: digest(b"Synthetic goal"),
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
    fn report(version: &str) -> AnalysisReport {
        AnalysisReport {
            schema_version: 1,
            metrics_version: "acoustic-metrics-v1".into(),
            library_version: version.into(),
            profile: AnalysisProfile::v1(),
            sample_rate: 8_000,
            channels: 1,
            input_frames: 1,
            pitch_engine: None,
            status: AnalysisStatus::Partial,
            measures: Measures {
                duration_seconds: 1.0 / 8_000.0,
                rms_dbfs: SampleValue::Finite(-6.0),
                rms_frames: vec![TimedValue {
                    time_seconds: 1.0 / 16_000.0,
                    value: SampleValue::Finite(-6.0),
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
        }
    }
    fn analysis(
        t: &TrialRevision,
        n: u64,
        state: AnalysisRunState,
        result: Option<BlobRef>,
    ) -> AnalysisRun {
        let run = AnalysisRun {
            schema_version: 1,
            id: run_id(n),
            trial: t.id.clone(),
            audio: t.input.audio.original.sha256.clone(),
            pcm: digest(b"synthetic pcm"),
            decoder: DecoderIdentity {
                name: "synthetic".into(),
                version: "1".into(),
                binary_sha256: None,
            },
            profile: AnalysisProfile::v1(),
            state,
            started_at: at(),
            ended_at: (state != AnalysisRunState::Running).then(at),
            result,
            failure: matches!(
                state,
                AnalysisRunState::Failed
                    | AnalysisRunState::Cancelled
                    | AnalysisRunState::TimedOut
                    | AnalysisRunState::Interrupted
            )
            .then(|| FailureCode {
                domain: FailureDomain::Analysis,
                code: "synthetic_failure".into(),
            }),
        };
        run.validate().unwrap();
        run
    }
    fn rich_trial(f: &Fixture, original: BlobRef) -> BlobRef {
        let mut previous = trial(1, original);
        let result = report("0.1.0");
        result.validate().unwrap();
        let old_run = analysis(
            &previous,
            1,
            AnalysisRunState::Partial,
            Some(f.put(&result)),
        );
        previous
            .analysis
            .insert(old_run.id.clone(), f.put(&old_run));
        previous.validate().unwrap();
        let previous_ref = f.put(&previous);
        let mut current = previous;
        current.revision = 2;
        current.previous = Some(previous_ref);
        current.trashed_at = Some(at());
        current.analysis.clear();
        let result = report("0.1.1");
        result.validate().unwrap();
        for (n, state, result) in [
            (2, AnalysisRunState::Partial, Some(f.put(&result))),
            (3, AnalysisRunState::Running, None),
            (4, AnalysisRunState::Failed, None),
            (5, AnalysisRunState::Cancelled, None),
            (6, AnalysisRunState::TimedOut, None),
            (7, AnalysisRunState::Interrupted, None),
        ] {
            let run = analysis(&current, n, state, result);
            current.analysis.insert(run.id.clone(), f.put(&run));
        }
        for (n, state, send) in [
            (8, AdviceRunState::Sending, SendCertainty::MayHaveBeenSent),
            (
                9,
                AdviceRunState::Interrupted,
                SendCertainty::MayHaveBeenSent,
            ),
            (10, AdviceRunState::Failed, SendCertainty::NotSent),
        ] {
            let run = AdviceRun {
                schema_version: 1,
                id: run_id(n),
                trial: current.id.clone(),
                audio: current.input.audio.original.sha256.clone(),
                reference: current.input.reference.sha256.clone(),
                confirmed_at: at(),
                confirmation: digest(b"synthetic confirmation"),
                destination: "https://fixture.invalid".into(),
                versions: AdviceVersions {
                    provider: "synthetic".into(),
                    prompt: "1".into(),
                    parser: "1".into(),
                },
                state,
                send,
                started_at: at(),
                ended_at: (state != AdviceRunState::Sending).then(at),
                result: None,
                failure: matches!(state, AdviceRunState::Failed | AdviceRunState::Interrupted)
                    .then(|| FailureCode {
                        domain: FailureDomain::Advice,
                        code: "synthetic_failure".into(),
                    }),
            };
            run.validate().unwrap();
            current.advice.insert(run.id.clone(), f.put(&run));
        }
        let feedback = AdviceResult {
            schema_version: 1,
            assessment: AdviceAssessment::Assessed,
            heard_text: Some("Read this.".into()),
            summary: "Synthetic feedback".into(),
            strengths: vec![],
            improvements: vec![],
            unassessable_reason: None,
            requested_model: "synthetic".into(),
            requested_effort: "synthetic".into(),
            actual_model: None,
            actual_effort: None,
            usage: None,
        };
        feedback.validate().unwrap();
        let assessed = AdviceRun {
            schema_version: 1,
            id: run_id(11),
            trial: current.id.clone(),
            audio: current.input.audio.original.sha256.clone(),
            reference: current.input.reference.sha256.clone(),
            confirmed_at: at(),
            confirmation: digest(b"synthetic confirmation"),
            destination: "https://fixture.invalid".into(),
            versions: AdviceVersions {
                provider: "synthetic".into(),
                prompt: "1".into(),
                parser: "1".into(),
            },
            state: AdviceRunState::Assessed,
            send: SendCertainty::ResponseReceived,
            started_at: at(),
            ended_at: Some(at()),
            result: Some(f.put(&feedback)),
            failure: None,
        };
        assessed.validate().unwrap();
        current.advice.insert(assessed.id.clone(), f.put(&assessed));
        current.reflections.push(f.put(&Reflection {
            schema_version: 1,
            trial: current.id.clone(),
            at: at(),
            text: "Synthetic reflection".into(),
        }));
        current.validate().unwrap();
        f.put(&current)
    }
    struct Merge {
        base: RootRef,
        incoming: RootRef,
        next: RootRef,
        expected: HistoryRoot,
    }
    fn merge_fixture(f: &Fixture) -> Merge {
        let original = f.put_bytes(b"synthetic shared audio, never played");
        let first = rich_trial(f, original.clone());
        let second = trial(2, original);
        second.validate().unwrap();
        let second = f.put(&second);
        let mut base = root(10, 20, &[(1, 7, first.clone())]);
        base.receipts.insert(operation(1), receipt(1, 10, &[1]));
        let mut incoming = root(30, 8, &[(1, 4, first), (2, 2, second.clone())]);
        incoming.receipts.insert(operation(1), receipt(1, 10, &[1]));
        incoming
            .receipts
            .insert(operation(2), receipt(2, 30, &[2, 1]));
        // Handwritten expected union; never call plan_history_union to create it.
        let mut expected = base.clone();
        expected.revision = 31;
        expected.next_save_sequence = 21;
        expected.trials.insert(
            id(2),
            TrialHead {
                document: second,
                admitted_sequence: 20,
            },
        );
        expected
            .receipts
            .insert(operation(2), receipt(2, 30, &[2, 1]));
        let base = f.pretty_root(&base);
        let incoming = f.pretty_root(&incoming);
        let next = f.root_ref(&expected);
        for r in [&base, &incoming, &next] {
            verify_fixture(f, r);
        }
        Merge {
            base,
            incoming,
            next,
            expected,
        }
    }

    #[test]
    fn a01_all_none_missing_and_legacy_old_progress_are_valid_without_side_effects() {
        let f = Fixture::new();
        for old in [None, Some(progress(None, 1)), Some(progress(None, 2))] {
            let mut tx = transaction(None, None);
            tx.old_progress = old;
            check_authority(&f, &tx, &proof(None, None, None), true);
        }
    }

    #[test]
    fn a02_missing_or_legacy_old_progress_adopts_exact_noncanonical_incoming() {
        let f = Fixture::new();
        let value = root(0, 1, &[]);
        let incoming = f.pretty_root(&value);
        verify_fixture(&f, &incoming);
        for old in [None, Some(progress(None, 1)), Some(progress(None, 2))] {
            let mut tx = transaction(None, Some(&incoming));
            tx.old_progress = old;
            check_authority(
                &f,
                &tx,
                &proof(None, Some(incoming.clone()), Some(incoming.clone())),
                true,
            );
        }
        let canonical = f.root_ref(&value);
        assert_ne!(canonical, incoming);
        check_authority(
            &f,
            &transaction(None, Some(&canonical)),
            &proof(None, Some(incoming), Some(canonical)),
            false,
        );
    }

    #[test]
    fn a03_absent_or_duplicate_incoming_keeps_exact_noncanonical_base() {
        let f = Fixture::new();
        let m = merge_fixture(&f);
        for incoming in [None, Some(m.base.clone())] {
            check_authority(
                &f,
                &transaction(Some(&m.base), Some(&m.base)),
                &proof(Some(m.base.clone()), incoming, Some(m.base.clone())),
                true,
            );
        }
        let base_doc: HistoryRoot =
            serde_json::from_slice(&fs::read(f.path(m.base.as_blob())).unwrap()).unwrap();
        let canonical = f.root_ref(&base_doc);
        assert_ne!(canonical, m.base);
        let mut duplicate = base_doc.clone();
        duplicate.revision = 50;
        duplicate.next_save_sequence = 100;
        duplicate.trials.get_mut(&id(1)).unwrap().admitted_sequence = 90;
        let duplicate = f.root_ref(&duplicate);
        verify_fixture(&f, &duplicate);
        check_authority(
            &f,
            &transaction(Some(&m.base), Some(&m.base)),
            &proof(Some(m.base.clone()), Some(duplicate), Some(m.base.clone())),
            true,
        );
        check_authority(
            &f,
            &transaction(Some(&m.base), Some(&canonical)),
            &proof(Some(m.base), None, Some(canonical)),
            false,
        );
    }

    #[test]
    fn a04_merged_exact_bytes_preserve_shared_audio_all_versions_trash_and_inert_states() {
        let f = Fixture::new();
        let m = merge_fixture(&f);
        assert_eq!(
            fs::read(f.path(m.next.as_blob())).unwrap(),
            serde_json::to_vec(&m.expected).unwrap()
        );
        let base_closure = verify_fixture(&f, &m.base);
        let incoming_closure = verify_fixture(&f, &m.incoming);
        let next_closure = verify_fixture(&f, &m.next);
        for r in base_closure.objects.iter().chain(&incoming_closure.objects) {
            if r != m.base.as_blob() && r != m.incoming.as_blob() {
                assert!(
                    next_closure.objects.contains(r),
                    "preserve reachable object {r:?}"
                );
            }
        }
        let tx = transaction(Some(&m.base), Some(&m.next));
        check_authority(
            &f,
            &tx,
            &proof(Some(m.base), Some(m.incoming), Some(m.next)),
            true,
        );
    }

    #[test]
    fn a05_valid_but_forged_or_noncanonical_merged_next_is_refused() {
        let f = Fixture::new();
        let m = merge_fixture(&f);
        let mut forged = m.expected.clone();
        forged.revision += 1;
        for next in [
            f.root_ref(&forged),
            f.pretty_root(&m.expected),
            m.base.clone(),
            m.incoming.clone(),
        ] {
            verify_fixture(&f, &next);
            check_authority(
                &f,
                &transaction(Some(&m.base), Some(&next)),
                &proof(Some(m.base.clone()), Some(m.incoming.clone()), Some(next)),
                false,
            );
        }
        check_authority(
            &f,
            &transaction(Some(&m.base), Some(&m.next)),
            &proof(Some(m.base), Some(m.incoming), Some(m.next)),
            true,
        );
    }

    #[test]
    fn a06_proof_base_incoming_next_substitution_and_none_are_not_authorized() {
        let f = Fixture::new();
        let m = merge_fixture(&f);
        let unrelated = f.root_ref(&root(0, 1, &[]));
        verify_fixture(&f, &unrelated);
        let tx = transaction(Some(&m.base), Some(&m.next));
        for slot in 0..3 {
            for replacement in [None, Some(unrelated.clone())] {
                let mut p = proof(
                    Some(m.base.clone()),
                    Some(m.incoming.clone()),
                    Some(m.next.clone()),
                );
                match slot {
                    0 => p.base = replacement,
                    1 => p.incoming = replacement,
                    _ => p.next = replacement,
                }
                check_authority(&f, &tx, &p, false);
            }
        }
        check_authority(
            &f,
            &transaction(None, Some(&m.next)),
            &proof(
                Some(m.base.clone()),
                Some(m.incoming.clone()),
                Some(m.next.clone()),
            ),
            false,
        );
        check_authority(
            &f,
            &transaction(Some(&m.base), None),
            &proof(
                Some(m.base.clone()),
                Some(m.incoming.clone()),
                Some(m.next.clone()),
            ),
            false,
        );
        check_authority(
            &f,
            &tx,
            &proof(Some(m.base), Some(m.incoming), Some(m.next)),
            true,
        );
    }

    #[test]
    fn a07_every_reachable_object_is_rechecked_after_missing_or_same_length_corruption() {
        let f = Fixture::new();
        let m = merge_fixture(&f);
        let tx = transaction(Some(&m.base), Some(&m.next));
        let p = proof(
            Some(m.base.clone()),
            Some(m.incoming.clone()),
            Some(m.next.clone()),
        );
        let before = ledger(&f.root);
        let mut all = BTreeMap::new();
        for r in [&m.base, &m.incoming, &m.next] {
            for object in verify_fixture(&f, r).objects {
                all.insert(object.sha256.clone(), object);
            }
        }
        // All objects created by this fixture are reachable through these three
        // roots. Compare to actual independent file inventory, not just V2 output.
        assert_eq!(all.len(), 22, "3 roots + 3 Trial revisions + original + 7 analysis runs + 2 reports + 4 advice runs + advice result + reflection");
        let files: Vec<_> = fs::read_dir(f.root.join("audio-history/assets"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), all.len());
        for path in files {
            let bytes = fs::read(&path).unwrap();
            let reference = all
                .get(&digest(&bytes))
                .expect("every stored object must be visited");
            assert_eq!(reference.bytes, bytes.len() as u64);
            assert_eq!(f.path(reference), path);
        }
        check_authority(&f, &tx, &p, true);
        for object in all.values() {
            let path = f.path(object);
            let bytes = fs::read(&path).unwrap();
            assert_eq!(bytes.len() as u64, object.bytes);
            assert!(!bytes.is_empty());
            fs::remove_file(&path).unwrap();
            assert!(!path.exists());
            check_authority(&f, &tx, &p, false); // snapshots after injection: validator must not repair.
            fs::write(&path, &bytes).unwrap();
            assert_eq!(ledger(&f.root), before);
            check_authority(&f, &tx, &p, true);
            let mut damaged = bytes.clone();
            damaged[0] ^= 1;
            fs::write(&path, &damaged).unwrap();
            assert_ne!(digest(&damaged), object.sha256);
            assert_eq!(damaged.len(), bytes.len());
            check_authority(&f, &tx, &p, false);
            fs::write(&path, &bytes).unwrap();
            assert_eq!(ledger(&f.root), before);
            check_authority(&f, &tx, &p, true);
        }
    }

    #[test]
    fn a08_valid_objects_outside_local_root_cannot_fill_missing_local_closure() {
        let local = Fixture::new();
        let external = Fixture::new();
        let m = merge_fixture(&external);
        let external_before = ledger(&external.root);
        check_authority(
            &local,
            &transaction(Some(&m.base), Some(&m.next)),
            &proof(Some(m.base), Some(m.incoming), Some(m.next)),
            false,
        );
        assert_eq!(ledger(&external.root), external_before);
    }

    #[test]
    fn a09_same_trial_content_conflict_rejects_all_in_both_directions() {
        let f = Fixture::new();
        let original = f.put_bytes(b"synthetic audio");
        let active = trial(1, original.clone());
        let active_ref = f.put(&active);
        let mut trash = active;
        trash.revision = 2;
        trash.previous = Some(active_ref.clone());
        trash.trashed_at = Some(at());
        trash.validate().unwrap();
        let extra = f.put(&trial(2, original));
        let a = f.root_ref(&root(1, 2, &[(1, 1, active_ref)]));
        let b = f.root_ref(&root(2, 3, &[(1, 1, f.put(&trash)), (2, 2, extra)]));
        verify_fixture(&f, &a);
        verify_fixture(&f, &b);
        for (base, incoming) in [(&a, &b), (&b, &a)] {
            let tx = transaction(Some(base), Some(base));
            let p = proof(
                Some(base.clone()),
                Some(incoming.clone()),
                Some(base.clone()),
            );
            let before = ledger(&f.root);
            let result = validate_restore_authority(&f.root, &tx, &p);
            assert_eq!(ledger(&f.root), before);
            assert_eq!(
                result,
                Err(HistoryError {
                    kind: HistoryErrorKind::Conflict
                })
            );
            check_authority(&f, &tx, &p, false);
        }
    }

    #[test]
    fn a10_receipt_conflict_refuses_even_noop_trials_and_preserves_error_kind() {
        let f = Fixture::new();
        let blob = f.put(&trial(1, f.put_bytes(b"synthetic audio")));
        let mut a = root(3, 2, &[(1, 1, blob)]);
        a.receipts.insert(operation(1), receipt(1, 2, &[1]));
        let base = f.root_ref(&a);
        verify_fixture(&f, &base);
        for field in 0..3 {
            let mut b = a.clone();
            let changed = b.receipts.get_mut(&operation(1)).unwrap();
            match field {
                0 => changed.request = digest(b"different request"),
                1 => changed.committed_revision = 3,
                _ => changed.affected = vec![],
            }
            let incoming = f.root_ref(&b);
            verify_fixture(&f, &incoming);
            let tx = transaction(Some(&base), Some(&base));
            let p = proof(Some(base.clone()), Some(incoming), Some(base.clone()));
            let before = ledger(&f.root);
            let result = validate_restore_authority(&f.root, &tx, &p);
            assert_eq!(ledger(&f.root), before);
            assert_eq!(
                result,
                Err(HistoryError {
                    kind: HistoryErrorKind::Conflict
                })
            );
            check_authority(&f, &tx, &p, false);
        }
    }

    #[test]
    fn a11_receipt_only_merge_requires_exact_union_and_duplicate_receipt_is_noop() {
        let f = Fixture::new();
        let blob = f.put(&trial(1, f.put_bytes(b"synthetic audio")));
        let a = root(3, 9, &[(1, 7, blob)]);
        let mut b = a.clone();
        b.revision = 5;
        b.receipts.insert(operation(1), receipt(1, 5, &[1]));
        let base = f.pretty_root(&a);
        let incoming = f.pretty_root(&b);
        let mut expected = a;
        expected.revision = 6;
        expected.receipts = b.receipts;
        let next = f.root_ref(&expected);
        for r in [&base, &incoming, &next] {
            verify_fixture(&f, r);
        }
        check_authority(
            &f,
            &transaction(Some(&base), Some(&next)),
            &proof(
                Some(base.clone()),
                Some(incoming.clone()),
                Some(next.clone()),
            ),
            true,
        );
        check_authority(
            &f,
            &transaction(Some(&base), Some(&base)),
            &proof(Some(base.clone()), Some(incoming.clone()), Some(base)),
            false,
        );
        check_authority(
            &f,
            &transaction(Some(&next), Some(&next)),
            &proof(Some(next.clone()), Some(incoming), Some(next)),
            true,
        );
    }

    #[test]
    fn a12_union_counter_overflow_is_preserved_but_noop_at_maximum_is_valid() {
        let f = Fixture::new();
        let audio = f.put_bytes(b"synthetic audio");
        let first = f.put(&trial(1, audio.clone()));
        let second = f.put(&trial(2, audio));
        for a in [
            root(u64::MAX, 2, &[(1, 1, first.clone())]),
            root(1, u64::MAX, &[(1, 1, first.clone())]),
        ] {
            let base = f.root_ref(&a);
            let incoming = f.root_ref(&root(1, 2, &[(2, 1, second.clone())]));
            verify_fixture(&f, &base);
            verify_fixture(&f, &incoming);
            let tx = transaction(Some(&base), Some(&base));
            let p = proof(Some(base.clone()), Some(incoming), Some(base.clone()));
            let before = ledger(&f.root);
            let result = validate_restore_authority(&f.root, &tx, &p);
            assert_eq!(ledger(&f.root), before);
            assert_eq!(
                result,
                Err(HistoryError {
                    kind: HistoryErrorKind::LimitExceeded
                })
            );
            check_authority(
                &f,
                &tx,
                &proof(Some(base.clone()), Some(base.clone()), Some(base)),
                true,
            );
        }
    }

    #[test]
    fn a13_new_deck_and_both_progress_wires_are_validated_without_migration() {
        let f = Fixture::new();
        let p = proof(None, None, None);
        let valid = transaction(None, None);
        check_authority(&f, &valid, &p, true);
        let mut bad_deck = transaction(None, None);
        bad_deck.deck = "this is not a deck".into();
        assert!(
            model::parse_deck(&bad_deck.deck).is_err(),
            "invalid fixture must be rejected by deck parser"
        );
        check_authority(&f, &bad_deck, &p, false);
        for raw in [
            "{}".to_owned(),
            "null".into(),
            progress(None, 2).replace("\"version\":2", "\"version\":3"),
            progress(None, 2).replace(",\"audio_history\":null", ""),
            progress(None, 2).replace(
                "\"audio_history\":null",
                "\"audio_history\":null,\"audio_history\":null",
            ),
        ] {
            assert!(
                crate::store::decode_progress_for_material(raw.as_bytes()).is_err(),
                "invalid fixture"
            );
            let mut tx = transaction(None, None);
            tx.old_progress = Some(raw.clone());
            check_authority(&f, &tx, &p, false);
            tx = transaction(None, None);
            tx.progress = raw;
            check_authority(&f, &tx, &p, false);
        }
        let mut tx = transaction(None, None);
        tx.progress = progress(None, 1);
        assert_eq!(
            crate::store::decode_progress_for_material(tx.progress.as_bytes())
                .unwrap()
                .0,
            1
        );
        check_authority(&f, &tx, &p, false);
    }

    #[test]
    fn a14_reference_hash_and_length_mismatch_are_refused_for_every_role() {
        let f = Fixture::new();
        let m = merge_fixture(&f);
        for slot in 0..3 {
            for change_hash in [false, true] {
                let mut p = proof(
                    Some(m.base.clone()),
                    Some(m.incoming.clone()),
                    Some(m.next.clone()),
                );
                let original = match slot {
                    0 => &m.base,
                    1 => &m.incoming,
                    _ => &m.next,
                };
                let mut blob = original.as_blob().clone();
                if change_hash {
                    blob.sha256 = digest(b"absent valid reference");
                } else {
                    blob.bytes += 1;
                }
                let changed = RootRef::new(blob);
                changed.validate().unwrap();
                let mut tx = transaction(Some(&m.base), Some(&m.next));
                match slot {
                    0 => {
                        tx.old_progress = Some(progress(Some(&changed), 2));
                        p.base = Some(changed);
                    }
                    1 => p.incoming = Some(changed),
                    _ => {
                        tx.progress = progress(Some(&changed), 2);
                        p.next = Some(changed);
                    }
                }
                check_authority(&f, &tx, &p, false);
            }
        }
    }

    #[test]
    fn a15_root_and_trial_actual_byte_caps_accept_exact_and_reject_one_extra() {
        let f = Fixture::new();
        let empty = root(0, 1, &[]);
        for extra in [0, 1] {
            let mut raw = serde_json::to_vec(&empty).unwrap();
            raw.resize(8 * 1024 * 1024 + extra, b' ');
            let reference = RootRef::new(f.put_bytes(&raw));
            if extra == 0 {
                verify_fixture(&f, &reference);
            }
            check_authority(
                &f,
                &transaction(None, Some(&reference)),
                &proof(None, Some(reference.clone()), Some(reference)),
                extra == 0,
            );
        }
        let t = trial(1, f.put_bytes(b"synthetic audio"));
        t.validate().unwrap();
        for extra in [0, 1] {
            let mut raw = serde_json::to_vec(&t).unwrap();
            raw.resize(256 * 1024 + extra, b' ');
            let reference = f.root_ref(&root(1, 2, &[(1, 1, f.put_bytes(&raw))]));
            if extra == 0 {
                verify_fixture(&f, &reference);
            }
            check_authority(
                &f,
                &transaction(None, Some(&reference)),
                &proof(None, Some(reference.clone()), Some(reference)),
                extra == 0,
            );
        }
    }

    #[test]
    fn a16_union_root_size_overflow_is_rejected_without_partial_adoption() {
        let f = Fixture::new();
        let t = f.put(&trial(1, f.put_bytes(b"synthetic audio")));
        let mut a = root(1, 2, &[(1, 1, t)]);
        let mut b = a.clone();
        // Repeated affected IDs are legal; two independently sub-cap receipt
        // payloads form an over-cap union. No production union builds this oracle.
        let mut r = receipt(1, 1, &[]);
        r.affected = vec![id(1); 110_000];
        a.receipts.insert(operation(1), r.clone());
        b.receipts.insert(operation(2), r);
        let base = f.root_ref(&a);
        let incoming = f.root_ref(&b);
        verify_fixture(&f, &base);
        verify_fixture(&f, &incoming);
        let mut expected = a;
        expected.revision = 2;
        expected.receipts.extend(b.receipts);
        assert!(serde_json::to_vec(&expected).unwrap().len() > 8 * 1024 * 1024);
        let tx = transaction(Some(&base), Some(&base));
        let p = proof(Some(base.clone()), Some(incoming), Some(base));
        let before = ledger(&f.root);
        let result = validate_restore_authority(&f.root, &tx, &p);
        assert_eq!(ledger(&f.root), before);
        assert_eq!(
            result,
            Err(HistoryError {
                kind: HistoryErrorKind::LimitExceeded
            })
        );
    }

    #[test]
    fn a17_matching_progress_and_proof_do_not_authorize_unjustified_some_or_none() {
        let f = Fixture::new();
        let reference = f.root_ref(&root(0, 1, &[]));
        verify_fixture(&f, &reference);
        check_authority(
            &f,
            &transaction(Some(&reference), None),
            &proof(Some(reference.clone()), None, None),
            false,
        );
        check_authority(
            &f,
            &transaction(None, Some(&reference)),
            &proof(None, None, Some(reference)),
            false,
        );
    }

    #[test]
    fn a18_valid_hashes_do_not_authorize_wrong_relationship_or_unknown_trial_schema() {
        let f = Fixture::new();
        let t = trial(1, f.put_bytes(b"synthetic audio"));
        t.validate().unwrap();
        let valid = f.root_ref(&root(1, 2, &[(1, 1, f.put(&t))]));
        verify_fixture(&f, &valid);
        check_authority(
            &f,
            &transaction(None, Some(&valid)),
            &proof(None, Some(valid.clone()), Some(valid)),
            true,
        );
        let wrong_relationship = f.root_ref(&root(1, 2, &[(2, 1, f.put(&t))]));
        let mut unknown = t;
        unknown.schema_version = 999;
        let unknown = f.root_ref(&root(1, 2, &[(1, 1, f.put(&unknown))]));
        for reference in [wrong_relationship, unknown] {
            let raw = fs::read(f.path(reference.as_blob())).unwrap();
            assert_eq!(digest(&raw), reference.as_blob().sha256);
            check_authority(
                &f,
                &transaction(None, Some(&reference)),
                &proof(None, Some(reference.clone()), Some(reference)),
                false,
            );
        }
    }
}

// AH-AC15/16, I3-R2: independent shared-replay tests. No R3 publisher calls.
#[cfg(all(test, windows))]
mod i3_r2_tests {
    use super::*;
    #[cfg(not(feature = "early-trial"))]
    use crate::store::{NoProgressFaults, Progress, ProgressGateError, ProgressHistoryHead};
    use crate::{
        assets,
        audio_history::*,
        commit::{self, recover_with_io_under_guard, DEFAULT_LIMITS},
        model,
        store::{
            acquire_progress_write, atomic_write, ProgressCheckpoint as CP, ProgressFaultError,
            ProgressFaults, Storage,
        },
    };
    #[cfg(not(feature = "early-trial"))]
    use std::{cell::Cell, os::windows::fs::OpenOptionsExt};
    use std::{
        cell::RefCell,
        collections::BTreeMap,
        fs,
        io::{self, Read},
        os::windows::fs::MetadataExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::atomic::{AtomicU64, Ordering},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    const PENDING: &str = "pending-material-commit.json";
    const OLD_DECK: &str = "exact old deck need not parse\r\n";
    const V1: &str = r#"{ "version":1,"settings":{"topic":"合成 old"},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{},"japanese_drafts":{"fixture":"保持する"} }"#;
    const PREFIX: &str = "commit::history_restore::i3_r2_tests::";
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "ww5-r2-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("FIXTURE_FAILURE unique isolated root");
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fn safe(path: &Path) -> bool {
                let Ok(meta) = fs::symlink_metadata(path) else {
                    return false;
                };
                if meta.file_attributes() & 0x400 != 0 {
                    return false;
                }
                !meta.is_dir()
                    || fs::read_dir(path)
                        .map(|entries| {
                            entries
                                .into_iter()
                                .all(|e| e.map(|e| safe(&e.path())).unwrap_or(false))
                        })
                        .unwrap_or(false)
            }
            if safe(&self.0) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    // Each scenario gets its own process, because the production write-block
    // cannot and must not be reset by tests. Both pipes are drained concurrently.
    fn isolated(name: &str, count: usize, body: impl Fn(usize)) {
        let case = format!("{PREFIX}{name}");
        if std::env::var("WW5_R2_CHILD").as_deref() == Ok(case.as_str()) {
            let index: usize = std::env::var("WW5_R2_INDEX").unwrap().parse().unwrap();
            assert!(index < count);
            body(index);
            println!("R2_CHILD_OK:{case}:{index}");
            return;
        }
        for index in 0..count {
            let temp = Temp::new();
            let local = temp.0.join("local");
            let scratch = temp.0.join("temp");
            fs::create_dir(&local).unwrap();
            fs::create_dir(&scratch).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([&case, "--exact", "--nocapture", "--test-threads=1"])
                .env("WW5_R2_CHILD", &case)
                .env("WW5_R2_INDEX", index.to_string())
                .env("TEMP", &scratch)
                .env("TMP", &scratch)
                .env("LOCALAPPDATA", &local)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("FIXTURE_FAILURE spawn");
            let mut stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            let out = thread::spawn(move || {
                let mut v = Vec::new();
                stdout.read_to_end(&mut v).unwrap();
                v
            });
            let err = thread::spawn(move || {
                let mut v = Vec::new();
                stderr.read_to_end(&mut v).unwrap();
                v
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut timed_out = false;
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    child.kill().unwrap();
                    break child.wait().unwrap();
                }
                thread::sleep(Duration::from_millis(10));
            };
            let out = String::from_utf8(out.join().unwrap()).unwrap();
            let err = String::from_utf8(err.join().unwrap()).unwrap();
            assert!(
                !timed_out,
                "child killed/reaped: {case}/{index}\n{out}\n{err}"
            );
            assert!(
                status.success(),
                "child {case}/{index}: {status}\n{out}\n{err}"
            );
            assert!(
                out.contains("running 1 test")
                    && out.contains("1 passed; 0 failed")
                    && out.contains(&format!("R2_CHILD_OK:{case}:{index}")),
                "missing exact successful child: {out}"
            );
            for line in err.lines().filter(|line| line.starts_with("R2 ")) {
                eprintln!("{line}");
            }
            eprintln!("R2 scenario {name}/{index} complete");
        }
    }
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Entry {
        Directory,
        File(Vec<u8>),
        Lock(u64),
    }
    type Ledger = BTreeMap<PathBuf, Entry>;
    fn ledger(base: &Path) -> Ledger {
        fn walk(base: &Path, dir: &Path, out: &mut Ledger) {
            for e in fs::read_dir(dir).unwrap() {
                let path = e.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert_eq!(
                    meta.file_attributes() & 0x400,
                    0,
                    "FIXTURE_FAILURE unexpected reparse"
                );
                let rel = path.strip_prefix(base).unwrap().to_owned();
                if meta.is_dir() {
                    out.insert(rel, Entry::Directory);
                    walk(base, &path, out);
                } else if path.file_name().unwrap() == "app.lock" {
                    out.insert(rel, Entry::Lock(meta.len()));
                } else {
                    out.insert(rel, Entry::File(fs::read(path).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(base, base, &mut out);
        out
    }
    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
    }
    fn id(n: u64) -> TrialId {
        TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
    }
    fn q(value: &str) -> String {
        serde_json::to_string(value).unwrap()
    }
    fn progress(root: Option<&RootRef>, topic: &str) -> String {
        format!(
            r#"{{ "version":2,"audio_history":{},"settings":{{"topic":{}}},"memories":{{}},"reviews":[],"suspended":[],"ai_calls":{{}},"study_seconds":{{}} }}"#,
            serde_json::to_string(&root).unwrap(),
            q(topic)
        )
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
                    text: "Read.".into(),
                    sha256: digest(b"Read."),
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
    fn root(revision: u64, next: u64, heads: &[(u64, u64, BlobRef)]) -> HistoryRoot {
        HistoryRoot {
            schema_version: 1,
            revision,
            next_save_sequence: next,
            trials: heads
                .iter()
                .map(|(n, s, b)| {
                    (
                        id(*n),
                        TrialHead {
                            document: b.clone(),
                            admitted_sequence: *s,
                        },
                    )
                })
                .collect(),
            receipts: BTreeMap::new(),
        }
    }
    struct F {
        storage: Storage,
        #[cfg(not(feature = "early-trial"))]
        other: Storage,
        // Keep the second host lock alive through the fixture in both builds;
        // only the normal build probes its writers after an unknown outcome.
        #[cfg(feature = "early-trial")]
        _other: Storage,
        temp: Temp,
        old: Option<String>,
        next: String,
        deck: String,
        raw: Vec<u8>,
        proof: RestoreProof,
        #[cfg(not(feature = "early-trial"))]
        original: BlobRef,
        // Retain the same reference values and field drop order in early trial.
        #[cfg(feature = "early-trial")]
        _original: BlobRef,
        #[cfg(not(feature = "early-trial"))]
        trial: BlobRef,
        #[cfg(feature = "early-trial")]
        _trial: BlobRef,
        migrate: bool,
    }
    impl F {
        fn new(migrate: bool, state: u8) -> Self {
            let temp = Temp::new();
            let storage = Storage::at(temp.0.join("host")).unwrap();
            let other = Storage::at(temp.0.join("other")).unwrap();
            fs::create_dir_all(storage.dir.join("audio-history/assets")).unwrap();
            fs::create_dir_all(storage.dir.join("audio-history/work/empty")).unwrap();
            fs::write(temp.0.join("ink"), b"synthetic neighboring ink").unwrap();
            let put = |bytes: &[u8]| {
                let b = BlobRef {
                    sha256: digest(bytes),
                    bytes: bytes.len() as u64,
                };
                fs::write(
                    storage
                        .dir
                        .join("audio-history/assets")
                        .join(format!("{}.bin", b.sha256.as_str())),
                    bytes,
                )
                .unwrap();
                b
            };
            let original = put(b"r2 synthetic shared original");
            let t1 = trial(1, original.clone());
            let t2 = trial(2, original.clone());
            t1.validate().unwrap();
            t2.validate().unwrap();
            let t1 = put(&serde_json::to_vec(&t1).unwrap());
            let t2 = put(&serde_json::to_vec(&t2).unwrap());
            let a = root(2, 4, &[(1, 3, t1.clone())]);
            let b = root(5, 10, &[(2, 9, t2.clone())]);
            let merged = root(6, 5, &[(1, 3, t1.clone()), (2, 4, t2)]);
            for doc in [&a, &b, &merged] {
                doc.validate().unwrap();
            }
            let a = RootRef::new(put(format!(
                " {}\n",
                serde_json::to_string_pretty(&a).unwrap()
            )
            .as_bytes()));
            let b = RootRef::new(put(format!(
                "\n{} ",
                serde_json::to_string_pretty(&b).unwrap()
            )
            .as_bytes()));
            let next = if migrate {
                b.clone()
            } else {
                RootRef::new(put(&serde_json::to_vec(&merged).unwrap()))
            };
            let base = (!migrate).then_some(a);
            for r in base
                .iter()
                .chain(std::iter::once(&b))
                .chain(std::iter::once(&next))
            {
                HistoryReader::new(&storage)
                    .verify_closure(r)
                    .expect("FIXTURE_FAILURE real closure");
            }
            let old = Some(if migrate {
                V1.into()
            } else {
                progress(base.as_ref(), "old")
            });
            let next_progress = progress(Some(&next), "next");
            let proof = RestoreProof {
                base,
                incoming: Some(b),
                next: Some(next),
            };
            let mut f = Self {
                storage,
                #[cfg(not(feature = "early-trial"))]
                other,
                #[cfg(feature = "early-trial")]
                _other: other,
                temp,
                old,
                next: next_progress,
                deck: model::BUILTIN_DECK.into(),
                raw: vec![],
                proof,
                #[cfg(not(feature = "early-trial"))]
                original,
                #[cfg(feature = "early-trial")]
                _original: original,
                #[cfg(not(feature = "early-trial"))]
                trial: t1,
                #[cfg(feature = "early-trial")]
                _trial: t1,
                migrate,
            };
            f.seed(state, true, false);
            let decoded = decode_pending(&f.raw).unwrap();
            validate_restore_authority(
                f.path(),
                decoded.transaction(),
                decoded.restore_proof().unwrap(),
            )
            .expect("FIXTURE_FAILURE R1 authority");
            f
        }
        fn path(&self) -> &Path {
            &self.storage.dir
        }
        fn file(&self, name: &str) -> PathBuf {
            self.path().join(name)
        }
        #[cfg(not(feature = "early-trial"))]
        fn object(&self, b: &BlobRef) -> PathBuf {
            self.file("audio-history/assets")
                .join(format!("{}.bin", b.sha256.as_str()))
        }
        fn ledger(&self) -> Ledger {
            ledger(&self.temp.0)
        }
        fn transaction_raw(&self, array: bool) -> String {
            let old = self.old.as_deref().map(q).unwrap_or_else(|| "null".into());
            if array {
                format!(
                    "[{}, {}, {}, {}]",
                    q(OLD_DECK),
                    old,
                    q(&self.deck),
                    q(&self.next)
                )
            } else {
                format!(
                    "{{\n\"old_deck\":{},\"old_progress\":{},\"deck\":{},\"progress\":{}\n}}",
                    q(OLD_DECK),
                    old,
                    q(&self.deck),
                    q(&self.next)
                )
            }
        }
        fn seed(&mut self, state: u8, special: bool, array: bool) {
            let tx = self.transaction_raw(array);
            self.raw = if special {
                format!(" {{\"version\":2,\"kind\":\"history_restore\",\"transaction\":{tx},\"history\":{{\"base\":{},\"incoming\":{},\"next\":{}}}}}\r\n",serde_json::to_string(&self.proof.base).unwrap(),serde_json::to_string(&self.proof.incoming).unwrap(),serde_json::to_string(&self.proof.next).unwrap()).into_bytes()
            } else {
                format!(" {tx}\r\n").into_bytes()
            };
            fs::write(
                self.file("custom.tsv"),
                if state & 1 == 0 { OLD_DECK } else { &self.deck },
            )
            .unwrap();
            let chosen = if state & 2 == 0 {
                self.old.as_deref()
            } else {
                Some(self.next.as_str())
            };
            if let Some(raw) = chosen {
                fs::write(self.file("progress.json"), raw).unwrap();
            } else if self.file("progress.json").exists() {
                fs::remove_file(self.file("progress.json")).unwrap();
            }
            fs::write(self.file(PENDING), &self.raw).unwrap();
        }
        fn migration_rel(&self) -> PathBuf {
            PathBuf::from(format!(
                "host/backups/progress-v1-{}.json",
                assets::sha256(self.old.as_ref().unwrap().as_bytes()).unwrap()
            ))
        }
        fn migrated(&self, expected: &mut Ledger) {
            expected.insert("host/backups".into(), Entry::Directory);
            expected.insert(
                self.migration_rel(),
                Entry::File(self.old.as_ref().unwrap().as_bytes().to_vec()),
            );
        }
        fn state(&self, expected: &mut Ledger, state: u8) {
            expected.insert(
                "host/custom.tsv".into(),
                Entry::File(
                    if state & 1 == 0 {
                        OLD_DECK.as_bytes()
                    } else {
                        self.deck.as_bytes()
                    }
                    .to_vec(),
                ),
            );
            if let Some(raw) = if state & 2 == 0 {
                self.old.as_deref()
            } else {
                Some(self.next.as_str())
            } {
                expected.insert(
                    "host/progress.json".into(),
                    Entry::File(raw.as_bytes().to_vec()),
                );
            } else {
                expected.remove(Path::new("host/progress.json"));
            }
        }
        fn archives(&self) -> Vec<PathBuf> {
            if !self.file("backups").is_dir() {
                return vec![];
            }
            fs::read_dir(self.file("backups"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("material-commit-")
                })
                .collect()
        }
        fn done(&self, mut before: Ledger) {
            self.state(&mut before, 3);
            before.remove(Path::new("host/pending-material-commit.json"));
            before.insert("host/backups".into(), Entry::Directory);
            if self.migrate {
                self.migrated(&mut before);
            }
            let archives = self.archives();
            assert_eq!(archives.len(), 1);
            assert_eq!(fs::read(&archives[0]).unwrap(), self.raw);
            before.insert(
                archives[0].strip_prefix(&self.temp.0).unwrap().into(),
                Entry::File(self.raw.clone()),
            );
            assert_eq!(
                self.ledger(),
                before,
                "only intended metadata/M/archive changes"
            );
            commit::recover(self.path()).unwrap();
            assert_eq!(self.ledger(), before, "missing-pending retry is no-op");
        }
        fn io<W, A>(
            &self,
            limits: Limits,
            faults: &dyn ProgressFaults,
            write: W,
            archive: A,
        ) -> Result<(), String>
        where
            W: FnMut(&Path, &[u8]) -> Result<(), String>,
            A: FnOnce(&Path, &Path) -> io::Result<()>,
        {
            let guard = acquire_progress_write().unwrap();
            let result =
                recover_with_io_under_guard(self.path(), limits, &guard, faults, write, archive);
            drop(guard);
            result
        }
        #[cfg(not(feature = "early-trial"))]
        fn recover(&self) -> Result<(), String> {
            self.io(DEFAULT_LIMITS, &NoProgressFaults, atomic_write, |a, b| {
                fs::rename(a, b)
            })
        }
        #[cfg(not(feature = "early-trial"))]
        fn corrupt(&self, target: usize) -> PathBuf {
            let b = match target {
                0 => self
                    .proof
                    .base
                    .as_ref()
                    .unwrap_or(self.proof.incoming.as_ref().unwrap())
                    .as_blob(),
                1 => self.proof.incoming.as_ref().unwrap().as_blob(),
                2 => self.proof.next.as_ref().unwrap().as_blob(),
                _ => &self.original,
            };
            let path = self.object(b);
            let mut raw = fs::read(&path).unwrap();
            assert_eq!(raw.len() as u64, b.bytes);
            raw[0] ^= 1;
            fs::write(&path, &raw).unwrap();
            assert_ne!(digest(&raw), b.sha256);
            eprintln!(
                "R2 corruption target={target} bytes={} original_sha={} injected_sha={}",
                raw.len(),
                b.sha256.as_str(),
                digest(&raw).as_str()
            );
            path
        }
    }
    fn writable() {
        assert!(
            acquire_progress_write().is_ok(),
            "known state must not set process write-block"
        );
    }
    #[cfg(not(feature = "early-trial"))]
    fn blocked(f: &mut F) {
        assert_eq!(
            acquire_progress_write().map(drop),
            Err(ProgressGateError::WriteBlocked)
        );
        let before = f.ledger();
        let p = Progress::default();
        assert!(f.storage.save(&p).is_err());
        assert!(commit::save(f.path(), model::BUILTIN_DECK, &p).is_err());
        assert!(commit::recover(f.path()).is_err());
        assert!(f.other.save(&p).is_err());
        assert!(commit::save(&f.other.dir, model::BUILTIN_DECK, &p).is_err());
        let request = FrozenHistoryRequest::new(
            HistoryMutation::SetTrash {
                target: TrialTarget {
                    id: id(1),
                    expected: f.trial.clone(),
                },
                trashed_at: None,
            },
            vec![],
        )
        .unwrap();
        let mut writer =
            HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        assert_eq!(
            writer
                .prepare(
                    OperationId::parse("22222222-2222-4222-8222-000000000001").unwrap(),
                    None,
                    &request
                )
                .unwrap_err()
                .kind,
            HistoryErrorKind::Io
        );
        drop(writer);
        assert_eq!(
            f.ledger(),
            before,
            "blocked writers cannot repair or mutate any root"
        );
    }
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Event {
        Fault(CP),
        Write(String),
        Archive,
    }
    fn full_trace(migrate: bool) -> Vec<Event> {
        let mut v = vec![];
        if migrate {
            v.extend([
                Event::Fault(CP::BeforeMigrationBackup),
                Event::Fault(CP::AfterMigrationBackup),
            ]);
        }
        v.extend([
            Event::Fault(CP::BeforeDeck),
            Event::Write("custom.tsv".into()),
            Event::Fault(CP::AfterDeck),
            Event::Fault(CP::BeforeMaterialProgress),
            Event::Write("progress.json".into()),
            Event::Fault(CP::AfterMaterialProgress),
            Event::Fault(CP::BeforeMaterialFinish),
            Event::Archive,
            Event::Fault(CP::AfterMaterialFinish),
        ]);
        v
    }
    struct Hook<H: Fn(CP) -> Result<(), ProgressFaultError>>(H);
    impl<H: Fn(CP) -> Result<(), ProgressFaultError>> ProgressFaults for Hook<H> {
        fn check(&self, p: CP) -> Result<(), ProgressFaultError> {
            (self.0)(p)
        }
    }
    fn traced(
        f: &F,
        hook: &dyn ProgressFaults,
        events: &RefCell<Vec<Event>>,
    ) -> Result<(), String> {
        f.io(
            DEFAULT_LIMITS,
            hook,
            |p, b| {
                events.borrow_mut().push(Event::Write(
                    p.file_name().unwrap().to_string_lossy().into(),
                ));
                atomic_write(p, b)
            },
            |a, b| {
                events.borrow_mut().push(Event::Archive);
                fs::rename(a, b)
            },
        )
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r201_special_replay_four_states_migration_order_and_exact_archive() {
        isolated(
            "r201_special_replay_four_states_migration_order_and_exact_archive",
            8,
            |mode| {
                let f = F::new(mode >= 4, (mode % 4) as u8);
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                traced(&f, &hook, &events).expect("dedicated valid union must replay");
                assert_eq!(*events.borrow(), full_trace(f.migrate));
                f.done(before);
                writable();
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r202_missing_progress_all_none_and_existing_history_retention() {
        isolated(
            "r202_missing_progress_all_none_and_existing_history_retention",
            3,
            |mode| {
                let mut f = F::new(false, 0);
                match mode {
                    0 => {
                        f.old = None;
                        f.proof.base = None;
                        f.proof.next = f.proof.incoming.clone();
                        f.next = progress(f.proof.next.as_ref(), "next");
                    }
                    1 => {
                        f.old = Some(progress(None, "old"));
                        f.next = progress(None, "next");
                        f.proof = RestoreProof {
                            base: None,
                            incoming: None,
                            next: None,
                        };
                    }
                    _ => {
                        f.proof.incoming = None;
                        f.proof.next = f.proof.base.clone();
                        f.next = progress(f.proof.next.as_ref(), "next");
                    }
                }
                f.seed(0, true, false);
                let before = f.ledger();
                f.recover().unwrap();
                f.done(before);
            },
        );
    }
    #[test]
    fn r203_legacy_object_and_array_wire1_preserve_exact_replay_and_checkpoint_order() {
        isolated(
            "r203_legacy_object_and_array_wire1_preserve_exact_replay_and_checkpoint_order",
            8,
            |mode| {
                let mut f = F::new(false, 0);
                f.old = Some(V1.into());
                f.next = V1.replace("合成 old", "合成 next");
                f.seed((mode % 4) as u8, false, mode >= 4);
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                traced(&f, &hook, &events).unwrap();
                assert_eq!(*events.borrow(), full_trace(false));
                f.done(before);
                writable();
            },
        );
    }
    #[test]
    fn r204_legacy_objects_arrays_cannot_change_or_erase_history() {
        isolated(
            "r204_legacy_objects_arrays_cannot_change_or_erase_history",
            8,
            |mode| {
                let mut f = F::new(false, 0);
                match mode % 4 {
                    0 => f.old = None,
                    1 => f.next = progress(None, "next"),
                    2 => {}
                    _ => f.old = Some(V1.into()),
                }
                f.seed(3, false, mode >= 4);
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                assert!(traced(&f, &hook, &events).is_err());
                assert!(events.borrow().is_empty());
                assert_eq!(f.ledger(), before);
                writable();
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r205_preflight_limits_documents_cas_archive_and_closure_refuse_before_effect() {
        isolated(
            "r205_preflight_limits_documents_cas_archive_and_closure_refuse_before_effect",
            14,
            |mode| {
                let mut f = F::new(true, 0);
                let mut limits = DEFAULT_LIMITS;
                match mode {
                    0 => {
                        f.deck = "invalid deck".into();
                        f.seed(0, true, false);
                    }
                    1 => {
                        f.old = Some("{broken".into());
                        f.seed(0, true, false);
                    }
                    2 => {
                        f.next = "{broken".into();
                        f.seed(0, true, false);
                    }
                    3 => {
                        f.next = V1.into();
                        f.seed(0, true, false);
                    }
                    4 => fs::write(f.file("custom.tsv"), b"third").unwrap(),
                    5 => fs::write(f.file("progress.json"), b"third").unwrap(),
                    6 => fs::write(f.file("backups"), b"not directory").unwrap(),
                    7 => {
                        fs::remove_file(f.object(&f.original)).unwrap();
                    }
                    8 => limits.intent = f.raw.len() as u64 - 1,
                    9 => limits.deck = f.deck.len() as u64 - 1,
                    10 => limits.progress = f.next.len() as u64 - 1,
                    11 => {
                        f.proof.next = None;
                        f.seed(0, true, false);
                    }
                    12 => {
                        f.raw.extend_from_slice(b"{}");
                        fs::write(f.file(PENDING), &f.raw).unwrap();
                    }
                    _ => {
                        f.old = Some(format!("{V1}{}", " ".repeat(f.next.len())));
                        f.seed(0, true, false);
                        limits.progress = f.old.as_ref().unwrap().len() as u64 - 1;
                    }
                }
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                for _ in 0..2 {
                    let result = f.io(
                        limits,
                        &hook,
                        |_, _| {
                            events.borrow_mut().push(Event::Write("unexpected".into()));
                            Ok(())
                        },
                        |_, _| {
                            events.borrow_mut().push(Event::Archive);
                            Ok(())
                        },
                    );
                    assert!(result.is_err());
                    assert!(events.borrow().is_empty());
                    assert_eq!(f.ledger(), before);
                    writable();
                }
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r206_exact_limits_and_preexisting_exact_migration_backup_are_allowed() {
        isolated(
            "r206_exact_limits_and_preexisting_exact_migration_backup_are_allowed",
            2,
            |mode| {
                let f = F::new(true, 3);
                if mode == 1 {
                    fs::create_dir(f.file("backups")).unwrap();
                    fs::write(f.temp.0.join(f.migration_rel()), f.old.as_ref().unwrap()).unwrap();
                }
                let before = f.ledger();
                let limits = Limits {
                    deck: f.deck.len().max(OLD_DECK.len()) as u64,
                    progress: f.old.as_ref().unwrap().len().max(f.next.len()) as u64,
                    intent: f.raw.len() as u64,
                };
                f.io(limits, &NoProgressFaults, atomic_write, |a, b| {
                    fs::rename(a, b)
                })
                .unwrap();
                f.done(before);
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r207_fault_matrix_separates_corrupt_ok_err_from_known_interruption() {
        // Eight existing replay checkpoints x (clean Ok, clean Err, corrupt Ok,
        // corrupt Err). A single local original is corrupted; pointer/finish
        // checkpoints additionally get all proof-root targets in r208.
        isolated(
            "r207_fault_matrix_separates_corrupt_ok_err_from_known_interruption",
            32,
            |mode| {
                let points = [
                    CP::BeforeMigrationBackup,
                    CP::AfterMigrationBackup,
                    CP::BeforeDeck,
                    CP::AfterDeck,
                    CP::BeforeMaterialProgress,
                    CP::AfterMaterialProgress,
                    CP::BeforeMaterialFinish,
                    CP::AfterMaterialFinish,
                ];
                let point = points[mode / 4];
                let corrupt = mode % 4 >= 2;
                let fail = mode % 2 == 1;
                let migrate = mode / 4 < 2;
                let mut f = F::new(migrate, 0);
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let injected = RefCell::new(None);
                let reached = Cell::new(0);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    if p == point {
                        reached.set(reached.get() + 1);
                        if corrupt {
                            f.corrupt(3);
                        }
                        *injected.borrow_mut() = Some(f.ledger());
                        if fail {
                            return Err(ProgressFaultError::Io);
                        }
                    }
                    Ok(())
                });
                let result = traced(&f, &hook, &events);
                assert_eq!(
                    reached.get(),
                    1,
                    "injection point must be reached exactly once"
                );
                eprintln!(
                    "R2 injected {point:?} corrupt={corrupt} fail={fail} events={:?}",
                    events.borrow()
                );
                let full = full_trace(migrate);
                if !corrupt && (!fail || point == CP::AfterMaterialFinish) {
                    assert!(result.is_ok());
                    assert_eq!(*events.borrow(), full);
                    f.done(before);
                    writable();
                    return;
                }
                assert!(result.is_err());
                let stop = if corrupt && !fail {
                    match point {
                        CP::BeforeMigrationBackup => CP::AfterMigrationBackup,
                        CP::BeforeDeck | CP::AfterDeck => CP::BeforeMaterialProgress,
                        CP::AfterMaterialProgress => CP::BeforeMaterialFinish,
                        _ => point,
                    }
                } else {
                    point
                };
                let end = full.iter().position(|e| *e == Event::Fault(stop)).unwrap() + 1;
                assert_eq!(*events.borrow(), full[..end]);
                let mut expected = injected.borrow().clone().unwrap();
                if corrupt && !fail && point == CP::BeforeMigrationBackup {
                    f.migrated(&mut expected);
                }
                if corrupt && !fail && point == CP::BeforeDeck {
                    f.state(&mut expected, 1);
                }
                assert_eq!(
                    f.ledger(),
                    expected,
                    "after detection no repair/rollback or additional write"
                );
                drop(hook);
                if corrupt {
                    blocked(&mut f);
                } else {
                    writable();
                    f.recover().unwrap();
                    f.done(before);
                }
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r208_pointer_finish_faults_revalidate_each_base_incoming_next_reference() {
        isolated(
            "r208_pointer_finish_faults_revalidate_each_base_incoming_next_reference",
            18,
            |mode| {
                let point = [
                    CP::BeforeMaterialProgress,
                    CP::BeforeMaterialFinish,
                    CP::AfterMaterialFinish,
                ][mode / 6];
                let target = (mode % 6) / 2;
                let fail = mode % 2 == 1;
                let mut f = F::new(false, 0);
                let events = RefCell::new(vec![]);
                let after = RefCell::new(None);
                let reached = Cell::new(0);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    if p == point {
                        reached.set(reached.get() + 1);
                        f.corrupt(target);
                        *after.borrow_mut() = Some(f.ledger());
                        if fail {
                            return Err(ProgressFaultError::Io);
                        }
                    }
                    Ok(())
                });
                let result = traced(&f, &hook, &events);
                assert_eq!(reached.get(), 1);
                assert!(result.is_err());
                let full = full_trace(false);
                let end = full.iter().position(|e| *e == Event::Fault(point)).unwrap() + 1;
                assert_eq!(*events.borrow(), full[..end]);
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                drop(hook);
                blocked(&mut f);
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r209_write_outcome_uses_actual_bytes_and_checks_closure_before_error_return() {
        // 2 metadata writes x no-write Ok / no-write Err / wrote Err x clean/corrupt.
        isolated(
            "r209_write_outcome_uses_actual_bytes_and_checks_closure_before_error_return",
            12,
            |mode| {
                let stage = mode / 6;
                let action = (mode % 6) / 2;
                let corrupt = mode % 2 == 1;
                let mut f = F::new(false, 0);
                let before = f.ledger();
                let after = RefCell::new(None);
                let writes = Cell::new(0);
                let archives = Cell::new(0);
                let points = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    points.borrow_mut().push(p);
                    Ok(())
                });
                let result = f.io(
                    DEFAULT_LIMITS,
                    &hook,
                    |path, bytes| {
                        let index = writes.get();
                        writes.set(index + 1);
                        if index == stage {
                            if action == 2 {
                                atomic_write(path, bytes)?;
                            }
                            if corrupt {
                                f.corrupt(3);
                            }
                            *after.borrow_mut() = Some(f.ledger());
                            if action == 0 {
                                Ok(())
                            } else {
                                Err("synthetic callback result".into())
                            }
                        } else {
                            atomic_write(path, bytes)
                        }
                    },
                    |a, b| {
                        archives.set(archives.get() + 1);
                        fs::rename(a, b)
                    },
                );
                assert!(after.borrow().is_some(), "target write callback reached");
                if !corrupt && action == 2 {
                    assert!(result.is_ok());
                    assert_eq!(writes.get(), 2);
                    assert_eq!(archives.get(), 1);
                    f.done(before);
                    writable();
                    return;
                }
                assert!(result.is_err());
                assert_eq!(writes.get(), stage + 1);
                assert_eq!(archives.get(), 0);
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                drop(hook);
                if corrupt {
                    blocked(&mut f);
                } else {
                    writable();
                    f.recover().unwrap();
                    f.done(before);
                }
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r210_archive_outcome_matrix_retains_exact_pending_or_confirms_actual_rename() {
        // no archive / copy pending / rename, each Ok/Err and clean/corrupt.
        isolated(
            "r210_archive_outcome_matrix_retains_exact_pending_or_confirms_actual_rename",
            12,
            |mode| {
                let action = mode / 4;
                let corrupt = mode % 4 >= 2;
                let fail = mode % 2 == 1;
                let mut f = F::new(false, 0);
                let before = f.ledger();
                let after = RefCell::new(None);
                let archive_path = RefCell::new(None);
                let calls = Cell::new(0);
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                let result = f.io(
                    DEFAULT_LIMITS,
                    &hook,
                    |p, b| {
                        events.borrow_mut().push(Event::Write(
                            p.file_name().unwrap().to_string_lossy().into(),
                        ));
                        atomic_write(p, b)
                    },
                    |a, b| {
                        calls.set(calls.get() + 1);
                        events.borrow_mut().push(Event::Archive);
                        *archive_path.borrow_mut() = Some(b.to_owned());
                        if action == 1 {
                            fs::copy(a, b)?;
                        }
                        if action == 2 {
                            fs::rename(a, b)?;
                        }
                        if corrupt {
                            f.corrupt(3);
                        }
                        *after.borrow_mut() = Some(f.ledger());
                        if fail {
                            Err(io::Error::other("synthetic archive result"))
                        } else {
                            Ok(())
                        }
                    },
                );
                assert_eq!(calls.get(), 1);
                assert_eq!(*events.borrow(), full_trace(false));
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                if !corrupt && action == 2 {
                    assert!(result.is_ok());
                    f.done(before);
                    writable();
                    return;
                }
                assert!(result.is_err());
                drop(hook);
                if corrupt {
                    blocked(&mut f);
                } else {
                    writable();
                    let pending = fs::read(f.file(PENDING)).unwrap();
                    assert_eq!(pending, f.raw);
                    if action == 1 {
                        assert_eq!(
                            fs::read(archive_path.borrow().as_ref().unwrap()).unwrap(),
                            f.raw
                        );
                    }
                    let retry_before = f.ledger();
                    f.recover().unwrap();
                    assert!(!f.file(PENDING).exists());
                    assert_eq!(f.archives().len(), if action == 1 { 2 } else { 1 });
                    for p in f.archives() {
                        assert_eq!(fs::read(p).unwrap(), f.raw);
                    }
                    let after_retry = f.ledger();
                    let mut expected_retry = retry_before.clone();
                    expected_retry.remove(Path::new("host/pending-material-commit.json"));
                    let mut added = 0;
                    for archive in f.archives() {
                        let relative = archive.strip_prefix(&f.temp.0).unwrap().to_owned();
                        if !expected_retry.contains_key(&relative) {
                            added += 1;
                            expected_retry.insert(relative, Entry::File(f.raw.clone()));
                        }
                    }
                    assert_eq!(added, 1);
                    assert_eq!(
                        after_retry, expected_retry,
                        "retry permits exactly one additional archive"
                    );
                    commit::recover(f.path()).unwrap();
                    assert_eq!(f.ledger(), after_retry);
                    for (path, bytes) in retry_before {
                        if path != Path::new("host/pending-material-commit.json") {
                            assert_eq!(after_retry.get(&path), Some(&bytes));
                        }
                    }
                }
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r211_unknown_metadata_pending_and_archive_are_never_repaired() {
        isolated(
            "r211_unknown_metadata_pending_and_archive_are_never_repaired",
            12,
            |mode| {
                let mut f = F::new(false, 0);
                let after = RefCell::new(None);
                let writes = Cell::new(0);
                let archives = Cell::new(0);
                let held = RefCell::new(None);
                let denied = Cell::new(None);
                let result = f.io(
                    DEFAULT_LIMITS,
                    &NoProgressFaults,
                    |path, bytes| {
                        let n = writes.get();
                        writes.set(n + 1);
                        atomic_write(path, bytes)?;
                        if mode < 6 && n == 0 {
                            match mode {
                                0 => fs::write(path, b"third metadata").unwrap(),
                                1 => fs::remove_file(path).unwrap(),
                                2 => fs::write(f.file(PENDING), b"third pending").unwrap(),
                                3 => fs::remove_file(f.file(PENDING)).unwrap(),
                                4 => {
                                    *after.borrow_mut() = Some(f.ledger());
                                    let file = fs::OpenOptions::new()
                                        .read(true)
                                        .share_mode(0)
                                        .open(path)
                                        .unwrap();
                                    denied.set(fs::read(path).unwrap_err().raw_os_error());
                                    *held.borrow_mut() = Some(file);
                                }
                                _ => {
                                    *after.borrow_mut() = Some(f.ledger());
                                    let p = f.file(PENDING);
                                    let file = fs::OpenOptions::new()
                                        .read(true)
                                        .share_mode(0)
                                        .open(&p)
                                        .unwrap();
                                    denied.set(fs::read(p).unwrap_err().raw_os_error());
                                    *held.borrow_mut() = Some(file);
                                }
                            }
                            if mode < 4 {
                                *after.borrow_mut() = Some(f.ledger());
                            }
                            return Err("synthetic unknown write".into());
                        }
                        Ok(())
                    },
                    |a, b| {
                        archives.set(archives.get() + 1);
                        match mode {
                            6 => {
                                fs::rename(a, b)?;
                                fs::write(b, b"third archive")?;
                            }
                            7 => {
                                fs::remove_file(a)?;
                            }
                            8 => {
                                fs::rename(a, b)?;
                                fs::write(f.file("progress.json"), b"third progress")?;
                            }
                            9 => {
                                fs::write(b, b"third archive with pending")?;
                            }
                            10 => {
                                fs::rename(a, b)?;
                                *after.borrow_mut() = Some(f.ledger());
                                let file =
                                    fs::OpenOptions::new().read(true).share_mode(0).open(b)?;
                                denied.set(fs::read(b).unwrap_err().raw_os_error());
                                *held.borrow_mut() = Some(file);
                            }
                            _ => {
                                fs::rename(a, b)?;
                                fs::write(a, b"third pending recreated")?;
                            }
                        }
                        if mode != 10 {
                            *after.borrow_mut() = Some(f.ledger());
                        }
                        Err(io::Error::other("synthetic unknown archive"))
                    },
                );
                drop(held.borrow_mut().take());
                assert_eq!(writes.get(), if mode < 6 { 1 } else { 2 });
                assert_eq!(archives.get(), usize::from(mode >= 6));
                assert!(result.is_err());
                if [4, 5, 10].contains(&mode) {
                    assert_eq!(denied.get(), Some(32), "real sharing violation reached");
                }
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                blocked(&mut f);
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r212_migration_conflict_and_real_read_denial_do_not_publish_metadata() {
        isolated(
            "r212_migration_conflict_and_real_read_denial_do_not_publish_metadata",
            3,
            |mode| {
                let f = F::new(true, 0);
                fs::create_dir(f.file("backups")).unwrap();
                let path = f.temp.0.join(f.migration_rel());
                fs::write(
                    &path,
                    if mode == 0 {
                        b"different migration".as_slice()
                    } else {
                        V1.as_bytes()
                    },
                )
                .unwrap();
                let before = f.ledger();
                let held = if mode == 1 {
                    let file = fs::OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(&path)
                        .unwrap();
                    assert_eq!(fs::read(&path).unwrap_err().raw_os_error(), Some(32));
                    Some(file)
                } else {
                    None
                };
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    if mode == 2 && p == CP::BeforeMigrationBackup {
                        fs::remove_file(&path).unwrap();
                    }
                    Ok(())
                });
                let result = traced(&f, &hook, &events);
                drop(held);
                assert!(result.is_err());
                assert!(events
                    .borrow()
                    .iter()
                    .all(|e| matches!(e, Event::Fault(CP::BeforeMigrationBackup))));
                let mut expected = before;
                if mode == 2 {
                    expected.remove(&f.migration_rel());
                    assert_eq!(*events.borrow(), [Event::Fault(CP::BeforeMigrationBackup)]);
                }
                assert_eq!(f.ledger(), expected);
                writable();
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r213_migration_error_rechecks_corruption_before_return_and_preserves_backup_delta() {
        isolated(
            "r213_migration_error_rechecks_corruption_before_return_and_preserves_backup_delta",
            2,
            |mode| {
                let mut f = F::new(true, 0);
                let events = RefCell::new(vec![]);
                let after = RefCell::new(None);
                let path = f.temp.0.join(f.migration_rel());
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    if p == CP::BeforeMigrationBackup {
                        fs::create_dir(f.file("backups")).unwrap();
                        fs::write(&path, b"injected conflicting migration backup").unwrap();
                        f.corrupt(3);
                        *after.borrow_mut() = Some(f.ledger());
                        if mode == 1 {
                            return Err(ProgressFaultError::Io);
                        }
                    }
                    Ok(())
                });
                assert!(traced(&f, &hook, &events).is_err());
                assert_eq!(*events.borrow(), [Event::Fault(CP::BeforeMigrationBackup)]);
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                drop(hook);
                blocked(&mut f);
            },
        );
    }
    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r214_after_deck_pending_change_blocks_even_when_fault_returns_err() {
        isolated(
            "r214_after_deck_pending_change_blocks_even_when_fault_returns_err",
            2,
            |mode| {
                let mut f = F::new(true, 0);
                let events = RefCell::new(vec![]);
                let after = RefCell::new(None);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    if p == CP::AfterDeck {
                        fs::write(f.file(PENDING), b"injected third pending").unwrap();
                        *after.borrow_mut() = Some(f.ledger());
                        if mode == 1 {
                            return Err(ProgressFaultError::Io);
                        }
                    }
                    Ok(())
                });
                assert!(traced(&f, &hook, &events).is_err());
                let full = full_trace(true);
                let end = full
                    .iter()
                    .position(|e| *e == Event::Fault(CP::AfterDeck))
                    .unwrap()
                    + 1;
                assert_eq!(*events.borrow(), full[..end]);
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                assert_eq!(
                    fs::read(f.temp.0.join(f.migration_rel())).unwrap(),
                    V1.as_bytes()
                );
                drop(hook);
                blocked(&mut f);
            },
        );
    }
    #[cfg(feature = "early-trial")]
    #[test]
    fn r215_early_trial_preflight_and_direct_recover_refuse_special_even_all_none() {
        isolated(
            "r215_early_trial_preflight_and_direct_recover_refuse_special_even_all_none",
            4,
            |mode| {
                let mut f = F::new(false, 0);
                if mode < 2 {
                    f.old = Some(progress(None, "old"));
                    f.next = progress(None, "next");
                    f.proof = RestoreProof {
                        base: None,
                        incoming: None,
                        next: None,
                    };
                    f.seed(0, true, false);
                }
                let before = f.ledger();
                if mode % 2 == 0 {
                    assert!(commit::check_early_trial_recovery(f.path()).is_err());
                } else {
                    assert!(commit::recover(f.path()).is_err());
                }
                assert_eq!(f.ledger(), before);
                writable();
            },
        );
    }
    #[cfg(feature = "early-trial")]
    #[test]
    fn r216_early_trial_preflight_keeps_old_array_object_compatibility_and_rejects_mixed() {
        isolated(
            "r216_early_trial_preflight_keeps_old_array_object_compatibility_and_rejects_mixed",
            4,
            |mode| {
                let mut f = F::new(false, 0);
                f.old = Some(V1.into());
                f.next = V1.replace("old", "next");
                f.seed(0, false, mode % 2 == 1);
                if mode >= 2 {
                    f.raw = if mode == 2 {
                        let tx = f.transaction_raw(false);
                        format!("{{\"kind\":null,{}", &tx[1..]).into_bytes()
                    } else {
                        br#"[null,null,"deck"]"#.to_vec()
                    };
                    fs::write(f.file(PENDING), &f.raw).unwrap();
                }
                let before = f.ledger();
                assert_eq!(
                    commit::check_early_trial_recovery(f.path()).is_ok(),
                    mode < 2
                );
                assert_eq!(f.ledger(), before);
                writable();
            },
        );
    }

    #[test]
    fn r217_legacy_v1_to_v2_object_array_keep_migration_and_replay_order() {
        isolated(
            "r217_legacy_v1_to_v2_object_array_keep_migration_and_replay_order",
            2,
            |mode| {
                let mut f = F::new(true, 0);
                f.next = progress(None, "next");
                f.seed(3, false, mode == 1);
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                traced(&f, &hook, &events).unwrap();
                assert_eq!(*events.borrow(), full_trace(true));
                f.done(before);
                writable();
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r218_archive_prepare_failure_rechecks_authority_without_additional_effects() {
        isolated(
            "r218_archive_prepare_failure_rechecks_authority_without_additional_effects",
            4,
            |mode| {
                let mut f = F::new(false, 0);
                let before = f.ledger();
                let corrupt = mode >= 2;
                let fail = mode % 2 == 1;
                let after = RefCell::new(None);
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    if p == CP::BeforeMaterialFinish {
                        fs::write(
                            f.file("backups"),
                            b"injected file prevents archive directory",
                        )
                        .unwrap();
                        if corrupt {
                            f.corrupt(3);
                        }
                        *after.borrow_mut() = Some(f.ledger());
                        if fail {
                            return Err(ProgressFaultError::Io);
                        }
                    }
                    Ok(())
                });
                let result = traced(&f, &hook, &events);
                assert!(
                    after.borrow().is_some(),
                    "prepare failure injection reached"
                );
                assert!(result.is_err());
                let full = full_trace(false);
                let end = full
                    .iter()
                    .position(|e| *e == Event::Fault(CP::BeforeMaterialFinish))
                    .unwrap()
                    + 1;
                assert_eq!(*events.borrow(), full[..end]);
                assert_eq!(f.ledger(), after.borrow().clone().unwrap());
                drop(hook);
                if corrupt {
                    blocked(&mut f);
                } else {
                    writable();
                    fs::remove_file(f.file("backups")).unwrap();
                    f.recover().unwrap();
                    f.done(before);
                }
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r219_replay_enforces_each_old_new_field_limit_before_migration() {
        isolated(
            "r219_replay_enforces_each_old_new_field_limit_before_migration",
            4,
            |field| {
                let mut f = F::new(true, 0);
                if field == 2 {
                    f.old = Some(format!("{V1}{}", " ".repeat(f.next.len())));
                    f.seed(0, true, false);
                }
                if field == 0 {
                    let old = "x".repeat(f.deck.len() + 1);
                    f.raw = String::from_utf8(f.raw.clone())
                        .unwrap()
                        .replacen(&q(OLD_DECK), &q(&old), 1)
                        .into_bytes();
                    fs::write(f.file("custom.tsv"), old).unwrap();
                    fs::write(f.file(PENDING), &f.raw).unwrap();
                }
                let old_deck = fs::read(f.file("custom.tsv")).unwrap();
                let exact = Limits {
                    deck: old_deck.len().max(f.deck.len()) as u64,
                    progress: f.old.as_ref().unwrap().len().max(f.next.len()) as u64,
                    intent: f.raw.len() as u64,
                };
                let mut small = exact;
                if field < 2 {
                    small.deck -= 1;
                } else {
                    small.progress -= 1;
                }
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                assert!(f
                    .io(
                        small,
                        &hook,
                        |_, _| {
                            events.borrow_mut().push(Event::Write("unexpected".into()));
                            Ok(())
                        },
                        |_, _| {
                            events.borrow_mut().push(Event::Archive);
                            Ok(())
                        }
                    )
                    .is_err());
                assert!(events.borrow().is_empty());
                assert_eq!(f.ledger(), before);
                writable();
                f.io(exact, &NoProgressFaults, atomic_write, |a, b| {
                    fs::rename(a, b)
                })
                .unwrap();
                f.done(before);
            },
        );
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn r220_equal_old_new_metadata_prefers_new_even_with_no_write_ok() {
        isolated(
            "r220_equal_old_new_metadata_prefers_new_even_with_no_write_ok",
            1,
            |_| {
                let mut f = F::new(false, 0);
                f.old = Some(f.next.clone());
                f.proof.base = f.proof.next.clone();
                f.proof.incoming = None;
                f.seed(0, true, false);
                f.raw = String::from_utf8(f.raw.clone())
                    .unwrap()
                    .replacen(&q(OLD_DECK), &q(&f.deck), 1)
                    .into_bytes();
                fs::write(f.file("custom.tsv"), &f.deck).unwrap();
                fs::write(f.file(PENDING), &f.raw).unwrap();
                let before = f.ledger();
                let events = RefCell::new(vec![]);
                let hook = Hook(|p| {
                    events.borrow_mut().push(Event::Fault(p));
                    Ok(())
                });
                f.io(
                    DEFAULT_LIMITS,
                    &hook,
                    |p, _| {
                        events.borrow_mut().push(Event::Write(
                            p.file_name().unwrap().to_string_lossy().into(),
                        ));
                        Ok(())
                    },
                    |a, b| {
                        events.borrow_mut().push(Event::Archive);
                        fs::rename(a, b)
                    },
                )
                .unwrap();
                assert_eq!(*events.borrow(), full_trace(false));
                f.done(before);
                writable();
            },
        );
    }

    // AH-AC15/16, I3-R3: real capture tokens and publication evidence under one guard.
    #[cfg(test)]
    mod i3_r3_tests {
        use super::*;
        #[cfg(not(feature = "early-trial"))]
        use crate::store::ProgressGateError;
        use crate::store::{NoProgressFaults, Progress};
        #[cfg(not(feature = "early-trial"))]
        use std::cell::Cell;

        fn scenario(name: &str, count: usize, body: impl Fn(usize)) {
            isolated(&format!("i3_r3_tests::{name}"), count, |index| {
                // The reused child collector forwards R2-prefixed diagnostic lines.
                eprintln!("R2 R3 case={name} index={index} author-fixture-start");
                body(index);
                eprintln!("R2 R3 case={name} index={index} independent-oracles-complete");
            });
        }
        fn clean(migrate: bool) -> F {
            let f = F::new(migrate, 0);
            fs::remove_file(f.file(PENDING)).expect("FIXTURE_FAILURE remove seeded pending");
            f
        }
        fn proposed(f: &F) -> Progress {
            let p: Progress = serde_json::from_str(&f.next).expect("FIXTURE_FAILURE candidate");
            p.validate().expect("FIXTURE_FAILURE candidate validation");
            p
        }
        #[cfg(not(feature = "early-trial"))]
        fn expected_raw(f: &F, candidate: &Progress) -> Vec<u8> {
            // Handwritten envelope layout, not the production encoder or union planner.
            // Old bytes come from the fixture's independently fixed snapshot.
            let old_deck = match fs::read(f.file("custom.tsv")) {
                Ok(bytes) => {
                    Some(String::from_utf8(bytes).expect("FIXTURE_FAILURE old deck UTF-8"))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => panic!("FIXTURE_FAILURE cannot read old deck: {error}"),
            };
            format!("{{\"version\":2,\"kind\":\"history_restore\",\"transaction\":{{\"old_deck\":{},\"old_progress\":{},\"deck\":{},\"progress\":{}}},\"history\":{{\"base\":{},\"incoming\":{},\"next\":{}}}}}",
                serde_json::to_string(&old_deck).unwrap(), serde_json::to_string(&f.old).unwrap(), q(&f.deck),
                q(&serde_json::to_string_pretty(candidate).unwrap()), serde_json::to_string(&f.proof.base).unwrap(),
                serde_json::to_string(&f.proof.incoming).unwrap(), serde_json::to_string(&candidate.audio_history).unwrap()).into_bytes()
        }
        #[cfg(not(feature = "early-trial"))]
        fn finished(f: &F, candidate: &Progress, raw: &[u8], mut expected: Ledger) {
            expected.insert(
                "host/custom.tsv".into(),
                Entry::File(f.deck.as_bytes().to_vec()),
            );
            let saved = serde_json::to_vec_pretty(candidate).unwrap();
            expected.insert("host/progress.json".into(), Entry::File(saved.clone()));
            expected.remove(Path::new("host/pending-material-commit.json"));
            expected.insert("host/backups".into(), Entry::Directory);
            if f.migrate {
                f.migrated(&mut expected);
            }
            let archives = f.archives();
            assert_eq!(
                archives.len(),
                1,
                "one exact published envelope is archived"
            );
            assert_eq!(fs::read(&archives[0]).unwrap(), raw);
            expected.insert(
                archives[0].strip_prefix(&f.temp.0).unwrap().into(),
                Entry::File(raw.to_vec()),
            );
            assert_eq!(
                f.ledger(),
                expected,
                "no repairs, new history objects, or neighboring writes"
            );
            let actual: Progress =
                serde_json::from_slice(&fs::read(f.file("progress.json")).unwrap()).unwrap();
            assert_eq!(serde_json::to_vec_pretty(&actual).unwrap(), saved);
        }
        #[cfg(not(feature = "early-trial"))]
        fn points(migrate: bool) -> Vec<CP> {
            let mut v = vec![];
            if migrate {
                v.extend([CP::BeforeMigrationBackup, CP::AfterMigrationBackup]);
            }
            v.extend([CP::BeforeMaterialIntent, CP::AfterMaterialIntent]);
            // Replay verifies the original v1 backup again; these are distinct calls.
            if migrate {
                v.extend([CP::BeforeMigrationBackup, CP::AfterMigrationBackup]);
            }
            v.extend([
                CP::BeforeDeck,
                CP::AfterDeck,
                CP::BeforeMaterialProgress,
                CP::AfterMaterialProgress,
                CP::BeforeMaterialFinish,
                CP::AfterMaterialFinish,
            ]);
            v
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r301_capture_is_read_only_and_none_requires_actual_absence() {
            scenario(
                "r301_capture_is_read_only_and_none_requires_actual_absence",
                5,
                |mode| {
                    let mut f = clean(mode == 1);
                    match mode {
                        2 | 4 => {
                            fs::remove_file(f.file("progress.json")).unwrap();
                            f.old = None;
                            f.proof.base = None;
                        }
                        3 => {
                            f.old = Some(progress(None, "root absent"));
                            f.proof.base = None;
                            fs::write(f.file("progress.json"), f.old.as_ref().unwrap()).unwrap();
                        }
                        _ => {}
                    }
                    if mode == 4 {
                        fs::remove_file(f.file("custom.tsv")).unwrap();
                    }
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = if mode == 0 {
                        capture_restore_base_with_limits(
                            &f.storage,
                            &guard,
                            Limits {
                                deck: OLD_DECK.len() as u64,
                                progress: f.old.as_ref().unwrap().len() as u64,
                                intent: DEFAULT_LIMITS.intent,
                            },
                        )
                    } else {
                        capture_restore_base_under_guard(&f.storage, &guard)
                    }
                    .expect("capture valid real host, including exact byte caps");
                    assert_eq!(base.history_root(), f.proof.base.as_ref());
                    assert_eq!(f.ledger(), before);
                    assert_eq!(
                        acquire_progress_write().map(drop),
                        Err(ProgressGateError::Reentrant)
                    );
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r302_capture_rejects_pending_bad_metadata_and_unverified_closure() {
            scenario(
                "r302_capture_rejects_pending_bad_metadata_and_unverified_closure",
                15,
                |mode| {
                    let f = clean(false);
                    let mut limits = DEFAULT_LIMITS;
                    match mode {
                        0 => fs::write(f.file(PENDING), &f.raw).unwrap(),
                        1 => fs::write(f.file(PENDING), b"bad pending").unwrap(),
                        2 => fs::create_dir(f.file(PENDING)).unwrap(),
                        3 => fs::write(f.file("custom.tsv"), [0xff]).unwrap(),
                        4 => {
                            fs::remove_file(f.file("custom.tsv")).unwrap();
                            fs::create_dir(f.file("custom.tsv")).unwrap();
                        }
                        5 => limits.deck = OLD_DECK.len() as u64 - 1,
                        6 => fs::write(f.file("progress.json"), [0xff]).unwrap(),
                        7 => fs::write(f.file("progress.json"), b"{\"version\":2}").unwrap(),
                        8 => {
                            fs::remove_file(f.file("progress.json")).unwrap();
                            fs::create_dir(f.file("progress.json")).unwrap();
                        }
                        9 => limits.progress = f.old.as_ref().unwrap().len() as u64 - 1,
                        10 => {
                            fs::remove_file(f.object(f.proof.base.as_ref().unwrap().as_blob()))
                                .unwrap();
                        }
                        11 => {
                            f.corrupt(0);
                        }
                        12 => {
                            fs::remove_file(f.object(&f.original)).unwrap();
                        }
                        13 => fs::write(f.file("progress.json"), b"null").unwrap(),
                        _ => fs::write(f.file("progress.json"), b"").unwrap(),
                    }
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    assert!(
                        capture_restore_base_with_limits(&f.storage, &guard, limits).is_err(),
                        "capture mode={mode}"
                    );
                    assert_eq!(
                        f.ledger(),
                        before,
                        "capture must not recover, normalize or repair"
                    );
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r303_capture_save_preserves_union_nonhistory_and_exact_archive() {
            scenario(
                "r303_capture_save_preserves_union_nonhistory_and_exact_archive",
                6,
                |mode| {
                    let mut f = clean(mode == 1);
                    if mode == 2 || mode == 5 {
                        fs::remove_file(f.file("progress.json")).unwrap();
                        f.old = None;
                        f.proof.base = None;
                        f.proof.next = f.proof.incoming.clone();
                    }
                    if mode == 3 {
                        f.proof.incoming = None;
                        f.proof.next = f.proof.base.clone();
                    }
                    if mode == 4 {
                        f.old = Some(progress(None, "old without history"));
                        fs::write(f.file("progress.json"), f.old.as_ref().unwrap()).unwrap();
                        f.proof.base = None;
                        f.proof.incoming = None;
                        f.proof.next = None;
                    }
                    if mode == 5 {
                        fs::remove_file(f.file("custom.tsv")).unwrap();
                    }
                    let mut candidate = proposed(&f);
                    candidate.audio_history = f.proof.next.clone();
                    candidate
                        .japanese_drafts
                        .insert("R3".into(), "保持\n\"日本語\\escape\u{1}".into());
                    let raw = expected_raw(&f, &candidate);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let result = save_history_restore_under_guard(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                    )
                    .unwrap();
                    assert_eq!(
                        serde_json::to_vec_pretty(&result).unwrap(),
                        serde_json::to_vec_pretty(&candidate).unwrap()
                    );
                    finished(&f, &candidate, &raw, before.clone());
                    assert!(
                        save_history_restore_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref()
                        )
                        .is_err(),
                        "old token cannot rebase after success"
                    );
                    finished(&f, &candidate, &raw, before);
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r304_save_rejects_exact_cas_drift_and_pending_without_rebase() {
            scenario(
                "r304_save_rejects_exact_cas_drift_and_pending_without_rebase",
                10,
                |mode| {
                    let mut f = clean(false);
                    if mode == 8 {
                        fs::remove_file(f.file("progress.json")).unwrap();
                        f.old = None;
                        f.proof.base = None;
                    }
                    if mode == 9 {
                        fs::remove_file(f.file("custom.tsv")).unwrap();
                    }
                    let mut candidate = proposed(&f);
                    if mode == 8 {
                        // Keep authority valid for the captured missing base so
                        // only the newly appeared old Progress causes refusal.
                        candidate.audio_history = f.proof.incoming.clone();
                    }
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    match mode {
                        0 => fs::write(
                            f.file("progress.json"),
                            progress(f.proof.base.as_ref(), "changed nonhistory"),
                        )
                        .unwrap(),
                        1 => fs::write(
                            f.file("progress.json"),
                            format!("{}\n", f.old.as_ref().unwrap()),
                        )
                        .unwrap(),
                        2 => fs::write(
                            f.file("progress.json"),
                            progress(f.proof.incoming.as_ref(), "changed root"),
                        )
                        .unwrap(),
                        3 => fs::remove_file(f.file("progress.json")).unwrap(),
                        4 => fs::write(f.file("custom.tsv"), "changed old deck").unwrap(),
                        5 => fs::remove_file(f.file("custom.tsv")).unwrap(),
                        6 => fs::write(f.file(PENDING), &f.raw).unwrap(),
                        7 => fs::create_dir(f.file(PENDING)).unwrap(),
                        8 => {
                            fs::write(f.file("progress.json"), progress(None, "appeared")).unwrap()
                        }
                        _ => fs::write(f.file("custom.tsv"), b"").unwrap(),
                    }
                    let injected = f.ledger();
                    let called = Cell::new(0);
                    let hook = Hook(|_| {
                        called.set(called.get() + 1);
                        Ok(())
                    });
                    let result = save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        |_, _| panic!("publication after failed CAS"),
                    );
                    assert!(result.is_err());
                    assert_eq!(called.get(), 0);
                    assert_eq!(f.ledger(), injected);
                    assert!(guard.ensure_writable().is_ok());
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r305_save_validates_candidate_authority_and_local_objects_before_effects() {
            scenario(
                "r305_save_validates_candidate_authority_and_local_objects_before_effects",
                9,
                |mode| {
                    let f = clean(false);
                    let mut candidate = proposed(&f);
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let mut deck = f.deck.as_str();
                    let mut incoming = f.proof.incoming.as_ref();
                    match mode {
                        0 => candidate.settings.speech_volume = 2.0,
                        1 => deck = "not a valid deck",
                        2 => candidate.audio_history = f.proof.base.clone(),
                        3 => candidate.audio_history = None,
                        4 => incoming = None,
                        5 => {
                            f.corrupt(0);
                        }
                        6 => {
                            f.corrupt(1);
                        }
                        7 => {
                            fs::remove_file(f.object(f.proof.next.as_ref().unwrap().as_blob()))
                                .unwrap();
                        }
                        _ => {
                            f.corrupt(3);
                        }
                    }
                    let injected = f.ledger();
                    let count = Cell::new(0);
                    let hook = Hook(|_| {
                        count.set(count.get() + 1);
                        Ok(())
                    });
                    assert!(save_history_restore_with_publisher(
                        &base,
                        deck,
                        &candidate,
                        incoming,
                        DEFAULT_LIMITS,
                        &hook,
                        |_, _| panic!("invalid candidate reached publisher")
                    )
                    .is_err());
                    assert_eq!(count.get(), 0);
                    assert_eq!(f.ledger(), injected);
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r306_exact_utf8_field_and_escaped_envelope_limits_precede_migration() {
            scenario(
                "r306_exact_utf8_field_and_escaped_envelope_limits_precede_migration",
                10,
                |mode| {
                    let field = mode / 2;
                    let over = mode % 2 == 1;
                    let mut f = clean(true);
                    let mut candidate = proposed(&f);
                    candidate
                        .japanese_drafts
                        .insert("limit".into(), "日本\n\"\\\u{1}".repeat(40));
                    if field == 0 {
                        fs::write(f.file("custom.tsv"), "旧\"\n".repeat(f.deck.len())).unwrap();
                    }
                    if field == 2 {
                        let mut old = f.old.clone().unwrap();
                        old.push_str(
                            &" ".repeat(serde_json::to_vec_pretty(&candidate).unwrap().len() + 1),
                        );
                        fs::write(f.file("progress.json"), &old).unwrap();
                        f.old = Some(old);
                    }
                    let raw = expected_raw(&f, &candidate);
                    let old_deck = fs::read(f.file("custom.tsv")).unwrap().len() as u64;
                    let old_progress = f.old.as_ref().unwrap().len() as u64;
                    let new_progress = serde_json::to_vec_pretty(&candidate).unwrap().len() as u64;
                    let mut limits = DEFAULT_LIMITS;
                    let cap = match field {
                        0 => old_deck,
                        1 => f.deck.len() as u64,
                        2 => old_progress,
                        3 => new_progress,
                        _ => raw.len() as u64,
                    } - u64::from(over);
                    match field {
                        0 | 1 => limits.deck = cap,
                        2 | 3 => limits.progress = cap,
                        _ => limits.intent = cap,
                    }
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    // Capture has its own bounds; the test isolates save's old/new checks.
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let seen = RefCell::new(vec![]);
                    let hook = Hook(|p| {
                        seen.borrow_mut().push(p);
                        Ok(())
                    });
                    let published = Cell::new(0);
                    let result = save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        limits,
                        &hook,
                        |p, b| {
                            published.set(published.get() + 1);
                            assert_eq!(b, raw);
                            atomic_write(p, b)
                        },
                    );
                    if over {
                        assert!(result.is_err());
                        assert_eq!(published.get(), 0);
                        assert!(seen.borrow().is_empty());
                        assert_eq!(f.ledger(), before);
                    } else {
                        assert!(result.is_ok());
                        assert_eq!(published.get(), 1);
                        assert_eq!(*seen.borrow(), points(true));
                        finished(&f, &candidate, &raw, before);
                    }
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r307_before_intent_rechecks_cas_pending_closure_and_guard() {
            scenario(
                "r307_before_intent_rechecks_cas_pending_closure_and_guard",
                14,
                |mode| {
                    let mutation = mode % 7;
                    let migrate = mode >= 7;
                    let mut f = clean(migrate);
                    let candidate = proposed(&f);
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let seen = RefCell::new(vec![]);
                    let injected = RefCell::new(None);
                    let hook =
                        Hook(|p| {
                            seen.borrow_mut().push(p);
                            if p == CP::BeforeMaterialIntent {
                                match mutation {
                                    0 => fs::write(
                                        f.file("progress.json"),
                                        format!("{}\n", f.old.as_ref().unwrap()),
                                    )
                                    .unwrap(),
                                    1 => fs::write(f.file("custom.tsv"), b"author changed deck")
                                        .unwrap(),
                                    2 => fs::write(f.file(PENDING), b"author competing pending")
                                        .unwrap(),
                                    3 => {
                                        f.corrupt(1);
                                    }
                                    4 => {
                                        f.corrupt(2);
                                    }
                                    5 => guard.block_writes(),
                                    _ => {}
                                }
                                *injected.borrow_mut() = Some(f.ledger());
                                if mutation == 6 {
                                    return Err(ProgressFaultError::Io);
                                }
                            }
                            Ok(())
                        });
                    assert!(save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        |_, _| panic!("changed prepublication snapshot reached publisher")
                    )
                    .is_err());
                    let all = points(migrate);
                    let end = all
                        .iter()
                        .position(|p| *p == CP::BeforeMaterialIntent)
                        .unwrap()
                        + 1;
                    assert_eq!(*seen.borrow(), all[..end]);
                    assert_eq!(
                        f.ledger(),
                        injected
                            .borrow()
                            .clone()
                            .expect("BeforeMaterialIntent reached")
                    );
                    if migrate {
                        assert_eq!(
                            fs::read(f.temp.0.join(f.migration_rel())).unwrap(),
                            f.old.as_ref().unwrap().as_bytes()
                        );
                    }
                    drop(hook);
                    drop(base);
                    drop(guard);
                    if mutation == 5 {
                        blocked(&mut f);
                    } else {
                        writable();
                    }
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r308_publisher_status_is_checked_against_actual_pending_and_old_bytes() {
            scenario(
                "r308_publisher_status_is_checked_against_actual_pending_and_old_bytes",
                16,
                |mode| {
                    let action = mode / 2;
                    let fail = mode % 2 == 1;
                    let mut f = clean(false);
                    let candidate = proposed(&f);
                    let raw = expected_raw(&f, &candidate);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let events = RefCell::new(vec![]);
                    let injected = RefCell::new(None);
                    let calls = Cell::new(0);
                    let hook = Hook(|p| {
                        events.borrow_mut().push(p);
                        Ok(())
                    });
                    let result = save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        |p, b| {
                            calls.set(calls.get() + 1);
                            assert_eq!(p, f.file(PENDING));
                            assert_eq!(b, raw);
                            match action {
                                0 => {}
                                1 => atomic_write(p, b).unwrap(),
                                2 => fs::write(p, b"third pending").unwrap(),
                                3 => fs::create_dir(p).unwrap(),
                                4 => {
                                    atomic_write(p, b).unwrap();
                                    fs::write(f.file("custom.tsv"), b"third deck").unwrap();
                                }
                                5 => {
                                    atomic_write(p, b).unwrap();
                                    fs::remove_file(f.file("progress.json")).unwrap();
                                }
                                6 => {
                                    atomic_write(p, b).unwrap();
                                    fs::write(f.file("custom.tsv"), &f.deck).unwrap();
                                }
                                _ => {
                                    atomic_write(p, b).unwrap();
                                    fs::write(
                                        f.file("progress.json"),
                                        serde_json::to_vec_pretty(&candidate).unwrap(),
                                    )
                                    .unwrap();
                                }
                            }
                            *injected.borrow_mut() = Some(f.ledger());
                            if fail {
                                Err("author publisher Err".into())
                            } else {
                                Ok(())
                            }
                        },
                    );
                    assert_eq!(calls.get(), 1);
                    assert!(
                        events.borrow().contains(&CP::AfterMaterialIntent),
                        "After runs even publisher Err"
                    );
                    if action == 1 {
                        assert!(result.is_ok());
                        assert_eq!(*events.borrow(), points(false));
                        finished(&f, &candidate, &raw, before);
                    } else {
                        assert!(result.is_err());
                        assert_eq!(
                            *events.borrow(),
                            [CP::BeforeMaterialIntent, CP::AfterMaterialIntent]
                        );
                        assert_eq!(f.ledger(), injected.borrow().clone().unwrap());
                    }
                    drop(hook);
                    drop(base);
                    drop(guard);
                    if action >= 2 {
                        blocked(&mut f);
                    } else {
                        writable();
                    }
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r309_after_intent_rechecks_all_closures_before_fault_result() {
            scenario(
                "r309_after_intent_rechecks_all_closures_before_fault_result",
                24,
                |mode| {
                    // clean Ok/Err and each of base/incoming/next/original corruption
                    // Ok/Err; plus absent publication controls, with publisher Ok/Err.
                    let variant = mode / 2;
                    let publish_err = mode % 2 == 1;
                    let fail = variant % 2 == 1;
                    let target = variant / 2;
                    let mut f = clean(false);
                    let candidate = proposed(&f);
                    let raw = expected_raw(&f, &candidate);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let events = RefCell::new(vec![]);
                    let injected = RefCell::new(None);
                    let hook = Hook(|p| {
                        events.borrow_mut().push(p);
                        if p == CP::AfterMaterialIntent {
                            if (1..=4).contains(&target) {
                                f.corrupt(target - 1);
                            }
                            *injected.borrow_mut() = Some(f.ledger());
                            if fail {
                                return Err(ProgressFaultError::Io);
                            }
                        }
                        Ok(())
                    });
                    let result = save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        |p, b| {
                            assert_eq!(b, raw);
                            if target != 5 {
                                atomic_write(p, b).unwrap();
                            }
                            if publish_err {
                                Err("author post-publication Err".into())
                            } else {
                                Ok(())
                            }
                        },
                    );
                    if target == 0 && !fail {
                        assert!(result.is_ok());
                        assert_eq!(*events.borrow(), points(false));
                        finished(&f, &candidate, &raw, before.clone());
                    } else {
                        assert!(result.is_err());
                        assert_eq!(
                            *events.borrow(),
                            [CP::BeforeMaterialIntent, CP::AfterMaterialIntent]
                        );
                        assert_eq!(
                            f.ledger(),
                            injected
                                .borrow()
                                .clone()
                                .expect("AfterMaterialIntent reached")
                        );
                    }
                    drop(hook);
                    if (1..=4).contains(&target) {
                        let held = f.ledger();
                        assert!(save_history_restore_with_publisher(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                            DEFAULT_LIMITS,
                            &NoProgressFaults,
                            |_, _| panic!("blocked token reused")
                        )
                        .is_err());
                        assert_eq!(f.ledger(), held);
                    }
                    drop(base);
                    drop(guard);
                    if (1..=4).contains(&target) {
                        blocked(&mut f);
                    } else {
                        writable();
                        if target == 0 && fail {
                            f.recover().unwrap();
                            finished(&f, &candidate, &raw, before);
                        }
                    }
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r310_save_fault_order_distinguishes_migration_retry_and_real_completion() {
            scenario(
                "r310_save_fault_order_distinguishes_migration_retry_and_real_completion",
                20,
                |mode| {
                    let migrate = mode >= 8;
                    let index = if migrate { mode - 8 } else { mode };
                    let f = clean(migrate);
                    let candidate = proposed(&f);
                    let raw = expected_raw(&f, &candidate);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let seen = RefCell::new(vec![]);
                    let at = RefCell::new(None);
                    let publication = Cell::new(0);
                    let hook = Hook(|p| {
                        seen.borrow_mut().push(p);
                        if seen.borrow().len() == index + 1 {
                            *at.borrow_mut() = Some(f.ledger());
                            return Err(ProgressFaultError::Io);
                        }
                        Ok(())
                    });
                    let result = save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        |p, b| {
                            publication.set(publication.get() + 1);
                            assert_eq!(b, raw);
                            atomic_write(p, b)
                        },
                    );
                    let full = points(migrate);
                    assert_eq!(*seen.borrow(), full[..=index]);
                    assert_eq!(
                        f.ledger(),
                        at.borrow().clone().expect("selected fault reached")
                    );
                    let intent_index = if migrate { 2 } else { 0 };
                    assert_eq!(publication.get(), usize::from(index > intent_index));
                    if index == full.len() - 1 {
                        assert!(result.is_ok());
                        finished(&f, &candidate, &raw, before.clone());
                    } else {
                        assert!(result.is_err());
                    }
                    drop(hook);
                    drop(base);
                    drop(guard);
                    writable();
                    if index > intent_index && index != full.len() - 1 {
                        f.recover().unwrap();
                        finished(&f, &candidate, &raw, before);
                    } else if index <= intent_index {
                        assert!(!f.file(PENDING).exists());
                        let retry_before = f.ledger();
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        save_history_restore_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                        )
                        .unwrap();
                        finished(&f, &candidate, &raw, retry_before);
                    }
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r311_migration_backup_conflict_is_prepublication_refusal() {
            scenario(
                "r311_migration_backup_conflict_is_prepublication_refusal",
                3,
                |mode| {
                    let f = clean(true);
                    let candidate = proposed(&f);
                    fs::create_dir(f.file("backups")).unwrap();
                    let path = f.temp.0.join(f.migration_rel());
                    match mode {
                        0 => fs::write(&path, b"third old bytes").unwrap(),
                        1 => fs::create_dir(&path).unwrap(),
                        _ => fs::write(&path, f.old.as_ref().unwrap()).unwrap(),
                    }
                    let before = f.ledger();
                    let raw = expected_raw(&f, &candidate);
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let calls = Cell::new(0);
                    let result = save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &NoProgressFaults,
                        |p, b| {
                            calls.set(calls.get() + 1);
                            atomic_write(p, b)
                        },
                    );
                    if mode == 2 {
                        assert!(result.is_ok());
                        assert_eq!(calls.get(), 1);
                        finished(&f, &candidate, &raw, before);
                    } else {
                        assert!(result.is_err());
                        assert_eq!(calls.get(), 0);
                        assert_eq!(f.ledger(), before);
                    }
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r312_published_pending_blocks_writers_without_process_block() {
            scenario(
                "r312_published_pending_blocks_writers_without_process_block",
                1,
                |_| {
                    let mut f = clean(false);
                    let candidate = proposed(&f);
                    let raw = expected_raw(&f, &candidate);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let hook = Hook(|p| {
                        if p == CP::AfterMaterialIntent {
                            Err(ProgressFaultError::Io)
                        } else {
                            Ok(())
                        }
                    });
                    assert!(save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        atomic_write
                    )
                    .is_err());
                    drop(base);
                    drop(guard);
                    writable();
                    let pending = f.ledger();
                    assert_eq!(fs::read(f.file(PENDING)).unwrap(), raw);
                    assert!(f.storage.save_progress(&candidate).is_err());
                    assert!(commit::save_progress(f.path(), &f.deck, &candidate).is_err());
                    let guard = acquire_progress_write().unwrap();
                    assert!(capture_restore_base_under_guard(&f.storage, &guard).is_err());
                    drop(guard);
                    let request = FrozenHistoryRequest::new(
                        HistoryMutation::SetTrash {
                            target: TrialTarget {
                                id: id(1),
                                expected: f.trial.clone(),
                            },
                            trashed_at: None,
                        },
                        vec![],
                    )
                    .unwrap();
                    let mut writer = HistoryWriter::new(
                        &mut f.storage,
                        &ProgressHistoryHead,
                        HistoryQuota::v1(),
                    )
                    .unwrap();
                    assert!(writer
                        .prepare(
                            OperationId::parse("22222222-2222-4222-8222-000000000003").unwrap(),
                            None,
                            &request
                        )
                        .is_err());
                    drop(writer);
                    assert_eq!(f.ledger(), pending);
                    writable();
                    f.recover().unwrap();
                    finished(&f, &candidate, &raw, before);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r313_one_guard_excludes_same_host_writer_through_capture_and_save() {
            scenario(
                "r313_one_guard_excludes_same_host_writer_through_capture_and_save",
                1,
                |_| {
                    use std::sync::mpsc;
                    let f = clean(false);
                    let candidate = proposed(&f);
                    let raw = expected_raw(&f, &candidate);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    assert_eq!(
                        acquire_progress_write().map(drop),
                        Err(ProgressGateError::Reentrant)
                    );
                    assert!(commit::save_progress(f.path(), &f.deck, &candidate).is_err());
                    let path = f.path().to_owned();
                    let deck = f.deck.clone();
                    let next = candidate.clone();
                    let (entered_tx, entered_rx) = mpsc::channel();
                    let (done_tx, done_rx) = mpsc::channel();
                    let other = thread::spawn(move || {
                        entered_tx.send(()).unwrap();
                        let result = commit::save_progress(&path, &deck, &next);
                        done_tx.send(result).unwrap();
                    });
                    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert!(matches!(
                        done_rx.recv_timeout(Duration::from_millis(100)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ));
                    save_history_restore_under_guard(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                    )
                    .unwrap();
                    finished(&f, &candidate, &raw, before);
                    assert!(matches!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
                    drop(base);
                    drop(guard);
                    let saved = done_rx
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    other.join().unwrap();
                    assert_eq!(saved.audio_history, candidate.audio_history);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r314_capture_and_existing_token_obey_block_and_poison_gates() {
            scenario(
                "r314_capture_and_existing_token_obey_block_and_poison_gates",
                2,
                |mode| {
                    let mut f = clean(false);
                    let candidate = proposed(&f);
                    let before = f.ledger();
                    if mode == 0 {
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        guard.block_writes();
                        assert!(capture_restore_base_under_guard(&f.storage, &guard).is_err());
                        assert!(save_history_restore_with_publisher(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                            DEFAULT_LIMITS,
                            &NoProgressFaults,
                            |_, _| panic!("write-block bypass")
                        )
                        .is_err());
                        assert_eq!(f.ledger(), before);
                        drop(base);
                        drop(guard);
                        blocked(&mut f);
                    } else {
                        assert!(thread::spawn(|| {
                            let _guard = acquire_progress_write().unwrap();
                            panic!("author intentionally poisons isolated gate");
                        })
                        .join()
                        .is_err());
                        assert_eq!(
                            acquire_progress_write().map(drop),
                            Err(ProgressGateError::Poisoned)
                        );
                        assert!(f.storage.save_progress(&candidate).is_err());
                        assert!(commit::save_progress(f.path(), &f.deck, &candidate).is_err());
                        assert_eq!(f.ledger(), before);
                    }
                },
            );
        }

        #[cfg(feature = "early-trial")]
        #[test]
        fn r315_early_trial_rejects_save_even_when_every_history_root_is_none() {
            scenario(
                "r315_early_trial_rejects_save_even_when_every_history_root_is_none",
                4,
                |mode| {
                    let mut f = clean(mode >= 2);
                    if mode < 2 {
                        f.old = Some(progress(None, "early no history"));
                        fs::write(f.file("progress.json"), f.old.as_ref().unwrap()).unwrap();
                    }
                    let mut candidate = proposed(&f);
                    candidate.audio_history = None;
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard)
                        .expect("root-free capture is read-only");
                    assert!(base.history_root().is_none());
                    if mode % 2 == 0 {
                        assert!(
                            save_history_restore_under_guard(&base, &f.deck, &candidate, None)
                                .is_err()
                        );
                    } else {
                        assert!(save_history_restore_with_publisher(
                            &base,
                            &f.deck,
                            &candidate,
                            None,
                            DEFAULT_LIMITS,
                            &NoProgressFaults,
                            |_, _| panic!("early trial publication")
                        )
                        .is_err());
                    }
                    assert_eq!(f.ledger(), before);
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(feature = "early-trial")]
        #[test]
        fn r316_early_trial_capture_does_not_recover_pending() {
            scenario(
                "r316_early_trial_capture_does_not_recover_pending",
                2,
                |mode| {
                    let mut f = clean(false);
                    f.old = Some(progress(None, "early pending"));
                    fs::write(f.file("progress.json"), f.old.as_ref().unwrap()).unwrap();
                    fs::write(
                        f.file(PENDING),
                        if mode == 0 { f.raw.as_slice() } else { b"bad" },
                    )
                    .unwrap();
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    assert!(capture_restore_base_under_guard(&f.storage, &guard).is_err());
                    assert_eq!(f.ledger(), before);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r317_token_uses_captured_host_and_never_borrows_another_hosts_closure() {
            scenario(
                "r317_token_uses_captured_host_and_never_borrows_another_hosts_closure",
                1,
                |_| {
                    let f = clean(false);
                    let mut candidate = proposed(&f);
                    // A real second Storage has no local history objects. Objects in the
                    // first host cannot authorize incoming roots for this captured host.
                    candidate.audio_history = f.proof.incoming.clone();
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.other, &guard).unwrap();
                    assert!(base.history_root().is_none());
                    assert!(save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &NoProgressFaults,
                        |_, _| panic!("foreign closure accepted")
                    )
                    .is_err());
                    assert_eq!(f.ledger(), before);
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r318_after_intent_snapshot_is_reread_even_when_fault_returns_err() {
            scenario(
                "r318_after_intent_snapshot_is_reread_even_when_fault_returns_err",
                12,
                |mode| {
                    let action = mode / 2;
                    let fail = mode % 2 == 1;
                    let mut f = clean(false);
                    let candidate = proposed(&f);
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let injected = RefCell::new(None);
                    let events = RefCell::new(vec![]);
                    let hook = Hook(|p| {
                        events.borrow_mut().push(p);
                        if p == CP::AfterMaterialIntent {
                            match action {
                                // No pending plus exact old/old is the explicit unpublished
                                // observation in section 5, irrespective of callback status.
                                0 => fs::remove_file(f.file(PENDING)).unwrap(),
                                1 => fs::write(f.file(PENDING), b"third pending after fault")
                                    .unwrap(),
                                2 => {
                                    fs::remove_file(f.file(PENDING)).unwrap();
                                    fs::create_dir(f.file(PENDING)).unwrap();
                                }
                                3 => fs::write(f.file("custom.tsv"), &f.deck).unwrap(),
                                4 => fs::write(
                                    f.file("progress.json"),
                                    serde_json::to_vec_pretty(&candidate).unwrap(),
                                )
                                .unwrap(),
                                _ => fs::write(
                                    f.file("progress.json"),
                                    b"third progress after fault",
                                )
                                .unwrap(),
                            }
                            *injected.borrow_mut() = Some(f.ledger());
                            if fail {
                                return Err(ProgressFaultError::Io);
                            }
                        }
                        Ok(())
                    });
                    assert!(save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        atomic_write
                    )
                    .is_err());
                    assert_eq!(
                        *events.borrow(),
                        [CP::BeforeMaterialIntent, CP::AfterMaterialIntent]
                    );
                    assert_eq!(
                        f.ledger(),
                        injected.borrow().clone().expect("author mutation reached")
                    );
                    drop(hook);
                    drop(base);
                    drop(guard);
                    if action == 0 {
                        writable();
                    } else {
                        blocked(&mut f);
                    }
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r319_migration_fault_corruption_never_publishes_or_rolls_back() {
            scenario(
                "r319_migration_fault_corruption_never_publishes_or_rolls_back",
                4,
                |mode| {
                    let point = if mode / 2 == 0 {
                        CP::BeforeMigrationBackup
                    } else {
                        CP::AfterMigrationBackup
                    };
                    let fail = mode % 2 == 1;
                    let f = clean(true);
                    let candidate = proposed(&f);
                    let guard = acquire_progress_write().unwrap();
                    let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                    let injected = RefCell::new(None);
                    let events = RefCell::new(vec![]);
                    let hook = Hook(|p| {
                        events.borrow_mut().push(p);
                        if p == point {
                            assert!(
                                injected.borrow().is_none(),
                                "only initial migration reached"
                            );
                            f.corrupt(3);
                            *injected.borrow_mut() = Some(f.ledger());
                            if fail {
                                return Err(ProgressFaultError::Io);
                            }
                        }
                        Ok(())
                    });
                    assert!(save_history_restore_with_publisher(
                        &base,
                        &f.deck,
                        &candidate,
                        f.proof.incoming.as_ref(),
                        DEFAULT_LIMITS,
                        &hook,
                        |_, _| panic!("corrupt closure passed migration recheck")
                    )
                    .is_err());
                    let mut expected = injected
                        .borrow()
                        .clone()
                        .expect("migration injection reached");
                    if !fail && point == CP::BeforeMigrationBackup {
                        f.migrated(&mut expected);
                    }
                    assert_eq!(f.ledger(), expected);
                    assert!(!f.file(PENDING).exists());
                    let expected_points = if fail {
                        if point == CP::BeforeMigrationBackup {
                            vec![CP::BeforeMigrationBackup]
                        } else {
                            vec![CP::BeforeMigrationBackup, CP::AfterMigrationBackup]
                        }
                    } else {
                        vec![
                            CP::BeforeMigrationBackup,
                            CP::AfterMigrationBackup,
                            CP::BeforeMaterialIntent,
                        ]
                    };
                    assert_eq!(*events.borrow(), expected_points);
                    drop(hook);
                    drop(base);
                    drop(guard);
                    writable();
                },
            );
        }

        #[cfg(not(feature = "early-trial"))]
        #[test]
        fn r320_read_denial_is_not_none_before_capture_or_after_publication() {
            scenario(
                "r320_read_denial_is_not_none_before_capture_or_after_publication",
                5,
                |mode| {
                    let mut f = clean(false);
                    let candidate = proposed(&f);
                    let before = f.ledger();
                    let guard = acquire_progress_write().unwrap();
                    if mode < 2 {
                        let name = if mode == 0 {
                            "custom.tsv"
                        } else {
                            "progress.json"
                        };
                        let held = fs::OpenOptions::new()
                            .read(true)
                            .share_mode(0)
                            .open(f.file(name))
                            .expect("FIXTURE_FAILURE deny sharing");
                        assert!(
                            fs::read(f.file(name)).is_err(),
                            "FIXTURE_FAILURE lock must deny read"
                        );
                        assert!(capture_restore_base_under_guard(&f.storage, &guard).is_err());
                        drop(held);
                        assert_eq!(f.ledger(), before);
                        drop(guard);
                        writable();
                    } else {
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let raw = expected_raw(&f, &candidate);
                        let held = RefCell::new(None);
                        let reached = Cell::new(0);
                        let hook = Hook(|p| {
                            if p == CP::AfterMaterialIntent {
                                reached.set(reached.get() + 1);
                                let name = match mode {
                                    2 => PENDING,
                                    3 => "custom.tsv",
                                    _ => "progress.json",
                                };
                                let file = fs::OpenOptions::new()
                                    .read(true)
                                    .share_mode(0)
                                    .open(f.file(name))
                                    .expect("FIXTURE_FAILURE effect read denial");
                                assert!(
                                    fs::read(f.file(name)).is_err(),
                                    "FIXTURE_FAILURE sharing lock inactive"
                                );
                                *held.borrow_mut() = Some(file);
                            }
                            Ok(())
                        });
                        assert!(save_history_restore_with_publisher(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                            DEFAULT_LIMITS,
                            &hook,
                            atomic_write
                        )
                        .is_err());
                        assert_eq!(reached.get(), 1);
                        drop(hook);
                        drop(held.borrow_mut().take());
                        let mut expected = before;
                        expected
                            .insert("host/pending-material-commit.json".into(), Entry::File(raw));
                        assert_eq!(f.ledger(), expected);
                        drop(base);
                        drop(guard);
                        blocked(&mut f);
                    }
                },
            );
        }

        // AH-AC15/16, I3-P-M: sizes are measurements, not restore authority.
        #[cfg(test)]
        mod i3_pm_tests {
            use super::*;
            #[cfg(not(feature = "early-trial"))]
            use std::cell::Cell;
            use std::os::windows::fs::OpenOptionsExt;

            fn pm_case(name: &str, count: usize, body: impl Fn(usize)) {
                scenario(&format!("i3_pm_tests::{name}"), count, body);
            }
            fn stamp(raw: &str) -> RestoreMetadataStamp {
                RestoreMetadataStamp {
                    sha256: digest(raw.as_bytes()),
                    bytes: raw.len() as u64,
                }
            }
            fn expected_sizes(
                old_deck: Option<&str>,
                old_progress: Option<&str>,
                deck: &str,
                progress: &str,
                intent_bytes: u64,
                migration_upper_bytes: u64,
            ) -> RestoreMetadataSizes {
                RestoreMetadataSizes {
                    old_deck: old_deck.map(stamp),
                    old_progress: old_progress.map(stamp),
                    deck: stamp(deck),
                    progress: stamp(progress),
                    intent_bytes,
                    migration_upper_bytes,
                }
            }
            fn raw_envelope(tx: RestoreTransactionRef<'_>, proof: &RestoreProof) -> Vec<u8> {
                // Independent compact layout; no production encoder or counting sink.
                format!("{{\"version\":2,\"kind\":\"history_restore\",\"transaction\":{{\"old_deck\":{},\"old_progress\":{},\"deck\":{},\"progress\":{}}},\"history\":{{\"base\":{},\"incoming\":{},\"next\":{}}}}}",
                    serde_json::to_string(&tx.old_deck).unwrap(),serde_json::to_string(&tx.old_progress).unwrap(),q(tx.deck),q(tx.progress),
                    serde_json::to_string(&proof.base).unwrap(),serde_json::to_string(&proof.incoming).unwrap(),serde_json::to_string(&proof.next).unwrap()).into_bytes()
            }
            fn ref_value(ch: char, bytes: u64) -> RootRef {
                RootRef::new(BlobRef {
                    sha256: Sha256::parse(&ch.to_string().repeat(64)).unwrap(),
                    bytes,
                })
            }
            fn object_path(f: &F, root: &RootRef) -> PathBuf {
                f.file("audio-history/assets")
                    .join(format!("{}.bin", root.as_blob().sha256.as_str()))
            }

            #[cfg(not(feature = "early-trial"))]
            #[test]
            fn pm01_sizes_match_real_published_pending_and_exact_metadata_stamps() {
                pm_case(
                    "pm01_sizes_match_real_published_pending_and_exact_metadata_stamps",
                    6,
                    |mode| {
                        let mut f = clean(mode == 1 || mode == 5);
                        if mode == 2 {
                            f.proof.incoming = None;
                            f.proof.next = f.proof.base.clone();
                        }
                        if mode == 3 {
                            f.old = Some(progress(None, "old no history"));
                            fs::write(f.file("progress.json"), f.old.as_ref().unwrap()).unwrap();
                            f.proof.base = None;
                            f.proof.incoming = None;
                            f.proof.next = None;
                        }
                        if mode == 4 {
                            fs::remove_file(f.file("custom.tsv")).unwrap();
                            fs::remove_file(f.file("progress.json")).unwrap();
                            f.old = None;
                            f.proof.base = None;
                            f.proof.next = f.proof.incoming.clone();
                        }
                        if mode == 5 {
                            fs::write(f.file("custom.tsv"), b"").unwrap();
                        }
                        let mut candidate = proposed(&f);
                        candidate.audio_history = f.proof.next.clone();
                        candidate
                            .japanese_drafts
                            .insert("stamp".into(), "日本語\n\"\\\u{1}".into());
                        let before = f.ledger();
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let sizes = check_history_restore_sizes_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                        )
                        .unwrap();
                        assert_eq!(
                            sizes,
                            check_history_restore_sizes_with_limits(
                                &base,
                                &f.deck,
                                &candidate,
                                f.proof.incoming.as_ref(),
                                DEFAULT_LIMITS
                            )
                            .unwrap()
                        );
                        assert_eq!(
                            f.ledger(),
                            before,
                            "measurement is read-only, including v1 migration"
                        );
                        let reached = Cell::new(0);
                        let hook = Hook(|p| {
                            if p == CP::AfterMaterialIntent {
                                reached.set(reached.get() + 1);
                                return Err(ProgressFaultError::Io);
                            }
                            Ok(())
                        });
                        assert!(save_history_restore_with_publisher(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                            DEFAULT_LIMITS,
                            &hook,
                            atomic_write
                        )
                        .is_err());
                        assert_eq!(reached.get(), 1, "real atomic publication reached");
                        let actual = fs::read(f.file(PENDING)).unwrap();
                        let envelope: serde_json::Value = serde_json::from_slice(&actual).unwrap();
                        let tx = &envelope["transaction"];
                        let new_progress = serde_json::to_string_pretty(&candidate).unwrap();
                        assert_eq!(tx["deck"].as_str(), Some(f.deck.as_str()));
                        assert_eq!(tx["progress"].as_str(), Some(new_progress.as_str()));
                        assert_eq!(tx["old_progress"].as_str(), f.old.as_deref());
                        assert_eq!(
                            tx["old_deck"].as_str(),
                            if mode == 4 {
                                None
                            } else if mode == 5 {
                                Some("")
                            } else {
                                Some(OLD_DECK)
                            }
                        );
                        assert_eq!(
                            sizes,
                            expected_sizes(
                                tx["old_deck"].as_str(),
                                tx["old_progress"].as_str(),
                                tx["deck"].as_str().unwrap(),
                                tx["progress"].as_str().unwrap(),
                                actual.len() as u64,
                                if f.migrate {
                                    f.old.as_ref().unwrap().len() as u64
                                } else {
                                    0
                                }
                            )
                        );
                        assert_eq!(actual, expected_raw(&f, &candidate));
                        let mut expected = before;
                        expected.insert(
                            "host/pending-material-commit.json".into(),
                            Entry::File(actual),
                        );
                        if f.migrate {
                            f.migrated(&mut expected);
                        }
                        assert_eq!(f.ledger(), expected);
                        assert!(guard.ensure_writable().is_ok());
                        drop(hook);
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }

            #[test]
            fn pm02_unstaged_option_combinations_are_measurable_without_authority() {
                pm_case(
                    "pm02_unstaged_option_combinations_are_measurable_without_authority",
                    8,
                    |mode| {
                        let mut f = clean(false);
                        if mode & 1 == 0 {
                            f.old = Some(progress(None, "base none"));
                            f.proof.base = None;
                            fs::write(f.file("progress.json"), f.old.as_ref().unwrap()).unwrap();
                        }
                        let incoming = (mode & 2 != 0).then(|| ref_value('c', 777));
                        let next = (mode & 4 != 0).then(|| ref_value('e', 888));
                        for reference in incoming.iter().chain(next.iter()) {
                            reference
                                .validate()
                                .expect("FIXTURE_FAILURE valid unstaged ref");
                            assert!(!object_path(&f, reference).exists());
                        }
                        let mut candidate = proposed(&f);
                        candidate.audio_history = next.clone();
                        let serialized = serde_json::to_string_pretty(&candidate).unwrap();
                        let proof = RestoreProof {
                            base: f.proof.base.clone(),
                            incoming: incoming.clone(),
                            next,
                        };
                        let tx = RestoreTransactionRef {
                            old_deck: Some(OLD_DECK),
                            old_progress: f.old.as_deref(),
                            deck: &f.deck,
                            progress: &serialized,
                        };
                        let before = f.ledger();
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let sizes = check_history_restore_sizes_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            incoming.as_ref(),
                        )
                        .unwrap();
                        assert_eq!(
                            sizes,
                            expected_sizes(
                                tx.old_deck,
                                tx.old_progress,
                                tx.deck,
                                tx.progress,
                                raw_envelope(tx, &proof).len() as u64,
                                0
                            )
                        );
                        assert_eq!(
                            f.ledger(),
                            before,
                            "no reference read, stage or M/pending write"
                        );
                        #[cfg(not(feature = "early-trial"))]
                        if mode != 0 {
                            assert!(save_history_restore_with_publisher(
                                &base,
                                &f.deck,
                                &candidate,
                                incoming.as_ref(),
                                DEFAULT_LIMITS,
                                &NoProgressFaults,
                                |_, _| panic!("size success granted publication authority")
                            )
                            .is_err());
                            assert_eq!(f.ledger(), before);
                        }
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }

            #[test]
            fn pm03_capture_verification_is_not_reused_as_size_time_authority() {
                pm_case(
                    "pm03_capture_verification_is_not_reused_as_size_time_authority",
                    2,
                    |mode| {
                        let f = clean(false);
                        let mut candidate = proposed(&f);
                        candidate.audio_history = f.proof.base.clone();
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let path = object_path(&f, f.proof.base.as_ref().unwrap());
                        if mode == 0 {
                            fs::remove_file(&path).unwrap();
                        } else {
                            let mut bytes = fs::read(&path).unwrap();
                            bytes[0] ^= 1;
                            fs::write(&path, bytes).unwrap();
                        }
                        let injected = f.ledger();
                        assert!(
                            check_history_restore_sizes_under_guard(
                                &base, &f.deck, &candidate, None
                            )
                            .is_ok(),
                            "size check does not reread any closure"
                        );
                        assert_eq!(f.ledger(), injected);
                        #[cfg(not(feature = "early-trial"))]
                        {
                            assert!(save_history_restore_with_publisher(
                                &base,
                                &f.deck,
                                &candidate,
                                None,
                                DEFAULT_LIMITS,
                                &NoProgressFaults,
                                |_, _| panic!("corrupt current root accepted after sizing")
                            )
                            .is_err());
                            assert_eq!(f.ledger(), injected);
                        }
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }

            #[test]
            fn pm04_each_utf8_and_escaped_cap_accepts_exact_and_rejects_one_over() {
                pm_case(
                    "pm04_each_utf8_and_escaped_cap_accepts_exact_and_rejects_one_over",
                    10,
                    |mode| {
                        let field = mode / 2;
                        let over = mode % 2 == 1;
                        let mut f = clean(true);
                        let mut candidate = proposed(&f);
                        candidate
                            .japanese_drafts
                            .insert("limits".into(), "日本\n\"\\\u{1}".repeat(40));
                        let serialized = serde_json::to_string_pretty(&candidate).unwrap();
                        let old_deck = if field == 0 {
                            "旧\"\n".repeat(f.deck.len())
                        } else {
                            OLD_DECK.into()
                        };
                        fs::write(f.file("custom.tsv"), &old_deck).unwrap();
                        if field == 2 {
                            let old = format!(
                                "{}{}",
                                f.old.as_ref().unwrap(),
                                " ".repeat(serialized.len() + 1)
                            );
                            fs::write(f.file("progress.json"), &old).unwrap();
                            f.old = Some(old);
                        }
                        let tx = RestoreTransactionRef {
                            old_deck: Some(&old_deck),
                            old_progress: f.old.as_deref(),
                            deck: &f.deck,
                            progress: &serialized,
                        };
                        let raw = raw_envelope(tx, &f.proof);
                        let target = match field {
                            0 => old_deck.len(),
                            1 => f.deck.len(),
                            2 => f.old.as_ref().unwrap().len(),
                            3 => serialized.len(),
                            _ => raw.len(),
                        };
                        let mut limits = DEFAULT_LIMITS;
                        let cap = target as u64 - u64::from(over);
                        match field {
                            0 | 1 => limits.deck = cap,
                            2 | 3 => limits.progress = cap,
                            _ => limits.intent = cap,
                        }
                        if field < 4 {
                            let other = match field {
                                0 => f.deck.len(),
                                1 => old_deck.len(),
                                2 => serialized.len(),
                                _ => f.old.as_ref().unwrap().len(),
                            };
                            assert!(
                                other < target,
                                "FIXTURE_FAILURE only target raw field can exceed cap"
                            );
                        }
                        if field == 4 {
                            assert!(
                                raw.len()
                                    > old_deck.len()
                                        + f.old.as_ref().unwrap().len()
                                        + f.deck.len()
                                        + serialized.len()
                            );
                        }
                        let before = f.ledger();
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let result = check_history_restore_sizes_with_limits(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                            limits,
                        );
                        let mut output = vec![];
                        let count = write_restore_pending_ref(&mut output, tx, &f.proof, limits);
                        let encoded = encode_restore_pending_ref(tx, &f.proof, limits);
                        if over {
                            assert!(result.is_err());
                            assert!(count.is_err());
                            assert!(encoded.is_err());
                            assert!(output.len() as u64 <= limits.intent);
                            if field != 4 {
                                assert!(output.is_empty());
                            }
                        } else {
                            assert_eq!(
                                result.unwrap(),
                                expected_sizes(
                                    tx.old_deck,
                                    tx.old_progress,
                                    tx.deck,
                                    tx.progress,
                                    raw.len() as u64,
                                    f.old.as_ref().unwrap().len() as u64
                                )
                            );
                            assert_eq!(count.unwrap(), raw.len() as u64);
                            assert_eq!(output, raw);
                            assert_eq!(encoded.unwrap(), raw);
                        }
                        assert_eq!(f.ledger(), before);
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }

            #[test]
            fn pm05_size_rejects_versions_structural_invalidity_and_invalid_references() {
                pm_case(
                    "pm05_size_rejects_versions_structural_invalidity_and_invalid_references",
                    10,
                    |mode| {
                        let f = clean(false);
                        let mut candidate = proposed(&f);
                        let mut incoming = f.proof.incoming.clone();
                        let mut deck = f.deck.as_str();
                        match mode {
                            0 => candidate.version = 1,
                            1 => candidate.version = 3,
                            2 => candidate.settings.speech_volume = 2.0,
                            3 => candidate.settings.speech_volume = f64::NAN,
                            4 => candidate.settings.input_tint.depth = 101,
                            5 => candidate.audio_history = Some(ref_value('b', 0)),
                            6 => {
                                candidate.audio_history = Some(ref_value('b', 8 * 1024 * 1024 + 1))
                            }
                            7 => incoming = Some(ref_value('b', 0)),
                            8 => incoming = Some(ref_value('b', 8 * 1024 * 1024 + 1)),
                            _ => deck = "invalid deck",
                        }
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let before = f.ledger();
                        assert!(
                            check_history_restore_sizes_under_guard(
                                &base,
                                deck,
                                &candidate,
                                incoming.as_ref()
                            )
                            .is_err(),
                            "invalid mode={mode}"
                        );
                        assert_eq!(f.ledger(), before);
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }

            #[test]
            fn pm06_size_rechecks_exact_cas_pending_guard_and_read_errors() {
                pm_case(
                    "pm06_size_rechecks_exact_cas_pending_guard_and_read_errors",
                    11,
                    |mode| {
                        let f = clean(false);
                        let candidate = proposed(&f);
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        match mode {
                            0 => fs::write(
                                f.file("progress.json"),
                                progress(f.proof.base.as_ref(), "changed nonhistory"),
                            )
                            .unwrap(),
                            1 => fs::write(
                                f.file("progress.json"),
                                format!("{}\n", f.old.as_ref().unwrap()),
                            )
                            .unwrap(),
                            2 => fs::remove_file(f.file("progress.json")).unwrap(),
                            3 => fs::write(f.file("custom.tsv"), b"changed deck").unwrap(),
                            4 => fs::remove_file(f.file("custom.tsv")).unwrap(),
                            5 => fs::write(f.file(PENDING), &f.raw).unwrap(),
                            6 => fs::write(f.file(PENDING), b"broken pending").unwrap(),
                            7 => fs::create_dir(f.file(PENDING)).unwrap(),
                            8 => guard.block_writes(),
                            _ => {}
                        }
                        let injected = f.ledger();
                        let gate = guard.ensure_writable().map_err(|e| e.message());
                        let lock = if mode >= 9 {
                            let path = f.file(if mode == 9 {
                                "progress.json"
                            } else {
                                "custom.tsv"
                            });
                            let held = fs::OpenOptions::new()
                                .read(true)
                                .share_mode(0)
                                .open(&path)
                                .expect("FIXTURE_FAILURE sharing denial");
                            assert!(fs::read(path).is_err());
                            Some(held)
                        } else {
                            None
                        };
                        assert!(check_history_restore_sizes_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref()
                        )
                        .is_err());
                        drop(lock);
                        assert_eq!(f.ledger(), injected);
                        assert_eq!(
                            guard.ensure_writable().map_err(|e| e.message()),
                            gate,
                            "measurement does not change write-block state"
                        );
                        drop(base);
                        drop(guard);
                        if mode != 8 {
                            writable();
                        }
                    },
                );
            }

            #[test]
            fn pm07_shared_metadata_validation_is_strict_without_changing_pure_encoder() {
                pm_case(
                    "pm07_shared_metadata_validation_is_strict_without_changing_pure_encoder",
                    10,
                    |mode| {
                        let f = clean(false);
                        let candidate = proposed(&f);
                        let mut old = f.old.clone();
                        let mut next = serde_json::to_string_pretty(&candidate).unwrap();
                        let mut proof = RestoreProof {
                            base: f.proof.base.clone(),
                            incoming: f.proof.incoming.clone(),
                            next: f.proof.next.clone(),
                        };
                        match mode {
                            1 => {
                                old = Some(V1.into());
                                proof.base = None;
                            }
                            2 => {
                                old = None;
                                proof.base = None;
                            }
                            3 => old = Some("{bad".into()),
                            4 => next = "{bad".into(),
                            5 => next = V1.into(),
                            6 => proof.base = None,
                            7 => proof.next = None,
                            8 => proof.incoming = Some(ref_value('d', 0)),
                            9 => {
                                let mut value = serde_json::to_value(&candidate).unwrap();
                                value
                                    .as_object_mut()
                                    .unwrap()
                                    .insert("unknown".into(), true.into());
                                next = serde_json::to_string(&value).unwrap();
                            }
                            _ => {}
                        }
                        let tx = RestoreTransactionRef {
                            old_deck: Some(OLD_DECK),
                            old_progress: old.as_deref(),
                            deck: &f.deck,
                            progress: &next,
                        };
                        let before = f.ledger();
                        let actual = validate_restore_metadata_ref(tx, &proof);
                        if mode <= 2 {
                            assert_eq!(
                                actual.unwrap(),
                                match mode {
                                    0 => Some(2),
                                    1 => Some(1),
                                    _ => None,
                                }
                            );
                        } else {
                            assert!(actual.is_err());
                        }
                        // Pure encoding still accepts arbitrary bounded raw metadata strings
                        // and proof relationships; only invalid RootRef values are rejected.
                        let encoded = encode_restore_pending_ref(tx, &proof, DEFAULT_LIMITS);
                        if mode == 8 {
                            assert!(encoded.is_err());
                        } else {
                            assert_eq!(encoded.unwrap(), raw_envelope(tx, &proof));
                        }
                        assert_eq!(f.ledger(), before);
                        writable();
                    },
                );
            }

            #[test]
            fn pm08_migration_upper_bound_none_empty_and_borrowed_deck_are_exact() {
                pm_case(
                    "pm08_migration_upper_bound_none_empty_and_borrowed_deck_are_exact",
                    9,
                    |mode| {
                        let wire = mode / 3;
                        let deck_case = mode % 3;
                        let mut f = clean(wire == 0);
                        if wire == 2 {
                            fs::remove_file(f.file("progress.json")).unwrap();
                            f.old = None;
                            f.proof.base = None;
                        }
                        let old_deck = match deck_case {
                            0 => {
                                fs::remove_file(f.file("custom.tsv")).unwrap();
                                None
                            }
                            1 => {
                                fs::write(f.file("custom.tsv"), b"").unwrap();
                                Some("")
                            }
                            _ => Some(OLD_DECK),
                        };
                        if wire == 0 && deck_case > 0 {
                            fs::create_dir_all(f.file("backups")).unwrap();
                            fs::write(
                                f.temp.0.join(f.migration_rel()),
                                if deck_case == 1 {
                                    f.old.as_ref().unwrap().as_bytes()
                                } else {
                                    b"conflicting backup must not be inspected for sizing"
                                },
                            )
                            .unwrap();
                        }
                        let candidate = proposed(&f);
                        let serialized = serde_json::to_string_pretty(&candidate).unwrap();
                        let proof = RestoreProof {
                            base: f.proof.base.clone(),
                            incoming: f.proof.incoming.clone(),
                            next: candidate.audio_history.clone(),
                        };
                        let tx = RestoreTransactionRef {
                            old_deck,
                            old_progress: f.old.as_deref(),
                            deck: &f.deck,
                            progress: &serialized,
                        };
                        let before = f.ledger();
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        assert_eq!(base.deck_text(), old_deck);
                        if let Some(text) = base.deck_text() {
                            assert!(
                                std::ptr::eq(text, base.old_deck.as_deref().unwrap()),
                                "getter borrows the captured String"
                            );
                        }
                        let size = check_history_restore_sizes_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                        )
                        .unwrap();
                        assert_eq!(
                            size,
                            expected_sizes(
                                tx.old_deck,
                                tx.old_progress,
                                tx.deck,
                                tx.progress,
                                raw_envelope(tx, &proof).len() as u64,
                                if wire == 0 {
                                    f.old.as_ref().unwrap().len() as u64
                                } else {
                                    0
                                }
                            )
                        );
                        if deck_case == 0 {
                            assert!(size.old_deck.is_none());
                        } else if deck_case == 1 {
                            assert_eq!(size.old_deck, Some(stamp("")));
                        }
                        assert_eq!(f.ledger(), before);
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }

            struct ShortSink {
                bytes: Vec<u8>,
                chunk: usize,
                fail_at: Option<usize>,
                zero_at: Option<usize>,
                cap: u64,
                calls: usize,
            }
            impl io::Write for ShortSink {
                fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                    self.calls += 1;
                    assert!(
                        self.bytes.len() as u64 + bytes.len() as u64 <= self.cap,
                        "over-limit chunk reached downstream writer"
                    );
                    if self.fail_at.is_some_and(|at| self.bytes.len() >= at) {
                        return Err(io::Error::other("PM synthetic sink failure"));
                    }
                    if self.zero_at.is_some_and(|at| self.bytes.len() >= at) {
                        return Ok(0);
                    }
                    let end = self.fail_at.or(self.zero_at).unwrap_or(usize::MAX);
                    let n = bytes.len().min(self.chunk).min(end - self.bytes.len());
                    self.bytes.extend_from_slice(&bytes[..n]);
                    Ok(n)
                }
                fn flush(&mut self) -> io::Result<()> {
                    Ok(())
                }
            }
            #[test]
            fn pm09_shared_formatter_counts_short_writes_and_rejects_partial_io() {
                pm_case(
                    "pm09_shared_formatter_counts_short_writes_and_rejects_partial_io",
                    7,
                    |mode| {
                        let tx = RestoreTransactionRef {
                            old_deck: None,
                            old_progress: Some("旧\"\n"),
                            deck: "新\\\u{1}",
                            progress: "raw is not a Progress document",
                        };
                        let proof = RestoreProof {
                            base: None,
                            incoming: Some(ref_value('f', 17)),
                            next: None,
                        };
                        let raw = raw_envelope(tx, &proof);
                        let mut limits = DEFAULT_LIMITS;
                        limits.intent = raw.len() as u64 - u64::from(mode == 6);
                        let mut sink = ShortSink {
                            bytes: vec![],
                            chunk: if mode == 0 { 1 } else { 3 },
                            fail_at: match mode {
                                2 => Some(0),
                                3 => Some(17),
                                4 => Some(raw.len() - 1),
                                _ => None,
                            },
                            zero_at: (mode == 5).then_some(13),
                            cap: limits.intent,
                            calls: 0,
                        };
                        let result = write_restore_pending_ref(&mut sink, tx, &proof, limits);
                        if mode != 6 {
                            assert!(sink.calls > 0, "in-limit formatting reached the sink");
                        }
                        assert_eq!(sink.bytes, raw[..sink.bytes.len()]);
                        if mode <= 1 {
                            assert_eq!(result.unwrap(), raw.len() as u64);
                            assert_eq!(sink.bytes, raw);
                            assert_eq!(
                                encode_restore_pending_ref(tx, &proof, limits).unwrap(),
                                raw
                            );
                        } else {
                            assert!(result.is_err());
                            if let Some(at) = sink.fail_at.or(sink.zero_at) {
                                assert_eq!(sink.bytes.len(), at);
                            }
                            assert!(sink.bytes.len() as u64 <= limits.intent);
                        }
                        writable();
                    },
                );
            }

            #[test]
            fn pm10_successful_measurement_does_not_bypass_later_cas_or_pending() {
                pm_case(
                    "pm10_successful_measurement_does_not_bypass_later_cas_or_pending",
                    2,
                    |mode| {
                        let f = clean(false);
                        let candidate = proposed(&f);
                        let guard = acquire_progress_write().unwrap();
                        let base = capture_restore_base_under_guard(&f.storage, &guard).unwrap();
                        let before = f.ledger();
                        assert!(check_history_restore_sizes_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref()
                        )
                        .is_ok());
                        assert_eq!(f.ledger(), before);
                        if mode == 0 {
                            fs::write(f.file("custom.tsv"), b"author changed after measurement")
                                .unwrap();
                        } else {
                            fs::write(f.file(PENDING), &f.raw).unwrap();
                        }
                        let injected = f.ledger();
                        assert!(check_history_restore_sizes_under_guard(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref()
                        )
                        .is_err());
                        #[cfg(not(feature = "early-trial"))]
                        assert!(save_history_restore_with_publisher(
                            &base,
                            &f.deck,
                            &candidate,
                            f.proof.incoming.as_ref(),
                            DEFAULT_LIMITS,
                            &NoProgressFaults,
                            |_, _| panic!("stale size measurement authorized save")
                        )
                        .is_err());
                        assert_eq!(f.ledger(), injected);
                        drop(base);
                        drop(guard);
                        writable();
                    },
                );
            }
        }
    }
}
