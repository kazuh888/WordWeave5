// Pre-spawn cancellation and deadline regression tests.
// Uses real local child processes and bounded synchronization.
use super::*;

pub(super) struct RunProbe<'a> {
    pub(super) before_spawn: &'a dyn Fn(),
}

fn pre_spawn_boundary_regression(expire: bool) {
    let token = CancellationToken::new();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let deadline = Instant::now() + Duration::from_secs(if expire { 2 } else { 5 });
    let (result, trace) = thread::scope(|scope| {
        let worker_token = &token;
        let worker = scope.spawn(move || {
            let input = Input {
                bytes: &[],
                path: Some(PathBuf::new()),
                format: AudioFormat::ThreeGp,
            };
            let args: Vec<OsString> = [
                "--exact",
                "audio_backend::tests::process_fixture",
                "--nocapture",
            ]
            .into_iter()
            .map(OsString::from)
            .collect();
            let checkpoint = || {
                entered_tx.send(()).unwrap();
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("release before watchdog");
            };
            let probe = RunProbe {
                before_spawn: &checkpoint,
            };
            let mut trace = DecoderTrace::default();
            let result = run_observed(
                &std::env::current_exe().unwrap(),
                &args,
                &input,
                65_536,
                None,
                deadline,
                worker_token,
                &mut trace,
                &probe,
            );
            (result, trace)
        });
        // Always release before asserting, including fixture setup failures.
        let reached = entered_rx.recv_timeout(Duration::from_secs(3));
        if reached.is_ok() {
            if expire {
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
            } else {
                token.cancel();
            }
        }
        let _ = release_tx.send(());
        let completed = worker.join().expect("worker must not panic");
        reached.expect("fixture: command must reach the pre-spawn latch before deadline");
        completed
    });
    assert_eq!(
        result.unwrap_err().code(),
        if expire {
            ErrorCode::AudioDecodeTimeout
        } else {
            ErrorCode::Cancelled
        }
    );
    assert!(
        trace.stopped(),
        "real child cleanup must remain proven even in RED"
    );
    assert_eq!(
        (trace.spawn_count, trace.wait_count),
        (0, 0),
        "command construction consumed the remaining permission; no child may now spawn"
    );
}

#[test]
fn cancellation_after_command_construction_prevents_spawn() {
    pre_spawn_boundary_regression(false);
}

#[test]
fn deadline_after_command_construction_prevents_spawn() {
    pre_spawn_boundary_regression(true);
}

// PCM decoding, resource boundaries, and local cleanup regressions.

// super imports and unchanged RED regression are above.
use crate::audio::{AudioInfo, AudioInput};

const BUDGET: usize = 64 * 1024 * 1024;
type Observed = (
    Result<(AudioInfo, &'static str, Vec<u8>), SafeError>,
    bool,
    bool,
);

fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
    for (name, payload) in chunks {
        bytes.extend_from_slice(*name);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        if payload.len() % 2 != 0 {
            bytes.push(0);
        }
    }
    let size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    bytes
}

fn fmt(rate: u32, channels: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes
}

fn observed(bytes: Vec<u8>, deadline: Instant, cancel: &CancellationToken) -> Observed {
    let temp = tempfile::tempdir().unwrap();
    let mut allow = |_: u64| panic!("WAV must not request a 3GP copy");
    AudioInput::decode_observed(bytes, cancel, deadline, temp.path(), BUDGET, &mut allow)
}

#[test]
fn riff_returns_only_declared_pcm_preserving_channel_order() {
    let mut format = fmt(48_000, 2);
    format.extend_from_slice(&[0, 0]); // Legal extended PCM fmt, not a 44-byte WAV.
    let samples: [i16; 8] = [-32768, 32767, -3, 5, 7, -11, 0, 100];
    let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let original = riff(&[
        (b"JUNK", &[9, 8, 7]),
        (b"fmt ", &format),
        (b"data", &pcm),
        (b"LIST", &[1, 2]),
    ]);
    let original_len = original.len();
    let old = AudioInput::decode(original.clone(), &CancellationToken::new()).unwrap();
    assert_eq!(old.bytes(), original);
    assert_eq!(old.playback_wav(), original);
    let (result, stopped, warning) = observed(
        original,
        Instant::now() + Duration::from_secs(5),
        &CancellationToken::new(),
    );
    let (info, wire, actual) = result.unwrap();
    assert_eq!(actual, pcm);
    assert_eq!(wire, "wav");
    assert_eq!(
        (info.sample_rate, info.channels, info.frames, info.byte_len),
        (48_000, 2, 4, original_len)
    );
    assert!(stopped);
    assert!(!warning);
}

