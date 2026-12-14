//! AH-AC14–16 / P-A public application boundaries, with independent input oracles.
//! The two Some transition tests own the merged-union success oracle. This target
//! covers the other success shapes and changes after a successful preview.
//! early-trial cannot issue these previews; its refusal is covered by P-V.
#![cfg(all(windows, not(feature = "early-trial")))]

use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::windows::fs::MetadataExt,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wordweave5::{
    assets::{sha256, AssetKind, AssetRef, AssetStore},
    audio_history::{BlobRef, HistoryReader, RootRef, Sha256},
    backup, model,
    store::{Progress, Storage},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
const CHILD: &str = "WW5_PA_PUBLIC_CHILD";
const MARKER: &str = "learning-backup.json";
const PENDING: &str = "pending-material-commit.json";

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ww5-pa-public-{}-{}-{}",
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
            fs::symlink_metadata(path).is_ok_and(|meta| {
                meta.file_attributes() & 0x400 == 0
                    && (!meta.is_dir()
                        || fs::read_dir(path).is_ok_and(|mut entries| {
                            entries.all(|entry| entry.is_ok_and(|entry| safe(&entry.path())))
                        }))
            })
        }
        if safe(&self.0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

// Each outer test owns a separate child: process-global write gates and failure
// state cannot leak to another case, even under cargo's parallel test runner.
fn isolated(name: &str, body: impl FnOnce()) {
    if std::env::var(CHILD).as_deref() == Ok(name) {
        body();
        println!("PA_PUBLIC_OK:{name}");
        return;
    }
    assert!(
        std::env::var_os(CHILD).is_none(),
        "unexpected child selector"
    );
    let scratch = Temp::new();
    fs::create_dir(scratch.0.join("temp")).unwrap();
    fs::create_dir(scratch.0.join("local")).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .creation_flags(0x08000000) // CREATE_NO_WINDOW: synthetic child stays hidden.
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, name)
        .env("TEMP", scratch.0.join("temp"))
        .env("TMP", scratch.0.join("temp"))
        .env("LOCALAPPDATA", scratch.0.join("local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let err = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut timeout = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            timeout = true;
            child.kill().unwrap();
            break child.wait().unwrap();
        }
        thread::sleep(Duration::from_millis(10));
    };
    let out = String::from_utf8(out.join().unwrap()).unwrap();
    let err = String::from_utf8(err.join().unwrap()).unwrap();
    assert!(!timeout, "child timeout, killed/reaped: {out}\n{err}");
    assert!(status.success(), "{name}: {status}\n{out}\n{err}");
    assert!(
        out.contains("running 1 test")
            && out.contains("1 passed; 0 failed")
            && out.contains(&format!("PA_PUBLIC_OK:{name}")),
        "{out}\n{err}"
    );
    assert_eq!(
        fs::read_dir(scratch.0.join("temp")).unwrap().count(),
        0,
        "fixture cleanup"
    );
    assert_eq!(
        fs::read_dir(scratch.0.join("local")).unwrap().count(),
        0,
        "no real app data"
    );
}

#[derive(Debug, PartialEq, Eq)]
enum Item {
    Directory,
    File(Vec<u8>),
    Lock(u64),
}
fn ledger(base: &Path) -> BTreeMap<PathBuf, Item> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Item>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            assert_eq!(meta.file_attributes() & 0x400, 0, "fixture reparse");
            let relative = path.strip_prefix(base).unwrap().to_owned();
            if meta.is_dir() {
                out.insert(relative, Item::Directory);
                walk(base, &path, out);
            } else if path.file_name().unwrap() == "app.lock" {
                assert_eq!(meta.len(), 0);
                out.insert(relative, Item::Lock(0));
            } else {
                out.insert(relative, Item::File(fs::read(path).unwrap()));
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(base, base, &mut result);
    result
}

