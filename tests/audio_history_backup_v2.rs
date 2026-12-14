//! AH-AC16 / I3-V3, P-V-T. Hand-assembled source bundles; no real data.
//! Only the preview-free restore case initializes a separate target through Storage.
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
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use wordweave5::{
    assets::{self, AssetKind, AssetRef, AssetStore},
    audio_history::*,
    backup, model,
    store::Progress,
};

const MARKER: &str = "learning-backup.json";
const ORIGINAL: &[u8] = b"synthetic original: intentionally not decodable audio";
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ww5-v3-{}-{nonce}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("isolated synthetic fixture");
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fn has_reparse(dir: &Path) -> std::io::Result<bool> {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                let meta = fs::symlink_metadata(&path)?;
                if meta.file_attributes() & 0x400 != 0 || (meta.is_dir() && has_reparse(&path)?) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        if !matches!(has_reparse(&self.0), Ok(false)) {
            eprintln!(
                "preserving isolated fixture with an unremoved link or unknown entry: {}",
                self.0.display()
            );
            return;
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum EntryBytes {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}
fn ledger(base: &Path) -> BTreeMap<PathBuf, EntryBytes> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, EntryBytes>) {
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let relative = path.strip_prefix(base).unwrap().to_owned();
            if meta.file_attributes() & 0x400 != 0 {
                out.insert(relative, EntryBytes::Link(fs::read_link(&path).unwrap()));
            } else if meta.is_dir() {
                out.insert(relative, EntryBytes::Directory);
                walk(base, &path, out);
            } else {
                out.insert(relative, EntryBytes::File(fs::read(path).unwrap()));
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(base, base, &mut result);
    result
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
    temp: Temp,
    root: PathBuf,
    progress: Value,
    manifest: Value,
    objects: Vec<BlobRef>,
}
impl Bundle {
    fn new() -> Self {
        let temp = Temp::new();
        let root = temp.0.join("source");
        fs::create_dir(&root).unwrap();
        // An unrelated host is inside the ledger but is never opened as Storage.
        fs::create_dir(temp.0.join("host")).unwrap();
        fs::write(temp.0.join("host/app.lock"), b"synthetic unlocked sentinel").unwrap();
        fs::write(
            temp.0.join("host/study-record"),
            b"preserve neighboring host",
        )
        .unwrap();
        let progress = json!({"version":2,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{},"audio_history":null});
        let manifest = json!({"version":2,"deck_sha256":assets::sha256(model::BUILTIN_DECK.as_bytes()).unwrap(),"progress_sha256":"", "assets":[],"history":{"root":null,"objects":[]},"omissions":{"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}}});
        fs::write(root.join("custom.tsv"), model::BUILTIN_DECK).unwrap();
        let mut value = Self {
            temp,
            root,
            progress,
            manifest,
            objects: vec![],
        };
        value.sync_progress();
        value
    }
    fn marker(&self) {
        fs::write(
            self.root.join(MARKER),
            serde_json::to_vec(&self.manifest).unwrap(),
        )
        .unwrap();
    }
    fn sync_progress(&mut self) {
        let bytes = serde_json::to_vec(&self.progress).unwrap();
        self.manifest["progress_sha256"] = json!(assets::sha256(&bytes).unwrap());
        fs::write(self.root.join("progress.json"), bytes).unwrap();
        self.marker();
    }
    fn put_bytes(&mut self, bytes: &[u8]) -> BlobRef {
        let asset = AssetStore::new(self.root.join("audio-history"))
            .put(AssetKind::FileBlob, bytes)
            .unwrap();
        let reference = BlobRef {
            sha256: Sha256::parse(&asset.id).unwrap(),
            bytes: asset.bytes,
        };
        if !self.objects.contains(&reference) {
            self.objects.push(reference.clone());
        }
        reference
    }
    fn put(&mut self, value: &impl Serialize) -> BlobRef {
        self.put_bytes(&serde_json::to_vec(value).unwrap())
    }
    fn object_path(&self, reference: &BlobRef) -> PathBuf {
        self.root
            .join("audio-history/assets")
            .join(format!("{}.bin", reference.sha256.as_str()))
    }
    fn set_history(&mut self, root: RootRef) {
        self.objects.sort_by(|a, b| a.sha256.cmp(&b.sha256));
        self.progress["audio_history"] = json!(root);
        self.manifest["history"] = json!({"root":root,"objects":self.objects});
        self.sync_progress();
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
    fn refuse_twice(&self, case: &str) {
        let before = ledger(&self.temp.0);
        for _ in 0..2 {
            assert!(backup::verify_v2(self.root.clone()).is_err(), "{case}");
            assert_eq!(ledger(&self.temp.0), before, "rejection/retry: {case}");
        }
    }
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

#[test]
fn minimal_wire2_bundle_verifies_without_creating_lock_or_history() {
    let bundle = Bundle::new();
    let before = ledger(&bundle.temp.0);
    let verified = backup::verify_v2(bundle.root.clone()).expect("minimal hand-written v2");
    assert_eq!(
        model::deck_text(verified.deck()),
        model::deck_text(&model::parse_deck(model::BUILTIN_DECK).unwrap())
    );
    assert_eq!(verified.progress().version, 2);
    assert!(verified.history_root().is_none());
    assert_eq!(
        verified.history_closure(),
        &VerifiedClosure {
            objects: vec![],
            total_bytes: 0
        }
    );
    assert_eq!(verified.media_count(), 0);
    assert_eq!(
        serde_json::to_value(verified.omissions()).unwrap(),
        bundle.manifest["omissions"]
    );
    assert_eq!(ledger(&bundle.temp.0), before);
    assert!(!bundle.root.join("app.lock").exists());
}

#[test]
fn full_snapshot_preserves_previous_results_trash_running_sending_and_unknowns() {
    let mut bundle = Bundle::new();
    let (root, _, _) = full_history(&mut bundle);
    bundle.manifest["omissions"] = json!({"runtime":{"status":"observed","unsaved_originals":1,"unsaved_results":2,"active_analysis":1,"active_advice":1},"recovery":{"status":"observed","coverage":"partial","items":[],"diagnostics":["io","io"]}});
    bundle.marker();
    let before = ledger(&bundle.temp.0);
    for _ in 0..2 {
        let verified = backup::verify_v2(bundle.root.clone()).expect("all history versions");
        assert_eq!(verified.history_root(), Some(&root));
        assert_eq!(verified.history_closure(), &bundle.expected_closure());
        assert_eq!(verified.progress().audio_history, Some(root.clone()));
        assert_eq!(
            serde_json::to_value(verified.omissions()).unwrap(),
            bundle.manifest["omissions"]
        );
        assert_eq!(
            ledger(&bundle.temp.0),
            before,
            "must not resume running/sending or rewrite state"
        );
    }
}

#[test]
fn progress_wire1_unknown_version_missing_root_and_invalid_document_are_refused() {
    for change in [
        "wire1",
        "unknown",
        "missing_root",
        "unknown_field",
        "invalid_json",
    ] {
        let mut bundle = Bundle::new();
        match change {
            "wire1" => {
                bundle.progress["version"] = json!(1);
                bundle
                    .progress
                    .as_object_mut()
                    .unwrap()
                    .remove("audio_history");
            }
            "unknown" => bundle.progress["version"] = json!(99),
            "missing_root" => {
                bundle
                    .progress
                    .as_object_mut()
                    .unwrap()
                    .remove("audio_history");
            }
            "unknown_field" => bundle.progress["unexpected"] = json!(true),
            _ => (),
        }
        bundle.sync_progress();
        if change == "invalid_json" {
            fs::write(bundle.root.join("progress.json"), b"{").unwrap();
            bundle.manifest["progress_sha256"] = json!(assets::sha256(b"{").unwrap());
            bundle.marker();
        }
        bundle.refuse_twice(change);
    }
}

#[test]
fn manifest_and_progress_roots_must_match_in_both_none_directions_and_length() {
    for change in ["progress_none", "manifest_none", "different_length"] {
        let mut bundle = Bundle::new();
        bundle.empty_history();
        match change {
            "progress_none" => bundle.progress["audio_history"] = Value::Null,
            "manifest_none" => {
                bundle.manifest["history"] = json!({"root":null,"objects":[]});
            }
            _ => {
                let size = bundle.progress["audio_history"]["bytes"].as_u64().unwrap();
                bundle.progress["audio_history"]["bytes"] = json!(size + 1);
            }
        }
        bundle.sync_progress();
        bundle.refuse_twice(change);
    }
}

#[test]
fn exact_metadata_hashes_and_strict_deck_are_checked_before_success() {
    for file in ["custom.tsv", "progress.json"] {
        let bundle = Bundle::new();
        let path = bundle.root.join(file);
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b'\n');
        fs::write(path, bytes).unwrap();
        bundle.refuse_twice(file);
    }
    let mut bundle = Bundle::new();
    fs::write(bundle.root.join("custom.tsv"), b"invalid deck row").unwrap();
    bundle.manifest["deck_sha256"] = json!(assets::sha256(b"invalid deck row").unwrap());
    bundle.marker();
    bundle.refuse_twice("matching hash cannot bless invalid deck");
}

#[test]
fn manifest_unknown_version_and_history_unknown_schema_are_refused() {
    let mut bundle = Bundle::new();
    bundle.manifest["version"] = json!(3);
    bundle.marker();
    bundle.refuse_twice("manifest unknown version");
    let mut bundle = Bundle::new();
    let root = RootRef::new(bundle.put(
        &json!({"schema_version":99,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}}),
    ));
    bundle.set_history(root);
    bundle.refuse_twice("unknown root schema");
}

#[test]
fn full_closure_missing_extra_and_conflicting_length_are_not_partially_accepted() {
    for change in [
        "omitted_previous",
        "omitted_old_result",
        "extra",
        "length",
        "missing_file",
        "damaged_file",
    ] {
        let mut bundle = Bundle::new();
        let (_, previous, old_result) = full_history(&mut bundle);
        match change {
            "omitted_previous" | "omitted_old_result" => {
                let missing = if change == "omitted_previous" {
                    &previous
                } else {
                    &old_result
                };
                bundle.manifest["history"]["objects"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|v| v["sha256"] != json!(missing.sha256));
            }
            "extra" => {
                bundle.put_bytes(b"declared but unreachable");
                bundle.objects.sort_by(|a, b| a.sha256.cmp(&b.sha256));
                bundle.manifest["history"]["objects"] = json!(bundle.objects);
            }
            "length" => {
                for value in bundle.manifest["history"]["objects"]
                    .as_array_mut()
                    .unwrap()
                {
                    if value["sha256"] == json!(old_result.sha256) {
                        value["bytes"] = json!(old_result.bytes + 1);
                    }
                }
            }
            "missing_file" => fs::remove_file(bundle.object_path(&old_result)).unwrap(),
            _ => {
                let path = bundle.object_path(&old_result);
                let mut bytes = fs::read(&path).unwrap();
                bytes[0] = b'!';
                fs::write(path, bytes).unwrap();
            }
        }
        bundle.marker();
        bundle.refuse_twice(change);
    }
}

fn media_fixture(bundle: &mut Bundle, place: &str) -> Vec<AssetRef> {
    let store = AssetStore::new(bundle.root.clone());
    let original = store.put(AssetKind::InkJson, br#"{"strokes":[]}"#).unwrap();
    let image = store
        .put(AssetKind::ImagePng, b"\x89PNG\r\n\x1a\nsynthetic image")
        .unwrap();
    let background = store
        .put(
            AssetKind::ImagePng,
            b"\x89PNG\r\n\x1a\nsynthetic background",
        )
        .unwrap();
    let attachment = json!({"original":original,"image":image,"background":background,"source_text":"synthetic","transcript":null});
    let exchange = json!({"question":"synthetic question","answer":"synthetic answer","at":1,"execution":{"model":null,"effort":null,"at":1},"attachments":[attachment]});
    let source = json!({"entry_id":"synthetic","conversation_id":"chat","exchange_indices":[0],"at":1,"mode":"New","snapshots":[{"exchange_index":0,"exchange":exchange}]});
    match place {
        "draft_attachment" => {
            bundle.progress["chats"] = json!([{"id":"chat","title":"fixture","memo":"","draft":"","exchanges":[],"draft_attachments":[attachment]}])
        }
        "exchange" => {
            bundle.progress["chats"] =
                json!([{"id":"chat","title":"fixture","memo":"","draft":"","exchanges":[exchange]}])
        }
        "material_source" => bundle.progress["material_sources"] = json!([source]),
        _ => {
            let candidate = model::parse_deck(model::BUILTIN_DECK).unwrap().remove(0);
            bundle.progress["material_draft"] = json!({"mode":"New","baseline":null,"candidate":candidate,"source":source,"notices":[],"reasons":[],"generated":null});
        }
    }
    let refs = vec![original, image, background];
    bundle.manifest["assets"] = json!(refs);
    bundle.sync_progress();
    let _: Progress =
        serde_json::from_value(bundle.progress.clone()).expect("valid attachment/source fixture");
    refs
}

#[test]
fn every_attachment_location_and_each_original_image_background_requires_manifest_membership() {
    for place in [
        "draft_attachment",
        "exchange",
        "material_source",
        "material_draft",
    ] {
        let mut bundle = Bundle::new();
        let refs = media_fixture(&mut bundle, place);
        let before = ledger(&bundle.temp.0);
        assert_eq!(
            backup::verify_v2(bundle.root.clone())
                .expect("declared media fixture")
                .media_count(),
            3
        );
        assert_eq!(ledger(&bundle.temp.0), before);
        for missing in 0..refs.len() {
            bundle.manifest["assets"] = json!(refs
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != missing)
                .map(|(_, r)| r)
                .collect::<Vec<_>>());
            bundle.marker();
            bundle.refuse_twice(place);
        }
    }
}

#[test]
fn detached_declared_media_is_verified_and_undeclared_extras_are_not_imported() {
    let mut bundle = Bundle::new();
    let reference = AssetStore::new(bundle.root.clone())
        .put(AssetKind::AudioWav, b"RIFF\x04\0\0\0WAVE")
        .unwrap();
    bundle.manifest["assets"] = json!([reference]);
    bundle.marker();
    fs::write(
        bundle.root.join("unlisted-extra"),
        b"not an imported object",
    )
    .unwrap();
    let before = ledger(&bundle.temp.0);
    let verified = backup::verify_v2(bundle.root.clone()).expect("detached original is legal");
    assert_eq!(verified.media_count(), 1);
    assert_eq!(ledger(&bundle.temp.0), before);
    fs::write(
        bundle
            .root
            .join("assets")
            .join(format!("{}.wav", reference.id)),
        b"RIFF\x05\0\0\0WAVE",
    )
    .unwrap();
    bundle.refuse_twice("detached original damage must not be ignored");
}

#[test]
fn absent_source_marker_and_wrong_filesystem_types_are_refused_without_creation() {
    let bundle = Bundle::new();
    let before = ledger(&bundle.temp.0);
    assert!(backup::verify_v2(bundle.temp.0.join("missing")).is_err());
    assert_eq!(ledger(&bundle.temp.0), before);
    assert!(backup::verify_v2(bundle.root.join("custom.tsv")).is_err());
    assert_eq!(ledger(&bundle.temp.0), before);
    for file in [MARKER, "custom.tsv", "progress.json"] {
        let bundle = Bundle::new();
        fs::remove_file(bundle.root.join(file)).unwrap();
        bundle.refuse_twice("absent metadata");
        fs::create_dir(bundle.root.join(file)).unwrap();
        bundle.refuse_twice("directory instead of metadata file");
    }
}

#[test]
fn metadata_exact_byte_caps_succeed_and_one_more_byte_is_refused_with_matching_hashes() {
    use std::io::Write as _;
    fn digest_ledger(base: &Path) -> BTreeMap<PathBuf, (u64, String)> {
        fn visit(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, String)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert_eq!(
                    meta.file_attributes() & 0x400,
                    0,
                    "boundary fixture has no reparse points"
                );
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if meta.is_dir() {
                    out.insert(relative, (0, "directory".into()));
                    visit(base, &path, out);
                } else {
                    // At most one file is buffered, and bytes are freed before the next file.
                    out.insert(
                        relative,
                        (
                            meta.len(),
                            assets::sha256(&fs::read(path).unwrap()).unwrap(),
                        ),
                    );
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(base, base, &mut result);
        result
    }
    for (name, limit) in [
        (MARKER, 8_000_000),
        ("custom.tsv", 64_000_000),
        ("progress.json", 100_000_000),
    ] {
        let mut bundle = Bundle::new();
        let path = bundle.root.join(name);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"\n").unwrap();
        let padding = [b' '; 8192];
        let mut remaining = limit - file.metadata().unwrap().len();
        while remaining > 0 {
            let count = remaining.min(padding.len() as u64) as usize;
            file.write_all(&padding[..count]).unwrap();
            remaining -= count as u64;
        }
        drop(file);
        for over in [false, true] {
            if over {
                fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap()
                    .write_all(b" ")
                    .unwrap();
            }
            if name != MARKER {
                let key = if name == "custom.tsv" {
                    "deck_sha256"
                } else {
                    "progress_sha256"
                };
                bundle.manifest[key] = json!(assets::sha256(&fs::read(&path).unwrap()).unwrap());
                bundle.marker();
            }
            assert_eq!(fs::metadata(&path).unwrap().len(), limit + u64::from(over));
            let before = digest_ledger(&bundle.temp.0);
            let result = backup::verify_v2(bundle.root.clone());
            if over {
                assert!(result.is_err(), "{name} cap + 1 with matching content/hash");
            } else {
                assert!(result.is_ok(), "{name} exact cap");
            }
            assert_eq!(digest_ledger(&bundle.temp.0), before);
        }
    }
}

#[test]
fn real_windows_read_sharing_denial_is_refused_and_retry_succeeds_after_unlock() {
    for name in [MARKER, "custom.tsv", "progress.json"] {
        let bundle = Bundle::new();
        let before = ledger(&bundle.temp.0);
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(bundle.root.join(name))
            .expect("own-file sharing denial fixture");
        assert!(
            fs::read(bundle.root.join(name)).is_err(),
            "fixture must deny reads"
        );
        assert!(
            backup::verify_v2(bundle.root.clone()).is_err(),
            "{name} read failure"
        );
        drop(held);
        assert_eq!(ledger(&bundle.temp.0), before);
        assert!(
            backup::verify_v2(bundle.root.clone()).is_ok(),
            "retry after releasing fixture handle"
        );
        assert_eq!(ledger(&bundle.temp.0), before);
    }
}

#[test]
fn history_original_exact_six_mib_succeeds_and_one_more_byte_is_refused() {
    for over in [false, true] {
        let mut bundle = Bundle::new();
        let bytes = vec![b'x'; 6 * 1024 * 1024 + usize::from(over)];
        let original = bundle.put_bytes(&bytes);
        drop(bytes);
        let trial = trial(original);
        if over {
            // The DTO itself must reject this intentional invalid fixture;
            // still serialize its exact bytes to exercise the external reader.
            let error = trial.validate().expect_err("original cap + 1 fixture");
            assert_eq!(error.code, ContractErrorCode::LimitExceeded);
            assert_eq!(error.field, "audio.original.bytes");
        } else {
            trial.validate().unwrap();
        }
        let trial_ref = bundle.put(&trial);
        let root = HistoryRoot {
            schema_version: 1,
            revision: 1,
            next_save_sequence: 2,
            trials: BTreeMap::from([(
                trial.id,
                TrialHead {
                    document: trial_ref,
                    admitted_sequence: 1,
                },
            )]),
            receipts: BTreeMap::new(),
        };
        let reference = RootRef::new(bundle.put(&root));
        bundle.set_history(reference);
        let before = ledger(&bundle.temp.0);
        let result = backup::verify_v2(bundle.root.clone());
        if over {
            assert!(result.is_err(), "history original cap + 1");
        } else {
            assert_eq!(
                result.expect("exact original cap").history_closure(),
                &bundle.expected_closure()
            );
        }
        assert_eq!(ledger(&bundle.temp.0), before);
    }
}

#[test]
fn strict_v2_prepare_succeeds_but_unpreviewed_restore_and_legacy_export_refuse_history() {
    use wordweave5::store::Storage;

    let mut bundle = Bundle::new();
    let root = bundle.empty_history();
    let before = ledger(&bundle.temp.0);
    let progress: Progress = serde_json::from_value(bundle.progress.clone()).unwrap();
    let expected_progress = serde_json::to_value(&progress).unwrap();
    let expected_deck =
        serde_json::to_value(model::parse_deck(model::BUILTIN_DECK).unwrap()).unwrap();

    // Initialize a separate, writable target before taking its baseline. The
    // source and neighboring host remain exactly the original V3 fixture.
    let target = Temp::new();
    let target_path = target.0.join("target");
    let storage = Storage::at(target_path.clone()).expect("isolated target lock");
    let mut saved = Progress::default();
    saved.settings.topic = "保存済みの復元先".into();
    saved
        .japanese_drafts
        .insert("fixture".into(), "保存済みの日本語\n保持".into());
    saved.validate().expect("valid target Progress fixture");
    storage
        .save(&saved)
        .expect("target must accept real writes");
    fs::write(target_path.join("custom.tsv"), model::BUILTIN_DECK).unwrap();
    assert_eq!(
        serde_json::to_value(storage.read_progress().unwrap()).unwrap(),
        serde_json::to_value(&saved).unwrap()
    );
    drop(storage);
    let target_before = ledger(&target.0);
    let mut current = saved.clone();
    current.settings.topic = "未保存の設定".into();
    current
        .japanese_drafts
        .insert("fixture".into(), "未保存の日本語\n\\引用\"".into());
    current.validate().expect("valid unsaved current fixture");
    let current_before = serde_json::to_value(&current).unwrap();

    let verified = backup::verify_v2(bundle.root.clone()).expect("valid hand-assembled v2");
    assert_eq!(verified.history_root(), Some(&root));
    assert_eq!(verified.history_closure(), &bundle.expected_closure());
    assert_eq!(
        serde_json::to_value(verified.deck()).unwrap(),
        expected_deck
    );
    assert_eq!(
        serde_json::to_value(verified.progress()).unwrap(),
        expected_progress
    );
    assert_eq!(verified.media_count(), 0);
    assert_eq!(ledger(&bundle.temp.0), before, "verify is read-only");

    let prepared = backup::prepare(bundle.root.clone());
    assert_eq!(ledger(&bundle.temp.0), before, "prepare is read-only");
    assert_eq!(ledger(&target.0), target_before);
    // Pre-P-V behavioral RED belongs here, after validator/fixture success.
    let prepared = prepared.expect("strict prepare must accept the verified v2 bundle");
    assert_eq!(serde_json::to_value(&prepared.deck).unwrap(), expected_deck);
    assert_eq!(
        serde_json::to_value(&prepared.progress).unwrap(),
        expected_progress
    );
    assert_eq!(prepared.progress.audio_history.as_ref(), Some(&root));
    assert_eq!(prepared.media_count(), 0);
    assert_eq!(prepared.path, bundle.root);

    let storage = Storage::at(target_path).expect("reopen healthy initialized target");
    // Call the existing restore API directly: no preview has been created.
    let restored = prepared.restore(&storage, &current);
    drop(storage);
    assert_eq!(ledger(&target.0), target_before, "restore must not apply");
    assert_eq!(serde_json::to_value(&current).unwrap(), current_before);
    assert_eq!(ledger(&bundle.temp.0), before);
    assert!(restored.is_err(), "v2 restore requires a confirmed preview");

    assert!(backup::export(
        &bundle.root,
        &bundle.temp.0.join("legacy-output"),
        &model::parse_deck(model::BUILTIN_DECK).unwrap(),
        &progress
    )
    .is_err());
    assert_eq!(ledger(&bundle.temp.0), before);
}

fn junction(link: &Path, target: &Path) -> std::io::Result<()> {
    use std::{
        ffi::c_void,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        ptr,
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    // Same native mount-point fixture pattern as audio_history_closure.rs.
    let canonical = fs::canonicalize(target)?;
    let wide: Vec<u16> = canonical.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    assert!(wide.starts_with(&prefix));
    let print = &wide[prefix.len()..];
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(print.iter().copied())
        .collect();
    let sub_bytes = u16::try_from(substitute.len() * 2).unwrap();
    let print_bytes = u16::try_from(print.len() * 2).unwrap();
    let mut buffer = Vec::new();
    buffer.extend_from_slice(&0xa000_0003_u32.to_le_bytes());
    buffer.extend_from_slice(&(8 + sub_bytes + 2 + print_bytes + 2).to_le_bytes());
    for field in [0_u16, 0, sub_bytes, sub_bytes + 2, print_bytes] {
        buffer.extend_from_slice(&field.to_le_bytes());
    }
    for value in substitute
        .iter()
        .copied()
        .chain([0])
        .chain(print.iter().copied())
        .chain([0])
    {
        buffer.extend_from_slice(&value.to_le_bytes());
    }
    fs::create_dir(link)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(0x0200_0000 | 0x0020_0000)
        .open(link)?;
    let mut returned = 0;
    // SAFETY: owned synchronous handle and live buffers, no asynchronous output.
    let result = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            0x0009_00a4,
            buffer.as_ptr().cast(),
            u32::try_from(buffer.len()).unwrap(),
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct OwnedLink {
    path: PathBuf,
    directory: bool,
}
impl Drop for OwnedLink {
    fn drop(&mut self) {
        let result = if self.directory {
            fs::remove_dir(&self.path)
        } else {
            fs::remove_file(&self.path)
        };
        if let Err(error) = result {
            eprintln!(
                "owned link cleanup failure: {}: {error}",
                self.path.display()
            );
        }
    }
}

#[test]
fn real_junction_in_source_ancestor_or_metadata_leaf_is_rejected_without_mutation() {
    for placement in ["root", "ancestor", MARKER, "custom.tsv", "progress.json"] {
        let bundle = Bundle::new();
        let (link, target, verification_path) = match placement {
            "root" => {
                let link = bundle.temp.0.join("junction");
                (link.clone(), bundle.root.clone(), link)
            }
            "ancestor" => {
                let link = bundle.temp.0.join("junction");
                (link.clone(), bundle.temp.0.clone(), link.join("source"))
            }
            name => {
                let leaf = bundle.root.join(name);
                fs::rename(&leaf, bundle.temp.0.join(format!("saved-{name}"))).unwrap();
                let target = bundle.temp.0.join("leaf-target");
                fs::create_dir(&target).unwrap();
                fs::write(target.join("sentinel"), b"preserve junction target").unwrap();
                // A real directory reparse point at a file position. This does
                // not substitute for the privilege-dependent file-symlink case.
                (leaf, target, bundle.root.clone())
            }
        };
        junction(&link, &target).expect("native junction setup failure is not behavioral RED");
        let _guard = OwnedLink {
            path: link.clone(),
            directory: true,
        };
        assert_ne!(
            fs::symlink_metadata(&link).unwrap().file_attributes() & 0x400,
            0
        );
        let before = ledger(&bundle.temp.0);
        for _ in 0..2 {
            assert!(
                backup::verify_v2(verification_path.clone()).is_err(),
                "{placement}"
            );
            assert_eq!(ledger(&bundle.temp.0), before);
        }
    }
}

// File symlink creation depends on the user's existing Windows privilege.
// No UAC, policy changes or implicit skip: run explicitly when that prerequisite exists.
#[test]
#[ignore = "Requires existing Windows symlink privilege; no elevation or settings changes"]
fn ancestor_root_and_metadata_leaf_symlinks_are_rejected_without_following_links() {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    for placement in ["ancestor", "root", MARKER, "custom.tsv", "progress.json"] {
        let bundle = Bundle::new();
        let (path, link, is_dir) = match placement {
            "ancestor" => {
                let link = bundle.temp.0.join("alias-parent");
                symlink_dir(&bundle.temp.0, &link).expect("symlink privilege fixture");
                (link.join("source"), link, true)
            }
            "root" => {
                let link = bundle.temp.0.join("alias-source");
                symlink_dir(&bundle.root, &link).expect("symlink privilege fixture");
                (link.clone(), link, true)
            }
            name => {
                let leaf = bundle.root.join(name);
                let target = bundle.temp.0.join(format!("real-{name}"));
                fs::rename(&leaf, &target).unwrap();
                symlink_file(&target, &leaf).expect("symlink privilege fixture");
                (bundle.root.clone(), leaf, false)
            }
        };
        let guard = OwnedLink {
            path: link,
            directory: is_dir,
        };
        let before = ledger(&bundle.temp.0);
        let result = backup::verify_v2(path);
        assert_eq!(ledger(&bundle.temp.0), before);
        // Remove only the owned link before Temp's recursive cleanup.
        drop(guard);
        assert!(result.is_err(), "{placement} reparse must not be followed");
    }
}
