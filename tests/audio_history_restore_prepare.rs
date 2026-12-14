//! AH-AC14–16 / P-V. Independent, synthetic source bundles and exact file ledgers.
//! pv_transition_v1_some and pv_transition_v2_some are the ONLY P-A transition oracles.
#![cfg(windows)]

use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use wordweave5::{
    assets::{sha256, AssetKind, AssetRef, AssetStore},
    audio_history::{BlobRef, HistoryReader, HistoryRoot, RootRef, Sha256, TrialHead, TrialId},
    backup, model,
    store::{Progress, Storage},
};

const MARKER: &str = "learning-backup.json";
static NEXT: AtomicU64 = AtomicU64::new(0);
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ww5-pv-public-{}-{}-{}",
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
        fn safe(path: &Path) -> bool {
            let Ok(meta) = fs::symlink_metadata(path) else {
                return false;
            };
            meta.file_attributes() & 0x400 == 0
                && (!meta.is_dir()
                    || fs::read_dir(path).is_ok_and(|mut entries| {
                        entries.all(|entry| entry.is_ok_and(|e| safe(&e.path())))
                    }))
        }
        if safe(&self.0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Item {
    Directory,
    File(Vec<u8>),
    Lock(u64),
}
fn ledger(base: &Path) -> BTreeMap<PathBuf, Item> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Item>) {
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            assert_eq!(meta.file_attributes() & 0x400, 0, "fixture reparse");
            let relative = path.strip_prefix(base).unwrap().to_owned();
            if meta.is_dir() {
                out.insert(relative, Item::Directory);
                walk(base, &path, out);
            } else if path.file_name().unwrap() == "app.lock" {
                // Storage holds an exclusive lock. Observe known empty lock by metadata.
                assert_eq!(meta.len(), 0);
                out.insert(relative, Item::Lock(meta.len()));
            } else {
                out.insert(relative, Item::File(fs::read(path).unwrap()));
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(base, base, &mut result);
    result
}

fn entries() -> Vec<model::Entry> {
    let mut deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
    deck.truncate(2);
    deck[0].meaning = "日本語 意味".into();
    deck[0].answers = vec!["first answer".into(), "second answer".into()];
    deck[0].replacements = vec![
        model::Replacement {
            phrase: "first phrase".into(),
            meaning: "第一".into(),
            conditions: "条件一".into(),
        },
        model::Replacement {
            phrase: "second phrase".into(),
            meaning: "第二".into(),
            conditions: "条件二".into(),
        },
    ];
    deck[0].examples = vec![
        model::Example {
            english: "First sentence.".into(),
            japanese: "第一例".into(),
            note: "注一".into(),
        },
        model::Example {
            english: "Second sentence.".into(),
            japanese: "第二例".into(),
            note: "注二".into(),
        },
    ];
    deck
}
fn put_history(base: &Path, value: &Value) -> BlobRef {
    let bytes = serde_json::to_vec(value).unwrap();
    let reference = BlobRef {
        sha256: Sha256::parse(&sha256(&bytes).unwrap()).unwrap(),
        bytes: bytes.len() as u64,
    };
    let dir = base.join("audio-history/assets");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{}.bin", reference.sha256.as_str())),
        bytes,
    )
    .unwrap();
    reference
}
fn empty_history(base: &Path) -> RootRef {
    RootRef::new(put_history(
        base,
        &json!({
            "schema_version":1,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}
        }),
    ))
}
fn synthetic_history(base: &Path, id: u64, trash: bool) -> (RootRef, Vec<BlobRef>) {
    // A shared immutable original, two saved revisions, and an optional trashed head.
    let original = put_history(base, &json!({"synthetic":"same original"}));
    let trial_id = format!("00000000-0000-4000-8000-{id:012x}");
    let at = json!({"utc_millis":1700000000000_i64,"offset_minutes":540});
    let mut trial = json!({
        "schema_version":1,"id":trial_id,"revision":1,"previous":null,"created_at":at,
        "input":{"audio":{"original":original,"format":"wav","rate":8000,"channels":1,"frames":1,"origin":"imported","warnings":[]},
            "reference":{"text":"Synthetic","sha256":sha256(b"Synthetic").unwrap(),"source":null},"goal":null,
            "capture":{"device":null,"distance":null,"gain":null,"environment":null,"confirmed_at":null,
                "version":sha256(br#"{"device":null,"distance":null,"gain":null,"environment":null}"#).unwrap()}},
        "claim":"reference","match_evidence":[],"analysis":{},"advice":{},"reflections":[],"trashed_at":null
    });
    let first = put_history(base, &trial);
    trial["revision"] = json!(2);
    trial["previous"] = json!(first);
    if trash {
        trial["trashed_at"] = at;
    }
    let head = put_history(base, &trial);
    let mut trials = json!({});
    trials[trial_id] = json!({"document":head,"admitted_sequence":1});
    let root = put_history(
        base,
        &json!({"schema_version":1,"revision":2,"next_save_sequence":2,
        "trials":trials,"receipts":{}}),
    );
    let mut refs = vec![original, first, head, root.clone()];
    refs.sort_by(|a, b| a.sha256.cmp(&b.sha256));
    (RootRef::new(root), refs)
}
struct Fixture {
    storage: Storage,
    temp: Temp,
    source: PathBuf,
    manifest: Value,
    source_progress: Value,
    current: Progress,
}
impl Fixture {
    fn new(version: u64) -> Self {
        let temp = Temp::new();
        let source = temp.0.join("source");
        fs::create_dir(&source).unwrap();
        let storage = Storage::at(temp.0.join("target")).unwrap();
        let mut current = Progress::default();
        current
            .japanese_drafts
            .insert("unsaved".into(), "未保存\r\n日本語\t原稿".into());
        current.ai_calls.insert("2026-12-15".into(), 7);
        fs::write(
            storage.dir.join("progress.json"),
            serde_json::to_vec_pretty(&Progress::default()).unwrap(),
        )
        .unwrap();
        fs::write(storage.dir.join("custom.tsv"), model::deck_text(&entries())).unwrap();
        let deck = model::deck_text(&entries());
        fs::write(source.join("custom.tsv"), &deck).unwrap();
        let mut source_progress = serde_json::to_value(Progress::default()).unwrap();
        source_progress["version"] = json!(version);
        source_progress["ai_calls"] = json!({"2026-12-15":2,"2026-12-14":4});
        source_progress["japanese_drafts"] = json!({"saved":"保存済み日本語"});
        if version == 1 {
            source_progress
                .as_object_mut()
                .unwrap()
                .remove("audio_history");
        }
        let mut manifest = json!({"version":version,"deck_sha256":sha256(deck.as_bytes()).unwrap(),"progress_sha256":"","assets":[]});
        if version == 2 {
            manifest["history"] = json!({"root":null,"objects":[]});
            manifest["omissions"] =
                json!({"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}});
        }
        let mut fixture = Self {
            storage,
            temp,
            source,
            manifest,
            source_progress,
            current,
        };
        fixture.sync();
        model::parse_deck(&fs::read_to_string(fixture.source.join("custom.tsv")).unwrap())
            .expect("independent source deck fixture validation");
        serde_json::from_slice::<Progress>(
            &fs::read(fixture.source.join("progress.json")).unwrap(),
        )
        .unwrap()
        .validate()
        .expect("independent source Progress fixture validation");
        if version == 2 {
            backup::verify_v2(fixture.source.clone())
                .expect("existing V3 accepts the independent bundle");
        }
        fixture
    }
    fn marker(&self) {
        fs::write(
            self.source.join(MARKER),
            serde_json::to_vec(&self.manifest).unwrap(),
        )
        .unwrap();
    }
    fn sync(&mut self) {
        let bytes = serde_json::to_vec(&self.source_progress).unwrap();
        self.manifest["progress_sha256"] = json!(sha256(&bytes).unwrap());
        fs::write(self.source.join("progress.json"), bytes).unwrap();
        self.marker();
    }
    fn media(&mut self, declared: bool) -> AssetRef {
        let reference = AssetStore::new(self.source.clone())
            .put(AssetKind::FileBlob, b"synthetic media original")
            .unwrap();
        if declared {
            self.manifest["assets"]
                .as_array_mut()
                .unwrap()
                .push(json!(reference));
        }
        self.source_progress["chats"] = json!([{
            "id":"synthetic-chat","title":"媒体","memo":"","draft":"草稿","exchanges":[],
            "draft_attachments":[{"original":reference,"image":null,"file_name":"fixture.txt","source_text":"","transcript":null}]
        }]);
        self.sync();
        reference
    }
    fn incoming_empty(&mut self) -> RootRef {
        let reference = empty_history(&self.source);
        self.source_progress["audio_history"] = json!(reference);
        self.manifest["history"] = json!({"root":reference,"objects":[reference.as_blob()]});
        self.sync();
        reference
    }
    fn incoming_trial(&mut self, id: u64, trash: bool) -> RootRef {
        let (root, references) = synthetic_history(&self.source, id, trash);
        self.source_progress["audio_history"] = json!(root);
        self.manifest["history"] = json!({"root":root,"objects":references});
        self.sync();
        root
    }
    fn preview(&self) -> backup::Prepared {
        backup::prepare(self.source.clone())
            .expect("valid prepare fixture")
            .preview(&self.storage, &self.current)
            .expect("valid preview fixture")
    }
    fn reject_prepare_twice(&self) {
        let before = ledger(&self.temp.0);
        for _ in 0..2 {
            assert!(backup::prepare(self.source.clone()).is_err());
            assert_eq!(ledger(&self.temp.0), before);
        }
    }
}

// TRANSITION PV-SOME-V1: P-A owns only the Err/ledger assertions in this test.
#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_transition_v1_some() {
    let _serial = SERIAL.lock().unwrap();
    let fixture = Fixture::new(1);
    let root = empty_history(&fixture.storage.dir);
    let disk = Progress {
        audio_history: Some(root),
        ..Progress::default()
    };
    fs::write(
        fixture.storage.dir.join("progress.json"),
        serde_json::to_vec_pretty(&disk).unwrap(),
    )
    .unwrap();
    let prepared = fixture.preview();
    assert!(
        prepared.restore_summary().is_some(),
        "preview must be issued before dispatch"
    );
    let expected_root = disk.audio_history.as_ref().unwrap().clone();
    let mut expected_ledger = ledger(&fixture.temp.0);
    let source_before = ledger(&fixture.source);
    let current_before = serde_json::to_vec_pretty(&fixture.current).unwrap();
    let old_deck = fs::read_to_string(fixture.storage.dir.join("custom.tsv")).unwrap();
    let old_progress = fs::read_to_string(fixture.storage.dir.join("progress.json")).unwrap();
    let expected_deck = fs::read_to_string(fixture.source.join("custom.tsv")).unwrap();
    let mut expected_progress = fixture.source_progress.clone();
    expected_progress["version"] = json!(2);
    expected_progress["audio_history"] = json!(expected_root);
    expected_progress["ai_calls"] = json!({"2026-12-14":4,"2026-12-15":7});
    let expected_progress: Progress = serde_json::from_value(expected_progress).unwrap();
    let expected_progress_bytes = serde_json::to_vec_pretty(&expected_progress).unwrap();
    let mut expected_memory = fixture.current.clone();
    expected_memory.audio_history = Some(expected_root.clone());
    let expected_memory_bytes = serde_json::to_vec_pretty(&expected_memory).unwrap();
    let (deck, saved) = prepared
        .restore(&fixture.storage, &fixture.current)
        .expect("P-A must apply a valid Some preview through real R");
    assert_eq!(
        serde_json::to_value(&deck).unwrap(),
        serde_json::to_value(model::parse_deck(&expected_deck).unwrap()).unwrap(),
        "returned deck includes every source field and order"
    );
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        serde_json::to_value(&expected_progress).unwrap(),
        "source non-history values, daily max calls, and planned root"
    );
    assert_eq!(
        fixture
            .storage
            .read_progress()
            .map(|p| serde_json::to_value(p).unwrap())
            .unwrap(),
        serde_json::to_value(&expected_progress).unwrap()
    );
    assert_eq!(
        fs::read(fixture.storage.dir.join("progress.json")).unwrap(),
        expected_progress_bytes
    );
    assert_eq!(
        fs::read_to_string(fixture.storage.dir.join("custom.tsv")).unwrap(),
        expected_deck
    );
    assert!(!fixture
        .storage
        .dir
        .join("pending-material-commit.json")
        .exists());
    assert!(!wordweave5::commit::pending(&fixture.storage.dir));
    assert_eq!(
        serde_json::to_vec_pretty(&fixture.current).unwrap(),
        current_before,
        "apply does not mutate unsaved current memory"
    );
    assert_eq!(ledger(&fixture.source), source_before);

    // Names contain timestamps; contents and the complete permitted file set are exact.
    let backups: Vec<_> = fs::read_dir(fixture.storage.dir.join("backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        backups.len(),
        2,
        "one memory snapshot and one completed R archive"
    );
    let memory = backups
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("progress-memory-before-restore-")
        })
        .expect("memory snapshot");
    let archive = backups
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("material-commit-")
        })
        .expect("real R completion archive");
    assert_ne!(memory, archive);
    assert_eq!(
        fs::read(memory).unwrap(),
        expected_memory_bytes,
        "Japanese draft CR/LF/tab preserved with latest disk root"
    );
    let archive_bytes = fs::read(archive).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&archive_bytes).unwrap(),
        json!({
            "version":2,"kind":"history_restore",
            "transaction":{
                "old_deck":old_deck,"old_progress":old_progress,
                "deck":expected_deck,
                "progress":String::from_utf8(expected_progress_bytes.clone()).unwrap()
            },
            "history":{"base":expected_root,"incoming":null,"next":expected_root}
        }),
        "completed dedicated R transaction keeps exact old and new metadata"
    );
    expected_ledger.insert(
        PathBuf::from("target/custom.tsv"),
        Item::File(expected_deck.into_bytes()),
    );
    expected_ledger.insert(
        PathBuf::from("target/progress.json"),
        Item::File(expected_progress_bytes),
    );
    expected_ledger.insert(PathBuf::from("target/backups"), Item::Directory);
    expected_ledger.insert(
        memory.strip_prefix(&fixture.temp.0).unwrap().to_owned(),
        Item::File(expected_memory_bytes),
    );
    expected_ledger.insert(
        archive.strip_prefix(&fixture.temp.0).unwrap().to_owned(),
        Item::File(archive_bytes),
    );
    assert_eq!(
        ledger(&fixture.temp.0),
        expected_ledger,
        "source and existing objects preserved; only planned files added or replaced"
    );
    let closure = HistoryReader::new(&fixture.storage)
        .verify_closure(&expected_root)
        .unwrap();
    assert_eq!(closure.objects, vec![expected_root.as_blob().clone()]);
}