fn object_path(base: &Path, reference: &BlobRef) -> PathBuf {
    base.join("audio-history/assets")
        .join(format!("{}.bin", reference.sha256.as_str()))
}
fn put_object(base: &Path, bytes: &[u8]) -> BlobRef {
    let reference = BlobRef {
        sha256: Sha256::parse(&sha256(bytes).unwrap()).unwrap(),
        bytes: bytes.len() as u64,
    };
    let path = object_path(base, &reference);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    reference
}
fn history(base: &Path, id: u64, trash: bool) -> (RootRef, Vec<BlobRef>) {
    let original = put_object(base, b"independent synthetic original");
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
    let first = put_object(base, &serde_json::to_vec(&trial).unwrap());
    trial["revision"] = json!(2);
    trial["previous"] = json!(first);
    if trash {
        trial["trashed_at"] = at;
    }
    let head = put_object(base, &serde_json::to_vec(&trial).unwrap());
    let mut trials = json!({});
    trials[trial_id] = json!({"document":head,"admitted_sequence":1});
    // Noncanonical whitespace is intentional: KeepCurrent/UseIncoming must retain
    // the original RootRef, not normalize and publish a new root document.
    let root_bytes = format!(
        " {}\n",
        serde_json::to_string(&json!({
            "schema_version":1,"revision":2,"next_save_sequence":2,"trials":trials,"receipts":{}
        }))
        .unwrap()
    );
    let root = put_object(base, root_bytes.as_bytes());
    let mut refs = vec![original, first, head, root.clone()];
    refs.sort_by(|a, b| a.sha256.cmp(&b.sha256));
    (RootRef::new(root), refs)
}

