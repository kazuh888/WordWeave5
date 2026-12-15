// Independent B-D acceptance tests; synthetic local fixtures only.
// Child module can reuse private parent fixture hooks without exposing production internals.
use super::*;
fn decode_saved(
    bytes: Vec<u8>,
    token: &CancellationToken,
    deadline: Instant,
    root: &std::path::Path,
) -> (Result<AudioInput, SafeError>, bool, bool) {
    AudioInput::decode_for_saved_evaluation(bytes, token, deadline, root, BUDGET, &mut |_| true)
}
#[test]
fn bd03_saved_cancellation_at_real_boundaries_never_yields_audio() {
    for (boundary, children) in [
        (Point::Riff, 0),
        (Point::Copied, 0),
        (Point::Spawned, 1),
        (Point::ProbeDone, 1),
        (Point::DecodeDone, 2),
    ] {
        let token = CancellationToken::new();
        let callback_token = token.clone();
        let hooks = Hooks {
            on_point: Some(Box::new(move |p| {
                if p == boundary {
                    callback_token.cancel();
                }
            })),
            ..Hooks::default()
        };
        let bytes = if boundary == Point::Riff {
            riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0])])
        } else {
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/formats/tone.3gp"
            ))
            .to_vec()
        };
        let temp = tempfile::tempdir().unwrap();
        let ((result, stopped, warning), trace) = with_hooks(hooks, || {
            decode_saved(
                bytes,
                &token,
                Instant::now() + Duration::from_secs(15),
                temp.path(),
            )
        });
        assert!(trace.points.contains(&boundary), "fixture boundary reached");
        assert_eq!(result.unwrap_err().code(), ErrorCode::Cancelled);
        assert!(stopped && !warning);
        assert_eq!(
            trace
                .points
                .iter()
                .filter(|p| **p == Point::Spawned)
                .count(),
            children
        );
        assert_eq!(trace.waits.len(), children);
        assert!(trace.waits.iter().all(|w| *w));
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }
}
#[test]
fn bd03_saved_decode_uses_one_minimum_deadline_for_both_children() {
    for seconds in [5, 60] {
        let temp = tempfile::tempdir().unwrap();
        let before = Instant::now();
        let outer = before + Duration::from_secs(seconds);
        let ((result, stopped, warning), trace) = with_hooks(Hooks::default(), || {
            decode_saved(
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/formats/tone.mp3"
                ))
                .to_vec(),
                &CancellationToken::new(),
                outer,
                temp.path(),
            )
        });
        let after = Instant::now();
        assert!(result.is_ok());
        assert!(stopped && !warning);
        assert_eq!(trace.commands.len(), 2);
        assert_eq!((trace.commands[0].0, trace.commands[1].0), (true, false));
        assert_eq!(trace.commands[0].1, trace.commands[1].1);
        if seconds == 5 {
            assert_eq!(trace.commands[0].1, outer);
        } else {
            assert!(trace.commands[0].1 >= before + Duration::from_secs(15));
            assert!(trace.commands[0].1 <= after + Duration::from_secs(15));
            assert!(trace.commands[0].1 < outer);
        }
        assert_eq!(trace.waits, [true, true]);
    }
}
#[test]
fn bd03_saved_missing_wait_proof_keeps_exact_copy_and_local_warning() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let ((result, stopped, warning), trace) = with_hooks(
        Hooks {
            withhold_first_wait: true,
            ..Hooks::default()
        },
        || {
            decode_saved(
                source.to_vec(),
                &CancellationToken::new(),
                Instant::now() + Duration::from_secs(15),
                temp.path(),
            )
        },
    );
    assert!(result.is_err());
    assert!(!stopped);
    assert!(warning);
    assert!(!trace.waits.is_empty());
    assert!(
        trace.waits.iter().all(|w| *w),
        "actual OS waits must precede evidence withholding"
    );
    let entries: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        std::fs::read(entries[0].path().join("input.3gp")).unwrap(),
        source
    );
}
#[test]
fn bd03_saved_copy_denial_does_not_spawn_decoder() {
    let temp = tempfile::tempdir().unwrap();
    let mut calls = 0;
    let ((result, stopped, warning), trace) = with_hooks(Hooks::default(), || {
        AudioInput::decode_for_saved_evaluation(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/formats/tone.3gp"
            ))
            .to_vec(),
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(15),
            temp.path(),
            BUDGET,
            &mut |_| {
                calls += 1;
                false
            },
        )
    });
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioIo);
    assert_eq!(calls, 1);
    assert!(stopped && !warning);
    assert!(!trace.points.contains(&Point::Spawned));
    assert!(trace.waits.is_empty());
}

