//! AH-AC16 / E01–E04, E07: synthetic source -> public exporter -> public verifier.
#![cfg(windows)]

use acoustic_analysis::{
    AnalysisProfile, AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure,
    SampleValue, TimedValue,
};
use serde::Serialize;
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
    assets::{self, AssetKind, AssetStore},
    audio_history::*,
    backup,
    model::{self, Entry},
    store::{Progress, Storage},
};

const MARKER: &str = "learning-backup.json";
const ORIGINAL: &[u8] = b"synthetic original: deliberately not decodable audio";
static NEXT: AtomicU64 = AtomicU64::new(0);
static LARGE_CASE: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ww5-es-public-{}-{}-{}",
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
        // No links are created by these tests. Never traverse an unexpected reparse point.
        fn ordinary(path: &Path) -> bool {
            fs::symlink_metadata(path).is_ok_and(|m| {
                m.file_attributes() & 0x400 == 0
                    && (!m.is_dir()
                        || fs::read_dir(path).is_ok_and(|entries| {
                            entries
                                .into_iter()
                                .all(|e| e.is_ok_and(|e| ordinary(&e.path())))
                        }))
            })
        }
        if ordinary(&self.0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Bytes {
    Dir,
    File(Vec<u8>),
    LockedEmptyFile,
}
fn ledger(base: &Path) -> BTreeMap<PathBuf, Bytes> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Bytes>) {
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
                out.insert(relative, Bytes::Dir);
                walk(base, &path, out);
            } else if path.file_name().is_some_and(|n| n == "app.lock") {
                assert_eq!(meta.len(), 0, "synthetic held app.lock remains empty");
                out.insert(relative, Bytes::LockedEmptyFile);
            } else {
                out.insert(relative, Bytes::File(fs::read(path).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(base, base, &mut out);
    out
}
fn sha(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
}
fn at() -> RecordedAt {
    RecordedAt {
        utc_millis: 1_700_000_000_000,
        offset_minutes: 540,
    }
}
fn run_id(n: u64) -> RunId {
    RunId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
}

struct Bundle {
    storage: Storage,
    root: PathBuf,
    temp: Temp,
    objects: Vec<BlobRef>,
}
impl Bundle {
    fn new() -> Self {
        let temp = Temp::new();
        let root = temp.0.join("source");
        let storage = Storage::at(root.clone()).unwrap();
        fs::write(root.join("custom.tsv"), model::BUILTIN_DECK).unwrap();
        fs::write(root.join("keep.bin"), b"synthetic source sentinel").unwrap();
        Self {
            storage,
            root,
            temp,
            objects: vec![],
        }
    }
    fn dest(&self) -> PathBuf {
        self.temp.0.join("export")
    }
    fn put_bytes(&mut self, bytes: &[u8]) -> BlobRef {
        let asset = AssetStore::new(self.root.join("audio-history"))
            .put(AssetKind::FileBlob, bytes)
            .unwrap();
        let r = BlobRef {
            sha256: Sha256::parse(&asset.id).unwrap(),
            bytes: asset.bytes,
        };
        if !self.objects.contains(&r) {
            self.objects.push(r.clone());
        }
        r
    }
    fn put(&mut self, value: &impl Serialize) -> BlobRef {
        self.put_bytes(&serde_json::to_vec(value).unwrap())
    }
    fn set_history(&mut self, root: RootRef) {
        self.objects.sort_by(|a, b| a.sha256.cmp(&b.sha256));
        let p = Progress {
            audio_history: Some(root),
            ..Progress::default()
        };
        fs::write(
            self.root.join("progress.json"),
            serde_json::to_vec(&p).unwrap(),
        )
        .unwrap();
    }
    fn empty_history(&mut self) -> RootRef {
        let root = RootRef::new(self.put(&json!({"schema_version":1,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}})));
        self.set_history(root.clone());
        root
    }
    fn expected_closure(&self) -> VerifiedClosure {
        VerifiedClosure {
            objects: self.objects.clone(),
            total_bytes: self.objects.iter().map(|r| r.bytes).sum(),
        }
    }
    fn object_path(&self, r: &BlobRef) -> PathBuf {
        self.root
            .join("audio-history/assets")
            .join(format!("{}.bin", r.sha256.as_str()))
    }
    fn export(&self, p: &Progress) -> Result<backup::ExportV2Report, String> {
        backup::export_v2(&self.storage, &self.dest(), &deck(), p)
    }
}
fn deck() -> Vec<Entry> {
    model::parse_deck(model::BUILTIN_DECK).unwrap()
}
fn marker(dest: &Path) -> Value {
    serde_json::from_slice(&fs::read(dest.join(MARKER)).unwrap()).unwrap()
}
fn output_len(dest: &Path) -> u64 {
    ledger(dest)
        .values()
        .map(|b| match b {
            Bytes::Dir | Bytes::LockedEmptyFile => 0,
            Bytes::File(b) => b.len() as u64,
        })
        .sum()
}
fn missing_root() -> RootRef {
    RootRef::new(BlobRef {
        sha256: sha(b"uncommitted candidate root"),
        bytes: 9,
    })
}

#[test]
fn e01_latest_disk_root_replaces_stale_or_future_candidate_and_retains_unsaved_fields() {
    for stale in [false, true] {
        let mut f = Bundle::new();
        let old = f.empty_history();
        let latest = RootRef::new(f.put(&json!({"schema_version":1,"revision":1,"next_save_sequence":1,"trials":{},"receipts":{}})));
        f.set_history(latest.clone());
        let mut candidate = Progress::default();
        candidate.audio_history = Some(if stale { old } else { missing_root() });
        candidate
            .japanese_drafts
            .insert("draft".into(), "未保存の日本語".into());
        candidate.settings.minutes = 7;
        candidate.ai_calls.insert("synthetic-day".into(), 3);
        let mut candidate_deck = deck();
        candidate_deck[0].meaning = "未保存の教材".into();
        candidate_deck[0].translation = "日本語\n候補\t行".into();
        candidate_deck[0].examples.push(model::Example {
            english: "An additional example.".into(),
            japanese: "追加例\n日本語".into(),
            note: "未保存".into(),
        });
        let before = ledger(&f.root);
        let candidate_before = serde_json::to_value(&candidate).unwrap();
        let report = backup::export_v2(&f.storage, &f.dest(), &candidate_deck, &candidate).unwrap();
        let verified = backup::verify_v2(f.dest()).unwrap();
        let mut expected = candidate_before.clone();
        expected["audio_history"] = json!(latest);
        assert_eq!(serde_json::to_value(verified.progress()).unwrap(), expected);
        assert_eq!(
            model::deck_text(verified.deck()),
            model::deck_text(&candidate_deck)
        );
        assert_eq!(serde_json::to_value(&candidate).unwrap(), candidate_before);
        assert_eq!(ledger(&f.root), before);
        assert_eq!(report.output_bytes, output_len(&f.dest()));
        assert_eq!(
            verified.history_closure().objects,
            vec![latest.as_blob().clone()]
        );
    }
}

#[test]
fn e01_absent_disk_leaf_is_none_but_invalid_unknown_pending_and_unreadable_leaf_refuse() {
    let f = Bundle::new();
    let candidate = Progress {
        audio_history: Some(missing_root()),
        ..Progress::default()
    };
    let before = ledger(&f.root);
    f.export(&candidate).unwrap();
    assert!(backup::verify_v2(f.dest())
        .unwrap()
        .history_root()
        .is_none());
    assert!(!f.dest().join("audio-history").exists());
    assert_eq!(ledger(&f.root), before);
    for case in ["unknown", "malformed", "directory", "pending"] {
        let f = Bundle::new();
        match case {
            "unknown" => {
                let mut p = json!(Progress::default());
                p["version"] = json!(99);
                fs::write(
                    f.root.join("progress.json"),
                    serde_json::to_vec(&p).unwrap(),
                )
                .unwrap();
            }
            "malformed" => fs::write(f.root.join("progress.json"), b"{").unwrap(),
            "directory" => fs::create_dir(f.root.join("progress.json")).unwrap(),
            "pending" => fs::write(
                f.root.join("pending-material-commit.json"),
                b"invalid pending must not recover",
            )
            .unwrap(),
            _ => unreachable!(),
        }
        let before = ledger(&f.temp.0);
        for _ in 0..2 {
            assert!(f.export(&Progress::default()).is_err(), "{case}");
            assert_eq!(ledger(&f.temp.0), before);
        }
        assert!(!f.dest().exists());
    }
}

#[test]
fn e02_full_closure_is_copied_exactly_without_resuming_running_or_sending() {
    let mut f = Bundle::new();
    let (root, _, _) = full_history(&mut f);
    let shared = AssetStore::new(f.root.clone())
        .put(AssetKind::FileBlob, ORIGINAL)
        .unwrap();
    // Recovery work and unreferenced history blobs must not leak into the closure.
    let unused = f.put_bytes(b"UNREFERENCED_HISTORY_SENTINEL");
    f.objects.retain(|r| r != &unused);
    fs::create_dir_all(f.root.join("audio-history/work")).unwrap();
    fs::write(
        f.root.join("audio-history/work/credential-sentinel"),
        b"SECRET_FIXTURE_NOT_A_KEY",
    )
    .unwrap();
    let before = ledger(&f.root);
    let report = f.export(&Progress::default()).unwrap();
    let verified = backup::verify_v2(f.dest()).unwrap();
    assert_eq!(verified.history_root(), Some(&root));
    assert_eq!(verified.history_closure(), &f.expected_closure());
    for r in &f.objects {
        assert_eq!(
            fs::read(
                f.dest()
                    .join("audio-history/assets")
                    .join(format!("{}.bin", r.sha256.as_str()))
            )
            .unwrap(),
            fs::read(f.object_path(r)).unwrap()
        );
    }
    assert_eq!(
        fs::read(f.dest().join("assets").join(format!("{}.bin", shared.id))).unwrap(),
        ORIGINAL
    );
    assert!(!f.dest().join("audio-history/work").exists());
    assert!(!f
        .dest()
        .join("audio-history/assets")
        .join(format!("{}.bin", unused.sha256.as_str()))
        .exists());
    let m = marker(&f.dest());
    assert_eq!(m["omissions"]["runtime"], json!({"status":"not_observed"}));
    assert_eq!(
        serde_json::to_value(report.omissions).unwrap(),
        m["omissions"]
    );
    assert_eq!(report.output_bytes, output_len(&f.dest()));
    assert_eq!(ledger(&f.root), before);
    let output = ledger(&f.dest());
    assert!(f.export(&Progress::default()).is_err());
    assert_eq!(ledger(&f.dest()), output);
    assert_eq!(ledger(&f.root), before);
}

#[test]
fn e03_legacy_history_refusal_and_wire1_are_preserved_while_v2_succeeds() {
    for disk in [false, true] {
        let mut f = Bundle::new();
        let candidate = if disk {
            f.empty_history();
            Progress::default()
        } else {
            Progress {
                audio_history: Some(missing_root()),
                ..Progress::default()
            }
        };
        let before = ledger(&f.temp.0);
        assert!(backup::export(&f.root, &f.dest(), &deck(), &candidate).is_err());
        assert_eq!(ledger(&f.temp.0), before);
        f.export(&candidate).unwrap();
        backup::verify_v2(f.dest()).unwrap();
    }
    let f = Bundle::new();
    backup::export(&f.root, &f.dest(), &deck(), &Progress::default()).unwrap();
    assert_eq!(marker(&f.dest())["version"], 1);
    let p: Value =
        serde_json::from_slice(&fs::read(f.dest().join("progress.json")).unwrap()).unwrap();
    assert_eq!(p["version"], 1);
    assert!(p.get("audio_history").is_none());
}

#[test]
fn e04_more_than_32_real_intents_and_diagnostics_are_reported_without_secret_payloads() {
    let f = Bundle::new();
    // Hand-assembled valid intents; original payloads have never been published.
    let work = f.root.join("audio-history/recovery");
    fs::create_dir_all(&work).unwrap();
    for n in 0..35 {
        let id = format!("22222222-2222-4222-8222-{n:012x}");
        let original = BlobRef {
            sha256: sha(ORIGINAL),
            bytes: ORIGINAL.len() as u64,
        };
        let mut t = trial(original.clone());
        t.id = TrialId::parse(&format!("33333333-3333-4333-8333-{n:012x}")).unwrap();
        t.validate().unwrap();
        let mutation = HistoryMutation::CreateTrial {
            id: t.id.clone(),
            created_at: t.created_at,
            input: t.input.clone(),
            claim: t.claim.clone(),
            duplicate: None,
        };
        let mutation_json = serde_json::to_string(&mutation).unwrap();
        let trial_bytes = serde_json::to_vec(&t).unwrap();
        let trial_ref = BlobRef {
            sha256: sha(&trial_bytes),
            bytes: trial_bytes.len() as u64,
        };
        let op = OperationId::parse(&id).unwrap();
        let root = HistoryRoot {
            schema_version: 1,
            revision: 1,
            next_save_sequence: 2,
            trials: BTreeMap::from([(
                t.id.clone(),
                TrialHead {
                    document: trial_ref.clone(),
                    admitted_sequence: 1,
                },
            )]),
            receipts: BTreeMap::from([(
                op.clone(),
                OperationReceipt {
                    request: sha(mutation_json.as_bytes()),
                    committed_revision: 1,
                    affected: vec![t.id],
                },
            )]),
        };
        root.validate().unwrap();
        let root_bytes = serde_json::to_vec(&root).unwrap();
        let root_ref = BlobRef {
            sha256: sha(&root_bytes),
            bytes: root_bytes.len() as u64,
        };
        let intent = json!({"schema_version":1,"operation":op,"request":sha(mutation_json.as_bytes()),
            "mutation_json":mutation_json,"base":null,"planned_root":RootRef::new(root_ref.clone()),"planned_objects":[original,trial_ref,root_ref]});
        fs::write(
            work.join(format!("{id}.json")),
            serde_json::to_vec(&intent).unwrap(),
        )
        .unwrap();
    }
    fs::write(
        work.join("22222222-2222-4222-8222-000000000099.json"),
        b"SECRET_MALFORMED_INTENT_PAYLOAD",
    )
    .unwrap();
    let before = ledger(&f.root);
    f.export(&Progress::default()).unwrap();
    let m = marker(&f.dest());
    assert_eq!(m["omissions"]["runtime"], json!({"status":"not_observed"}));
    assert_eq!(m["omissions"]["recovery"]["coverage"], "complete");
    let items = m["omissions"]["recovery"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 35);
    assert!(items.iter().all(|i| i["state"] == "original_missing"));
    assert_eq!(*items,(0..35).map(|n|json!({"operation":format!("22222222-2222-4222-8222-{n:012x}"),"state":"original_missing"})).collect::<Vec<_>>());
    assert_eq!(
        m["omissions"]["recovery"]["diagnostics"],
        json!(["invalid_document"])
    );
    assert!(!fs::read_to_string(f.dest().join(MARKER))
        .unwrap()
        .contains("SECRET_"));
    let raw = fs::read_to_string(f.dest().join(MARKER)).unwrap();
    for forbidden in [
        "mutation_json",
        "planned_objects",
        "planned_root",
        "request",
    ] {
        assert!(
            !raw.contains(forbidden),
            "recovery internal leaked: {forbidden}"
        );
    }
    assert_eq!(ledger(&f.root), before);
    backup::verify_v2(f.dest()).unwrap();
}

#[test]
fn e05_source_missing_or_damaged_object_refuses_before_destination_creation() {
    for missing in [false, true] {
        let mut f = Bundle::new();
        let root = f.empty_history();
        if missing {
            fs::remove_file(f.object_path(root.as_blob())).unwrap();
        } else {
            let path = f.object_path(root.as_blob());
            let mut bytes = fs::read(&path).unwrap();
            bytes[0] ^= 1;
            fs::write(path, bytes).unwrap();
        }
        let before = ledger(&f.temp.0);
        assert!(f.export(&Progress::default()).is_err());
        assert_eq!(ledger(&f.temp.0), before);
        assert!(!f.dest().exists());
    }
}

// Run each e07_large case in its own process when collecting process high-water values.
// This includes fixture creation, exporter and verifier; it is NOT coordinator-only RSS.
fn report_process_peak(case: &str) {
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
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
    }
    #[link(name = "psapi")]
    extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            size: u32,
        ) -> i32;
    }
    let mut counters = Counters::default();
    counters.cb = std::mem::size_of::<Counters>() as u32;
    // SAFETY: pseudo-handle for this process, correctly sized writable counters buffer.
    let size = counters.cb;
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    assert_ne!(ok, 0, "FIXTURE_FAILURE: process memory counter unavailable");
    println!("ES_PROCESS_PEAK case={case} working_set_bytes={} pagefile_bytes={} scope=whole_test_process",counters.peak_working,counters.peak_pagefile);
}