struct Fixture {
    storage: Storage, // release app.lock before Temp removes the synthetic tree
    temp: Temp,
    source: PathBuf,
    source_progress: Value,
    marker: Value,
    current: Progress,
    media: [AssetRef; 2],
}
impl Fixture {
    fn new(version: u64) -> Self {
        let temp = Temp::new();
        let source = temp.0.join("source");
        fs::create_dir(&source).unwrap();
        let storage = Storage::at(temp.0.join("target")).unwrap();
        let mut deck = model::parse_deck(model::BUILTIN_DECK).unwrap();
        deck.truncate(2);
        deck[0].meaning = "原稿 意味".into();
        deck[0].answers = vec!["first".into(), "second".into()];
        deck[0].examples = vec![model::Example {
            english: "A sample.".into(),
            japanese: "日本語の例".into(),
            note: "注記".into(),
        }];
        let deck_bytes = model::deck_text(&deck).into_bytes();
        fs::write(source.join("custom.tsv"), &deck_bytes).unwrap();
        deck[0].meaning = "変更前の意味".into();
        fs::write(storage.dir.join("custom.tsv"), model::deck_text(&deck)).unwrap();
        fs::write(
            storage.dir.join("progress.json"),
            serde_json::to_vec_pretty(&Progress::default()).unwrap(),
        )
        .unwrap();
        let source_store = AssetStore::new(source.clone());
        let media = [
            source_store
                .put(AssetKind::FileBlob, b"existing exact media")
                .unwrap(),
            source_store
                .put(AssetKind::FileBlob, b"new missing media")
                .unwrap(),
        ];
        assert_eq!(
            AssetStore::new(storage.dir.clone())
                .put(AssetKind::FileBlob, b"existing exact media")
                .unwrap(),
            media[0]
        );
        let mut source_progress = serde_json::to_value(Progress::default()).unwrap();
        source_progress["version"] = json!(version);
        if version == 1 {
            source_progress
                .as_object_mut()
                .unwrap()
                .remove("audio_history");
        }
        source_progress["ai_calls"] = json!({"2026-12-13":9,"2026-12-14":4,"2026-12-15":2});
        source_progress["japanese_drafts"] = json!({"source":"取込済み原稿"});
        source_progress["study_seconds"] = json!({"2026-12-14":123});
        source_progress["chats"] = json!([{"id":"synthetic-chat","title":"合成媒体","memo":"注記","draft":"下書き","exchanges":[],
        "draft_attachments":[
            {"original":media[0],"image":null,"file_name":"existing.txt","source_text":"","transcript":null},
            {"original":media[1],"image":null,"file_name":"missing.txt","source_text":"","transcript":null}
        ]}]);
        let mut marker = json!({"version":version,"deck_sha256":sha256(&deck_bytes).unwrap(),"progress_sha256":"","assets":media});
        if version == 2 {
            marker["history"] = json!({"root":null,"objects":[]});
            marker["omissions"] =
                json!({"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}});
        }
        let mut current = Progress::default();
        current
            .japanese_drafts
            .insert("unsaved".into(), "未保存\r\n日本語\t原稿".into());
        current.ai_calls = BTreeMap::from([
            ("2026-12-13".into(), 3),
            ("2026-12-15".into(), 7),
            ("2026-12-16".into(), 1),
        ]);
        let mut fixture = Self {
            storage,
            temp,
            source,
            source_progress,
            marker,
            current,
            media,
        };
        fixture.sync();
        fixture
    }
    fn sync(&mut self) {
        let bytes = serde_json::to_vec(&self.source_progress).unwrap();
        self.marker["progress_sha256"] = json!(sha256(&bytes).unwrap());
        fs::write(self.source.join("progress.json"), bytes).unwrap();
        fs::write(
            self.source.join(MARKER),
            serde_json::to_vec(&self.marker).unwrap(),
        )
        .unwrap();
        if self.marker["version"] == json!(2) {
            backup::verify_v2(self.source.clone()).expect("independent v2 fixture valid");
        }
    }
    fn base(&self, id: u64, trash: bool) -> RootRef {
        let (root, _) = history(&self.storage.dir, id, trash);
        let disk = Progress {
            audio_history: Some(root.clone()),
            ..Progress::default()
        };
        fs::write(
            self.storage.dir.join("progress.json"),
            serde_json::to_vec_pretty(&disk).unwrap(),
        )
        .unwrap();
        HistoryReader::new(&self.storage)
            .verify_closure(&root)
            .expect("valid current all-version closure");
        root
    }
    fn incoming(&mut self, id: u64, trash: bool) -> RootRef {
        let (root, refs) = history(&self.source, id, trash);
        self.source_progress["audio_history"] = json!(root);
        self.marker["history"] = json!({"root":root,"objects":refs});
        self.sync();
        root
    }
    fn preview(&self) -> backup::Prepared {
        let before = ledger(&self.temp.0);
        let prepared = backup::prepare(self.source.clone())
            .expect("valid prepare")
            .preview(&self.storage, &self.current)
            .expect("valid preview before test mutation");
        assert!(prepared.restore_summary().is_some());
        assert_eq!(ledger(&self.temp.0), before, "preview is read-only");
        eprintln!("PA_PUBLIC_PREVIEW_READY");
        prepared
    }
    fn reject(&self, prepared: backup::Prepared) {
        assert!(
            prepared.restore_summary().is_some(),
            "testing apply, not missing preview"
        );
        let before = ledger(&self.temp.0);
        let current = serde_json::to_vec_pretty(&self.current).unwrap();
        assert!(
            prepared.restore(&self.storage, &self.current).is_err(),
            "must reject changed confirmation"
        );
        assert_eq!(
            ledger(&self.temp.0),
            before,
            "no stage, memory, commit, repair, or cleanup"
        );
        assert_eq!(serde_json::to_vec_pretty(&self.current).unwrap(), current);
    }
    fn apply(&self, prepared: backup::Prepared, next: Option<&RootRef>) -> Progress {
        let mut expected = ledger(&self.temp.0);
        let old_deck = fs::read_to_string(self.storage.dir.join("custom.tsv")).unwrap();
        let old_progress = fs::read_to_string(self.storage.dir.join("progress.json")).unwrap();
        let base: Progress = serde_json::from_str(&old_progress).unwrap();
        let deck = fs::read_to_string(self.source.join("custom.tsv")).unwrap();
        let current_before = serde_json::to_vec_pretty(&self.current).unwrap();
        let mut memory = self.current.clone();
        memory.audio_history = base.audio_history.clone();
        let memory = serde_json::to_vec_pretty(&memory).unwrap();
        let mut candidate = self.source_progress.clone();
        candidate["version"] = json!(2);
        candidate["audio_history"] = json!(next);
        // Independent daily maximum, including days present on only one side.
        let mut calls: BTreeMap<String, u32> =
            serde_json::from_value(self.source_progress["ai_calls"].clone()).unwrap();
        for (day, count) in &self.current.ai_calls {
            calls
                .entry(day.clone())
                .and_modify(|v| *v = (*v).max(*count))
                .or_insert(*count);
        }
        candidate["ai_calls"] = json!(calls);
        let candidate: Progress = serde_json::from_value(candidate).unwrap();
        let candidate_bytes = serde_json::to_vec_pretty(&candidate).unwrap();
        let incoming = self
            .source_progress
            .get("audio_history")
            .cloned()
            .unwrap_or(Value::Null);
        for (path, item) in ledger(&self.source) {
            if path.starts_with("assets") || path.starts_with("audio-history") {
                let target = PathBuf::from("target").join(path);
                if let Some(previous) = expected.get(&target) {
                    assert_eq!(previous, &item, "existing bytes reused");
                } else {
                    expected.insert(target, item);
                }
            }
        }
        eprintln!("PA_PUBLIC_APPLY_READY: independent candidate, memory and file oracle assembled");
        let (returned_deck, saved) = prepared
            .restore(&self.storage, &self.current)
            .expect("P-A valid confirmed restore must reach real R success");
        assert_eq!(
            serde_json::to_value(returned_deck).unwrap(),
            serde_json::to_value(model::parse_deck(&deck).unwrap()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&saved).unwrap(),
            serde_json::to_value(&candidate).unwrap()
        );
        assert_eq!(
            serde_json::to_value(self.storage.read_progress().unwrap()).unwrap(),
            serde_json::to_value(&candidate).unwrap()
        );
        assert_eq!(
            fs::read(self.storage.dir.join("progress.json")).unwrap(),
            candidate_bytes
        );
        assert_eq!(
            fs::read_to_string(self.storage.dir.join("custom.tsv")).unwrap(),
            deck
        );
        assert_eq!(
            serde_json::to_vec_pretty(&self.current).unwrap(),
            current_before
        );
        assert!(!self.storage.dir.join(PENDING).exists());
        let additions: Vec<_> = fs::read_dir(self.storage.dir.join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| !expected.contains_key(path.strip_prefix(&self.temp.0).unwrap()))
            .collect();
        assert_eq!(
            additions.len(),
            2,
            "exactly one new memory and completed R archive"
        );
        let memory_path = additions
            .iter()
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("progress-memory-before-restore-")
            })
            .unwrap();
        let archive_path = additions
            .iter()
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("material-commit-")
            })
            .unwrap();
        assert_ne!(memory_path, archive_path);
        assert_eq!(
            fs::read(memory_path).unwrap(),
            memory,
            "exact unsaved Japanese draft and latest root"
        );
        let archive = fs::read(archive_path).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&archive).unwrap(),
            json!({
                "version":2,"kind":"history_restore",
                "transaction":{"old_deck":old_deck,"old_progress":old_progress,"deck":deck,"progress":String::from_utf8(candidate_bytes.clone()).unwrap()},
                "history":{"base":base.audio_history,"incoming":incoming,"next":next}
            })
        );
        expected.insert(
            PathBuf::from("target/custom.tsv"),
            Item::File(deck.into_bytes()),
        );
        expected.insert(
            PathBuf::from("target/progress.json"),
            Item::File(candidate_bytes),
        );
        expected.insert(PathBuf::from("target/backups"), Item::Directory);
        expected.insert(
            memory_path.strip_prefix(&self.temp.0).unwrap().to_owned(),
            Item::File(memory),
        );
        expected.insert(
            archive_path.strip_prefix(&self.temp.0).unwrap().to_owned(),
            Item::File(archive),
        );
        assert_eq!(
            ledger(&self.temp.0),
            expected,
            "source, original objects and all unrelated files preserved"
        );
        assert_eq!(
            AssetStore::new(self.storage.dir.clone())
                .read(&self.media[0])
                .unwrap(),
            b"existing exact media"
        );
        assert_eq!(
            AssetStore::new(self.storage.dir.clone())
                .read(&self.media[1])
                .unwrap(),
            b"new missing media"
        );
        if let Some(root) = next {
            HistoryReader::new(&self.storage)
                .verify_closure(root)
                .expect("restored full closure");
        }
        saved
    }
    fn media_path(&self, source: bool, index: usize) -> PathBuf {
        let root = if source {
            &self.source
        } else {
            &self.storage.dir
        };
        let expected = if index == 0 {
            b"existing exact media".as_slice()
        } else {
            b"new missing media".as_slice()
        };
        let matches: Vec<_> = fs::read_dir(root.join("assets"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| fs::read(p).unwrap() == expected)
            .collect();
        assert_eq!(matches.len(), 1, "one exact media fixture path");
        matches[0].clone()
    }
}