// TRANSITION PV-SOME-V2: independent from every permanent rejection below.
#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_transition_v2_some() {
    let _serial = SERIAL.lock().unwrap();
    let mut fixture = Fixture::new(2);
    let (base, _) = synthetic_history(&fixture.storage.dir, 1, false);
    fs::write(
        fixture.storage.dir.join("progress.json"),
        serde_json::to_vec_pretty(&Progress {
            audio_history: Some(base.clone()),
            ..Progress::default()
        })
        .unwrap(),
    )
    .unwrap();
    HistoryReader::new(&fixture.storage)
        .verify_closure(&base)
        .expect("valid base with all revisions");
    fixture.incoming_trial(2, true);
    backup::verify_v2(fixture.source.clone()).expect("valid incoming with all revisions and trash");
    fixture.media(true);
    let prepared = fixture.preview();
    assert!(
        prepared.restore_summary().is_some(),
        "preview must be issued before dispatch"
    );
    // Assemble the union from immutable input documents, never the production union helper.
    let read_root = |path: &Path, reference: &RootRef| -> HistoryRoot {
        serde_json::from_slice(
            &fs::read(
                path.join("audio-history/assets")
                    .join(format!("{}.bin", reference.as_blob().sha256.as_str())),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let incoming: RootRef =
        serde_json::from_value(fixture.source_progress["audio_history"].clone()).unwrap();
    let base_doc = read_root(&fixture.storage.dir, &base);
    let incoming_doc = read_root(&fixture.source, &incoming);
    let first = TrialId::parse("00000000-0000-4000-8000-000000000001").unwrap();
    let second = TrialId::parse("00000000-0000-4000-8000-000000000002").unwrap();
    let expected_union = HistoryRoot {
        schema_version: 1,
        revision: 3,
        next_save_sequence: 3,
        trials: BTreeMap::from([
            (
                first.clone(),
                TrialHead {
                    document: base_doc.trials[&first].document.clone(),
                    admitted_sequence: 1,
                },
            ),
            (
                second.clone(),
                TrialHead {
                    document: incoming_doc.trials[&second].document.clone(),
                    admitted_sequence: 2,
                },
            ),
        ]),
        receipts: BTreeMap::new(),
    };
    let expected_union_bytes = serde_json::to_vec(&expected_union).unwrap();
    let expected_root = RootRef::new(BlobRef {
        sha256: Sha256::parse(&sha256(&expected_union_bytes).unwrap()).unwrap(),
        bytes: expected_union_bytes.len() as u64,
    });
    let mut expected_ledger = ledger(&fixture.temp.0);
    // Both complete input histories (including original roots), plus declared media.
    // Duplicate original bytes must reuse their existing path.
    for (path, item) in ledger(&fixture.source) {
        if path.starts_with("audio-history") || path.starts_with("assets") {
            let target_path = PathBuf::from("target").join(&path);
            if let Some(existing) = expected_ledger.get(&target_path) {
                assert_eq!(existing, &item, "shared immutable input bytes");
            } else {
                expected_ledger.insert(target_path, item);
            }
        }
    }
    expected_ledger.insert(
        PathBuf::from("target/audio-history/assets")
            .join(format!("{}.bin", expected_root.as_blob().sha256.as_str())),
        Item::File(expected_union_bytes),
    );
    let source_before = ledger(&fixture.source);
    let current_before = serde_json::to_vec_pretty(&fixture.current).unwrap();
    let old_deck = fs::read_to_string(fixture.storage.dir.join("custom.tsv")).unwrap();
    let old_progress = fs::read_to_string(fixture.storage.dir.join("progress.json")).unwrap();
    let expected_deck = fs::read_to_string(fixture.source.join("custom.tsv")).unwrap();
    let mut expected_progress = fixture.source_progress.clone();
    expected_progress["version"] = json!(2);
    expected_progress["audio_history"] = json!(expected_root);
    expected_progress["ai_calls"] = json!({"2026-12-14":4,"2026-12-15":7});
    let expected_progress: Progress = serde_json::from_value(expected_progress).unwrap();
    let expected_progress_bytes = serde_json::to_vec_pretty(&expected_progress).unwrap();
    let mut expected_memory = fixture.current.clone();
    expected_memory.audio_history = Some(base.clone());
    let expected_memory_bytes = serde_json::to_vec_pretty(&expected_memory).unwrap();
    let (deck, saved) = prepared
        .restore(&fixture.storage, &fixture.current)
        .expect("P-A must apply a valid Some preview through real R");
    assert_eq!(
        serde_json::to_value(&deck).unwrap(),
        serde_json::to_value(model::parse_deck(&expected_deck).unwrap()).unwrap(),
        "returned deck includes every source field and order"
    );
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        serde_json::to_value(&expected_progress).unwrap(),
        "source non-history values, daily max calls, and planned root"
    );
    assert_eq!(
        fixture
            .storage
            .read_progress()
            .map(|p| serde_json::to_value(p).unwrap())
            .unwrap(),
        serde_json::to_value(&expected_progress).unwrap()
    );
    assert_eq!(
        fs::read(fixture.storage.dir.join("progress.json")).unwrap(),
        expected_progress_bytes
    );
    assert_eq!(
        fs::read_to_string(fixture.storage.dir.join("custom.tsv")).unwrap(),
        expected_deck
    );
    assert!(!fixture
        .storage
        .dir
        .join("pending-material-commit.json")
        .exists());
    assert!(!wordweave5::commit::pending(&fixture.storage.dir));
    assert_eq!(
        serde_json::to_vec_pretty(&fixture.current).unwrap(),
        current_before,
        "apply does not mutate unsaved current memory"
    );
    assert_eq!(ledger(&fixture.source), source_before);

    // Names contain timestamps; contents and the complete permitted file set are exact.
    let backups: Vec<_> = fs::read_dir(fixture.storage.dir.join("backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        backups.len(),
        2,
        "one memory snapshot and one completed R archive"
    );
    let memory = backups
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("progress-memory-before-restore-")
        })
        .expect("memory snapshot");
    let archive = backups
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("material-commit-")
        })
        .expect("real R completion archive");
    assert_ne!(memory, archive);
    assert_eq!(
        fs::read(memory).unwrap(),
        expected_memory_bytes,
        "Japanese draft CR/LF/tab preserved with latest disk root"
    );
    let archive_bytes = fs::read(archive).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&archive_bytes).unwrap(),
        json!({
            "version":2,"kind":"history_restore",
            "transaction":{
                "old_deck":old_deck,"old_progress":old_progress,
                "deck":expected_deck,
                "progress":String::from_utf8(expected_progress_bytes.clone()).unwrap()
            },
            "history":{"base":base,"incoming":incoming,"next":expected_root}
        }),
        "completed dedicated R transaction keeps exact old and new metadata"
    );
    expected_ledger.insert(
        PathBuf::from("target/custom.tsv"),
        Item::File(expected_deck.into_bytes()),
    );
    expected_ledger.insert(
        PathBuf::from("target/progress.json"),
        Item::File(expected_progress_bytes),
    );
    expected_ledger.insert(PathBuf::from("target/backups"), Item::Directory);
    expected_ledger.insert(
        memory.strip_prefix(&fixture.temp.0).unwrap().to_owned(),
        Item::File(expected_memory_bytes),
    );
    expected_ledger.insert(
        archive.strip_prefix(&fixture.temp.0).unwrap().to_owned(),
        Item::File(archive_bytes),
    );
    assert_eq!(
        ledger(&fixture.temp.0),
        expected_ledger,
        "source and existing objects preserved; only planned files added or replaced"
    );
    let reader = HistoryReader::new(&fixture.storage);
    let closure = reader
        .verify_closure(&expected_root)
        .expect("all restored revisions and original remain readable");
    assert_eq!(
        closure.objects.len(),
        6,
        "shared original, four revisions, merged root"
    );
    assert_eq!(
        read_root(&fixture.storage.dir, &expected_root),
        expected_union
    );
    for (id, trashed) in [(first, false), (second, true)] {
        let head = &expected_union.trials[&id].document;
        let read_document = |reference: &BlobRef| -> Value {
            serde_json::from_slice(
                &fs::read(
                    fixture
                        .storage
                        .dir
                        .join("audio-history/assets")
                        .join(format!("{}.bin", reference.sha256.as_str())),
                )
                .unwrap(),
            )
            .unwrap()
        };
        let latest = read_document(head);
        assert_eq!(latest["revision"], json!(2));
        assert_eq!(latest["id"], json!(id.as_str()));
        assert_eq!(latest["trashed_at"].is_null(), !trashed);
        if trashed {
            assert_eq!(
                latest["trashed_at"],
                json!({"utc_millis":1700000000000_i64,"offset_minutes":540})
            );
        }
        let previous: BlobRef = serde_json::from_value(latest["previous"].clone()).unwrap();
        let first_revision = read_document(&previous);
        assert_eq!(first_revision["revision"], json!(1));
        assert_eq!(first_revision["id"], json!(id.as_str()));
        assert!(first_revision["previous"].is_null());
        assert!(first_revision["trashed_at"].is_null());
    }
    let media: AssetRef = serde_json::from_value(fixture.manifest["assets"][0].clone()).unwrap();
    assert_eq!(
        AssetStore::new(fixture.storage.dir.clone())
            .read(&media)
            .unwrap(),
        b"synthetic media original"
    );
}