// BD02: agreed six-field raw allocation observation. Values are NOT a product-supplied sum.
#[derive(Clone, Copy, Debug)]
struct Assembly {
    input: usize,
    pcm: usize,
    wav: usize,
    input_arc: usize,
    wav_arc: usize,
    scratch: usize,
}
impl Assembly {
    fn total(self) -> usize {
        [
            self.input,
            self.pcm,
            self.wav,
            self.input_arc,
            self.wav_arc,
            self.scratch,
        ]
        .into_iter()
        .try_fold(0usize, |a, b| a.checked_add(b))
        .expect("capacity sum overflow")
    }
}
fn assemblies(trace: &Hooks) -> Vec<Assembly> {
    trace
        .points
        .iter()
        .filter_map(|p| match *p {
            Point::SavedAssemblyCapacity {
                input,
                pcm,
                wav,
                input_arc,
                wav_arc,
                scratch,
            } => Some(Assembly {
                input,
                pcm,
                wav,
                input_arc,
                wav_arc,
                scratch,
            }),
            _ => None,
        })
        .collect()
}
fn bounded_assembly(trace: &Hooks, budget: usize) -> Vec<Assembly> {
    let rows = assemblies(trace);
    for row in &rows {
        assert!(
            row.total() <= budget.min(BUDGET),
            "actual live capacities exceed budget: {row:?}"
        );
    }
    rows
}
fn compressed_coverage(
    rows: &[Assembly],
    input_cap: usize,
    input_len: usize,
    pcm_len: usize,
    wav_len: usize,
) {
    assert!(!rows.is_empty(), "fixture: assembly hook is connected");
    // Vec -> Arc must be observed immediately after slice-based Arc creation,
    // while the source allocation is still alive. Both copies are real bytes.
    assert!(
        rows.iter()
            .any(|r| r.input == input_cap && r.input_arc == input_len),
        "original Vec/Arc simultaneous ownership must be observed"
    );
    assert!(
        rows.iter().any(|r| r.pcm >= pcm_len && r.wav >= wav_len),
        "PCM and constructed WAV simultaneous ownership must be observed"
    );
    assert!(
        rows.iter()
            .any(|r| r.wav >= wav_len && r.wav_arc == wav_len),
        "WAV Vec/Arc simultaneous ownership must be observed"
    );
    // PCM is allowed to have been dropped before the WAV -> Arc phase.
    for r in rows {
        assert!(r.input == 0 || r.input == input_cap);
        assert!(r.input_arc == 0 || r.input_arc == input_len);
        assert!(r.wav_arc == 0 || r.wav_arc == wav_len);
        assert!(r.pcm == 0 || r.pcm >= pcm_len);
        assert!(r.wav == 0 || r.wav >= wav_len);
    }
}
fn run_budget(
    bytes: Vec<u8>,
    budget: usize,
) -> ((Result<AudioInput, SafeError>, bool, bool), Hooks) {
    let temp = tempfile::tempdir().unwrap();
    with_hooks(Hooks::default(), || {
        AudioInput::decode_for_saved_evaluation(
            bytes,
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(15),
            temp.path(),
            budget,
            &mut |_| panic!("MP3/WAV must not request a 3GP copy"),
        )
    })
}
fn pcm_payload_len(wav: &[u8]) -> usize {
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(
        u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize + 8,
        wav.len()
    );
    let mut pos = 12;
    let mut payload = None;
    while pos < wav.len() {
        let n = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().unwrap()) as usize;
        assert!(pos + 8 + n <= wav.len());
        if &wav[pos..pos + 4] == b"data" {
            assert!(payload.is_none());
            payload = Some(n);
        }
        pos += 8 + n + n % 2;
    }
    assert_eq!(pos, wav.len());
    payload.expect("independent WAV data chunk")
}
#[test]
fn bd02_maximum_saved_mp3_observes_every_assembly_and_exact_peak_boundary() {
    const PCM_LEN: usize = 48_000 * 2 * 2 * 60;
    let original = maximum_synthetic_mp3(); // existing synthetic, no learner audio
    assert_eq!(original.len(), crate::MAX_AUDIO_BYTES);
    let input = original.clone();
    let input_cap = input.capacity();
    let ((result, stopped, warning), trace) = run_budget(input, BUDGET);
    let audio = result.expect("qualified max MP3 must succeed within 64 MiB");
    assert!(stopped && !warning);
    assert_eq!(trace.waits, [true, true]);
    assert_eq!(audio.bytes(), original);
    assert_eq!(
        (
            audio.info().sample_rate,
            audio.info().channels,
            audio.info().frames
        ),
        (48_000, 2, 2_880_000)
    );
    assert_eq!(audio.info().duration_seconds, 60.0);
    assert_eq!(pcm_payload_len(audio.playback_wav()), PCM_LEN);
    let wav_len = audio.playback_wav().len();
    let rows = bounded_assembly(&trace, BUDGET);
    compressed_coverage(&rows, input_cap, original.len(), PCM_LEN, wav_len);
    let outputs: Vec<_> = trace
        .points
        .iter()
        .filter_map(|p| match p {
            Point::OutputCapacity(n) => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(
        outputs,
        [65_536, PCM_LEN + 4],
        "existing decoder caps must be preserved"
    );
    // MP3 has no frame auditor. Existing independent decoder oracle charges
    // original capacity + fixed output capacity + 8192-byte reader scratch.
    let decoder_peak = input_cap + outputs.iter().copied().max().unwrap() + 8192;
    let assembly_peak = rows.iter().map(|r| r.total()).max().unwrap();
    assert!(
        assembly_peak > decoder_peak,
        "max fixture must reach the assembly-dominated boundary"
    );
    let peak = decoder_peak.max(assembly_peak);
    assert!(peak <= BUDGET);
    eprintln!("BD02 max input_cap={input_cap} decoder_peak={decoder_peak} assembly_peak={assembly_peak} rows={rows:?}");
    drop(audio); // Test's oracle copy is outside D; the returned result is not retained for reruns.
    for shortage in [0usize, 1] {
        let next = original.clone();
        assert_eq!(next.capacity(), input_cap, "stable fixture allocation");
        let budget = peak - shortage;
        let ((result, stopped, warning), trace) = run_budget(next, budget);
        assert!(stopped && !warning);
        assert_eq!(trace.waits, [true, true]);
        let actual = bounded_assembly(&trace, budget);
        if shortage == 0 {
            let audio = result.expect("exact observed D peak must be admitted");
            assert_eq!(audio.bytes(), original);
            assert_eq!(pcm_payload_len(audio.playback_wav()), PCM_LEN);
            compressed_coverage(&actual, input_cap, original.len(), PCM_LEN, wav_len);
            assert_eq!(actual.iter().map(|r| r.total()).max(), Some(assembly_peak));
        } else {
            assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLarge);
            // Rejection must precede the over-budget allocation, not follow it.
            assert!(actual.iter().all(|r| r.total() <= budget));
        }
    }
}
#[test]
fn bd02_saved_wav_counts_vec_arc_overlap_but_shared_playback_arc_only_once() {
    let original = riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0, 2, 0])]);
    let mut input = Vec::with_capacity(1024 * 1024);
    input.extend_from_slice(&original);
    let cap = input.capacity();
    let ((result, stopped, warning), trace) = run_budget(input, BUDGET);
    let audio = result.unwrap();
    assert!(stopped && !warning);
    assert_eq!(audio.bytes(), original);
    assert_eq!(audio.playback_wav(), original);
    assert!(
        std::ptr::eq(audio.bytes(), audio.playback_wav()),
        "original WAV and playback must share the same Arc allocation"
    );
    assert!(trace.commands.is_empty());
    let rows = bounded_assembly(&trace, BUDGET);
    assert!(!rows.is_empty(), "fixture: WAV assembly hook connected");
    assert!(
        rows.iter()
            .any(|r| r.input == cap && r.input_arc == original.len()),
        "Vec capacity, not len, remains live alongside the new Arc"
    );
    for row in rows {
        assert_eq!(row.pcm, 0);
        assert_eq!(row.wav, 0);
        assert_eq!(
            row.wav_arc, 0,
            "playback aliases input Arc and must not be counted twice"
        );
        assert!(row.input_arc == 0 || row.input_arc == original.len());
    }
}
#[test]
fn bd02_saved_small_mp3_retains_decoder_capacity_rejection() {
    let original = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    let output_capacity = 16_000 * 2 * 60 + 2;
    let input = original.to_vec();
    let cap = input.capacity();
    let ((result, stopped, warning), trace) = run_budget(input, BUDGET);
    let audio = result.expect("fixture: small MP3 saved decode succeeds with full budget");
    assert!(stopped && !warning);
    let rows = bounded_assembly(&trace, BUDGET);
    compressed_coverage(
        &rows,
        cap,
        original.len(),
        pcm_payload_len(audio.playback_wav()),
        audio.playback_wav().len(),
    );
    let outputs: Vec<_> = trace
        .points
        .iter()
        .filter_map(|p| match p {
            Point::OutputCapacity(n) => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(outputs, [65_536, output_capacity]);
    assert_eq!(trace.waits, [true, true]);
    let decoder_boundary = cap + output_capacity + 8192;
    let whole_boundary = decoder_boundary.max(rows.iter().map(|r| r.total()).max().unwrap());
    drop(audio);
    // Assembly may need more than decoder-only peak; do not falsely require success
    // at a budget that permits decoding but cannot hold PCM and the new WAV together.
    let input = original.to_vec();
    assert_eq!(input.capacity(), cap);
    let ((result, stopped, warning), trace) = run_budget(input, whole_boundary);
    assert_eq!(result.unwrap().bytes(), original);
    assert!(stopped && !warning);
    bounded_assembly(&trace, whole_boundary);
    let input = original.to_vec();
    assert_eq!(input.capacity(), cap);
    let ((result, stopped, warning), trace) = run_budget(input, decoder_boundary - 1);
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLarge);
    assert!(stopped && !warning);
    assert_eq!(
        trace
            .points
            .iter()
            .filter(|p| **p == Point::Spawned)
            .count(),
        1
    );
    assert_eq!(trace.waits, [true]);
    bounded_assembly(&trace, decoder_boundary - 1);
}
#[test]
fn bd03_saved_cancel_after_final_arc_allocation_returns_no_audio() {
    let token = CancellationToken::new();
    let callback_token = token.clone();
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = reached.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |p| {
            if matches!(p,Point::SavedAssemblyCapacity {wav_arc,..} if wav_arc>0) {
                seen.set(true);
                callback_token.cancel();
            }
        })),
        ..Hooks::default()
    };
    let temp = tempfile::tempdir().unwrap();
    let ((result, stopped, warning), trace) = with_hooks(hooks, || {
        decode_saved(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/formats/tone.mp3"
            ))
            .to_vec(),
            &token,
            Instant::now() + Duration::from_secs(15),
            temp.path(),
        )
    });
    assert!(
        reached.get(),
        "fixture: final Arc allocation boundary reached"
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::Cancelled);
    assert!(stopped && !warning);
    assert_eq!(trace.waits, [true, true]);
    bounded_assembly(&trace, BUDGET);
}
#[test]
fn bd03_saved_deadline_after_final_arc_allocation_returns_no_audio() {
    let deadline = Instant::now() + Duration::from_secs(2);
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = reached.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |point| {
            if matches!(point, Point::SavedAssemblyCapacity { wav_arc, .. } if wav_arc > 0) {
                assert!(
                    Instant::now() < deadline,
                    "fixture must reach final Arc allocation before deadline"
                );
                seen.set(true);
                // Bounded by the same absolute deadline passed to the real decode.
                // Expire here, after backend completion, to test the final return checkpoint.
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        })),
        ..Hooks::default()
    };
    let temp = tempfile::tempdir().unwrap();
    let ((result, stopped, warning), trace) = with_hooks(hooks, || {
        AudioInput::decode_for_saved_evaluation(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/formats/tone.mp3"
            ))
            .to_vec(),
            &CancellationToken::new(),
            deadline,
            temp.path(),
            BUDGET,
            &mut |_| panic!("MP3 must not request a 3GP copy"),
        )
    });
    assert!(
        reached.get(),
        "fixture: final Arc allocation boundary reached"
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioDecodeTimeout);
    assert!(stopped && !warning);
    assert_eq!(trace.waits, [true, true]);
    bounded_assembly(&trace, BUDGET);
}