#[test]
fn e07_large_progress_exact_100000000_utf8_bytes_accepts_and_one_more_refuses() {
    let _serial = LARGE_CASE.lock().unwrap();
    for size in [100_000_000, 100_000_001] {
        let f = Bundle::new();
        let mut p = Progress::default();
        p.japanese_drafts.insert("payload".into(), String::new());
        let overhead = serde_json::to_vec_pretty(&p).unwrap().len();
        let count = size - overhead;
        p.japanese_drafts.insert(
            "payload".into(),
            format!("{}{}", "あ".repeat(count / 3), "x".repeat(count % 3)),
        );
        let before = ledger(&f.root);
        let result = f.export(&p);
        if size == 100_000_000 {
            result.unwrap();
            assert_eq!(
                fs::metadata(f.dest().join("progress.json")).unwrap().len(),
                size as u64
            );
            let verified = backup::verify_v2(f.dest()).unwrap();
            assert_eq!(
                verified.progress().japanese_drafts["payload"],
                p.japanese_drafts["payload"]
            );
        } else {
            assert!(result.is_err());
            assert!(!f.dest().exists());
        }
        assert_eq!(ledger(&f.root), before);
    }
    report_process_peak("progress_exact_and_plus_one");
}

#[test]
fn e07_large_deck_exact_64000000_bytes_with_extra_columns_and_japanese_accepts_plus_one_refuses() {
    let _serial = LARGE_CASE.lock().unwrap();
    let mut template = deck().remove(0);
    template.explanation = "x".into();
    template.meaning = "あ".into();
    template.examples = vec![model::Example {
        english: "Extra example.".into(),
        japanese: "追記\n日本語".into(),
        note: "境界".into(),
    }];
    template.translation = "日本語\n改行\t候補".into();
    let mut entries: Vec<_> = (0..10_000)
        .map(|i| {
            let mut e = template.clone();
            e.id = format!("e{i:07}");
            e
        })
        .collect();
    let baseline = model::deck_text(&entries).len();
    assert!(baseline < 64_000_000);
    let mut remaining = 64_000_000 - baseline;
    for e in &mut entries {
        for field in [&mut e.explanation, &mut e.meaning] {
            let extra = remaining.min(4000 - field.len());
            field.push_str(&"x".repeat(extra));
            remaining -= extra;
        }
    }
    assert_eq!(
        remaining, 0,
        "fixture has sufficient legal per-column capacity"
    );
    assert_eq!(model::deck_text(&entries).len(), 64_000_000);
    for extra in [false, true] {
        let f = Bundle::new();
        if extra {
            let e = entries.last_mut().unwrap();
            assert!(e.meaning.len() < 4000);
            e.meaning.push('x');
        }
        let before = ledger(&f.root);
        let result = backup::export_v2(&f.storage, &f.dest(), &entries, &Progress::default());
        if extra {
            assert!(result.is_err());
            assert!(!f.dest().exists());
        } else {
            result.unwrap();
            assert_eq!(
                fs::metadata(f.dest().join("custom.tsv")).unwrap().len(),
                64_000_000
            );
            assert_eq!(backup::verify_v2(f.dest()).unwrap().deck().len(), 10_000);
        }
        assert_eq!(ledger(&f.root), before);
    }
    report_process_peak("deck_exact_and_plus_one");
}
fn trial(original: BlobRef) -> TrialRevision {
    TrialRevision {
        schema_version: 1,
        id: TrialId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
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
                sha256: sha(b"Read this sentence."),
                source: None,
            },
            goal: Some(GoalSnapshot {
                text: "Synthetic goal".into(),
                version: sha(b"Synthetic goal"),
            }),
            capture: CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: sha(br#"{"device":null,"distance":null,"gain":null,"environment":null}"#),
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
fn analysis(t: &TrialRevision, id: u64, result: Option<BlobRef>) -> AnalysisRun {
    let terminal = result.is_some();
    AnalysisRun {
        schema_version: 1,
        id: run_id(id),
        trial: t.id.clone(),
        audio: t.input.audio.original.sha256.clone(),
        pcm: sha(b"synthetic pcm"),
        decoder: DecoderIdentity {
            name: "fixture".into(),
            version: "1".into(),
            binary_sha256: None,
        },
        profile: AnalysisProfile::v1(),
        state: if terminal {
            AnalysisRunState::Partial
        } else {
            AnalysisRunState::Running
        },
        started_at: at(),
        ended_at: terminal.then(at),
        result,
        failure: None,
    }
}
fn full_history(bundle: &mut Bundle) -> (RootRef, BlobRef, BlobRef) {
    let original = bundle.put_bytes(ORIGINAL);
    let mut old = trial(original);
    let old_result = bundle.put(&report("0.1.0"));
    let old_run = analysis(&old, 1, Some(old_result.clone()));
    old_run.validate().unwrap();
    old.analysis
        .insert(old_run.id.clone(), bundle.put(&old_run));
    old.validate().unwrap();
    let previous = bundle.put(&old);
    let mut current = old;
    current.revision = 2;
    current.previous = Some(previous.clone());
    current.trashed_at = Some(at());
    current.analysis.clear();
    let result = bundle.put(&report("0.1.1"));
    let completed = analysis(&current, 2, Some(result));
    current
        .analysis
        .insert(completed.id.clone(), bundle.put(&completed));
    let running = analysis(&current, 3, None);
    current
        .analysis
        .insert(running.id.clone(), bundle.put(&running));
    let mut failed = analysis(&current, 4, None);
    failed.state = AnalysisRunState::Failed;
    failed.ended_at = Some(at());
    failed.failure = Some(FailureCode {
        domain: FailureDomain::Analysis,
        code: "synthetic_failure".into(),
    });
    failed.validate().unwrap();
    current
        .analysis
        .insert(failed.id.clone(), bundle.put(&failed));
    let sending = AdviceRun {
        schema_version: 1,
        id: run_id(5),
        trial: current.id.clone(),
        audio: current.input.audio.original.sha256.clone(),
        reference: current.input.reference.sha256.clone(),
        confirmed_at: at(),
        confirmation: sha(b"synthetic confirmation"),
        destination: "https://fixture.invalid".into(),
        versions: AdviceVersions {
            provider: "fixture".into(),
            prompt: "1".into(),
            parser: "1".into(),
        },
        state: AdviceRunState::Sending,
        send: SendCertainty::MayHaveBeenSent,
        started_at: at(),
        ended_at: None,
        result: None,
        failure: None,
    };
    sending.validate().unwrap();
    current
        .advice
        .insert(sending.id.clone(), bundle.put(&sending));
    let feedback = AdviceResult {
        schema_version: 1,
        assessment: AdviceAssessment::Assessed,
        heard_text: Some("Read this sentence.".into()),
        summary: "Synthetic feedback".into(),
        strengths: vec![],
        improvements: vec![],
        unassessable_reason: None,
        requested_model: "fixture".into(),
        requested_effort: "fixture".into(),
        actual_model: None,
        actual_effort: None,
        usage: None,
    };
    feedback.validate().unwrap();
    let mut unknown = sending.clone();
    unknown.id = run_id(7);
    unknown.state = AdviceRunState::Interrupted;
    unknown.ended_at = Some(at());
    unknown.failure = Some(FailureCode {
        domain: FailureDomain::Advice,
        code: "synthetic_interruption".into(),
    });
    unknown.validate().unwrap();
    current
        .advice
        .insert(unknown.id.clone(), bundle.put(&unknown));
    let mut assessed = sending;
    assessed.id = run_id(6);
    assessed.state = AdviceRunState::Assessed;
    assessed.send = SendCertainty::ResponseReceived;
    assessed.ended_at = Some(at());
    assessed.result = Some(bundle.put(&feedback));
    assessed.validate().unwrap();
    current
        .advice
        .insert(assessed.id.clone(), bundle.put(&assessed));
    current.reflections.push(bundle.put(&Reflection {
        schema_version: 1,
        trial: current.id.clone(),
        at: at(),
        text: "Synthetic reflection".into(),
    }));
    current.validate().unwrap();
    let head = bundle.put(&current);
    let document = HistoryRoot {
        schema_version: 1,
        revision: 2,
        next_save_sequence: 2,
        trials: BTreeMap::from([(
            current.id,
            TrialHead {
                document: head,
                admitted_sequence: 1,
            },
        )]),
        receipts: BTreeMap::new(),
    };
    document.validate().unwrap();
    let root = RootRef::new(bundle.put(&document));
    bundle.set_history(root.clone());
    (root, previous, old_result)
}