#[test]
fn pv_v1_without_preview_keeps_legacy_success_and_exact_unsaved_memory() {
    let _serial = SERIAL.lock().unwrap();
    let mut fixture = Fixture::new(1);
    let media = fixture.media(true);
    let source_before = ledger(&fixture.source);
    let prepared = backup::prepare(fixture.source.clone()).unwrap();
    assert!(prepared.restore_summary().is_none());
    let (deck, saved) = prepared
        .restore(&fixture.storage, &fixture.current)
        .unwrap();
    assert_eq!(model::deck_text(&deck), model::deck_text(&entries()));
    assert_eq!(
        saved.ai_calls,
        BTreeMap::from([("2026-12-14".into(), 4), ("2026-12-15".into(), 7)])
    );
    assert_eq!(
        saved.japanese_drafts,
        BTreeMap::from([("saved".into(), "保存済み日本語".into())])
    );
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        serde_json::to_value(fixture.storage.read_progress().unwrap()).unwrap()
    );
    assert_eq!(
        AssetStore::new(fixture.storage.dir.clone())
            .read(&media)
            .unwrap(),
        b"synthetic media original"
    );
    let memories: Vec<_> = fs::read_dir(fixture.storage.dir.join("backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("progress-memory-before-restore-")
        })
        .collect();
    assert_eq!(memories.len(), 1);
    assert_eq!(
        fs::read(&memories[0]).unwrap(),
        serde_json::to_vec_pretty(&fixture.current).unwrap()
    );
    assert_eq!(ledger(&fixture.source), source_before);
}