#[test]
fn expired_and_cancelled_riff_never_returns_pcm() {
    let bytes = riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0])]);
    for cancel_first in [false, true] {
        let token = CancellationToken::new();
        if cancel_first {
            token.cancel();
        }
        let deadline = if cancel_first {
            Instant::now() + Duration::from_secs(5)
        } else {
            Instant::now()
        };
        let (result, stopped, warning) = observed(bytes.clone(), deadline, &token);
        let expected = if cancel_first {
            ErrorCode::Cancelled
        } else {
            ErrorCode::AudioDecodeTimeout
        };
        assert_eq!(result.unwrap_err().code(), expected);
        assert!(stopped);
        assert!(!warning);
    }
}

#[test]
fn exact_sixty_seconds_succeeds_next_pcm_frame_fails() {
    for (frames, accepted) in [(480_000usize, true), (480_001, false)] {
        let pcm = vec![0; frames * 2];
        let bytes = riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &pcm)]);
        let (result, stopped, warning) = observed(
            bytes,
            Instant::now() + Duration::from_secs(5),
            &CancellationToken::new(),
        );
        if accepted {
            let (info, _, actual) = result.unwrap();
            assert_eq!(info.frames, frames as u64);
            assert_eq!(info.duration_seconds, 60.0);
            assert_eq!(actual, pcm);
        } else {
            assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLong);
        }
        assert!(stopped);
        assert!(!warning);
    }
}

#[test]
fn original_exact_six_mib_is_accepted_and_next_byte_is_rejected() {
    let padding = vec![0; crate::MAX_AUDIO_BYTES - 54];
    let mut bytes = riff(&[
        (b"fmt ", &fmt(8_000, 1)),
        (b"JUNK", &padding),
        (b"data", &[1, 0]),
    ]);
    assert_eq!(bytes.len(), crate::MAX_AUDIO_BYTES, "fixture boundary");
    let (result, stopped, warning) = observed(
        bytes.clone(),
        Instant::now() + Duration::from_secs(5),
        &CancellationToken::new(),
    );
    assert_eq!(result.unwrap().2, [1, 0]);
    assert!(stopped && !warning);
    bytes.push(0);
    let (result, stopped, warning) = observed(
        bytes,
        Instant::now() + Duration::from_secs(5),
        &CancellationToken::new(),
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLarge);
    assert!(stopped && !warning);
}

#[test]
fn transferred_capacity_is_charged_not_only_input_length() {
    let small = riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0])]);
    let mut bytes = Vec::with_capacity(1024 * 1024);
    bytes.extend_from_slice(&small);
    let budget = bytes.capacity() - 1;
    let temp = tempfile::tempdir().unwrap();
    let (result, stopped, warning) = AudioInput::decode_observed(
        bytes,
        &CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
        temp.path(),
        budget,
        &mut |_| panic!("WAV copy"),
    );
    assert_eq!(
        result.unwrap_err().code(),
        ErrorCode::AudioTooLarge,
        "already-transferred capacity exceeds the D budget"
    );
    assert!(stopped && !warning);
}

#[test]
fn invalid_input_does_not_poison_following_valid_decode() {
    let format = fmt(8_000, 1);
    let duplicate = riff(&[(b"fmt ", &format), (b"data", &[0, 0]), (b"data", &[1, 0])]);
    for bad in [Vec::new(), b"not audio".to_vec(), duplicate] {
        let (result, stopped, warning) = observed(
            bad,
            Instant::now() + Duration::from_secs(5),
            &CancellationToken::new(),
        );
        assert!(result.is_err());
        assert!(stopped && !warning);
    }
    let (result, stopped, warning) = observed(
        riff(&[(b"fmt ", &format), (b"data", &[2, 0])]),
        Instant::now() + Duration::from_secs(5),
        &CancellationToken::new(),
    );
    assert_eq!(result.unwrap().2, [2, 0]);
    assert!(stopped && !warning);
}

