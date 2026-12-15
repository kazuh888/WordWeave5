// Independent B-D acceptance tests; synthetic local fixtures only.
// BD01/BD02/BD03. No GUI, CredentialStore, network, microphone or speaker.
use qwen_audio::{AudioInput, ErrorCode, SafeError, MAX_AUDIO_BYTES};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
const BUDGET: usize = 64 * 1024 * 1024;
type Outcome = (Result<AudioInput, SafeError>, bool, bool);
fn saved(bytes: Vec<u8>, root: &Path) -> Outcome {
    AudioInput::decode_for_saved_evaluation(
        bytes,
        &CancellationToken::new(),
        Instant::now() + Duration::from_secs(15),
        root,
        BUDGET,
        &mut |_| true,
    )
}
fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
    for (id, data) in chunks {
        b.extend_from_slice(*id);
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(data);
        if data.len() % 2 != 0 {
            b.push(0);
        }
    }
    let len = (b.len() - 8) as u32;
    b[4..8].copy_from_slice(&len.to_le_bytes());
    b
}
fn fmt(rate: u32, channels: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b
}
// Independent RIFF oracle; does not use the decoder under test to validate its output.
fn pcm_view(b: &[u8]) -> (u32, u16, &[u8]) {
    assert_eq!(&b[..4], b"RIFF");
    assert_eq!(&b[8..12], b"WAVE");
    let end = 8 + u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    assert_eq!(end, b.len());
    let (mut pos, mut format, mut data) = (12, None, None);
    while pos < end {
        assert!(pos + 8 <= end);
        let n = u32::from_le_bytes(b[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &b[pos + 8..pos + 8 + n];
        match &b[pos..pos + 4] {
            b"fmt " => {
                assert!(format.is_none());
                assert!(n >= 16);
                assert_eq!(u16::from_le_bytes(body[..2].try_into().unwrap()), 1);
                assert_eq!(u16::from_le_bytes(body[14..16].try_into().unwrap()), 16);
                format = Some((
                    u32::from_le_bytes(body[4..8].try_into().unwrap()),
                    u16::from_le_bytes(body[2..4].try_into().unwrap()),
                ));
            }
            b"data" => {
                assert!(data.is_none());
                data = Some(body);
            }
            _ => {}
        }
        pos += 8 + n + n % 2;
    }
    assert_eq!(pos, end);
    let (rate, channels) = format.unwrap();
    (rate, channels, data.unwrap())
}
#[test]
fn bd01_riff_original_extra_chunks_and_stereo_samples_are_preserved() {
    let pcm: Vec<u8> = [-32768i16, 32767, -3, 5, 7, -11, 0, 100]
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let original = riff(&[
        (b"JUNK", &[9, 8, 7]),
        (b"fmt ", &fmt(48_000, 2)),
        (b"data", &pcm),
        (b"LIST", &[1, 2]),
    ]);
    let temp = tempfile::tempdir().unwrap();
    let (result, stopped, warning) = saved(original.clone(), temp.path());
    let input = result.unwrap();
    assert!(stopped && !warning);
    assert_eq!(input.bytes(), original);
    assert_eq!(input.playback_wav(), original);
    assert_eq!(pcm_view(input.playback_wav()), (48_000, 2, pcm.as_slice()));
    assert_eq!(input.wire_format(), "wav");
    assert_eq!(input.info().frames, 4);
    assert_eq!(input.info().byte_len, original.len());
}
#[test]
fn bd01_six_formats_keep_encoded_original_and_independently_valid_pcm() {
    let cases: &[(&[u8], &str, u32)] = &[
        (include_bytes!("fixtures/formats/tone.wav"), "wav", 16_000),
        (include_bytes!("fixtures/formats/tone.mp3"), "mp3", 16_000),
        (include_bytes!("fixtures/formats/tone.aac"), "aac", 16_000),
        (include_bytes!("fixtures/formats/tone.amr"), "amr", 8_000),
        (include_bytes!("fixtures/formats/tone.3gp"), "3gp", 16_000),
        (include_bytes!("fixtures/formats/tone.3gpp"), "3gp", 8_000),
    ];
    for &(original, wire, rate) in cases {
        let temp = tempfile::tempdir().unwrap();
        let keep = temp.path().join("neighbor.keep");
        std::fs::write(&keep, b"synthetic preserve").unwrap();
        let (result, stopped, warning) = saved(original.to_vec(), temp.path());
        let input = result.expect("fixture requires installed local FFmpeg/ffprobe; no skip");
        assert!(stopped && !warning);
        assert_eq!(input.bytes(), original);
        assert_eq!(input.wire_format(), wire);
        assert_eq!(input.info().byte_len, original.len());
        let (actual_rate, channels, pcm) = pcm_view(input.playback_wav());
        assert_eq!((actual_rate, channels), (rate, 1));
        assert_eq!((input.info().sample_rate, input.info().channels), (rate, 1));
        assert_eq!(pcm.len() as u64, input.info().frames * 2);
        assert!((0.19..0.5).contains(&input.info().duration_seconds));
        assert_eq!(std::fs::read(&keep).unwrap(), b"synthetic preserve");
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
#[test]
fn bd02_sixty_seconds_accepts_next_frame_rejects_without_partial_input() {
    for (frames, ok) in [(480_000, true), (480_001, false)] {
        let original = riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &vec![0; frames * 2])]);
        let temp = tempfile::tempdir().unwrap();
        let (result, stopped, warning) = saved(original.clone(), temp.path());
        assert!(stopped && !warning);
        if ok {
            let input = result.unwrap();
            assert_eq!(input.info().frames, frames as u64);
            assert_eq!(input.info().duration_seconds, 60.0);
            assert_eq!(input.bytes(), original);
        } else {
            assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLong);
        }
    }
}
#[test]
fn bd02_six_mib_accepts_next_byte_rejects() {
    let padding = vec![0; MAX_AUDIO_BYTES - 54];
    let original = riff(&[
        (b"fmt ", &fmt(8_000, 1)),
        (b"JUNK", &padding),
        (b"data", &[1, 0]),
    ]);
    assert_eq!(original.len(), MAX_AUDIO_BYTES, "fixture");
    let temp = tempfile::tempdir().unwrap();
    let (result, stopped, warning) = saved(original.clone(), temp.path());
    assert_eq!(result.unwrap().bytes(), original);
    assert!(stopped && !warning);
    let mut oversized = original;
    oversized.push(0);
    let (result, stopped, warning) = saved(oversized, temp.path());
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLarge);
    assert!(stopped && !warning);
}
#[test]
fn bd02_transferred_capacity_cannot_be_omitted_from_budget() {
    let mut bytes = Vec::with_capacity(1024 * 1024);
    bytes.extend(riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0])]));
    let budget = bytes.capacity() - 1;
    let temp = tempfile::tempdir().unwrap();
    let (result, stopped, warning) = AudioInput::decode_for_saved_evaluation(
        bytes,
        &CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
        temp.path(),
        budget,
        &mut |_| panic!("WAV must not copy"),
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLarge);
    assert!(stopped && !warning);
}
#[test]
fn bd03_cancelled_and_expired_input_never_returns_sendable_audio() {
    for cancel_first in [true, false] {
        let token = CancellationToken::new();
        if cancel_first {
            token.cancel();
        }
        let deadline = Instant::now() + Duration::from_secs(if cancel_first { 5 } else { 0 });
        let temp = tempfile::tempdir().unwrap();
        let (result, stopped, warning) = AudioInput::decode_for_saved_evaluation(
            riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[1, 0])]),
            &token,
            deadline,
            temp.path(),
            BUDGET,
            &mut |_| panic!("WAV copy"),
        );
        assert_eq!(
            result.unwrap_err().code(),
            if cancel_first {
                ErrorCode::Cancelled
            } else {
                ErrorCode::AudioDecodeTimeout
            }
        );
        assert!(stopped && !warning);
    }
}
#[test]
fn bd03_three_gp_denial_precedes_payload_write_and_retains_neighbor() {
    let original = include_bytes!("fixtures/formats/tone.3gp");
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("neighbor.keep");
    std::fs::write(&keep, b"keep").unwrap();
    let mut calls = 0;
    let (result, stopped, warning) = AudioInput::decode_for_saved_evaluation(
        original.to_vec(),
        &CancellationToken::new(),
        Instant::now() + Duration::from_secs(15),
        temp.path(),
        BUDGET,
        &mut |n| {
            calls += 1;
            assert_eq!(n, original.len() as u64);
            let dirs: Vec<_> = std::fs::read_dir(temp.path())
                .unwrap()
                .map(Result::unwrap)
                .filter(|e| e.file_type().unwrap().is_dir())
                .collect();
            assert_eq!(dirs.len(), 1);
            assert_eq!(
                std::fs::metadata(dirs[0].path().join("input.3gp"))
                    .unwrap()
                    .len(),
                0
            );
            false
        },
    );
    assert_eq!(result.unwrap_err().code(), ErrorCode::AudioIo);
    assert_eq!(calls, 1);
    assert!(stopped && !warning);
    assert_eq!(std::fs::read(keep).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}
#[test]
fn bd03_invalid_input_does_not_poison_later_saved_decode() {
    let temp = tempfile::tempdir().unwrap();
    for bytes in [
        vec![],
        b"not an audio container".to_vec(),
        riff(&[
            (b"fmt ", &fmt(8_000, 1)),
            (b"data", &[1, 0]),
            (b"data", &[2, 0]),
        ]),
    ] {
        let (result, stopped, warning) = saved(bytes, temp.path());
        assert!(result.is_err());
        assert!(stopped && !warning);
    }
    let original = riff(&[(b"fmt ", &fmt(8_000, 1)), (b"data", &[3, 0])]);
    let (result, stopped, warning) = saved(original.clone(), temp.path());
    assert_eq!(result.unwrap().bytes(), original);
    assert!(stopped && !warning);
}
