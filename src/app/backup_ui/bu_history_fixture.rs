// Limited reuse of tests/audio_history_backup_v2.rs full_history/trial/report/analysis.
// All content is synthetic; no decoder, engine or transport is invoked.
use acoustic_analysis::{
    AnalysisProfile, AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure,
    SampleValue, TimedValue,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::PathBuf};
use wordweave5::{
    assets::{self, AssetKind, AssetStore},
    audio_history::*,
    model,
};
const ORIGINAL: &[u8] = b"synthetic original: intentionally not decodable audio";
pub(super) struct Bundle {
    pub root: PathBuf,
    pub progress: Value,
    pub manifest: Value,
    pub objects: Vec<BlobRef>,
    id: u64,
}
impl Bundle {
    pub fn new(root: PathBuf, id: u64) -> Self {
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("custom.tsv"), model::BUILTIN_DECK).unwrap();
        let mut out = Self {
            root,
            id,
            objects: vec![],
            progress: json!({"version":2,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{},"audio_history":null}),
            manifest: json!({"version":2,"deck_sha256":assets::sha256(model::BUILTIN_DECK.as_bytes()).unwrap(),"progress_sha256":"","assets":[],"history":{"root":null,"objects":[]},"omissions":{"runtime":{"status":"not_observed"},"recovery":{"status":"not_observed"}}}),
        };
        out.sync();
        out
    }
    pub fn sync(&mut self) {
        let bytes = serde_json::to_vec(&self.progress).unwrap();
        self.manifest["progress_sha256"] = json!(assets::sha256(&bytes).unwrap());
        fs::write(self.root.join("progress.json"), bytes).unwrap();
        fs::write(
            self.root.join("learning-backup.json"),
            serde_json::to_vec(&self.manifest).unwrap(),
        )
        .unwrap();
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
    pub fn object_path(&self, reference: &BlobRef) -> PathBuf {
        self.root
            .join("audio-history/assets")
            .join(format!("{}.bin", reference.sha256.as_str()))
    }
    fn set_history(&mut self, root: RootRef) {
        self.objects.sort_by(|a, b| a.sha256.cmp(&b.sha256));
        self.progress["audio_history"] = json!(root);
        self.manifest["history"] = json!({"root":root,"objects":self.objects});
        self.sync();
    }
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

fn trial(original: BlobRef, trial_id: u64) -> TrialRevision {
    TrialRevision {
        schema_version: 1,
        id: TrialId::parse(&format!("00000000-0000-4000-8000-{trial_id:012x}")).unwrap(),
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
pub(super) fn full_history(bundle: &mut Bundle) -> (RootRef, BlobRef, BlobRef) {
    let original = bundle.put_bytes(ORIGINAL);
    let mut old = trial(original, bundle.id);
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