#[test]
fn three_gp_copy_denial_is_once_before_any_payload_write() {
    // Real synthetic codec fixture; ffprobe/ffmpeg prerequisites must not silently skip.
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let sentinel = temp.path().join("unrelated.keep");
    std::fs::write(&sentinel, b"preserve").unwrap();
    let mut calls = 0;
    let mut allow = |additional: u64| {
        calls += 1;
        assert_eq!(additional, source.len() as u64);
        let dirs: Vec<_> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().unwrap().is_dir())
            .collect();
        assert_eq!(dirs.len(), 1);
        let copy = dirs[0].path().join("input.3gp");
        assert_eq!(
            std::fs::metadata(copy).unwrap().len(),
            0,
            "create_new precedes authorization"
        );
        false
    };
    let (result, stopped, warning) = AudioInput::decode_observed(
        source.to_vec(),
        &CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
        temp.path(),
        BUDGET,
        &mut allow,
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioIo);
    assert_eq!(calls, 1);
    assert!(stopped && !warning);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"preserve");
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    // Spawn=0 is additionally asserted by the hook-backed test, not inferred from stopped.
}

#[test]
fn real_three_gp_returns_pcm_and_cleans_only_its_own_directory() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let sentinel = temp.path().join("unrelated.keep");
    std::fs::write(&sentinel, b"preserve").unwrap();
    let mut requests = Vec::new();
    let (result, stopped, warning) = AudioInput::decode_observed(
        source.to_vec(),
        &CancellationToken::new(),
        Instant::now() + Duration::from_secs(15),
        temp.path(),
        BUDGET,
        &mut |n| {
            requests.push(n);
            true
        },
    );
    let (info, wire, pcm) = result.expect("real synthetic codec decode must succeed");
    assert_eq!(wire, "3gp");
    assert_eq!(info.byte_len, source.len());
    assert_eq!(info.sample_rate, 16_000);
    assert_eq!(info.channels, 1);
    assert!((0.19..0.5).contains(&info.duration_seconds));
    assert_eq!(pcm.len() as u64, info.frames * u64::from(info.channels) * 2);
    assert_eq!(requests, [source.len() as u64]);
    assert!(stopped && !warning);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"preserve");
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}

// Full-version observation contract agreed with the implementation owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Point {
    Riff,
    Copied,
    Spawned,
    ProbeDone,
    DecodeDone,
    OutputCapacity(usize),
    SavedAssemblyCapacity {
        input: usize,
        pcm: usize,
        wav: usize,
        input_arc: usize,
        wav_arc: usize,
        scratch: usize,
    },
    CopyUnpinned,
    DirectoryUnpinned,
}

#[derive(Default)]
struct Hooks {
    backend: Option<(PathBuf, PathBuf)>,
    commands: Vec<(bool, Instant)>,
    points: Vec<Point>,
    waits: Vec<bool>,
    on_point: Option<Box<dyn FnMut(Point)>>,
    withhold_first_wait: bool,
}
thread_local! { static HOOKS: std::cell::RefCell<Option<Hooks>> = const { std::cell::RefCell::new(None) }; }

pub(crate) fn backend() -> Option<(PathBuf, PathBuf)> {
    HOOKS.with(|h| h.borrow().as_ref().and_then(|h| h.backend.clone()))
}
pub(crate) fn command(_command: &mut Command, probe: bool, deadline: Instant) {
    HOOKS.with(|h| {
        if let Some(h) = h.borrow_mut().as_mut() {
            h.commands.push((probe, deadline));
        }
    });
}
pub(crate) fn point(point: Point) {
    HOOKS.with(|h| {
        if let Some(h) = h.borrow_mut().as_mut() {
            h.points.push(point);
            if let Some(callback) = h.on_point.as_mut() {
                callback(point);
            }
        }
    });
}
pub(crate) fn waited(wait_success: bool) -> bool {
    HOOKS.with(|h| {
        let mut slot = h.borrow_mut();
        let Some(h) = slot.as_mut() else {
            return wait_success;
        };
        h.waits.push(wait_success);
        wait_success && !(h.withhold_first_wait && h.waits.len() == 1)
    })
}
fn with_hooks<T>(hooks: Hooks, run: impl FnOnce() -> T) -> (T, Hooks) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            HOOKS.with(|h| {
                h.borrow_mut().take();
            });
        }
    }
    HOOKS.with(|h| {
        assert!(h.borrow().is_none(), "no nested observation");
        *h.borrow_mut() = Some(hooks);
    });
    let reset = Reset;
    let result = run();
    let observations = HOOKS.with(|h| h.borrow_mut().take().unwrap());
    drop(reset);
    (result, observations)
}