#[test]
fn pa_v1_nonempty_history_and_existing_media_are_preserved() {
    isolated(
        "pa_v1_nonempty_history_and_existing_media_are_preserved",
        || {
            // Given a v1 source and a noncanonical current root with two versions/trash.
            let f = Fixture::new(1);
            let root = f.base(1, true);
            // Then keep that exact root and every existing byte, adding only missing media.
            f.apply(f.preview(), Some(&root));
        },
    );
}

#[test]
fn pa_v2_no_incoming_preserves_latest_root_over_stale_current_memory() {
    isolated(
        "pa_v2_no_incoming_preserves_latest_root_over_stale_current_memory",
        || {
            let mut f = Fixture::new(2);
            let stale = f.base(1, false);
            f.current.audio_history = Some(stale);
            let latest = f.base(2, true);
            // Given incoming=None and current memory points at an older valid root.
            let prepared = f.preview();
            assert!(!prepared.restore_summary().unwrap().history_root_changed());
            // Then both restored Progress and memory snapshot use latest disk root.
            f.apply(prepared, Some(&latest));
        },
    );
}

#[test]
fn pa_v2_duplicate_snapshot_keeps_exact_root_and_all_versions() {
    isolated(
        "pa_v2_duplicate_snapshot_keeps_exact_root_and_all_versions",
        || {
            let mut f = Fixture::new(2);
            let root = f.base(1, true);
            assert_eq!(f.incoming(1, true), root, "identical independent snapshots");
            let history_before = ledger(&f.storage.dir.join("audio-history"));
            let prepared = f.preview();
            assert_eq!(
                prepared
                    .restore_summary()
                    .unwrap()
                    .history_duplicates()
                    .len(),
                1
            );
            assert_eq!(prepared.restore_summary().unwrap().history_trash_count(), 1);
            f.apply(prepared, Some(&root));
            assert_eq!(
                ledger(&f.storage.dir.join("audio-history")),
                history_before,
                "no normalized or duplicate root"
            );
        },
    );
}