#[test]
fn pv_v2_without_preview_refuses_with_and_without_incoming_history() {
    let _serial = SERIAL.lock().unwrap();
    for incoming in [false, true] {
        let mut fixture = Fixture::new(2);
        if incoming {
            fixture.incoming_empty();
        }
        let before = ledger(&fixture.temp.0);
        for _ in 0..2 {
            let prepared =
                backup::prepare(fixture.source.clone()).expect("v2 valid before dispatch");
            assert!(prepared.restore_summary().is_none());
            assert!(prepared
                .restore(&fixture.storage, &fixture.current)
                .is_err());
            assert_eq!(ledger(&fixture.temp.0), before, "incoming={incoming}");
        }
    }
}

#[test]
fn pv_v1_object_unknown_fields_and_positional_array_preserve_legacy_acceptance() {
    let _serial = SERIAL.lock().unwrap();
    for positional in [false, true] {
        let mut fixture = Fixture::new(1);
        let media = fixture.media(true);
        fixture.manifest["future_legacy_field"] = json!({"arbitrary":true});
        fixture.marker();
        if positional {
            fs::write(
                fixture.source.join(MARKER),
                serde_json::to_vec(&json!([
                    1,
                    fixture.manifest["deck_sha256"],
                    fixture.manifest["progress_sha256"],
                    [media]
                ]))
                .unwrap(),
            )
            .unwrap();
        }
        let before = ledger(&fixture.temp.0);
        let prepared = backup::prepare(fixture.source.clone()).unwrap();
        assert_eq!(prepared.media_count(), 1);
        assert!(prepared.restore_summary().is_none());
        #[cfg(not(feature = "early-trial"))]
        let prepared = prepared
            .preview(&fixture.storage, &fixture.current)
            .expect("normal target accepts legacy object and positional source");
        drop(prepared);
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[test]
fn pv_marker_unknown_duplicate_versions_and_invalid_arrays_reject_without_writes() {
    let _serial = SERIAL.lock().unwrap();
    for text in [
        "[]",
        "[2,\"x\",\"y\",[]]",
        "[1,\"x\",\"y\"]",
        "[1,\"x\",\"y\",[],0]",
        "[\"1\",\"x\",\"y\",[]]",
        "{\"version\":1,\"version\":1}",
        "{\"version\":99}",
    ] {
        let fixture = Fixture::new(1);
        fs::write(fixture.source.join(MARKER), text).unwrap();
        fixture.reject_prepare_twice();
    }
    let mut fixture = Fixture::new(2);
    fixture.manifest["unexpected"] = json!(true);
    fixture.marker();
    fixture.reject_prepare_twice();
    for version in [1, 2] {
        let fixture = Fixture::new(version);
        let valid = serde_json::to_string(&fixture.manifest).unwrap();
        let duplicate = format!(
            "{},\"version\":{version}}}",
            valid.strip_suffix('}').unwrap()
        );
        fs::write(fixture.source.join(MARKER), duplicate).unwrap();
        fixture.reject_prepare_twice();
    }
    let fixture = Fixture::new(2);
    fs::write(
        fixture.source.join(MARKER),
        serde_json::to_vec(&json!([
            2,
            fixture.manifest["deck_sha256"],
            fixture.manifest["progress_sha256"],
            [],
            fixture.manifest["history"],
            fixture.manifest["omissions"]
        ]))
        .unwrap(),
    )
    .unwrap();
    fixture.reject_prepare_twice();
}

#[test]
fn pv_v1_history_is_rejected_even_with_valid_current_wire_progress() {
    let _serial = SERIAL.lock().unwrap();
    let mut fixture = Fixture::new(1);
    let root = empty_history(&fixture.source);
    fixture.source_progress["version"] = json!(2);
    fixture.source_progress["audio_history"] = json!(root);
    fixture.sync();
    fixture.reject_prepare_twice();
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_preview_cancel_and_repeat_are_readonly_and_release_the_progress_guard() {
    let _serial = SERIAL.lock().unwrap();
    let fixture = Fixture::new(2);
    let before = ledger(&fixture.temp.0);
    for _ in 0..2 {
        let prepared = fixture.preview();
        assert!(prepared.restore_summary().is_some());
        // A second preview while the first is alive proves the first owns no guard.
        let second = fixture.preview();
        drop((prepared, second));
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_public_path_mutation_same_destination_is_not_authority() {
    let _serial = SERIAL.lock().unwrap();
    let fixture = Fixture::new(1);
    let mut prepared = backup::prepare(fixture.source.clone()).unwrap();
    prepared.path = fixture.source.join(".");
    assert_ne!(prepared.path.as_os_str(), fixture.source.as_os_str());
    assert_eq!(
        fs::canonicalize(&prepared.path).unwrap(),
        fs::canonicalize(&fixture.source).unwrap()
    );
    let before = ledger(&fixture.temp.0);
    assert!(prepared
        .preview(&fixture.storage, &fixture.current)
        .is_err());
    assert_eq!(ledger(&fixture.temp.0), before);
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_public_entry_tsv_equivalent_mutation_is_rejected() {
    let _serial = SERIAL.lock().unwrap();
    let fixture = Fixture::new(1);
    let mut prepared = backup::prepare(fixture.source.clone()).unwrap();
    let old = model::deck_text(&prepared.deck);
    prepared.deck[0].meaning = "日本語\t意味".into();
    assert_eq!(
        model::deck_text(&prepared.deck),
        old,
        "fixture exercises lossy TSV equivalence"
    );
    let before = ledger(&fixture.temp.0);
    assert!(prepared
        .preview(&fixture.storage, &fixture.current)
        .is_err());
    assert_eq!(ledger(&fixture.temp.0), before);
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_public_progress_and_entry_order_mutations_are_rejected() {
    let _serial = SERIAL.lock().unwrap();
    for mutation in 0..3 {
        let fixture = Fixture::new(2);
        let mut prepared = backup::prepare(fixture.source.clone()).unwrap();
        match mutation {
            0 => {
                prepared
                    .progress
                    .japanese_drafts
                    .insert("changed".into(), "別の日本語".into());
            }
            1 => {
                prepared.progress.ai_calls.insert("2026-12-15".into(), 99);
            }
            _ => prepared.deck.swap(0, 1),
        }
        let before = ledger(&fixture.temp.0);
        assert!(prepared
            .preview(&fixture.storage, &fixture.current)
            .is_err());
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_source_metadata_exact_bytes_and_media_are_sealed_between_prepare_and_preview() {
    let _serial = SERIAL.lock().unwrap();
    for name in [MARKER, "custom.tsv", "progress.json", "media"] {
        let mut fixture = Fixture::new(2);
        let media = fixture.media(true);
        let prepared = backup::prepare(fixture.source.clone()).unwrap();
        let path = if name == "media" {
            fixture
                .source
                .join("assets")
                .join(format!("{}.bin", media.id))
        } else {
            fixture.source.join(name)
        };
        let mut bytes = fs::read(&path).unwrap();
        if name == "media" {
            bytes[0] ^= 1;
        } else {
            bytes.push(b' ');
        }
        fs::write(&path, bytes).unwrap();
        let before = ledger(&fixture.temp.0);
        assert!(
            prepared
                .preview(&fixture.storage, &fixture.current)
                .is_err(),
            "{name}"
        );
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_existing_corrupt_media_is_not_missing_and_never_repaired() {
    let _serial = SERIAL.lock().unwrap();
    for directory in [false, true] {
        let mut fixture = Fixture::new(2);
        let media = fixture.media(true);
        let path = fixture
            .storage
            .dir
            .join("assets")
            .join(format!("{}.bin", media.id));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if directory {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, b"Synthetic media original").unwrap();
        }
        let before = ledger(&fixture.temp.0);
        let prepared = backup::prepare(fixture.source.clone()).unwrap();
        assert!(prepared
            .preview(&fixture.storage, &fixture.current)
            .is_err());
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_v1_undeclared_reference_requires_existing_exact_target_media() {
    let _serial = SERIAL.lock().unwrap();
    for present in [false, true] {
        let mut fixture = Fixture::new(1);
        let media = fixture.media(false);
        if present {
            assert_eq!(
                AssetStore::new(fixture.storage.dir.clone())
                    .put(AssetKind::FileBlob, b"synthetic media original")
                    .unwrap(),
                media
            );
        }
        let prepared = backup::prepare(fixture.source.clone())
            .expect("legacy references need not be declared");
        assert_eq!(prepared.media_count(), 0);
        let before = ledger(&fixture.temp.0);
        let result = prepared.preview(&fixture.storage, &fixture.current);
        assert_eq!(
            result.is_ok(),
            present,
            "never silently import undeclared legacy media"
        );
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_v2_incoming_none_keeps_current_history_and_not_observed_omissions() {
    let _serial = SERIAL.lock().unwrap();
    let mut fixture = Fixture::new(2);
    let root = empty_history(&fixture.storage.dir);
    let current = Progress {
        audio_history: Some(root.clone()),
        ..fixture.current.clone()
    };
    fs::write(
        fixture.storage.dir.join("progress.json"),
        serde_json::to_vec_pretty(&current).unwrap(),
    )
    .unwrap();
    HistoryReader::new(&fixture.storage)
        .verify_closure(&root)
        .expect("valid current root fixture");
    let before = ledger(&fixture.temp.0);
    let prepared = fixture.preview();
    let summary = prepared.restore_summary().unwrap();
    assert!(!summary.history_root_changed());
    assert_eq!(summary.history_next_count(), 0);
    assert_eq!(
        summary.omissions().unwrap(),
        &backup::BackupOmissions {
            runtime: backup::RuntimeObservation::NotObserved {},
            recovery: backup::RecoveryObservation::NotObserved {}
        }
    );
    assert_eq!(ledger(&fixture.temp.0), before);
    drop(prepared);
    fixture.manifest["omissions"] = json!({
        "runtime":{"status":"observed","unsaved_originals":0,"unsaved_results":0,"active_analysis":0,"active_advice":0},
        "recovery":{"status":"observed","coverage":"complete","items":[],"diagnostics":[]}
    });
    fixture.marker();
    let before = ledger(&fixture.temp.0);
    let prepared = fixture.preview();
    assert_eq!(
        prepared.restore_summary().unwrap().omissions(),
        Some(&backup::BackupOmissions {
            runtime: backup::RuntimeObservation::Observed {
                unsaved_originals: 0,
                unsaved_results: 0,
                active_analysis: 0,
                active_advice: 0
            },
            recovery: backup::RecoveryObservation::Observed {
                coverage: backup::RecoveryCoverage::Complete,
                items: vec![],
                diagnostics: vec![]
            },
        })
    );
    assert_eq!(ledger(&fixture.temp.0), before);
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_summary_deck_absent_empty_parse_failure_and_sorted_changes() {
    let _serial = SERIAL.lock().unwrap();
    for absent in [false, true] {
        let fixture = Fixture::new(2);
        let path = fixture.storage.dir.join("custom.tsv");
        if absent {
            fs::remove_file(path).unwrap();
        } else {
            fs::write(path, "").unwrap();
        }
        let before = ledger(&fixture.temp.0);
        let prepared = fixture.preview();
        let summary = prepared.restore_summary().unwrap();
        assert_eq!(
            summary.old_deck_count(),
            if absent { None } else { Some(0) }
        );
        assert_eq!(summary.new_deck_count(), 2);
        let mut expected: Vec<_> = entries().into_iter().map(|entry| entry.id).collect();
        expected.sort();
        assert_eq!(summary.added_ids(), expected);
        assert!(summary.changed_ids().is_empty());
        assert!(summary.removed_ids().is_empty());
        assert_eq!(ledger(&fixture.temp.0), before);
    }
    let mut fixture = Fixture::new(2);
    let mut three = model::parse_deck(model::BUILTIN_DECK).unwrap();
    three.truncate(3);
    fs::write(
        fixture.storage.dir.join("custom.tsv"),
        model::deck_text(&three[1..]),
    )
    .unwrap();
    let added = three[0].id.clone();
    let changed = three[1].id.clone();
    let removed = three[2].id.clone();
    three.truncate(2);
    three[1].meaning = "改訂".into();
    three.reverse();
    let text = model::deck_text(&three);
    fs::write(fixture.source.join("custom.tsv"), &text).unwrap();
    fixture.manifest["deck_sha256"] = json!(sha256(text.as_bytes()).unwrap());
    fixture.marker();
    let before = ledger(&fixture.temp.0);
    let prepared = fixture.preview();
    let summary = prepared.restore_summary().unwrap();
    assert_eq!(summary.old_deck_count(), Some(2));
    assert_eq!(summary.new_deck_count(), 2);
    assert_eq!(summary.added_ids(), [added]);
    assert_eq!(summary.changed_ids(), [changed]);
    assert_eq!(summary.removed_ids(), [removed]);
    assert_eq!(
        model::deck_text(&prepared.deck),
        text,
        "planned order preserved"
    );
    assert_eq!(ledger(&fixture.temp.0), before);
    fs::write(fixture.storage.dir.join("custom.tsv"), "broken\trow\n").unwrap();
    let before = ledger(&fixture.temp.0);
    assert!(backup::prepare(fixture.source.clone())
        .unwrap()
        .preview(&fixture.storage, &fixture.current)
        .is_err());
    assert_eq!(ledger(&fixture.temp.0), before);
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_public_entry_every_field_and_nested_order_is_sealed() {
    let _serial = SERIAL.lock().unwrap();
    for field in [
        "id",
        "base",
        "meaning",
        "level",
        "business",
        "elevated",
        "register",
        "usage",
        "context",
        "example",
        "translation",
        "question",
        "explanation",
        "tag",
    ] {
        let fixture = Fixture::new(2);
        let mut prepared = backup::prepare(fixture.source.clone()).unwrap();
        let mut entry = serde_json::to_value(&prepared.deck[0]).unwrap();
        let suffix = if field == "id" {
            "_changed"
        } else {
            " changed"
        };
        entry[field] = json!(format!("{}{suffix}", entry[field].as_str().unwrap()));
        prepared.deck[0] = serde_json::from_value(entry).unwrap();
        let before = ledger(&fixture.temp.0);
        assert!(
            prepared
                .preview(&fixture.storage, &fixture.current)
                .is_err(),
            "{field}"
        );
        assert_eq!(ledger(&fixture.temp.0), before);
    }
    for (outer, inner) in [
        ("answers", "append"),
        ("answers", "reverse"),
        ("replacements", "phrase"),
        ("replacements", "meaning"),
        ("replacements", "conditions"),
        ("replacements", "reverse"),
        ("examples", "english"),
        ("examples", "japanese"),
        ("examples", "note"),
        ("examples", "reverse"),
    ] {
        let fixture = Fixture::new(2);
        let mut prepared = backup::prepare(fixture.source.clone()).unwrap();
        let original = serde_json::to_value(&prepared.deck[0]).unwrap();
        let mut entry = original.clone();
        if inner == "reverse" {
            entry[outer].as_array_mut().unwrap().reverse();
        } else if inner == "append" {
            entry[outer]
                .as_array_mut()
                .unwrap()
                .push(json!("additional answer"));
        } else {
            entry[outer][0][inner] = json!("changed nested field");
        }
        assert_ne!(entry, original, "fixture mutation must be effective");
        prepared.deck[0] = serde_json::from_value(entry).unwrap();
        let before = ledger(&fixture.temp.0);
        assert!(
            prepared
                .preview(&fixture.storage, &fixture.current)
                .is_err(),
            "{outer}/{inner}"
        );
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_history_merge_summary_counts_trials_trash_and_missing_bytes_not_versions() {
    let _serial = SERIAL.lock().unwrap();
    let mut fixture = Fixture::new(2);
    let (base, _) = synthetic_history(&fixture.storage.dir, 1, false);
    fs::write(
        fixture.storage.dir.join("progress.json"),
        serde_json::to_vec_pretty(&Progress {
            audio_history: Some(base.clone()),
            ..Progress::default()
        })
        .unwrap(),
    )
    .unwrap();
    HistoryReader::new(&fixture.storage)
        .verify_closure(&base)
        .unwrap();
    fixture.incoming_trial(2, true);
    let incoming = backup::verify_v2(fixture.source.clone()).unwrap();
    assert_eq!(
        incoming.history_closure().objects.len(),
        4,
        "original, two revisions, source root"
    );
    let read_root = |base_path: &Path, reference: &RootRef| -> HistoryRoot {
        serde_json::from_slice(
            &fs::read(
                base_path
                    .join("audio-history/assets")
                    .join(format!("{}.bin", reference.as_blob().sha256.as_str())),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let base_doc = read_root(&fixture.storage.dir, &base);
    let incoming_doc = read_root(&fixture.source, incoming.history_root().unwrap());
    let first = TrialId::parse("00000000-0000-4000-8000-000000000001").unwrap();
    let second = TrialId::parse("00000000-0000-4000-8000-000000000002").unwrap();
    let expected_merged = HistoryRoot {
        schema_version: 1,
        revision: 3,
        next_save_sequence: 3,
        trials: BTreeMap::from([
            (
                first.clone(),
                TrialHead {
                    document: base_doc.trials[&first].document.clone(),
                    admitted_sequence: 1,
                },
            ),
            (
                second.clone(),
                TrialHead {
                    document: incoming_doc.trials[&second].document.clone(),
                    admitted_sequence: 2,
                },
            ),
        ]),
        receipts: BTreeMap::new(),
    };
    let expected_merged_bytes = serde_json::to_vec(&expected_merged).unwrap();
    let missing: Vec<_> = incoming
        .history_closure()
        .objects
        .iter()
        .filter(|reference| {
            !fixture
                .storage
                .dir
                .join("audio-history/assets")
                .join(format!("{}.bin", reference.sha256.as_str()))
                .exists()
        })
        .collect();
    assert_eq!(missing.len(), 3, "only shared original is already retained");
    let expected_added_bytes =
        missing.iter().map(|r| r.bytes).sum::<u64>() + expected_merged_bytes.len() as u64;
    let before = ledger(&fixture.temp.0);
    let prepared = fixture.preview();
    let summary = prepared.restore_summary().unwrap();
    assert_eq!(
        summary
            .history_added()
            .iter()
            .map(|id| id.as_str())
            .collect::<Vec<_>>(),
        ["00000000-0000-4000-8000-000000000002"]
    );
    assert!(summary.history_duplicates().is_empty());
    assert_eq!(summary.history_next_count(), 2);
    assert_eq!(summary.history_trash_count(), 1);
    assert!(summary.history_root_changed());
    assert_eq!(summary.history_quota().intent_delta_bytes, 0);
    assert_eq!(
        summary.history_quota().added_object_bytes,
        expected_added_bytes
    );
    assert_eq!(
        summary.history_quota().projected_bytes,
        summary.history_quota().before.retained_bytes + summary.history_quota().added_object_bytes
    );
    assert_eq!(ledger(&fixture.temp.0), before);
    let mut duplicate = Fixture::new(2);
    let (base, _) = synthetic_history(&duplicate.storage.dir, 1, true);
    fs::write(
        duplicate.storage.dir.join("progress.json"),
        serde_json::to_vec_pretty(&Progress {
            audio_history: Some(base.clone()),
            ..Progress::default()
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(duplicate.incoming_trial(1, true), base);
    let before = ledger(&duplicate.temp.0);
    let prepared = duplicate.preview();
    let summary = prepared.restore_summary().unwrap();
    assert!(summary.history_added().is_empty());
    assert_eq!(
        summary
            .history_duplicates()
            .iter()
            .map(|id| id.as_str())
            .collect::<Vec<_>>(),
        ["00000000-0000-4000-8000-000000000001"]
    );
    assert_eq!(summary.history_next_count(), 1);
    assert_eq!(summary.history_trash_count(), 1);
    assert!(!summary.history_root_changed());
    assert_eq!(summary.history_quota().added_object_bytes, 0);
    assert_eq!(ledger(&duplicate.temp.0), before);
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_history_conflicting_head_and_corrupt_closure_refuse_readonly() {
    let _serial = SERIAL.lock().unwrap();
    for conflict in [false, true] {
        let mut fixture = Fixture::new(2);
        let (base, _) = synthetic_history(&fixture.storage.dir, 1, false);
        fs::write(
            fixture.storage.dir.join("progress.json"),
            serde_json::to_vec_pretty(&Progress {
                audio_history: Some(base.clone()),
                ..Progress::default()
            })
            .unwrap(),
        )
        .unwrap();
        fixture.incoming_trial(if conflict { 1 } else { 2 }, true);
        let prepared =
            backup::prepare(fixture.source.clone()).expect("valid source before target conflict");
        if !conflict {
            let path = fixture
                .storage
                .dir
                .join("audio-history/assets")
                .join(format!("{}.bin", base.as_blob().sha256.as_str()));
            let mut bytes = fs::read(&path).unwrap();
            bytes[0] ^= 1;
            fs::write(path, bytes).unwrap();
        }
        let before = ledger(&fixture.temp.0);
        assert!(prepared
            .preview(&fixture.storage, &fixture.current)
            .is_err());
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_existing_media_hardlink_and_read_denial_refuse_without_repair() {
    use std::os::windows::fs::OpenOptionsExt;
    let _serial = SERIAL.lock().unwrap();
    for hardlink in [false, true] {
        let mut fixture = Fixture::new(2);
        let media = fixture.media(true);
        let store = AssetStore::new(fixture.storage.dir.clone());
        store
            .put(AssetKind::FileBlob, b"synthetic media original")
            .unwrap();
        let path = fixture
            .storage
            .dir
            .join("assets")
            .join(format!("{}.bin", media.id));
        assert_eq!(fs::read(&path).unwrap(), b"synthetic media original");
        if hardlink {
            fs::hard_link(&path, fixture.temp.0.join("retained-alias"))
                .expect("real hardlink fixture");
        }
        let before = ledger(&fixture.temp.0);
        let hold = if hardlink {
            None
        } else {
            Some(
                fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&path)
                    .expect("real exclusive read-denial fixture"),
            )
        };
        if !hardlink {
            assert!(fs::read(&path).is_err(), "fixture must deny ordinary read");
        }
        let prepared = backup::prepare(fixture.source.clone()).expect("source remains readable");
        assert!(prepared
            .preview(&fixture.storage, &fixture.current)
            .is_err());
        drop(hold);
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

#[cfg(feature = "early-trial")]
#[test]
fn pv_early_v1_new_preview_refuses_without_changing_legacy_source_or_target() {
    let _serial = SERIAL.lock().unwrap();
    let fixture = Fixture::new(1);
    let prepared = backup::prepare(fixture.source.clone()).expect("legacy read remains available");
    let before = ledger(&fixture.temp.0);
    assert!(
        prepared
            .preview(&fixture.storage, &fixture.current)
            .is_err(),
        "P-I cannot issue an early-trial target"
    );
    assert_eq!(ledger(&fixture.temp.0), before);
}

#[cfg(feature = "early-trial")]
#[test]
fn pv_early_v2_new_preview_refuses_with_and_without_incoming_history() {
    let _serial = SERIAL.lock().unwrap();
    for incoming in [false, true] {
        let mut fixture = Fixture::new(2);
        if incoming {
            fixture.incoming_empty();
        }
        let prepared = backup::prepare(fixture.source.clone()).expect("v2 read remains available");
        let before = ledger(&fixture.temp.0);
        assert!(prepared
            .preview(&fixture.storage, &fixture.current)
            .is_err());
        assert_eq!(ledger(&fixture.temp.0), before);
    }
}

// AH-AC16 / P-V Post P2: v1 prepare bounds source bytes, whereas preview
// additionally bounds normalized v2 output. A typed preview seal must not
// silently narrow the legacy prepare contract (preview design section 2).
#[cfg(not(feature = "early-trial"))]
#[test]
fn pv_v1_raw_progress_at_limit_prepares_but_oversized_normalized_preview_refuses() {
    use std::io::{self, BufReader, BufWriter, Read, Write};

    const RAW_LIMIT: u64 = 100_000_000;
    const PREFIX: &str = r#"{"version":1,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{},"japanese_drafts":{"boundary":"合成"#;
    const SUFFIX: &[u8] = b"\"}}";

    // Count actual serde output, without storing another 100 MB representation
    // or consulting the restore implementation's bounded serializer.
    struct ByteCount(u64);
    impl Write for ByteCount {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_add(u64::try_from(bytes.len()).unwrap())
                .ok_or_else(|| io::Error::other("independent byte count overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn names(path: &Path) -> Vec<std::ffi::OsString> {
        let mut result: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        result.sort();
        result
    }

    let _serial = SERIAL.lock().unwrap();
    let mut fixture = Fixture::new(1);
    let progress_path = fixture.source.join("progress.json");
    let payload_bytes = RAW_LIMIT
        .checked_sub(PREFIX.len() as u64 + SUFFIX.len() as u64)
        .unwrap();
    {
        let mut writer = BufWriter::new(fs::File::create(&progress_path).unwrap());
        writer.write_all(PREFIX.as_bytes()).unwrap();
        let chunk = [b'x'; 64 * 1024];
        let mut remaining = payload_bytes;
        while remaining != 0 {
            let count = remaining.min(chunk.len() as u64) as usize;
            writer.write_all(&chunk[..count]).unwrap();
            remaining -= count as u64;
        }
        writer.write_all(SUFFIX).unwrap();
        writer.flush().unwrap();
    }
    assert_eq!(fs::metadata(&progress_path).unwrap().len(), RAW_LIMIT);
    // Existing SHA API takes a slice. Release this sole raw buffer before the
    // independent decode and before either production operation.
    let raw_hash = {
        let bytes = fs::read(&progress_path).unwrap();
        assert_eq!(bytes.len() as u64, RAW_LIMIT);
        sha256(&bytes).unwrap()
    };
    fixture.manifest["progress_sha256"] = json!(raw_hash);
    fixture.marker();

    let normalized_bytes = {
        let progress: Progress =
            serde_json::from_reader(BufReader::new(fs::File::open(&progress_path).unwrap()))
                .expect("FIXTURE: exact-cap raw wire1 must decode independently");
        progress
            .validate()
            .expect("FIXTURE: raw wire1 content is valid, not a size-only malformed input");
        assert_eq!(progress.version, 2, "wire1 normalizes to typed v2");
        assert!(progress.audio_history.is_none());
        assert_eq!(progress.japanese_drafts.len(), 1);
        let draft = &progress.japanese_drafts["boundary"];
        assert!(draft.starts_with("合成"));
        assert_eq!(draft.len() as u64, payload_bytes + "合成".len() as u64);
        let mut count = ByteCount(0);
        serde_json::to_writer_pretty(&mut count, &progress).unwrap();
        assert!(
            count.0 > RAW_LIMIT,
            "FIXTURE: normalized v2 output must exceed the cap even though raw is exact"
        );
        count.0
    }; // Drop the independently decoded large draft before calling prepare.
    println!(
        "PV_V1_RAW_BOUNDARY raw={RAW_LIMIT} normalized={normalized_bytes} excess={}",
        normalized_bytes - RAW_LIMIT
    );

    let target_before = ledger(&fixture.storage.dir);
    let root_names = names(&fixture.temp.0);
    let source_names = names(&fixture.source);
    let marker_before = fs::read(fixture.source.join(MARKER)).unwrap();
    let deck_before = fs::read(fixture.source.join("custom.tsv")).unwrap();
    let assert_unchanged = || {
        assert_eq!(ledger(&fixture.storage.dir), target_before);
        assert_eq!(names(&fixture.temp.0), root_names);
        assert_eq!(names(&fixture.source), source_names);
        assert_eq!(
            fs::read(fixture.source.join(MARKER)).unwrap(),
            marker_before
        );
        assert_eq!(
            fs::read(fixture.source.join("custom.tsv")).unwrap(),
            deck_before
        );
        assert_eq!(fs::metadata(&progress_path).unwrap().len(), RAW_LIMIT);
        // Exact source comparison with bounded buffers; no giant ledger copy.
        let mut reader = BufReader::new(fs::File::open(&progress_path).unwrap());
        let mut prefix = vec![0; PREFIX.len()];
        reader.read_exact(&mut prefix).unwrap();
        assert_eq!(prefix, PREFIX.as_bytes());
        let mut chunk = [0; 64 * 1024];
        let mut remaining = payload_bytes;
        while remaining != 0 {
            let count = remaining.min(chunk.len() as u64) as usize;
            reader.read_exact(&mut chunk[..count]).unwrap();
            assert!(chunk[..count].iter().all(|byte| *byte == b'x'));
            remaining -= count as u64;
        }
        let mut suffix = [0; 3];
        reader.read_exact(&mut suffix).unwrap();
        assert_eq!(suffix.as_slice(), SUFFIX);
        assert_eq!(reader.read(&mut chunk[..1]).unwrap(), 0);
    };

    let result = backup::prepare(fixture.source.clone());
    assert_unchanged();
    let prepared = result.expect(
        "legal v1 source at the raw cap must prepare; normalized preview size is a later gate",
    );
    assert!(prepared.restore_summary().is_none());
    assert_eq!(prepared.progress.version, 2);
    assert_eq!(
        prepared.progress.japanese_drafts["boundary"].len() as u64,
        payload_bytes + "合成".len() as u64,
        "prepare must not truncate the draft to fit normalized output"
    );
    println!("PV_V1_RAW_BOUNDARY prepare=accepted preview=next");
    let result = prepared.preview(&fixture.storage, &fixture.current);
    assert_unchanged();
    let error = result
        .err()
        .expect("preview must reject normalized Progress above its output cap");
    assert!(
        error.contains("上限"),
        "expected output-cap refusal, got: {error}"
    );
    println!("PV_V1_RAW_BOUNDARY preview=rejected output_cap ledger=unchanged");
}