#[test]
fn old_decode_shares_one_fifteen_second_deadline_between_real_children() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    let before = Instant::now();
    let (result, hooks) = with_hooks(Hooks::default(), || {
        AudioInput::decode(source.to_vec(), &CancellationToken::new())
    });
    let after = Instant::now();
    assert_eq!(result.unwrap().bytes(), source);
    assert_eq!(hooks.commands.len(), 2);
    assert_eq!((hooks.commands[0].0, hooks.commands[1].0), (true, false));
    assert_eq!(hooks.commands[0].1, hooks.commands[1].1);
    assert!(hooks.commands[0].1 >= before + Duration::from_secs(15));
    assert!(hooks.commands[0].1 <= after + Duration::from_secs(15));
    assert_eq!(hooks.waits, [true, true]);
}

#[test]
fn observed_decode_uses_minimum_of_outer_and_local_deadline() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    for seconds in [5, 60] {
        let temp = tempfile::tempdir().unwrap();
        let before = Instant::now();
        let outer = before + Duration::from_secs(seconds);
        let ((result, stopped, warning), hooks) = with_hooks(Hooks::default(), || {
            AudioInput::decode_observed(
                source.to_vec(),
                &CancellationToken::new(),
                outer,
                temp.path(),
                BUDGET,
                &mut |_| panic!("MP3 does not copy"),
            )
        });
        let after = Instant::now();
        assert!(result.is_ok());
        assert!(stopped && !warning);
        assert_eq!(hooks.commands.len(), 2);
        assert_eq!(hooks.commands[0].1, hooks.commands[1].1);
        let actual = hooks.commands[0].1;
        if seconds == 5 {
            assert_eq!(actual, outer);
        } else {
            assert!(actual >= before + Duration::from_secs(15));
            assert!(actual <= after + Duration::from_secs(15));
            assert!(actual < outer);
        }
    }
}

#[test]
fn cancellation_after_probe_prevents_decode_spawn() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    let token = CancellationToken::new();
    let at_probe = token.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |p| {
            if p == Point::ProbeDone {
                at_probe.cancel();
            }
        })),
        ..Hooks::default()
    };
    let temp = tempfile::tempdir().unwrap();
    let ((result, stopped, warning), observations) = with_hooks(hooks, || {
        AudioInput::decode_observed(
            source.to_vec(),
            &token,
            Instant::now() + Duration::from_secs(5),
            temp.path(),
            BUDGET,
            &mut |_| panic!("MP3 copy"),
        )
    });
    assert_eq!(result.unwrap_err().code(), ErrorCode::Cancelled);
    assert!(stopped && !warning);
    assert_eq!(
        observations
            .points
            .iter()
            .filter(|p| **p == Point::Spawned)
            .count(),
        1
    );
    assert_eq!(observations.waits, [true]);
}

#[test]
fn missing_wait_proof_retains_three_gp_copy_and_warns_locally() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let hooks = Hooks {
        withhold_first_wait: true,
        ..Hooks::default()
    };
    let ((result, stopped, warning), observations) = with_hooks(hooks, || {
        AudioInput::decode_observed(
            source.to_vec(),
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(5),
            temp.path(),
            BUDGET,
            &mut |_| true,
        )
    });
    assert!(result.is_err());
    assert!(!stopped);
    assert!(warning);
    assert!(!observations.waits.is_empty());
    assert!(
        observations.waits.iter().all(|wait| *wait),
        "real OS waits succeeded before proof was withheld"
    );
    let dirs: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(dirs.len(), 1);
    assert_eq!(
        std::fs::read(dirs[0].path().join("input.3gp")).unwrap(),
        source
    );
    // TempDir removes only this test root after the real children have been waited.
}

#[test]
fn cancellation_at_riff_copy_and_decode_boundaries_never_returns_pcm() {
    for (boundary, expected_children) in
        [(Point::Riff, 0), (Point::Copied, 0), (Point::DecodeDone, 2)]
    {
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
        let source = if boundary == Point::Riff {
            riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0])])
        } else {
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/formats/tone.3gp"
            ))
            .to_vec()
        };
        let temp = tempfile::tempdir().unwrap();
        let ((result, stopped, warning), observations) = with_hooks(hooks, || {
            AudioInput::decode_observed(
                source,
                &token,
                Instant::now() + Duration::from_secs(5),
                temp.path(),
                BUDGET,
                &mut |_| true,
            )
        });
        assert!(
            observations.points.contains(&boundary),
            "fixture reached requested boundary"
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::Cancelled);
        assert!(stopped && !warning);
        assert_eq!(
            observations
                .points
                .iter()
                .filter(|p| **p == Point::Spawned)
                .count(),
            expected_children
        );
        assert_eq!(observations.waits.len(), expected_children);
        assert!(observations.waits.iter().all(|wait| *wait));
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }
}

