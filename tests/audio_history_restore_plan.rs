//! H06: public U/reader composition only. This target cannot reach private P-H.
//! Handwritten immutable history; no production writer, analyzer or network.
#![cfg(windows)]

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use wordweave5::{assets, audio_history::*, store::Storage};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ww5-ph-public-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn hash(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
}
fn id(n: u64) -> TrialId {
    TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn put_bytes(base: &Path, bytes: &[u8]) -> BlobRef {
    let r = BlobRef {
        sha256: hash(bytes),
        bytes: bytes.len() as u64,
    };
    let dir = base.join("audio-history/assets");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{}.bin", r.sha256.as_str())), bytes).unwrap();
    r
}
fn put(base: &Path, value: &impl serde::Serialize) -> BlobRef {
    put_bytes(base, &serde_json::to_vec(value).unwrap())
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
        id: id(n),
        revision: 1,
        previous: None,
        created_at: at(),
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
                sha256: hash(b"Synthetic"),
                source: None,
            },
            goal: None,
            capture: CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: hash(br#"{"device":null,"distance":null,"gain":null,"environment":null}"#),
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
        revision: 2,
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
fn add_result(base: &Path, t: &mut TrialRevision, label: &str) -> [BlobRef; 2] {
    let result = AdviceResult {
        schema_version: 1,
        assessment: AdviceAssessment::Assessed,
        heard_text: Some("Synthetic".into()),
        summary: label.into(),
        strengths: vec![],
        improvements: vec![],
        unassessable_reason: None,
        requested_model: "fixture".into(),
        requested_effort: "fixture".into(),
        actual_model: None,
        actual_effort: None,
        usage: None,
    };
    result.validate().unwrap();
    let result = put(base, &result);
    let run = AdviceRun {
        schema_version: 1,
        id: RunId::parse("11111111-1111-4111-8111-000000000001").unwrap(),
        trial: t.id.clone(),
        audio: t.input.audio.original.sha256.clone(),
        reference: t.input.reference.sha256.clone(),
        confirmed_at: at(),
        confirmation: hash(b"fixture"),
        destination: "https://fixture.invalid".into(),
        versions: AdviceVersions {
            provider: "fixture".into(),
            prompt: "1".into(),
            parser: "1".into(),
        },
        state: AdviceRunState::Assessed,
        send: SendCertainty::ResponseReceived,
        started_at: at(),
        ended_at: Some(at()),
        result: Some(result.clone()),
        failure: None,
    };
    run.validate().unwrap();
    let r = put(base, &run);
    t.advice.insert(run.id, r.clone());
    [result, r]
}
fn ledger(base: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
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
                out.insert(key, Some(meta.len().to_le_bytes().to_vec()));
            } else {
                out.insert(key, Some(fs::read(path).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(base, base, &mut out);
    out
}
fn sorted(mut references: Vec<BlobRef>) -> Vec<BlobRef> {
    references.sort_by(|a, b| a.sha256.cmp(&b.sha256));
    references.dedup();
    references
}

#[test]
fn h06_public_union_preserves_distinct_ids_shared_original_all_saved_results_and_trash() {
    let temp = Temp::new();
    let storage = Storage::at(temp.0.join("host")).unwrap();
    let base = &storage.dir;
    let original = put_bytes(base, b"one synthetic original for two distinct IDs");
    let mut old = trial(1, original.clone());
    let mut expected = vec![original.clone()];
    expected.extend(add_result(base, &mut old, "old saved feedback"));
    let note = Reflection {
        schema_version: 1,
        trial: id(1),
        at: at(),
        text: "saved note".into(),
    };
    let note = put(base, &note);
    old.reflections.push(note.clone());
    expected.push(note);
    let old_ref = put(base, &old);
    expected.push(old_ref.clone());
    let mut latest = old;
    latest.revision = 2;
    latest.previous = Some(old_ref.clone());
    latest.trashed_at = Some(at());
    expected.extend(add_result(base, &mut latest, "new saved feedback"));
    latest.validate().unwrap();
    let latest_ref = put(base, &latest);
    expected.push(latest_ref.clone());
    let current_doc = root(1, latest_ref);
    let current_ref = RootRef::new(put(base, &current_doc));
    let peer = trial(2, original);
    peer.validate().unwrap();
    let peer_ref = put(base, &peer);
    expected.push(peer_ref.clone());
    let incoming_doc = root(2, peer_ref.clone());
    let incoming_ref = RootRef::new(put(base, &incoming_doc));
    let reader = HistoryReader::new(&storage);
    let mut expected_current = expected.clone();
    expected_current.retain(|r| r != &peer_ref);
    expected_current.push(current_ref.as_blob().clone());
    let before = ledger(&temp.0);
    let input_bytes = (
        serde_json::to_vec(&current_doc).unwrap(),
        serde_json::to_vec(&incoming_doc).unwrap(),
    );
    assert_eq!(
        reader.verify_closure(&current_ref).unwrap().objects,
        sorted(expected_current)
    );
    assert_eq!(
        reader.verify_closure(&incoming_ref).unwrap().objects,
        sorted(vec![
            peer.input.audio.original,
            peer_ref.clone(),
            incoming_ref.as_blob().clone()
        ])
    );
    let plan = plan_history_union(Some(&current_doc), Some(&incoming_doc)).unwrap();
    let mut merged = current_doc.clone();
    merged.revision = 3;
    merged.next_save_sequence = 3;
    merged.trials.insert(
        id(2),
        TrialHead {
            document: peer_ref,
            admitted_sequence: 2,
        },
    );
    assert_eq!(
        plan,
        HistoryUnionPlan {
            root: UnionRoot::Merged(merged.clone()),
            added: vec![id(2)],
            duplicates: vec![]
        }
    );
    assert_eq!(
        (
            serde_json::to_vec(&current_doc).unwrap(),
            serde_json::to_vec(&incoming_doc).unwrap()
        ),
        input_bytes
    );
    assert_eq!(
        ledger(&temp.0),
        before,
        "public composition performs no writes"
    );
    // Only the fixture publishes the expected root for public reader acceptance.
    let merged_ref = RootRef::new(put(base, &merged));
    expected.push(merged_ref.as_blob().clone());
    let before = ledger(&temp.0);
    let closure = reader.verify_closure(&merged_ref).unwrap();
    assert_eq!(closure.objects, sorted(expected));
    assert_eq!(
        closure.total_bytes,
        closure.objects.iter().map(|r| r.bytes).sum::<u64>()
    );
    assert_eq!(ledger(&temp.0), before);
    assert!(latest.trashed_at.is_some());
    assert_eq!(latest.previous.as_ref(), Some(&old_ref));
}

#[test]
fn h06_structural_union_success_is_not_evidence_of_missing_payload_acceptance() {
    let temp = Temp::new();
    let storage = Storage::at(temp.0.join("host")).unwrap();
    let missing = BlobRef {
        sha256: hash(b"not published"),
        bytes: 13,
    };
    let t = trial(1, missing.clone());
    let head = put(&storage.dir, &t);
    let doc = root(1, head);
    let r = RootRef::new(put(&storage.dir, &doc));
    let before = ledger(&temp.0);
    assert!(matches!(
        plan_history_union(None, Some(&doc)).unwrap().root,
        UnionRoot::UseIncoming
    ));
    assert_eq!(
        HistoryReader::new(&storage)
            .verify_closure(&r)
            .unwrap_err()
            .kind,
        HistoryErrorKind::MissingObject
    );
    assert_eq!(ledger(&temp.0), before);
}