#[test]
fn pa_v2_empty_base_adopts_noncanonical_incoming_root_exactly() {
    isolated(
        "pa_v2_empty_base_adopts_noncanonical_incoming_root_exactly",
        || {
            let mut f = Fixture::new(2);
            let root = f.incoming(7, true);
            assert!(f.storage.read_progress().unwrap().audio_history.is_none());
            let prepared = f.preview();
            assert!(prepared.restore_summary().unwrap().history_root_changed());
            f.apply(prepared, Some(&root));
            assert_eq!(
                HistoryReader::new(&f.storage)
                    .verify_closure(&root)
                    .unwrap()
                    .objects
                    .len(),
                4
            );
        },
    );
}

#[test]
fn pa_discarded_confirmation_then_reconfirmation_uses_new_draft() {
    isolated(
        "pa_discarded_confirmation_then_reconfirmation_uses_new_draft",
        || {
            let mut f = Fixture::new(2);
            let root = f.base(1, false);
            let before = ledger(&f.temp.0);
            drop(f.preview());
            assert_eq!(
                ledger(&f.temp.0),
                before,
                "cancel means discard with no persisted effects"
            );
            f.current
                .japanese_drafts
                .insert("later".into(), "確認取消後\r\n新しい原稿".into());
            f.apply(f.preview(), Some(&root));
        },
    );
}

#[test]
fn pa_repeated_explicit_restore_uses_new_preview_without_history_duplication() {
    isolated(
        "pa_repeated_explicit_restore_uses_new_preview_without_history_duplication",
        || {
            let mut f = Fixture::new(2);
            let root = f.incoming(5, true);
            let saved = f.apply(f.preview(), Some(&root));
            let history_before = ledger(&f.storage.dir.join("audio-history"));
            f.current = saved;
            f.current
                .japanese_drafts
                .insert("second".into(), "二回目の未保存原稿".into());
            let second = f.preview();
            assert!(!second.restore_summary().unwrap().history_root_changed());
            f.apply(second, Some(&root));
            assert_eq!(ledger(&f.storage.dir.join("audio-history")), history_before);
        },
    );
}

#[test]
fn pa_public_equivalent_path_after_preview_is_not_authority() {
    isolated(
        "pa_public_equivalent_path_after_preview_is_not_authority",
        || {
            let f = Fixture::new(2);
            let mut prepared = f.preview();
            prepared.path = f.source.join(".");
            assert_eq!(
                fs::canonicalize(&prepared.path).unwrap(),
                fs::canonicalize(&f.source).unwrap()
            );
            f.reject(prepared);
        },
    );
}