fn many_box_three_gp() -> Vec<u8> {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let mut bytes = Vec::with_capacity(crate::MAX_AUDIO_BYTES);
    bytes.extend_from_slice(source);
    while bytes.len() + 8 <= crate::MAX_AUDIO_BYTES {
        bytes.extend_from_slice(&[0, 0, 0, 8, b'f', b'r', b'e', b'e']);
    }
    assert!(crate::MAX_AUDIO_BYTES - bytes.len() < 8);
    bytes
}

#[test]
fn nearly_six_mib_of_minimal_boxes_preserves_valid_three_gp_semantics() {
    let bytes = many_box_three_gp();
    assert_eq!(
        crate::audio_parser::validate(&bytes).unwrap(),
        AudioFormat::ThreeGp
    );
    // Behavioral coverage only: this assertion does not measure allocator peak.
}

#[test]
fn many_valid_boxes_do_not_hide_a_corrupt_final_box() {
    let mut bytes = many_box_three_gp();
    let end = bytes.len();
    assert_eq!(&bytes[end - 8..], &[0, 0, 0, 8, b'f', b'r', b'e', b'e']);
    bytes[end - 8..end - 4].copy_from_slice(&16u32.to_be_bytes());
    assert!(
        crate::audio_parser::validate(&bytes).is_err(),
        "all trailing boxes must be validated"
    );
}

#[test]
fn borrowed_box_scan_preserves_duplicate_and_external_reference_rejection() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let first_size = u32::from_be_bytes(source[..4].try_into().unwrap()) as usize;
    assert_eq!(&source[4..8], b"ftyp");
    let mut duplicate = source.to_vec();
    duplicate.extend_from_slice(&source[..first_size]);
    assert!(crate::audio_parser::validate(&duplicate).is_err());
    let mut external = source.to_vec();
    let url = external
        .windows(4)
        .position(|w| w == b"url ")
        .expect("self-contained fixture dref");
    external[url + 4..url + 8].copy_from_slice(&[0; 4]);
    assert!(crate::audio_parser::validate(&external).is_err());
    let mut truncated = source.to_vec();
    truncated.pop();
    assert!(crate::audio_parser::validate(&truncated).is_err());
    assert_eq!(
        crate::audio_parser::validate(source).unwrap(),
        AudioFormat::ThreeGp
    );
}

#[test]
fn deadline_after_probe_or_second_spawn_returns_no_partial_pcm() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    for after_second_spawn in [false, true] {
        let deadline = Instant::now() + Duration::from_secs(2);
        let reached = std::rc::Rc::new(std::cell::Cell::new(false));
        let reached_hook = reached.clone();
        let mut spawned = 0;
        let hooks = Hooks {
            on_point: Some(Box::new(move |point| {
                if point == Point::Spawned {
                    spawned += 1;
                }
                let boundary = if after_second_spawn {
                    point == Point::Spawned && spawned == 2
                } else {
                    point == Point::ProbeDone
                };
                if boundary {
                    reached_hook.set(true);
                    while Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            })),
            ..Hooks::default()
        };
        let temp = tempfile::tempdir().unwrap();
        let ((result, stopped, warning), observations) = with_hooks(hooks, || {
            AudioInput::decode_observed(
                source.to_vec(),
                &CancellationToken::new(),
                deadline,
                temp.path(),
                BUDGET,
                &mut |_| panic!("MP3 copy"),
            )
        });
        assert!(
            reached.get(),
            "fixture must reach requested boundary before timeout"
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::AudioDecodeTimeout);
        assert!(stopped && !warning);
        let expected = if after_second_spawn { 2 } else { 1 };
        assert_eq!(
            observations
                .points
                .iter()
                .filter(|p| **p == Point::Spawned)
                .count(),
            expected
        );
        assert_eq!(observations.waits.len(), expected);
        assert!(observations.waits.iter().all(|w| *w));
    }
}

#[test]
fn decode_done_after_outer_deadline_never_returns_success() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let reached_hook = reached.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |point| {
            if point == Point::DecodeDone {
                reached_hook.set(true);
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        })),
        ..Hooks::default()
    };
    let temp = tempfile::tempdir().unwrap();
    let ((result, stopped, warning), observations) = with_hooks(hooks, || {
        AudioInput::decode_observed(
            source.to_vec(),
            &CancellationToken::new(),
            deadline,
            temp.path(),
            BUDGET,
            &mut |_| panic!("MP3 copy"),
        )
    });
    assert!(reached.get(), "fixture reached final decode boundary");
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioDecodeTimeout);
    assert_eq!(observations.waits, [true, true]);
    assert!(stopped && !warning);
}

#[test]
fn decoder_budget_exact_capacity_boundary_succeeds_one_less_rejects() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.mp3"
    ));
    for shortage in [0usize, 1] {
        let bytes = source.to_vec();
        let output_capacity = 16_000 * 2 * 60 + 2; // 16kHz mono plus one frame overflow detection.
        let budget = bytes.capacity() + output_capacity + 8192 - shortage;
        let temp = tempfile::tempdir().unwrap();
        let ((result, stopped, warning), observations) = with_hooks(Hooks::default(), || {
            AudioInput::decode_observed(
                bytes,
                &CancellationToken::new(),
                Instant::now() + Duration::from_secs(5),
                temp.path(),
                budget,
                &mut |_| panic!("MP3 copy"),
            )
        });
        assert!(stopped && !warning);
        if shortage == 0 {
            let (info, _, pcm) = result.unwrap();
            assert_eq!(
                (info.sample_rate, info.channels),
                (16_000, 1),
                "fixture attributes"
            );
            assert_eq!(pcm.capacity(), output_capacity);
            let capacities: Vec<_> = observations
                .points
                .iter()
                .filter_map(|p| match p {
                    Point::OutputCapacity(n) => Some(*n),
                    _ => None,
                })
                .collect();
            assert_eq!(capacities, [65_536, output_capacity]);
        } else {
            assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLarge);
            assert_eq!(
                observations
                    .points
                    .iter()
                    .filter(|p| **p == Point::Spawned)
                    .count(),
                1,
                "budget rejection after probe and before decode child"
            );
        }
    }
}

fn maximum_synthetic_mp3() -> Vec<u8> {
    // MPEG-1 Layer III: 128kbps, 48kHz, stereo. 2500 * 1152 samples = exactly 60s.
    const FRAME_BYTES: usize = 384;
    const FRAMES: usize = 2500;
    let padding = crate::MAX_AUDIO_BYTES - 10 - FRAME_BYTES * FRAMES;
    assert!(padding < (1 << 28));
    let mut bytes = Vec::with_capacity(crate::MAX_AUDIO_BYTES);
    bytes.extend_from_slice(b"ID3\x03\x00\x00");
    bytes.extend_from_slice(&[
        ((padding >> 21) & 127) as u8,
        ((padding >> 14) & 127) as u8,
        ((padding >> 7) & 127) as u8,
        (padding & 127) as u8,
    ]);
    bytes.resize(10 + padding, 0);
    for _ in 0..FRAMES {
        bytes.extend_from_slice(&[0xff, 0xfb, 0x94, 0x00]);
        bytes.resize(bytes.len() + FRAME_BYTES - 4, 0);
    }
    assert_eq!(bytes.len(), crate::MAX_AUDIO_BYTES);
    bytes
}

#[test]
fn maximum_synthetic_mp3_decodes_sixty_seconds_stereo_within_d_budget() {
    // Qualify this synthetic codec fixture independently before treating a decode failure as a regression.
    let bytes = maximum_synthetic_mp3();
    assert_eq!(
        crate::audio_parser::validate(&bytes).unwrap(),
        AudioFormat::Mp3
    );
    let original_capacity = bytes.capacity();
    let max_pcm = 48_000 * 2 * 2 * 60;
    let budget = original_capacity + max_pcm + 4 + 8192;
    let temp = tempfile::tempdir().unwrap();
    let ((result, stopped, warning), observations) = with_hooks(Hooks::default(), || {
        AudioInput::decode_observed(
            bytes,
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(15),
            temp.path(),
            budget,
            &mut |_| panic!("MP3 copy"),
        )
    });
    let (info, wire, pcm) = result.expect("qualified synthetic MP3 must decode");
    assert_eq!(wire, "mp3");
    assert_eq!(
        (info.sample_rate, info.channels, info.frames),
        (48_000, 2, 2_880_000)
    );
    assert_eq!(info.byte_len, crate::MAX_AUDIO_BYTES);
    assert_eq!(pcm.len(), max_pcm);
    assert_eq!(pcm.capacity(), max_pcm + 4);
    assert!(original_capacity + pcm.capacity() + 8192 <= budget);
    assert_eq!(observations.waits, [true, true]);
    assert!(stopped && !warning);
}