#[test]
fn pa_public_deck_fields_order_and_tsv_equivalent_text_are_sealed() {
    isolated(
        "pa_public_deck_fields_order_and_tsv_equivalent_text_are_sealed",
        || {
            for change in 0..5 {
                let f = Fixture::new(2);
                let mut prepared = f.preview();
                match change {
                    0 => {
                        let old = model::deck_text(&prepared.deck);
                        prepared.deck[0].meaning = "原稿\t意味".into();
                        assert_eq!(
                            model::deck_text(&prepared.deck),
                            old,
                            "TSV-equivalent typed mutation"
                        );
                    }
                    1 => prepared.deck.swap(0, 1),
                    2 => prepared.deck[0].answers.swap(0, 1),
                    3 => prepared.deck[0].examples[0].note.push_str(" changed"),
                    4 => prepared.deck[0].id.push_str("-changed"),
                    _ => unreachable!(),
                }
                f.reject(prepared);
            }
        },
    );
}

#[test]
fn pa_public_progress_nonhistory_and_root_after_preview_are_sealed() {
    isolated(
        "pa_public_progress_nonhistory_and_root_after_preview_are_sealed",
        || {
            for change in 0..4 {
                let mut f = Fixture::new(2);
                let root = f.incoming(8, false);
                let mut prepared = f.preview();
                match change {
                    0 => {
                        prepared
                            .progress
                            .japanese_drafts
                            .insert("injected".into(), "差替え".into());
                    }
                    1 => {
                        prepared.progress.ai_calls.insert("2026-12-15".into(), 999);
                    }
                    2 => {
                        assert_eq!(prepared.progress.audio_history, Some(root));
                        prepared.progress.audio_history = None;
                    }
                    3 => prepared.progress.chats[0].draft.push_str(" changed"),
                    _ => unreachable!(),
                }
                f.reject(prepared);
            }
        },
    );
}

#[test]
fn pa_source_metadata_exact_bytes_after_preview_are_sealed() {
    isolated(
        "pa_source_metadata_exact_bytes_after_preview_are_sealed",
        || {
            for name in [MARKER, "progress.json", "custom.tsv"] {
                let f = Fixture::new(2);
                let prepared = f.preview();
                let path = f.source.join(name);
                let mut bytes = fs::read(&path).unwrap();
                bytes.push(b'\n');
                fs::write(path, bytes).unwrap();
                f.reject(prepared);
            }
        },
    );
}

#[test]
fn pa_source_media_and_history_missing_or_corrupt_after_preview_refuse() {
    isolated(
        "pa_source_media_and_history_missing_or_corrupt_after_preview_refuse",
        || {
            for history_object in [false, true] {
                for missing in [false, true] {
                    let mut f = Fixture::new(2);
                    let root = f.incoming(4, true);
                    let prepared = f.preview();
                    let path = if history_object {
                        object_path(&f.source, root.as_blob())
                    } else {
                        f.media_path(true, 1)
                    };
                    if missing {
                        fs::remove_file(&path).unwrap();
                    } else {
                        let mut bytes = fs::read(&path).unwrap();
                        bytes[0] ^= 1;
                        fs::write(&path, bytes).unwrap();
                    }
                    f.reject(prepared);
                }
            }
        },
    );
}

#[test]
fn pa_current_changes_after_preview_require_reconfirmation() {
    isolated(
        "pa_current_changes_after_preview_require_reconfirmation",
        || {
            for change in 0..3 {
                let mut f = Fixture::new(2);
                let root = f.base(1, true);
                let prepared = f.preview();
                match change {
                    0 => {
                        f.current
                            .japanese_drafts
                            .insert("later".into(), "新しい原稿".into());
                    }
                    1 => {
                        f.current.ai_calls.insert("2026-12-15".into(), 8);
                    }
                    2 => {
                        f.current.audio_history = Some(root.clone());
                    }
                    _ => unreachable!(),
                }
                f.reject(prepared);
                // Explicitly reconfirm the new current state; the rejected apply must
                // neither poison the gate nor silently reuse/rebase the old preview.
                f.apply(f.preview(), Some(&root));
            }
        },
    );
}