#[cfg(windows)]
#[test]
fn real_delete_denial_reports_local_warning_and_preserves_original_copy() {
    use std::os::windows::fs::OpenOptionsExt;
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let retained_handle = std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_hook = retained_handle.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |p| {
            if p == Point::Copied {
                let dir = std::fs::read_dir(&root)
                    .unwrap()
                    .map(Result::unwrap)
                    .next()
                    .unwrap()
                    .path();
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(3)
                    .open(dir.join("input.3gp"))
                    .expect("real no-DELETE-sharing handle");
                *handle_hook.borrow_mut() = Some(file);
            }
        })),
        ..Hooks::default()
    };
    let ((result, stopped, warning), observations) = with_hooks(hooks, || {
        AudioInput::decode_observed(
            source.to_vec(),
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(5),
            temp.path(),
            BUDGET,
            &mut |_| true,
        )
    });
    assert!(
        retained_handle.borrow().is_some(),
        "fixture actually holds the deletion barrier"
    );
    assert!(
        stopped,
        "deletion failure is distinct from process stop failure"
    );
    assert!(warning);
    assert_eq!(observations.waits, [true, true]);
    let _ = result; // Result disposition is separate from the mandatory local cleanup warning.
    let dir = std::fs::read_dir(temp.path())
        .unwrap()
        .map(Result::unwrap)
        .next()
        .unwrap()
        .path();
    assert_eq!(std::fs::read(dir.join("input.3gp")).unwrap(), source);
    retained_handle.borrow_mut().take(); // Only then may TempDir clean this owned fixture root.
}

#[cfg(windows)]
#[test]
fn pinned_work_parent_cannot_be_renamed_during_copy_authorization() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("parent");
    let work = parent.join("work");
    let moved = temp.path().join("moved");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(parent.join("sentinel"), b"preserve").unwrap();
    let mut attempted = false;
    let ((result, stopped, warning), observations) = with_hooks(Hooks::default(), || {
        AudioInput::decode_observed(
            source.to_vec(),
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(5),
            &work,
            BUDGET,
            &mut |_| {
                attempted = true;
                let error = std::fs::rename(&parent, &moved)
                    .expect_err("actual pinned parent must resist rename");
                assert_eq!(
                    error.raw_os_error(),
                    Some(32),
                    "ERROR_SHARING_VIOLATION from the real pin"
                );
                false
            },
        )
    });
    assert!(attempted);
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioIo);
    assert!(stopped);
    assert!(!warning, "empty test copy was safely cleaned");
    assert!(!observations.points.contains(&Point::Spawned));
    assert!(!moved.exists());
    assert_eq!(std::fs::read(parent.join("sentinel")).unwrap(), b"preserve");
    assert_eq!(std::fs::read_dir(work).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn cleanup_preserves_replacement_file_after_copy_handle_is_released() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    const REPLACEMENT: &[u8] = b"independent replacement: must survive decoder cleanup";
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let replaced = std::rc::Rc::new(std::cell::RefCell::new(None));
    let replaced_hook = replaced.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |point| {
            if point != Point::CopyUnpinned {
                return;
            }
            assert!(
                replaced_hook.borrow().is_none(),
                "copy release boundary occurs once"
            );
            let entries: Vec<_> = std::fs::read_dir(&root)
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert_eq!(
                entries.len(),
                1,
                "fixture owns exactly one working directory"
            );
            let directory = entries[0].path();
            let named = directory.join("input.3gp");
            let original = directory.join("original-kept.3gp");
            assert_eq!(std::fs::read(&named).unwrap(), source);
            std::fs::rename(&named, &original)
                .expect("fixture: real copy handle was released and original can be renamed");
            let mut replacement = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&named)
                .expect("fixture: install a distinct file at the old name");
            std::io::Write::write_all(&mut replacement, REPLACEMENT).unwrap();
            drop(replacement); // No sharing barrier may protect the replacement from the bug.
            *replaced_hook.borrow_mut() = Some((named, original));
        })),
        ..Hooks::default()
    };
    let ((result, stopped, warning), observations) = with_hooks(hooks, || {
        AudioInput::decode_observed(
            source.to_vec(),
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(10),
            temp.path(),
            BUDGET,
            &mut |_| true,
        )
    });
    let replacement = replaced.borrow();
    let (named, original) = replacement
        .as_ref()
        .expect("fixture reached copy release boundary");
    assert_eq!(
        observations.waits,
        [true, true],
        "both real decoder children were reaped"
    );
    assert!(
        stopped,
        "name replacement does not undo process stop evidence"
    );
    assert_eq!(
        std::fs::read(named).expect("cleanup must not unlink the independently created file"),
        REPLACEMENT
    );
    assert_eq!(
        std::fs::read(original).unwrap(),
        source,
        "renamed original also remains intact"
    );
    assert!(
        warning,
        "ownership loss must be reported for this operation"
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioCleanup);
}

#[cfg(windows)]
#[test]
fn cleanup_preserves_replacement_empty_directory_after_directory_pin_is_released() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/formats/tone.3gp"
    ));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let replaced = std::rc::Rc::new(std::cell::RefCell::new(None));
    let replaced_hook = replaced.clone();
    let hooks = Hooks {
        on_point: Some(Box::new(move |point| {
            if point != Point::DirectoryUnpinned {
                return;
            }
            assert!(
                replaced_hook.borrow().is_none(),
                "directory release boundary occurs once"
            );
            let entries: Vec<_> = std::fs::read_dir(&root)
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert_eq!(
                entries.len(),
                1,
                "fixture owns exactly one working directory"
            );
            let named = entries[0].path();
            assert_eq!(
                std::fs::read_dir(&named).unwrap().count(),
                0,
                "original copy already cleaned"
            );
            let original = root.join("original-directory-kept");
            std::fs::rename(&named, &original)
                .expect("fixture: real directory pin was released and directory can be renamed");
            std::fs::create_dir(&named)
                .expect("fixture: install a distinct empty directory at the old name");
            // Leave it empty and unpinned: remove_dir must be able to expose the ownership bug.
            *replaced_hook.borrow_mut() = Some((named, original));
        })),
        ..Hooks::default()
    };
    let ((result, stopped, warning), observations) = with_hooks(hooks, || {
        AudioInput::decode_observed(
            source.to_vec(),
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(10),
            temp.path(),
            BUDGET,
            &mut |_| true,
        )
    });
    let replacement = replaced.borrow();
    let (named, original) = replacement
        .as_ref()
        .expect("fixture reached directory release boundary");
    assert_eq!(
        observations.waits,
        [true, true],
        "both real decoder children were reaped"
    );
    assert!(
        stopped,
        "directory replacement does not undo process stop evidence"
    );
    let metadata = std::fs::symlink_metadata(named)
        .expect("cleanup must not remove the independently created empty directory");
    assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
    assert_eq!(
        std::fs::read_dir(named).unwrap().count(),
        0,
        "replacement remains empty"
    );
    assert!(
        original.is_dir(),
        "renamed original remains owned by this fixture"
    );
    assert_eq!(std::fs::read_dir(original).unwrap().count(), 0);
    assert!(
        warning,
        "directory identity loss must be reported for this operation"
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioCleanup);
}

#[test]
fn probe_info_accepts_object_root_and_object_stream() {
    let json = br#"{"streams":[{"codec_name":"mp3","codec_type":"audio","sample_rate":"16000","channels":1}]}"#;
    assert_eq!(
        probe_info(json, AudioFormat::Mp3).unwrap(),
        (16_000, 1, false)
    );
}

#[test]
fn probe_info_rejects_array_root_even_when_fields_match_struct_order() {
    // A sequence-shaped serde struct must not widen the ffprobe JSON contract.
    let json =
        br#"[[{"codec_name":"mp3","codec_type":"audio","sample_rate":"16000","channels":1}]]"#;
    assert!(
        probe_info(json, AudioFormat::Mp3).is_err(),
        "probe root must be an object"
    );
}

#[test]
fn probe_info_rejects_array_stream_even_when_fields_match_struct_order() {
    let json = br#"{"streams":[["mp3","audio","16000",1]]}"#;
    assert!(
        probe_info(json, AudioFormat::Mp3).is_err(),
        "each stream must be an object"
    );
}

#[path = "saved_decode.rs"]
mod saved_decode;