#[test]
fn pa_target_old_metadata_bytes_and_root_after_preview_are_sealed() {
    isolated(
        "pa_target_old_metadata_bytes_and_root_after_preview_are_sealed",
        || {
            for change in 0..3 {
                let f = Fixture::new(2);
                f.base(1, false);
                let prepared = f.preview();
                if change == 2 {
                    f.base(2, true);
                } else {
                    let path = f.storage.dir.join(if change == 0 {
                        "custom.tsv"
                    } else {
                        "progress.json"
                    });
                    let mut bytes = fs::read(&path).unwrap();
                    bytes.push(b'\n');
                    fs::write(path, bytes).unwrap();
                }
                f.reject(prepared);
            }
        },
    );
}

#[test]
fn pa_target_media_presence_and_bytes_after_preview_cannot_be_rebased() {
    isolated(
        "pa_target_media_presence_and_bytes_after_preview_cannot_be_rebased",
        || {
            for change in 0..3 {
                let f = Fixture::new(2);
                let prepared = f.preview();
                match change {
                    0 => {
                        assert_eq!(
                            AssetStore::new(f.storage.dir.clone())
                                .put(AssetKind::FileBlob, b"new missing media")
                                .unwrap(),
                            f.media[1]
                        );
                    }
                    1 => fs::remove_file(f.media_path(false, 0)).unwrap(),
                    2 => {
                        let path = f.media_path(false, 0);
                        let mut bytes = fs::read(&path).unwrap();
                        bytes[0] ^= 1;
                        fs::write(path, bytes).unwrap();
                    }
                    _ => unreachable!(),
                }
                f.reject(prepared);
            }
        },
    );
}

#[test]
fn pa_target_history_missing_or_corrupt_after_preview_is_not_repaired() {
    isolated(
        "pa_target_history_missing_or_corrupt_after_preview_is_not_repaired",
        || {
            for missing in [false, true] {
                let f = Fixture::new(2);
                let root = f.base(1, true);
                let prepared = f.preview();
                let path = object_path(&f.storage.dir, root.as_blob());
                if missing {
                    fs::remove_file(path).unwrap();
                } else {
                    let mut bytes = fs::read(&path).unwrap();
                    bytes[0] ^= 1;
                    fs::write(path, bytes).unwrap();
                }
                f.reject(prepared);
            }
        },
    );
}

#[test]
fn pa_preview_cannot_apply_to_another_storage_with_identical_metadata() {
    isolated(
        "pa_preview_cannot_apply_to_another_storage_with_identical_metadata",
        || {
            let f = Fixture::new(2);
            let prepared = f.preview();
            let other = Storage::at(f.temp.0.join("other-target")).unwrap();
            fs::write(
                other.dir.join("custom.tsv"),
                fs::read(f.storage.dir.join("custom.tsv")).unwrap(),
            )
            .unwrap();
            fs::write(
                other.dir.join("progress.json"),
                fs::read(f.storage.dir.join("progress.json")).unwrap(),
            )
            .unwrap();
            AssetStore::new(other.dir.clone())
                .put(AssetKind::FileBlob, b"existing exact media")
                .unwrap();
            let before = ledger(&f.temp.0);
            let current = serde_json::to_vec_pretty(&f.current).unwrap();
            assert!(prepared.restore(&other, &f.current).is_err());
            assert_eq!(
                ledger(&f.temp.0),
                before,
                "both targets and source unchanged"
            );
            assert_eq!(serde_json::to_vec_pretty(&f.current).unwrap(), current);
            f.apply(f.preview(), None);
        },
    );
}

#[test]
fn pa_pending_appearing_after_preview_is_not_recovered_or_overwritten() {
    isolated(
        "pa_pending_appearing_after_preview_is_not_recovered_or_overwritten",
        || {
            for valid in [false, true] {
                let f = Fixture::new(2);
                let prepared = f.preview();
                let bytes = if valid {
                    let deck = fs::read_to_string(f.storage.dir.join("custom.tsv")).unwrap();
                    let progress = fs::read_to_string(f.storage.dir.join("progress.json")).unwrap();
                    serde_json::to_vec(&json!({"old_deck":deck,"old_progress":progress,"deck":deck,"progress":progress})).unwrap()
                } else {
                    b"{broken pending".to_vec()
                };
                fs::write(f.storage.dir.join(PENDING), bytes).unwrap();
                f.reject(prepared);
            }
        },
    );
}
