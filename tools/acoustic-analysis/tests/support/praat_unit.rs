//! Independent I5a acceptance tests (AH-AC01/05/06/09/10).
//! Synthetic data only; Windows supervision and real Praat are separate gates.

use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

use tokio_util::sync::CancellationToken;

use crate::{
    praat_protocol::{classify_output, parse_pitch, write_mono_wav},
    process::{ProcessFailureReason, ProcessOutput},
    AnalysisErrorKind, AnalysisProfile, MissingReason, MonoPcm, SampleValue,
};

fn parse(bytes: &[u8], duration: f64) -> Result<crate::PitchTrack, crate::AnalysisError> {
    parse_pitch(bytes, duration, &AnalysisProfile::v1().pitch)
}

fn invalid_protocol(bytes: &[u8]) {
    assert_eq!(
        parse(bytes, 1.0)
            .expect_err("malformed protocol must fail atomically")
            .kind,
        AnalysisErrorKind::InvalidOutput,
        "fixture: {:?}",
        String::from_utf8_lossy(bytes)
    );
}

#[test]
fn parser_preserves_nine_decimal_values_without_rounding_to_hop() {
    let track = parse(
        b"WWPITCH\t1\t3\n0.000000000\t50.000000000\n0.013456789\t203.123456789\n1.000000000\t800.000000000\n",
        1.0,
    )
    .unwrap();
    assert_eq!(track.frames.len(), 3);
    for (frame, (time, hz)) in track.frames.iter().zip([
        (0.0_f64, 50.0_f64),
        (0.013456789, 203.123456789),
        (1.0, 800.0),
    ]) {
        assert_eq!(frame.time_seconds.to_bits(), time.to_bits());
        assert_eq!(frame.value, SampleValue::Finite(hz));
    }
}

#[test]
fn parser_accepts_crlf_and_optional_single_final_newline() {
    for bytes in [
        b"WWPITCH\t1\t1\n0.500000000\t200.000000000".as_slice(),
        b"WWPITCH\t1\t1\n0.500000000\t200.000000000\n",
        b"WWPITCH\t1\t1\r\n0.500000000\t200.000000000\r\n",
    ] {
        let track = parse(bytes, 1.0).unwrap();
        assert_eq!(track.frames.len(), 1);
        assert_eq!(track.frames[0].time_seconds, 0.5);
        assert_eq!(track.frames[0].value, SampleValue::Finite(200.0));
    }
}

#[test]
fn parser_maps_only_exact_unvoiced_to_missing() {
    let track = parse(b"WWPITCH\t1\t2\n0\tunvoiced\n1\tunvoiced\n", 1.0).unwrap();
    assert_eq!(track.frames.len(), 2);
    assert!(track
        .frames
        .iter()
        .all(|frame| { frame.value == SampleValue::Missing(MissingReason::Unvoiced) }));
    for token in [
        "Unvoiced",
        "undefined",
        "--undefined--",
        "missing",
        "",
        "unvoiced ",
    ] {
        invalid_protocol(format!("WWPITCH\t1\t1\n0\t{token}\n").as_bytes());
    }
}

#[test]
fn parser_rejects_zero_and_out_of_range_pitch_instead_of_treating_as_unvoiced() {
    for hz in ["0", "0.000000000", "49.999999999", "800.000000001", "801"] {
        invalid_protocol(format!("WWPITCH\t1\t1\n0\t{hz}\n").as_bytes());
    }
}

#[test]
fn parser_rejects_non_decimal_non_finite_signed_and_padded_numbers() {
    for value in [
        "NaN",
        "nan",
        "Inf",
        "inf",
        "Infinity",
        "+200",
        "-0",
        "2e2",
        "2E2",
        " 200",
        "200 ",
        "２００",
        "200,0",
        "0xC8",
    ] {
        invalid_protocol(format!("WWPITCH\t1\t1\n0\t{value}\n").as_bytes());
        invalid_protocol(format!("WWPITCH\t1\t1\n{value}\t200\n").as_bytes());
    }
    let overflow = "9".repeat(400);
    invalid_protocol(format!("WWPITCH\t1\t1\n0\t{overflow}\n").as_bytes());
}

#[test]
fn parser_rejects_duplicate_reversed_and_out_of_duration_times() {
    for bytes in [
        b"WWPITCH\t1\t2\n0.5\t200\n0.5\t201\n".as_slice(),
        b"WWPITCH\t1\t2\n0.5\t200\n0.4\t201\n",
        b"WWPITCH\t1\t1\n1.000000001\t200\n",
        b"WWPITCH\t1\t1\n-0.000000001\t200\n",
    ] {
        invalid_protocol(bytes);
    }
}

#[test]
fn parser_rejects_bad_headers_count_mismatch_and_extra_fields_or_lines() {
    for bytes in [
        b"".as_slice(),
        b"WWPITCH\t2\t1\n0\t200\n",
        b"wwpitch\t1\t1\n0\t200\n",
        b"WWPITCH\t1\t0\n",
        b"WWPITCH\t1\t+1\n0\t200\n",
        b"WWPITCH\t1\t1.0\n0\t200\n",
        b"WWPITCH\t1\t 1\n0\t200\n",
        b"WWPITCH\t1\t1\textra\n0\t200\n",
        b"WWPITCH\t1\t2\n0\t200\n",
        b"WWPITCH\t1\t1\n0\t200\n0.5\t201\n",
        b"WWPITCH\t1\t1\n0\t200\textra\n",
        b"WWPITCH\t1\t1\n0\n",
        b"WWPITCH\t1\t1\n\n0\t200\n",
        b"WWPITCH\t1\t1\n0\t200\n\n",
    ] {
        invalid_protocol(bytes);
    }
}

#[test]
fn parser_rejects_bom_invalid_utf8_and_bare_cr() {
    for bytes in [
        b"\xef\xbb\xbfWWPITCH\t1\t1\n0\t200\n".as_slice(),
        b"WWPITCH\t1\t1\n0\t\xff\n",
        b"WWPITCH\t1\t1\r0\t200\r",
        b"WWPITCH\t1\t1\n0\t200\r",
    ] {
        invalid_protocol(bytes);
    }
}

#[test]
fn parser_rejects_entire_track_when_a_later_frame_is_invalid() {
    invalid_protocol(b"WWPITCH\t1\t3\n0\t200\n0.5\t201\n0.75\tNaN\n");
}

#[test]
fn parser_accepts_6001_frames_and_rejects_6002_as_resource_limit() {
    let mut bytes = String::from("WWPITCH\t1\t6001\n");
    for i in 0..=6000 {
        bytes.push_str(&format!("{}.{:02}0000000\tunvoiced\n", i / 100, i % 100));
    }
    let track = parse(bytes.as_bytes(), 60.0).unwrap();
    assert_eq!(track.frames.len(), 6001);
    assert_eq!(track.frames.first().unwrap().time_seconds, 0.0);
    assert_eq!(track.frames.last().unwrap().time_seconds, 60.0);
    assert_eq!(
        parse(b"WWPITCH\t1\t6002\n", 60.0).unwrap_err().kind,
        AnalysisErrorKind::ResourceLimit
    );
}

#[test]
fn parser_stdout_limit_is_inclusive_and_checked_before_parsing() {
    // Invalid syntax at/below the byte cap is a protocol error, not a resource error.
    for len in [1_048_575, 1_048_576] {
        assert_eq!(
            parse(&vec![b'x'; len], 1.0).unwrap_err().kind,
            AnalysisErrorKind::InvalidOutput
        );
    }
    assert_eq!(
        parse(&vec![b'x'; 1_048_577], 1.0).unwrap_err().kind,
        AnalysisErrorKind::ResourceLimit
    );
}

#[test]
fn parser_failure_does_not_poison_a_later_independent_attempt() {
    invalid_protocol(b"WWPITCH\t1\t1\n0\t0\n");
    let bytes = b"WWPITCH\t1\t1\n0\t200\n";
    assert_eq!(parse(bytes, 1.0).unwrap(), parse(bytes, 1.0).unwrap());
}

fn future_deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

fn write_wav(out: &mut impl Write, samples: &[f64], rate: u32) -> Result<(), crate::AnalysisError> {
    write_mono_wav(
        out,
        MonoPcm {
            samples,
            sample_rate: rate,
        },
        future_deadline(),
        &CancellationToken::new(),
    )
}

fn u16_le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().unwrap())
}

fn u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

// Independent RIFF chunk walker: does not use any production codec or header helper.
fn assert_float64_wave(bytes: &[u8], rate: u32, samples: &[f64]) {
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(u32_le(&bytes[4..8]) as usize, bytes.len() - 8);
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(bytes.len(), 58 + samples.len() * 8);
    let mut cursor = 12;
    let mut chunks = Vec::new();
    while cursor < bytes.len() {
        let id = &bytes[cursor..cursor + 4];
        let len = u32_le(&bytes[cursor + 4..cursor + 8]) as usize;
        let payload = &bytes[cursor + 8..cursor + 8 + len];
        chunks.push((id, payload));
        cursor += 8 + len + len % 2;
    }
    assert_eq!(cursor, bytes.len());
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].0, b"fmt ");
    let fmt = chunks[0].1;
    assert_eq!(fmt.len(), 18);
    assert_eq!(u16_le(&fmt[0..2]), 3);
    assert_eq!(u16_le(&fmt[2..4]), 1);
    assert_eq!(u32_le(&fmt[4..8]), rate);
    assert_eq!(u32_le(&fmt[8..12]), rate * 8);
    assert_eq!(u16_le(&fmt[12..14]), 8);
    assert_eq!(u16_le(&fmt[14..16]), 64);
    assert_eq!(u16_le(&fmt[16..18]), 0);
    assert_eq!(chunks[1].0, b"fact");
    assert_eq!(chunks[1].1.len(), 4);
    assert_eq!(u32_le(chunks[1].1) as usize, samples.len());
    assert_eq!(chunks[2].0, b"data");
    assert_eq!(chunks[2].1.len(), samples.len() * 8);
    for (actual, expected) in chunks[2].1.chunks_exact(8).zip(samples) {
        assert_eq!(
            u64::from_le_bytes(actual.try_into().unwrap()),
            expected.to_bits()
        );
    }
}

#[test]
fn wav_preserves_float64_half_lsb_extrema_signed_zero_and_input_in_real_file() {
    let samples = [
        -1.0,
        -0.5,
        -1.0 / 65536.0,
        -0.0,
        0.0,
        1.0 / 65536.0,
        0.5,
        1.0,
    ];
    let before = samples.map(f64::to_bits);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("合成 mono.wav");
    let mut file = std::fs::File::create(&path).unwrap();
    write_wav(&mut file, &samples, 48000).unwrap();
    drop(file);
    let bytes = std::fs::read(path).unwrap();
    assert_float64_wave(&bytes, 48000, &samples);
    assert_eq!(samples.map(f64::to_bits), before);
}

#[test]
fn wav_accepts_short_nonempty_pcm_at_both_sample_rate_boundaries() {
    for rate in [8000, 48000] {
        let mut out = Vec::new();
        write_wav(&mut out, &[0.25], rate).unwrap();
        assert_float64_wave(&out, rate, &[0.25]);
    }
}

#[test]
fn wav_rejects_empty_pcm_and_invalid_rates_before_writing() {
    for (samples, rate) in [
        (&[][..], 8000),
        (&[0.0][..], 0),
        (&[0.0][..], 7999),
        (&[0.0][..], 48001),
        (&[0.0][..], u32::MAX),
    ] {
        let mut out = Vec::new();
        assert_eq!(
            write_wav(&mut out, samples, rate).unwrap_err().kind,
            AnalysisErrorKind::InvalidInput
        );
        assert!(out.is_empty(), "invalid PCM must not publish a WAV header");
    }
}

#[test]
fn wav_rejects_non_finite_and_out_of_range_pcm_without_mutating_input() {
    for invalid in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.000000001,
        1.000000001,
    ] {
        let samples = [0.0, invalid];
        let before = samples.map(f64::to_bits);
        let mut out = Vec::new();
        assert_eq!(
            write_wav(&mut out, &samples, 8000).unwrap_err().kind,
            AnalysisErrorKind::InvalidInput
        );
        assert!(out.is_empty());
        assert_eq!(samples.map(f64::to_bits), before);
    }
}

#[derive(Default)]
struct CountWrites {
    total: usize,
    largest: usize,
}

impl Write for CountWrites {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.total += bytes.len();
        self.largest = self.largest.max(bytes.len());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn wav_accepts_exactly_sixty_seconds_with_58_byte_header_and_bounded_writes() {
    let samples = vec![0.0; 48000 * 60];
    let mut out = CountWrites::default();
    write_wav(&mut out, &samples, 48000).unwrap();
    assert_eq!(out.total, 23_040_058);
    assert!(out.largest <= 64 * 1024, "write buffer exceeds 64 KiB");
}

#[test]
fn wav_rejects_one_sample_beyond_sixty_seconds() {
    let samples = vec![0.0; 8000 * 60 + 1];
    let mut out = Vec::new();
    assert_eq!(
        write_wav(&mut out, &samples, 8000).unwrap_err().kind,
        AnalysisErrorKind::InvalidInput
    );
    assert!(out.is_empty());
}

#[test]
fn wav_cancelled_at_entry_writes_nothing_and_takes_precedence_over_deadline() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut out = Vec::new();
    let result = write_mono_wav(
        &mut out,
        MonoPcm {
            samples: &[0.0],
            sample_rate: 8000,
        },
        Instant::now(),
        &cancel,
    );
    assert_eq!(result.unwrap_err().kind, AnalysisErrorKind::Cancelled);
    assert!(out.is_empty());
}

#[test]
fn wav_expired_deadline_writes_nothing() {
    let mut out = Vec::new();
    let result = write_mono_wav(
        &mut out,
        MonoPcm {
            samples: &[0.0],
            sample_rate: 8000,
        },
        Instant::now(),
        &CancellationToken::new(),
    );
    assert_eq!(result.unwrap_err().kind, AnalysisErrorKind::TimedOut);
    assert!(out.is_empty());
}

// Write is the I/O boundary. Inject control changes without OS faults or real audio.
struct CancelOnFirstWrite {
    cancel: CancellationToken,
    bytes: Vec<u8>,
}
impl Write for CancelOnFirstWrite {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(bytes);
        self.cancel.cancel();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn wav_cancellation_during_writing_is_not_returned_as_success_and_retry_is_independent() {
    let samples = vec![0.25; 20000];
    let cancel = CancellationToken::new();
    let mut out = CancelOnFirstWrite {
        cancel: cancel.clone(),
        bytes: Vec::new(),
    };
    let result = write_mono_wav(
        &mut out,
        MonoPcm {
            samples: &samples,
            sample_rate: 8000,
        },
        future_deadline(),
        &cancel,
    );
    assert_eq!(result.unwrap_err().kind, AnalysisErrorKind::Cancelled);
    assert!(
        !out.bytes.is_empty(),
        "fixture must cancel after a real write"
    );
    assert!(
        out.bytes.len() < 58 + samples.len() * 8,
        "cancellation must stop further output"
    );
    let mut retry = Vec::new();
    write_wav(&mut retry, &samples, 8000).unwrap();
    assert_float64_wave(&retry, 8000, &samples);
}

struct DeadlineOnFirstWrite {
    deadline: Instant,
    bytes: usize,
}
impl Write for DeadlineOnFirstWrite {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes += bytes.len();
        std::thread::sleep(
            self.deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
        );
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn wav_deadline_crossed_during_write_is_not_returned_as_success() {
    let samples = vec![0.0; 20000];
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut out = DeadlineOnFirstWrite { deadline, bytes: 0 };
    let result = write_mono_wav(
        &mut out,
        MonoPcm {
            samples: &samples,
            sample_rate: 8000,
        },
        deadline,
        &CancellationToken::new(),
    );
    assert_eq!(result.unwrap_err().kind, AnalysisErrorKind::TimedOut);
    assert!(out.bytes > 0, "fixture must cross deadline inside write");
    assert!(out.bytes < 58 + samples.len() * 8);
}

struct FailingWriter {
    accepted: usize,
    fail_after: usize,
}
impl Write for FailingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.accepted == self.fail_after {
            return Err(io::Error::other("PRIVATE_WRITE_SENTINEL"));
        }
        let len = bytes.len().min(self.fail_after - self.accepted);
        self.accepted += len;
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn wav_write_failure_is_backend_failed_without_raw_error_and_fresh_retry_succeeds() {
    for fail_after in [0, 12, 62] {
        let mut out = FailingWriter {
            accepted: 0,
            fail_after,
        };
        let error = write_wav(&mut out, &[0.25, 0.5], 8000).unwrap_err();
        assert_eq!(out.accepted, fail_after);
        assert_eq!(error.kind, AnalysisErrorKind::BackendFailed);
        assert!(!format!("{error:?}").contains("PRIVATE_WRITE_SENTINEL"));
    }
    let mut retry = Vec::new();
    write_wav(&mut retry, &[0.25, 0.5], 8000).unwrap();
    assert_float64_wave(&retry, 8000, &[0.25, 0.5]);
}

fn output(exit_code: u32, stderr: &[u8], memory_limit_observed: bool) -> ProcessOutput {
    ProcessOutput {
        stdout: b"WWPITCH\t1\t1\n0\t200\n".to_vec(),
        stderr: stderr.to_vec(),
        exit_code,
        peak_job_bytes: 1024,
        memory_limit_observed,
    }
}

#[test]
fn classifier_accepts_clean_exit_without_consuming_or_rewriting_output() {
    let out = output(0, b"", false);
    let before = out.stdout.clone();
    classify_output(&out).unwrap();
    assert_eq!(out.stdout, before);
    assert!(out.stderr.is_empty());
}

#[test]
fn classifier_leaves_protocol_validation_to_parser() {
    let mut out = output(0, b"", false);
    out.stdout = b"malformed protocol".to_vec();
    classify_output(&out).unwrap();
    assert_eq!(
        parse(&out.stdout, 1.0).unwrap_err().kind,
        AnalysisErrorKind::InvalidOutput
    );
}

#[test]
fn classifier_known_oom_is_resource_limit_even_on_exit_zero() {
    for code in [0, 1, u32::MAX] {
        let out = output(
            code,
            b"PRIVATE_STDERR_SENTINEL\nError: Out of memory: allocation failed\n",
            false,
        );
        let error = classify_output(&out).unwrap_err();
        assert_eq!(error.kind, AnalysisErrorKind::ResourceLimit);
        assert_eq!(error.reason, ProcessFailureReason::MemoryLimit);
        assert!(!format!("{error:?}").contains("PRIVATE_STDERR_SENTINEL"));
    }
}

#[test]
fn classifier_oom_signature_can_cross_a_pipe_read_chunk_boundary() {
    let mut stderr = vec![b'x'; 8192 - 5];
    stderr.extend_from_slice(b"Error: Out of memory: PRIVATE_BOUNDARY_SENTINEL");
    let error = classify_output(&output(0, &stderr, false)).unwrap_err();
    assert_eq!(error.kind, AnalysisErrorKind::ResourceLimit);
    assert_eq!(error.reason, ProcessFailureReason::MemoryLimit);
}

#[test]
fn classifier_memory_evidence_overrides_success_and_backend_diagnostic() {
    for stderr in [b"".as_slice(), b"PRIVATE_STDERR_SENTINEL"] {
        let error = classify_output(&output(0, stderr, true)).unwrap_err();
        assert_eq!(error.kind, AnalysisErrorKind::ResourceLimit);
        assert_eq!(error.reason, ProcessFailureReason::MemoryLimit);
    }
}

#[test]
fn classifier_unknown_nonzero_is_resource_limit_even_without_memory_notification() {
    for code in [1, 42, 0xc0000005, u32::MAX] {
        let error = classify_output(&output(code, b"PRIVATE_UNKNOWN_SENTINEL", false)).unwrap_err();
        assert_eq!(error.kind, AnalysisErrorKind::ResourceLimit);
        assert_eq!(error.reason, ProcessFailureReason::UnclassifiedAbnormalExit);
        assert!(!format!("{error:?}").contains("PRIVATE_UNKNOWN_SENTINEL"));
    }
}

#[test]
fn classifier_exit_zero_with_any_stderr_is_backend_diagnostic_not_pipe_failure() {
    for stderr in [b"PRIVATE_STDERR_SENTINEL".as_slice(), b"\n", b" ", b"\xff"] {
        let out = output(0, stderr, false);
        let error = classify_output(&out).unwrap_err();
        assert_eq!(error.kind, AnalysisErrorKind::BackendFailed);
        assert_eq!(error.reason, ProcessFailureReason::BackendDiagnostic);
        assert!(!format!("{error:?}").contains("PRIVATE_STDERR_SENTINEL"));
        assert_eq!(out.stderr, stderr);
    }
}

#[test]
fn classifier_diagnostic_does_not_poison_a_later_clean_attempt() {
    assert_eq!(
        classify_output(&output(0, b"warning", false))
            .unwrap_err()
            .kind,
        AnalysisErrorKind::BackendFailed
    );
    classify_output(&output(0, b"", false)).unwrap();
}

// M2 acceptance: approved praat-m2-design.md §10, AH-AC05/09/10.
// Kept separate from the existing protocol tests; hooks never bypass EXE pins.
#[cfg(windows)]
mod m2 {
    use super::*;
    use crate::{
        praat::{
            take_praat_cleanup_warning, DigestWriter, PraatBackend, PraatConfig, WavTestPoint,
        },
        AnalysisError, PitchTrack,
    };
    use std::{
        cell::{Cell, RefCell},
        fs::{self, File, OpenOptions},
        io::Read,
        path::{Path, PathBuf},
        rc::Rc,
        sync::Mutex,
    };

    static SERIAL: Mutex<()> = Mutex::new(());
    const SENTINEL: &[u8] = b"M2 synthetic original and prior-owner sentinel";
    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[derive(Default)]
    struct Seen {
        closed: Cell<usize>,
        pin_attempted: Cell<usize>,
        pin_acquired: Cell<usize>,
        chunks: Cell<usize>,
        verified: Cell<usize>,
        analysis: Cell<usize>,
        path: RefCell<Option<PathBuf>>,
    }
    impl Seen {
        fn record(&self, point: &WavTestPoint, path: &Path) {
            let counter = match point {
                WavTestPoint::WavWriterClosed => &self.closed,
                WavTestPoint::WavPinAttempted { acquired } => {
                    if *acquired {
                        self.pin_acquired.set(self.pin_acquired.get() + 1);
                    }
                    &self.pin_attempted
                }
                WavTestPoint::WavHashChunk => &self.chunks,
                WavTestPoint::WavVerified => &self.verified,
                WavTestPoint::BeforeAnalysisRun => &self.analysis,
            };
            counter.set(counter.get() + 1);
            let mut recorded = self.path.borrow_mut();
            if let Some(previous) = recorded.as_ref() {
                assert_eq!(previous, path, "every hook must observe the same WAV");
            } else {
                *recorded = Some(path.to_owned());
            }
        }
        fn successful(&self) {
            assert_eq!(self.closed.get(), 1);
            assert_eq!(self.pin_attempted.get(), 1);
            assert_eq!(self.pin_acquired.get(), 1);
            assert!(
                self.chunks.get() >= 2,
                "128058 bytes require multiple <=64KiB chunks"
            );
            assert_eq!(self.verified.get(), 1);
            assert_eq!(self.analysis.get(), 1);
        }
    }

    struct Fixture {
        root: tempfile::TempDir,
        work: PathBuf,
        backend: PraatBackend,
        samples: Vec<f64>,
    }
    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let work = root.path().join("M2 解析 日本語");
            fs::create_dir(&work).unwrap();
            fs::create_dir(work.join("prior owner")).unwrap();
            fs::write(work.join("prior owner/keep.bin"), SENTINEL).unwrap();
            fs::write(root.path().join("original.bin"), SENTINEL).unwrap();
            let executable = std::env::var_os("WW_TEST_PRAAT_EXE")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .parent().unwrap().parent().unwrap()
                        .join("tasks/ACOUSTIC-HISTORY-001/artifacts/praat-probe/praat7002-x64v1/Praat.exe")
                });
            assert!(executable.is_absolute());
            assert_eq!(
                fs::metadata(&executable)
                    .expect("M2 requires the real pinned Praat fixture")
                    .len(),
                96_780_624
            );
            // The real constructor verifies the fixed SHA and version. A fixture
            // failure here is not a behavioral RED for WAV identity.
            let backend = PraatBackend::new(
                PraatConfig {
                    executable,
                    work_root: work.clone(),
                },
                deadline(),
                &CancellationToken::new(),
            )
            .expect("M2 fixture constructor must verify real pinned Praat");
            let samples = (0..16000)
                .map(|i| 0.4 * (std::f64::consts::TAU * 200.0 * i as f64 / 8000.0).sin())
                .collect();
            Self {
                root,
                work,
                backend,
                samples,
            }
        }
        fn call(
            &self,
            until: Instant,
            cancel: &CancellationToken,
            seen: &Seen,
            action: &dyn Fn(WavTestPoint, &Path) -> Result<(), AnalysisError>,
        ) -> Result<PitchTrack, AnalysisError> {
            let before: Vec<_> = self.samples.iter().map(|v| v.to_bits()).collect();
            let result = self.backend.extract_with_hook(
                MonoPcm {
                    samples: &self.samples,
                    sample_rate: 8000,
                },
                &AnalysisProfile::v1().pitch,
                until,
                cancel,
                &|point, path| {
                    seen.record(&point, path);
                    action(point, path)
                },
            );
            assert_eq!(
                self.samples.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                before
            );
            result
        }
        fn clean(&self, seen: &Seen) {
            assert_eq!(
                fs::read(self.root.path().join("original.bin")).unwrap(),
                SENTINEL
            );
            assert_eq!(
                fs::read(self.work.join("prior owner/keep.bin")).unwrap(),
                SENTINEL
            );
            let names: Vec<_> = fs::read_dir(&self.work)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, vec![std::ffi::OsString::from("prior owner")]);
            if let Some(path) = seen.path.borrow().as_ref() {
                assert!(!path.exists(), "owned WAV must be removed");
                assert!(
                    !path.parent().unwrap().exists(),
                    "owned work directory must be removed"
                );
            }
            assert!(
                !take_praat_cleanup_warning(),
                "normal cleanup must not warn"
            );
        }
        fn retry(&self) {
            let seen = Seen::default();
            let track = self
                .call(deadline(), &CancellationToken::new(), &seen, &|_, _| Ok(()))
                .expect("same backend must recover for a fresh real-Praat call");
            assert_200_hz(&track);
            seen.successful();
            self.clean(&seen);
        }
        fn rejected(
            &self,
            result: Result<PitchTrack, AnalysisError>,
            seen: &Seen,
            kind: AnalysisErrorKind,
        ) {
            self.clean(seen);
            assert_eq!(seen.closed.get(), 1, "fixture must reach writer-close hook");
            assert_eq!(
                seen.analysis.get(),
                0,
                "rejected WAV must not enter analysis supervisor"
            );
            assert_eq!(
                result
                    .expect_err("rejected call must return no PitchTrack/F0")
                    .kind,
                kind
            );
            self.retry();
        }
    }
    fn assert_200_hz(track: &PitchTrack) {
        let mut voiced = 0;
        let mut previous = -1.0;
        for frame in &track.frames {
            assert!((0.0..=2.0).contains(&frame.time_seconds));
            assert!(frame.time_seconds > previous);
            previous = frame.time_seconds;
            match frame.value {
                SampleValue::Finite(hz) => {
                    assert!((195.0..=205.0).contains(&hz));
                    voiced += 1;
                }
                SampleValue::Missing(MissingReason::Unvoiced) => {}
                ref other => panic!("unexpected pitch: {other:?}"),
            }
        }
        assert!(voiced > 0, "synthetic 200Hz must produce voiced frames");
    }

    // Independent RIFF/IEEE-float64 encoding; never uses write_mono_wav.
    fn silence_wav(frames: usize) -> Vec<u8> {
        let payload = u32::try_from(frames * 8).unwrap();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((50 + payload).to_le_bytes());
        bytes.extend(
            b"WAVEfmt \x12\0\0\0\x03\0\x01\0\x40\x1f\0\0\0\xfa\0\0\x08\0\x40\0\0\0fact\x04\0\0\0",
        );
        bytes.extend((frames as u32).to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(payload.to_le_bytes());
        assert_eq!(bytes.len(), 58);
        bytes.resize(58 + payload as usize, 0); // IEEE-float64 +0.0
        bytes
    }

    fn tamper(replace: bool) {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let f = Fixture::new();
        let seen = Seen::default();
        let changed = Cell::new(false);
        let result = f.call(
            deadline(),
            &CancellationToken::new(),
            &seen,
            &|point, path| {
                if matches!(point, WavTestPoint::WavWriterClosed) {
                    let before = fs::read(path).unwrap();
                    let replacement = silence_wav(f.samples.len());
                    assert_eq!(before.len(), replacement.len());
                    assert_ne!(before, replacement, "fixture must change actual bytes");
                    if replace {
                        let backup = path.with_file_name("owned-before.wav");
                        fs::rename(path, &backup).expect("writer must already be closed");
                        fs::write(path, &replacement).unwrap();
                        assert_eq!(fs::read(backup).unwrap(), before);
                    } else {
                        let mut writer = OpenOptions::new().write(true).open(path).unwrap();
                        writer.write_all(&replacement).unwrap();
                        writer.flush().unwrap();
                        drop(writer);
                    }
                    let actual = fs::read(path).unwrap();
                    assert_eq!(actual.len(), before.len());
                    assert_eq!(actual, replacement);
                    assert_ne!(actual, before);
                    changed.set(true);
                }
                Ok(())
            },
        );
        assert!(changed.get(), "tamper hook must run");
        assert_eq!(
            seen.analysis.get(),
            0,
            "changed WAV must be rejected before analysis (M2 behavioral RED oracle)"
        );
        assert_eq!(seen.pin_attempted.get(), 1);
        assert_eq!(seen.pin_acquired.get(), 1);
        assert!(seen.chunks.get() > 0);
        assert_eq!(seen.verified.get(), 0);
        f.rejected(result, &seen, AnalysisErrorKind::BackendFailed);
    }
    #[test]
    fn t1_same_length_in_place_overwrite_is_rejected_before_analysis_then_retry() {
        tamper(false);
    }
    #[test]
    fn t2_same_length_replacement_is_rejected_before_analysis_then_retry() {
        tamper(true);
    }

    #[test]
    fn t2_identical_byte_replacement_is_allowed() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let f = Fixture::new();
        let seen = Seen::default();
        let replaced = Cell::new(false);
        let track = f
            .call(
                deadline(),
                &CancellationToken::new(),
                &seen,
                &|point, path| {
                    if matches!(point, WavTestPoint::WavWriterClosed) {
                        let bytes = fs::read(path).unwrap();
                        fs::rename(path, path.with_file_name("owned-identical.wav")).unwrap();
                        fs::write(path, &bytes).unwrap();
                        assert_eq!(fs::read(path).unwrap(), bytes);
                        replaced.set(true);
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert!(replaced.get());
        seen.successful();
        assert_200_hz(&track);
        f.clean(&seen);
    }

    #[test]
    fn t3a_verified_pin_allows_read_but_denies_write_rename_and_delete() {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let f = Fixture::new();
        let seen = Seen::default();
        let checked = Cell::new(false);
        let track = f
            .call(
                deadline(),
                &CancellationToken::new(),
                &seen,
                &|point, path| {
                    if matches!(point, WavTestPoint::WavVerified) {
                        let mut reader =
                            File::open(path).expect("verified pin must allow a real reader");
                        let mut header = [0; 12];
                        reader.read_exact(&mut header).unwrap();
                        assert_eq!(&header[..4], b"RIFF");
                        assert_eq!(&header[8..], b"WAVE");
                        drop(reader);
                        // Closing our reader first ensures only the production pin can
                        // explain the write/delete/rename denials.
                        assert!(OpenOptions::new().write(true).open(path).is_err());
                        assert!(
                            fs::rename(path, path.with_file_name("must-not-exist.wav")).is_err()
                        );
                        assert!(fs::remove_file(path).is_err());
                        checked.set(true);
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert!(checked.get());
        seen.successful();
        assert_200_hz(&track);
        f.clean(&seen);
    }

    fn conflicting_writer(hook_error: bool) {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let f = Fixture::new();
        let seen = Seen::default();
        let writer = RefCell::new(None::<File>);
        let released = Cell::new(false);
        let result = f.call(
            deadline(),
            &CancellationToken::new(),
            &seen,
            &|point, path| {
                match point {
                    WavTestPoint::WavWriterClosed => {
                        *writer.borrow_mut() =
                            Some(OpenOptions::new().write(true).open(path).unwrap());
                    }
                    WavTestPoint::WavPinAttempted { acquired } => {
                        assert!(
                            !acquired,
                            "an existing writer must prevent read-only pin acquisition"
                        );
                        drop(
                            writer
                                .borrow_mut()
                                .take()
                                .expect("writer held until PinAttempted"),
                        );
                        released.set(true);
                        if hook_error {
                            return Err(AnalysisError {
                                kind: AnalysisErrorKind::InvalidOutput,
                            });
                        }
                    }
                    _ => {}
                }
                Ok(())
            },
        );
        assert!(
            released.get(),
            "failed pin must still call the release hook"
        );
        assert!(writer.borrow().is_none());
        assert_eq!(seen.pin_attempted.get(), 1);
        assert_eq!(seen.pin_acquired.get(), 0);
        assert_eq!(seen.chunks.get(), 0);
        assert_eq!(seen.verified.get(), 0);
        f.rejected(result, &seen, AnalysisErrorKind::BackendFailed);
    }
    #[test]
    fn t3b_existing_writer_blocks_pin_and_is_released_before_cleanup_then_retry() {
        conflicting_writer(false);
    }
    #[test]
    fn t3b_original_pin_error_survives_release_hook_error_then_retry() {
        conflicting_writer(true);
    }

    fn interrupted(at_chunk: bool, timeout: bool, cancel_too: bool) {
        let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let f = Fixture::new();
        let seen = Seen::default();
        let triggered = Cell::new(false);
        let cancel = CancellationToken::new();
        let until = if timeout {
            Instant::now() + Duration::from_secs(2)
        } else {
            deadline()
        };
        let started = Instant::now();
        let result = f.call(until, &cancel, &seen, &|point, _| {
            let target = if at_chunk {
                matches!(point, WavTestPoint::WavHashChunk)
            } else {
                matches!(point, WavTestPoint::WavWriterClosed)
            };
            if target && !triggered.replace(true) {
                assert!(
                    Instant::now() < until,
                    "fixture must reach hook before expiry"
                );
                if timeout {
                    // Wait at the known synchronous point until the *same*
                    // deadline has elapsed; no attempt to race a file operation.
                    while Instant::now() < until {
                        std::thread::park_timeout(until.saturating_duration_since(Instant::now()));
                    }
                    assert!(Instant::now() >= until);
                }
                if !timeout || cancel_too {
                    cancel.cancel();
                }
            }
            Ok(())
        });
        assert!(triggered.get(), "requested interrupt hook must be reached");
        if at_chunk {
            assert_eq!(
                seen.chunks.get(),
                1,
                "checkpoint must follow the interrupted chunk"
            );
        }
        assert_eq!(seen.verified.get(), 0);
        f.rejected(
            result,
            &seen,
            if !timeout || cancel_too {
                AnalysisErrorKind::Cancelled
            } else {
                AnalysisErrorKind::TimedOut
            },
        );
        eprintln!("M2 interrupt at_chunk={at_chunk} timeout={timeout} cancel_too={cancel_too} call_and_retry_ms={}", started.elapsed().as_millis());
    }
    #[test]
    fn t4_cancel_at_writer_closed_cleans_and_retries() {
        interrupted(false, false, false);
    }
    #[test]
    fn t4_cancel_at_hash_chunk_cleans_and_retries() {
        interrupted(true, false, false);
    }
    #[test]
    fn t4_timeout_at_writer_closed_cleans_and_retries() {
        interrupted(false, true, false);
    }
    #[test]
    fn t4_timeout_at_hash_chunk_cleans_and_retries() {
        interrupted(true, true, false);
    }
    #[test]
    fn t4_cancel_precedes_timeout_at_hash_chunk() {
        interrupted(true, true, true);
    }

    // 8kHz mono float64 RIFF, exactly two samples (+0.25, -0.5).
    // SHA calculated independently with .NET SHA256.HashData, not product code.
    const GOLDEN: &[u8] = b"RIFF\x42\0\0\0WAVEfmt \x12\0\0\0\x03\0\x01\0\x40\x1f\0\0\0\xfa\0\0\x08\0\x40\0\0\0fact\x04\0\0\0\x02\0\0\0data\x10\0\0\0\0\0\0\0\0\0\xd0\x3f\0\0\0\0\0\0\xe0\xbf";
    const GOLDEN_SHA: [u8; 32] = [
        0x5b, 0x2b, 0xf4, 0xbe, 0x3b, 0x68, 0xfd, 0xeb, 0x20, 0x64, 0xb2, 0x71, 0xd1, 0xfa, 0xdc,
        0x33, 0xeb, 0xda, 0xa6, 0xae, 0x4e, 0xe8, 0xb8, 0x7e, 0x40, 0xbe, 0x2e, 0xed, 0xb3, 0xd9,
        0xa4, 0xe0,
    ];
    #[derive(Default)]
    struct SinkState {
        bytes: Vec<u8>,
        interrupted: usize,
        flushes: usize,
        dropped: bool,
    }
    struct Sink {
        state: Rc<RefCell<SinkState>>,
        limit: usize,
        interrupt_once: bool,
        zero: bool,
        flush_error: bool,
    }
    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.interrupt_once {
                self.interrupt_once = false;
                self.state.borrow_mut().interrupted += 1;
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = if self.zero {
                0
            } else {
                bytes.len().min(self.limit)
            };
            self.state.borrow_mut().bytes.extend_from_slice(&bytes[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.state.borrow_mut().flushes += 1;
            if self.flush_error {
                Err(io::Error::other("M2_FLUSH_SENTINEL"))
            } else {
                Ok(())
            }
        }
    }
    impl Drop for Sink {
        fn drop(&mut self) {
            self.state.borrow_mut().dropped = true;
        }
    }
    fn sink(limit: usize) -> (Sink, Rc<RefCell<SinkState>>) {
        let state = Rc::new(RefCell::new(SinkState::default()));
        (
            Sink {
                state: state.clone(),
                limit,
                interrupt_once: false,
                zero: false,
                flush_error: false,
            },
            state,
        )
    }
    #[test]
    fn t5_short_writes_hash_only_accepted_prefix_and_finish_drops_inner() {
        for limit in [1, 3, 17, 74, 128] {
            let (inner, state) = sink(limit);
            let mut writer = DigestWriter::new(inner);
            assert_eq!(GOLDEN.len(), 74);
            writer.write_all(GOLDEN).unwrap();
            writer.flush().unwrap();
            assert_eq!(state.borrow().bytes, GOLDEN);
            assert!(!state.borrow().dropped);
            assert_eq!(writer.finish(), GOLDEN_SHA);
            assert!(
                state.borrow().dropped,
                "finish must close writer before returning digest"
            );
            assert_eq!(state.borrow().flushes, 1, "finish must not add a flush");
        }
    }
    #[test]
    fn t5_interrupted_write_is_retried_without_hashing_unaccepted_bytes() {
        let (mut inner, state) = sink(5);
        inner.interrupt_once = true;
        let mut writer = DigestWriter::new(inner);
        writer.write_all(GOLDEN).unwrap();
        writer.flush().unwrap();
        assert_eq!(state.borrow().interrupted, 1);
        assert_eq!(state.borrow().bytes, GOLDEN);
        assert_eq!(writer.finish(), GOLDEN_SHA);
        assert!(state.borrow().dropped);
    }
    #[test]
    fn t5_zero_write_is_write_zero_without_adopting_a_digest() {
        let (mut inner, state) = sink(3);
        inner.zero = true;
        let mut writer = DigestWriter::new(inner);
        assert_eq!(
            writer.write_all(GOLDEN).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        assert!(state.borrow().bytes.is_empty());
        drop(writer); // Contract forbids adopting finish() after an I/O failure.
        assert!(state.borrow().dropped);
    }
    #[test]
    fn t5_flush_error_is_propagated_without_adopting_a_digest() {
        let (mut inner, state) = sink(7);
        inner.flush_error = true;
        let mut writer = DigestWriter::new(inner);
        writer.write_all(GOLDEN).unwrap();
        assert_eq!(writer.flush().unwrap_err().kind(), io::ErrorKind::Other);
        assert_eq!(state.borrow().flushes, 1);
        assert_eq!(state.borrow().bytes, GOLDEN);
        drop(writer);
        assert!(state.borrow().dropped);
    }
}

// I5c-2L: approved praat-resume-plan.md L01-L03, AH-AC01/09.
// Run this process-global lease gate with --test-threads=1.
#[cfg(windows)]
mod lease_resume {
    use super::*;
    use crate::{
        praat::{take_praat_cleanup_warning, PraatBackend, PraatConfig, WavTestPoint},
        AnalysisError, PitchTrack,
    };
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc::{self, Receiver, Sender},
            Arc, Mutex,
        },
        thread::{self, JoinHandle},
    };

    static SERIAL: Mutex<()> = Mutex::new(());
    const WAIT: Duration = Duration::from_secs(60);
    const SENTINEL: &[u8] = b"I5c-2L synthetic original: preserve every byte\0\xff";
    type Ledger = BTreeMap<PathBuf, Option<Vec<u8>>>;

    fn deadline() -> Instant {
        Instant::now() + WAIT
    }

    // Include directories (also empty ones), relative names, and full file bytes.
    // Only this test's newly allocated TempDir is traversed.
    fn ledger(root: &Path) -> Ledger {
        fn visit(root: &Path, directory: &Path, entries: &mut Ledger) {
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                assert!(
                    !kind.is_symlink(),
                    "isolated fixture must not contain links"
                );
                let relative = path.strip_prefix(root).unwrap().to_owned();
                if kind.is_dir() {
                    entries.insert(relative, None);
                    visit(root, &path, entries);
                } else {
                    assert!(kind.is_file());
                    entries.insert(relative, Some(fs::read(path).unwrap()));
                }
            }
        }
        let mut entries = BTreeMap::new();
        visit(root, root, &mut entries);
        entries
    }

    struct Fixture {
        root: tempfile::TempDir,
        executable: PathBuf,
        initial: Ledger,
        samples: Vec<f64>,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            for owner in ["A", "B", "constructor"] {
                let work = root.path().join(owner);
                fs::create_dir(&work).unwrap();
                fs::create_dir(work.join("prior owner 日本語")).unwrap();
                fs::write(work.join("prior owner 日本語/keep.bin"), SENTINEL).unwrap();
                fs::create_dir(work.join("empty prior directory")).unwrap();
            }
            fs::write(root.path().join("synthetic original.bin"), SENTINEL).unwrap();
            let executable = std::env::var_os("WW_TEST_PRAAT_EXE")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .parent()
                        .unwrap()
                        .parent()
                        .unwrap()
                        .join("tasks/ACOUSTIC-HISTORY-001/artifacts/praat-probe/praat7002-x64v1/Praat.exe")
                });
            assert!(
                executable.is_absolute(),
                "fixture requires absolute Praat path"
            );
            assert_eq!(
                fs::metadata(&executable)
                    .expect("UNVERIFIED fixture: pinned local Praat is required")
                    .len(),
                96_780_624
            );
            let initial = ledger(root.path());
            let samples = (0..16000)
                .map(|i| 0.4 * (std::f64::consts::TAU * 200.0 * i as f64 / 8000.0).sin())
                .collect();
            Self {
                root,
                executable,
                initial,
                samples,
            }
        }

        fn config(&self, owner: &str) -> PraatConfig {
            PraatConfig {
                executable: self.executable.clone(),
                work_root: self.root.path().join(owner),
            }
        }

        fn backend(&self, owner: &str) -> PraatBackend {
            // Real constructor verifies the fixed SHA, script and version.
            // Failure here is fixture/setup failure, not lease behavioral RED.
            PraatBackend::new(self.config(owner), deadline(), &CancellationToken::new())
                .expect("fixture constructor must verify pinned real Praat")
        }

        fn clean(&self) {
            assert!(
                ledger(self.root.path()) == self.initial,
                "owned work must be removed; unknown work/original bytes must survive"
            );
            assert!(
                !take_praat_cleanup_warning(),
                "normal cleanup must not warn"
            );
        }
    }

    fn call(
        backend: &PraatBackend,
        samples: &[f64],
        cancel: &CancellationToken,
        hook: &dyn Fn(WavTestPoint, &Path) -> Result<(), AnalysisError>,
    ) -> Result<PitchTrack, AnalysisError> {
        backend.extract_with_hook(
            MonoPcm {
                samples,
                sample_rate: 8000,
            },
            &AnalysisProfile::v1().pitch,
            deadline(),
            cancel,
            hook,
        )
    }

    fn bits(samples: &[f64]) -> Vec<u64> {
        samples.iter().map(|sample| sample.to_bits()).collect()
    }

    fn assert_200_hz(track: &PitchTrack) {
        assert!(!track.frames.is_empty());
        assert!(track.frames.len() <= 6001);
        let mut previous = -1.0;
        let mut voiced = 0;
        for frame in &track.frames {
            assert!(frame.time_seconds.is_finite());
            assert!((0.0..=2.0).contains(&frame.time_seconds));
            assert!(frame.time_seconds > previous);
            previous = frame.time_seconds;
            match frame.value {
                SampleValue::Finite(hz) => {
                    assert!(hz.is_finite() && (195.0..=205.0).contains(&hz));
                    voiced += 1;
                }
                SampleValue::Missing(MissingReason::Unvoiced) => {}
                ref other => panic!("unexpected pitch value: {other:?}"),
            }
        }
        assert!(voiced > 0, "analytic 200Hz input must yield voiced frames");
    }

    #[derive(Clone, Copy)]
    enum Release {
        Continue,
        Fail,
    }

    struct Outcome {
        result: Result<PitchTrack, AnalysisError>,
        input_bits: Vec<u64>,
        points: Vec<WavTestPoint>,
        released_by_owner: bool,
        // Keep A alive through retries: extraction must release the lease,
        // independently of the backend instance's eventual destruction.
        _backend: PraatBackend,
    }

    // Installed before awaiting readiness. Every assertion unwind cancels,
    // releases and joins only this owned worker; no detached thread/global reset.
    struct Held {
        release: Sender<Release>,
        ready: Receiver<PathBuf>,
        left_hook: Arc<AtomicBool>,
        cancel: CancellationToken,
        worker: Option<JoinHandle<Outcome>>,
    }

    impl Held {
        fn start(backend: PraatBackend, samples: Vec<f64>) -> Self {
            let (release, resume) = mpsc::channel();
            let (arrived, ready) = mpsc::channel();
            let left_hook = Arc::new(AtomicBool::new(false));
            let left = Arc::clone(&left_hook);
            let cancel = CancellationToken::new();
            let worker_cancel = cancel.clone();
            let worker = thread::spawn(move || {
                let points = RefCell::new(Vec::new());
                let released_by_owner = Cell::new(false);
                let result = call(&backend, &samples, &worker_cancel, &|point, path| {
                    points.borrow_mut().push(point);
                    if matches!(point, WavTestPoint::BeforeAnalysisRun) {
                        arrived.send(path.to_owned()).map_err(|_| AnalysisError {
                            kind: AnalysisErrorKind::BackendFailed,
                        })?;
                        let action = resume.recv_timeout(WAIT);
                        left.store(true, Ordering::SeqCst);
                        released_by_owner.set(action.is_ok());
                        match action {
                            Ok(Release::Continue) => {}
                            Ok(Release::Fail) | Err(_) => {
                                return Err(AnalysisError {
                                    kind: AnalysisErrorKind::BackendFailed,
                                });
                            }
                        }
                    }
                    Ok(())
                });
                Outcome {
                    result,
                    input_bits: bits(&samples),
                    points: points.into_inner(),
                    released_by_owner: released_by_owner.get(),
                    _backend: backend,
                }
            });
            Self {
                release,
                ready,
                left_hook,
                cancel,
                worker: Some(worker),
            }
        }

        fn held(&self) {
            assert!(
                !self.left_hook.load(Ordering::SeqCst),
                "A must still be held: a queued result after gate timeout is not rejection"
            );
        }

        fn finish(mut self, action: Release) -> Outcome {
            self.release
                .send(action)
                .expect("owned holder must be waiting");
            self.worker
                .take()
                .unwrap()
                .join()
                .expect("owned worker panicked")
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            if let Some(worker) = self.worker.take() {
                self.cancel.cancel();
                let _ = self.release.send(Release::Fail);
                let _ = worker.join(); // Preserve the original assertion during unwind.
            }
        }
    }

    fn scenario(cancel: bool, fail: bool) {
        let _serial = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
        let fixture = Fixture::new();
        let expected_bits = bits(&fixture.samples);
        let a = fixture.backend("A");
        let b = fixture.backend("B");
        fixture.clean();
        let held = Held::start(a, fixture.samples.clone());
        let wav = held
            .ready
            .recv_timeout(WAIT)
            .expect("UNREACHED: A must reach real BeforeAnalysisRun");
        held.held();
        assert!(wav.starts_with(fixture.root.path().join("A")));
        assert!(wav.is_file(), "holder must own a real WAV");

        // L01: both competing calls return while A remains at the gate.
        let before_b = ledger(fixture.root.path());
        let b_hooks = Cell::new(0);
        let rejected = call(&b, &fixture.samples, &CancellationToken::new(), &|_, _| {
            b_hooks.set(b_hooks.get() + 1);
            Ok(())
        });
        held.held();
        assert_eq!(
            rejected.expect_err("B must reject, never queue").kind,
            AnalysisErrorKind::ResourceLimit
        );
        assert_eq!(b_hooks.get(), 0, "rejected B must not reach any WAV hook");
        assert!(
            ledger(fixture.root.path()) == before_b,
            "B rejection mutated work"
        );
        assert_eq!(bits(&fixture.samples), expected_bits);

        let before_constructor = ledger(fixture.root.path());
        let rejected = PraatBackend::new(
            fixture.config("constructor"),
            deadline(),
            &CancellationToken::new(),
        );
        held.held();
        match rejected {
            Err(error) => assert_eq!(error.kind, AnalysisErrorKind::ResourceLimit),
            Ok(_) => panic!("constructor must reject while A holds the common lease"),
        }
        assert!(
            ledger(fixture.root.path()) == before_constructor,
            "constructor rejection mutated work"
        );
        held.held();

        if cancel {
            held.cancel.cancel(); // Real token, at the observed pre-spawn boundary.
        }
        let outcome = held.finish(if fail {
            Release::Fail
        } else {
            Release::Continue
        });
        assert!(
            outcome.released_by_owner,
            "gate timeout/disconnection must not impersonate the requested failure"
        );
        assert_eq!(outcome.input_bits, expected_bits);
        assert_eq!(
            outcome
                .points
                .iter()
                .filter(|point| matches!(point, WavTestPoint::BeforeAnalysisRun))
                .count(),
            1
        );
        assert!(matches!(
            outcome.points.last(),
            Some(WavTestPoint::BeforeAnalysisRun)
        ));
        if cancel || fail {
            assert_eq!(
                outcome
                    .result
                    .expect_err("pre-spawn interruption must return no track")
                    .kind,
                if cancel {
                    AnalysisErrorKind::Cancelled
                } else {
                    AnalysisErrorKind::BackendFailed
                }
            );
        } else {
            assert_200_hz(&outcome.result.expect("released A must complete"));
        }
        assert!(!wav.exists() && !wav.parent().unwrap().exists());
        fixture.clean();

        // L02/L03: a fresh real call and constructor recover without resetting lease.
        let retry_hooks = Cell::new(0);
        let track = call(
            &b,
            &fixture.samples,
            &CancellationToken::new(),
            &|point, _| {
                if matches!(point, WavTestPoint::BeforeAnalysisRun) {
                    retry_hooks.set(retry_hooks.get() + 1);
                }
                Ok(())
            },
        )
        .expect("B must succeed after A releases the common lease");
        assert_eq!(retry_hooks.get(), 1);
        assert_200_hz(&track);
        assert_eq!(bits(&fixture.samples), expected_bits);
        fixture.clean();
        drop(fixture.backend("constructor"));
        fixture.clean();
    }

    #[test]
    fn l01_l02_competing_instances_reject_then_normal_completion_releases() {
        scenario(false, false);
    }

    #[test]
    fn l03_pre_spawn_cancellation_preserves_error_and_releases_for_retry() {
        scenario(true, false);
    }

    #[test]
    fn l03_pre_spawn_hook_failure_preserves_error_and_releases_for_retry() {
        scenario(false, true);
    }
}

// Acceptance: praat-stage3-design.md A-D; no production source changes here.
#[cfg(windows)]
mod stage3 {
    use super::*;
    use crate::{
        praat::{
            take_praat_cleanup_warning, HashPoint, PraatBackend, PraatConfig, PraatProbe,
            WavTestPoint,
        },
        process::{ProcPoint, ProcessProbe},
        AnalysisError, PitchBackend, PitchTrack,
    };
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        fs,
        os::windows::{fs::OpenOptionsExt, process::CommandExt},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        thread,
    };

    const WAIT: Duration = Duration::from_secs(60);
    const SENTINEL: &[u8] = b"stage3 synthetic original\0\xff preserve all bytes";
    type Ledger = BTreeMap<PathBuf, Option<Vec<u8>>>;
    fn deadline() -> Instant {
        Instant::now() + WAIT
    }
    fn bits(pcm: &[f64]) -> Vec<u64> {
        pcm.iter().map(|x| x.to_bits()).collect()
    }
    fn ledger(root: &Path) -> Ledger {
        fn walk(root: &Path, dir: &Path, result: &mut Ledger) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                assert!(!kind.is_symlink(), "fixture must contain no links");
                let name = path.strip_prefix(root).unwrap().to_owned();
                if kind.is_dir() {
                    result.insert(name, None);
                    walk(root, &path, result);
                } else {
                    assert!(kind.is_file());
                    result.insert(name, Some(fs::read(path).unwrap()));
                }
            }
        }
        let mut result = BTreeMap::new();
        walk(root, root, &mut result);
        result
    }
    // One exact test in a separate process. A poisoned lease never escapes that process.
    // Unknown termination preserves the root; rescue is never accepted as PASS.
    fn isolated(name: &str, body: impl FnOnce(&Path)) {
        const ENV: &str = "WW_STAGE3_EXACT";
        if std::env::var(ENV).ok().as_deref() == Some(name) {
            let root = PathBuf::from(std::env::var_os("WW_STAGE3_ROOT").unwrap());
            assert!(root.is_absolute() && root.is_dir());
            body(&root);
            fs::write(root.join("complete"), name.as_bytes()).unwrap();
            return;
        }
        let temp = tempfile::Builder::new()
            .prefix("音響-stage3-")
            .tempdir()
            .unwrap();
        let root = temp.keep(); // Retain every failed fixture for diagnosis.
        let log = root.join("inner.log");
        let stdout = fs::File::create(&log).unwrap();
        let stderr = stdout.try_clone().unwrap();
        struct OwnedTest(std::process::Child);
        impl Drop for OwnedTest {
            fn drop(&mut self) {
                if !matches!(self.0.try_wait(), Ok(Some(_))) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
        }
        let mut child = OwnedTest(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("praat_unit::stage3::{name}"),
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(ENV, name)
                .env("WW_STAGE3_ROOT", &root)
                .stdin(Stdio::null())
                .stdout(stdout)
                .stderr(stderr)
                .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
                .spawn()
                .expect("fixture test process must start"),
        );
        let until = Instant::now() + Duration::from_secs(90);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= until {
                let killed = child.0.kill();
                let waited = child.0.wait();
                panic!("UNVERIFIED timeout; fixture retained at {root:?}; rescue={killed:?}/{waited:?}");
            }
            thread::sleep(Duration::from_millis(10));
        };
        let report = fs::read_to_string(&log).unwrap();
        assert!(
            status.success(),
            "inner failed; retained {root:?}: {report}"
        );
        assert!(
            report.contains("1 passed; 0 failed"),
            "not exactly one successful inner test: {report}"
        );
        assert_eq!(fs::read(root.join("complete")).unwrap(), name.as_bytes());
        if name.starts_with("b_unconfirmed_") {
            drop(
                delete_access(&root.join("試験データ/A"))
                    .expect("terminated inner process must release retained parent pin"),
            );
        }
        eprintln!("{name}: {report}");
        fs::remove_dir_all(&root)
            .expect("outer must recover its own root after confirmed child exit");
    }

    struct Fixture {
        root: PathBuf,
        executable: PathBuf,
        initial: Ledger,
        samples: Vec<f64>,
    }
    impl Fixture {
        fn new(outer: &Path) -> Self {
            let root = outer.join("試験データ");
            fs::create_dir(&root).unwrap();
            for owner in ["A", "B", "constructor"] {
                fs::create_dir(root.join(owner)).unwrap();
                fs::create_dir(root.join(owner).join("prior 日本語")).unwrap();
                fs::write(root.join(owner).join("prior 日本語/keep.bin"), SENTINEL).unwrap();
                fs::create_dir(root.join(owner).join("empty prior")).unwrap();
            }
            fs::write(root.join("original.bin"), SENTINEL).unwrap();
            let executable = std::env::var_os("WW_TEST_PRAAT_EXE").map(PathBuf::from).unwrap_or_else(||
                Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap()
                    .join("tasks/ACOUSTIC-HISTORY-001/artifacts/praat-probe/praat7002-x64v1/Praat.exe"));
            assert!(executable.is_absolute());
            assert_eq!(
                fs::metadata(&executable)
                    .expect("UNVERIFIED pinned Praat missing")
                    .len(),
                96_780_624
            );
            let initial = ledger(&root);
            let samples = (0..16000)
                .map(|i| 0.4 * (std::f64::consts::TAU * 200.0 * i as f64 / 8000.0).sin())
                .collect();
            Self {
                root,
                executable,
                initial,
                samples,
            }
        }
        fn config(&self, owner: &str) -> PraatConfig {
            PraatConfig {
                executable: self.executable.clone(),
                work_root: self.root.join(owner),
            }
        }
        fn backend(&self, owner: &str) -> PraatBackend {
            PraatBackend::new(self.config(owner), deadline(), &CancellationToken::new())
                .expect("UNVERIFIED fixture: real pinned SHA/script/version constructor failed")
        }
        fn pcm(&self) -> MonoPcm<'_> {
            MonoPcm {
                samples: &self.samples,
                sample_rate: 8000,
            }
        }
        fn clean(&self) {
            assert!(
                ledger(&self.root) == self.initial,
                "work/original preservation mismatch"
            );
        }
        fn retry(&self, backend: &PraatBackend) {
            let before = bits(&self.samples);
            let track = backend
                .extract(
                    self.pcm(),
                    &AnalysisProfile::v1().pitch,
                    deadline(),
                    &CancellationToken::new(),
                )
                .unwrap();
            pitch(&track, 2.0);
            assert_eq!(bits(&self.samples), before);
            self.clean();
        }
    }
    fn pitch(track: &PitchTrack, duration: f64) {
        assert!((1..=6001).contains(&track.frames.len()));
        let mut previous = -1.0;
        let mut voiced = 0;
        for frame in &track.frames {
            assert!(
                frame.time_seconds.is_finite() && (0.0..=duration).contains(&frame.time_seconds)
            );
            assert!(frame.time_seconds > previous);
            previous = frame.time_seconds;
            match frame.value {
                SampleValue::Finite(hz) => {
                    assert!(hz.is_finite() && (195.0..=205.0).contains(&hz));
                    voiced += 1;
                }
                SampleValue::Missing(MissingReason::Unvoiced) => {}
                ref other => panic!("unexpected value {other:?}"),
            }
        }
        assert!(voiced > 0);
    }
    fn rejected<T>(result: Result<T, AnalysisError>, kind: AnalysisErrorKind) {
        match result {
            Err(error) => assert_eq!(error.kind, kind),
            Ok(_) => panic!("expected {kind:?}, got success"),
        }
    }

    #[test]
    fn a_initial_hash_holds_common_lease_before_any_work() {
        isolated(
            "a_initial_hash_holds_common_lease_before_any_work",
            |root| {
                let f = Fixture::new(root);
                let b = f.backend("B");
                let hits = Cell::new(0);
                let input = bits(&f.samples);
                let hash = |point| {
                    if matches!(point, HashPoint::InitialExe) && hits.replace(hits.get() + 1) == 0 {
                        let before = ledger(&f.root);
                        let downstream = Cell::new(0);
                        let blocked_hash = |_| downstream.set(downstream.get() + 1);
                        let blocked_wav = |_, _: &Path| {
                            downstream.set(downstream.get() + 1);
                            Ok(())
                        };
                        let probe = PraatProbe {
                            wav: Some(&blocked_wav),
                            hash: &blocked_hash,
                            process: None,
                        };
                        rejected(
                            b.extract_with_probe(
                                f.pcm(),
                                &AnalysisProfile::v1().pitch,
                                deadline(),
                                &CancellationToken::new(),
                                &probe,
                            ),
                            AnalysisErrorKind::ResourceLimit,
                        );
                        rejected(
                            PraatBackend::new_with_probe(
                                f.config("constructor"),
                                deadline(),
                                &CancellationToken::new(),
                                &probe,
                            ),
                            AnalysisErrorKind::ResourceLimit,
                        );
                        assert_eq!(downstream.get(), 0);
                        assert!(ledger(&f.root) == before);
                    }
                };
                let probe = PraatProbe {
                    wav: None,
                    hash: &hash,
                    process: None,
                };
                let a = PraatBackend::new_with_probe(
                    f.config("A"),
                    deadline(),
                    &CancellationToken::new(),
                    &probe,
                )
                .unwrap();
                assert!(hits.get() > 0);
                assert_eq!(bits(&f.samples), input);
                f.clean();
                f.retry(&b);
                f.retry(&a);
                assert!(!take_praat_cleanup_warning());
            },
        );
    }

    fn hash_interruption(root: &Path, selected: HashPoint, cancel_it: bool) {
        let f = Fixture::new(root);
        let backend = f.backend("A");
        let input = bits(&f.samples);
        let token = CancellationToken::new();
        let until = Instant::now() + Duration::from_secs(5);
        let hits = Cell::new(0);
        let resumed = Cell::new(0);
        let after = Cell::new(0);
        let hash = |point| {
            let same = matches!(
                (point, selected),
                (HashPoint::InitialExe, HashPoint::InitialExe)
                    | (HashPoint::LaunchExe, HashPoint::LaunchExe)
                    | (HashPoint::Script, HashPoint::Script)
            );
            if hits.get() > 0 {
                after.set(after.get() + 1);
            }
            if same && hits.get() == 0 {
                hits.set(1);
                if cancel_it {
                    token.cancel();
                } else {
                    thread::sleep(
                        until.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
                    );
                }
            }
        };
        let observe = |point: ProcPoint<'_>| {
            if matches!(point, ProcPoint::Resumed { .. }) {
                resumed.set(resumed.get() + 1);
            }
        };
        let proc = ProcessProbe {
            observe: &observe,
            withhold_first_reap: false,
        };
        let probe = PraatProbe {
            wav: None,
            hash: &hash,
            process: Some(&proc),
        };
        let expected = if cancel_it {
            AnalysisErrorKind::Cancelled
        } else {
            AnalysisErrorKind::TimedOut
        };
        if matches!(selected, HashPoint::InitialExe) {
            rejected(
                PraatBackend::new_with_probe(f.config("constructor"), until, &token, &probe),
                expected,
            );
        } else {
            rejected(
                backend.extract_with_probe(
                    f.pcm(),
                    &AnalysisProfile::v1().pitch,
                    until,
                    &token,
                    &probe,
                ),
                expected,
            );
        }
        assert_eq!(hits.get(), 1, "UNREACHED hash interruption");
        assert_eq!(after.get(), 0);
        assert_eq!(resumed.get(), 0);
        assert_eq!(bits(&f.samples), input);
        f.clean();
        f.retry(&backend);
        drop(f.backend("constructor"));
        f.clean();
        assert!(!take_praat_cleanup_warning());
    }
    macro_rules! hash_test {
        ($name:ident, $point:ident, $cancel:expr) => {
            #[test]
            fn $name() {
                isolated(stringify!($name), |root| {
                    hash_interruption(root, HashPoint::$point, $cancel)
                });
            }
        };
    }
    hash_test!(a_initial_hash_cancel, InitialExe, true);
    hash_test!(a_initial_hash_deadline, InitialExe, false);
    hash_test!(a_launch_hash_cancel, LaunchExe, true);
    hash_test!(a_launch_hash_deadline, LaunchExe, false);
    hash_test!(a_script_hash_cancel, Script, true);
    hash_test!(a_script_hash_deadline, Script, false);

    #[test]
    fn a_same_length_script_change_rejects_before_launch() {
        isolated(
            "a_same_length_script_change_rejects_before_launch",
            |root| {
                let f = Fixture::new(root);
                let backend = f.backend("A");
                let changed = Cell::new(0);
                let launch = Cell::new(0);
                let before = bits(&f.samples);
                let result = backend.extract_with_hook(
                    f.pcm(),
                    &AnalysisProfile::v1().pitch,
                    deadline(),
                    &CancellationToken::new(),
                    &|point, wav| {
                        if matches!(point, WavTestPoint::WavWriterClosed) {
                            let script = wav.parent().unwrap().join("pitch.praat");
                            let mut bytes = fs::read(&script).unwrap();
                            assert_eq!(bytes.len(), 570);
                            bytes[0] ^= 1;
                            fs::write(script, bytes).unwrap();
                            changed.set(changed.get() + 1);
                        }
                        if matches!(point, WavTestPoint::BeforeAnalysisRun) {
                            launch.set(launch.get() + 1);
                        }
                        Ok(())
                    },
                );
                rejected(result, AnalysisErrorKind::BackendUnavailable);
                assert_eq!(changed.get(), 1);
                assert_eq!(launch.get(), 0);
                assert_eq!(bits(&f.samples), before);
                f.clean();
                f.retry(&backend);
                assert!(!take_praat_cleanup_warning());
            },
        );
    }

    fn cleanup_failure(root: &Path, mode: u8) {
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let f = Fixture::new(root);
        let backend = f.backend("A");
        let before = bits(&f.samples);
        let token = CancellationToken::new();
        let until = Instant::now() + Duration::from_secs(5);
        let held = RefCell::new(None);
        let path = RefCell::new(None);
        let hit = Cell::new(0);
        let stopped = Cell::new(0);
        let observe = |point: ProcPoint<'_>| {
            if let ProcPoint::Stopped {
                process,
                job,
                output,
            } = point
            {
                stopped.set(stopped.get() + 1);
                assert_eq!(mode, 0, "pre-launch interruptions must not run a child");
                assert_eq!(
                    unsafe { WaitForSingleObject(raw(process), 0) },
                    WAIT_OBJECT_0
                );
                assert_eq!(active(job), 0);
                let output =
                    output.expect("same cleanup-failing call must finish analysis successfully");
                assert_eq!(output.exit_code, 0);
                classify_output(output).expect("cleanup must be the only failure in this call");
                pitch(
                    &parse(&output.stdout, 2.0).expect("same call must produce valid pitch"),
                    2.0,
                );
            }
        };
        let process = ProcessProbe {
            observe: &observe,
            withhold_first_reap: false,
        };
        let wav_hook = |point, wav: &Path| {
            if matches!(point, WavTestPoint::BeforeAnalysisRun) {
                hit.set(hit.get() + 1);
                *held.borrow_mut() = Some(
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(FILE_SHARE_READ.0)
                        .open(wav)
                        .unwrap(),
                );
                *path.borrow_mut() = Some(wav.to_owned());
                match mode {
                    1 => token.cancel(),
                    2 => thread::sleep(
                        until.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
                    ),
                    3 => {
                        return Err(AnalysisError {
                            kind: AnalysisErrorKind::ResourceLimit,
                        })
                    }
                    _ => {}
                }
            }
            Ok(())
        };
        let probe = PraatProbe {
            wav: Some(&wav_hook),
            hash: &|_| {},
            process: Some(&process),
        };
        let result = backend.extract_with_probe(
            f.pcm(),
            &AnalysisProfile::v1().pitch,
            until,
            &token,
            &probe,
        );
        rejected(
            result,
            match mode {
                1 => AnalysisErrorKind::Cancelled,
                2 => AnalysisErrorKind::TimedOut,
                3 => AnalysisErrorKind::ResourceLimit,
                _ => AnalysisErrorKind::BackendFailed,
            },
        );
        assert_eq!(hit.get(), 1);
        assert_eq!(stopped.get(), if mode == 0 { 1 } else { 0 });
        let wav = path.into_inner().unwrap();
        let owned = wav.parent().unwrap();
        assert!(
            wav.is_file() && owned.is_dir(),
            "actual close failure must retain locked WAV"
        );
        assert_eq!(bits(&f.samples), before);
        // A distinct ordinary call succeeds while the failed cleanup's WAV is still held.
        let residual = ledger(&f.root);
        let b = f.backend("B");
        pitch(
            &b.extract(
                f.pcm(),
                &AnalysisProfile::v1().pitch,
                deadline(),
                &CancellationToken::new(),
            )
            .unwrap(),
            2.0,
        );
        assert!(ledger(&f.root) == residual);
        assert!(take_praat_cleanup_warning());
        assert!(!take_praat_cleanup_warning());
        drop(held.into_inner());
        fs::remove_dir_all(owned).unwrap();
        f.clean();
        f.retry(&backend);
    }
    macro_rules! cleanup_test {
        ($name:ident, $mode:expr) => {
            #[test]
            fn $name() {
                isolated(stringify!($name), |root| cleanup_failure(root, $mode));
            }
        };
    }
    cleanup_test!(a_cleanup_failure_after_success_has_no_track, 0);
    cleanup_test!(a_cleanup_preserves_cancel, 1);
    cleanup_test!(a_cleanup_preserves_deadline, 2);
    cleanup_test!(a_cleanup_preserves_resource_error, 3);

    fn delete_access(path: &Path) -> std::io::Result<fs::File> {
        use windows::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        fs::OpenOptions::new()
            .access_mode(DELETE.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)
    }
    #[test]
    fn a_launch_pins_exe_script_and_both_parent_directories() {
        isolated(
            "a_launch_pins_exe_script_and_both_parent_directories",
            |outer| {
                let mut f = Fixture::new(outer);
                let install = outer.join("専用 installation");
                fs::create_dir(&install).unwrap();
                let copy = install.join("Praat.exe");
                fs::copy(&f.executable, &copy).unwrap();
                f.executable = copy;
                let work = f.root.join("A");
                for directory in [&install, &work] {
                    drop(delete_access(directory).expect("fixture DELETE access before pins"));
                }
                drop(
                    fs::OpenOptions::new()
                        .write(true)
                        .open(&f.executable)
                        .unwrap(),
                );
                let backend = f.backend("A");
                let wav_path = RefCell::new(None);
                let hits = Cell::new(0);
                let before = bits(&f.samples);
                let wav = |point, path: &Path| {
                    if matches!(point, WavTestPoint::WavWriterClosed) {
                        let script = path.parent().unwrap().join("pitch.praat");
                        drop(
                            fs::OpenOptions::new()
                                .write(true)
                                .open(&script)
                                .expect("un-pinned script must allow write open"),
                        );
                        *wav_path.borrow_mut() = Some(path.to_owned());
                    }
                    Ok(())
                };
                let hash = |point| {
                    if matches!(point, HashPoint::LaunchExe) && hits.replace(hits.get() + 1) == 0 {
                        let path = wav_path.borrow();
                        let script = path.as_ref().unwrap().parent().unwrap().join("pitch.praat");
                        for file in [&f.executable, &script] {
                            assert!(
                                fs::OpenOptions::new().write(true).open(file).is_err(),
                                "pinned file writable"
                            );
                            assert!(
                                fs::rename(file, file.with_extension("moved")).is_err(),
                                "pinned file renamed"
                            );
                        }
                        for directory in [&install, &work] {
                            assert!(
                                delete_access(directory).is_err(),
                                "directory DELETE share not pinned"
                            );
                            assert!(
                                fs::rename(directory, directory.with_extension("moved")).is_err(),
                                "pinned parent renamed"
                            );
                        }
                    }
                };
                let probe = PraatProbe {
                    wav: Some(&wav),
                    hash: &hash,
                    process: None,
                };
                pitch(
                    &backend
                        .extract_with_probe(
                            f.pcm(),
                            &AnalysisProfile::v1().pitch,
                            deadline(),
                            &CancellationToken::new(),
                            &probe,
                        )
                        .unwrap(),
                    2.0,
                );
                assert!(hits.get() > 0);
                assert_eq!(bits(&f.samples), before);
                f.clean();
                drop(backend);
                drop(
                    fs::OpenOptions::new()
                        .write(true)
                        .open(&f.executable)
                        .unwrap(),
                );
                let moved = f.executable.with_extension("moved");
                fs::rename(&f.executable, &moved).unwrap();
                fs::rename(moved, &f.executable).unwrap();
                for directory in [&install, &work] {
                    drop(delete_access(directory).expect("released parent DELETE access"));
                    let moved = directory.with_extension("moved");
                    fs::rename(directory, &moved).unwrap();
                    fs::rename(moved, directory).unwrap();
                }
                // The successful run removes its script. Recreate only the owned path for the
                // release control; this is a new file, not proof about a deleted file's identity.
                let wav = wav_path.into_inner().unwrap();
                let dir = wav.parent().unwrap();
                fs::create_dir(dir).unwrap();
                let script = dir.join("pitch.praat");
                fs::write(&script, include_bytes!("../../scripts/pitch.praat")).unwrap();
                drop(fs::OpenOptions::new().write(true).open(&script).unwrap());
                let moved = dir.join("moved.praat");
                fs::rename(&script, &moved).unwrap();
                fs::remove_dir_all(dir).unwrap();
                f.clean();
                assert!(!take_praat_cleanup_warning());
            },
        );
    }

    use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};
    use windows::Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            JobObjects::{
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            },
            Threading::WaitForSingleObject,
        },
    };
    fn raw(handle: BorrowedHandle<'_>) -> HANDLE {
        HANDLE(handle.as_raw_handle() as isize)
    }
    fn active(job: BorrowedHandle<'_>) -> u32 {
        let mut value = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                raw(job),
                JobObjectBasicAccountingInformation,
                (&mut value as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of_val(&value) as u32,
                None,
            )
        }
        .unwrap();
        value.ActiveProcesses
    }
    fn job_memory(job: BorrowedHandle<'_>) -> JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        let mut value = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                raw(job),
                JobObjectExtendedLimitInformation,
                (&mut value as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&value) as u32,
                None,
            )
        }
        .unwrap();
        value
    }
    fn memory_flags(limits: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION) {
        use windows::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        };
        let required = JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        assert_eq!(limits.BasicLimitInformation.LimitFlags & required, required);
    }
    fn long_pcm() -> Vec<f64> {
        (0..48000 * 60)
            .map(|i| 0.4 * (std::f64::consts::TAU * 200.0 * i as f64 / 48000.0).sin())
            .collect()
    }
    fn b_case(outer: &Path, poison: bool, cancel_it: bool) {
        let f = Fixture::new(outer);
        let backend = f.backend("A");
        let b = f.backend("B");
        let samples = long_pcm();
        let before = bits(&samples);
        let token = CancellationToken::new();
        let held: RefCell<Option<OwnedHandle>> = RefCell::new(None);
        let resumed = Cell::new(0);
        let stopped = Cell::new(0);
        let requested = Cell::new(None);
        let confirmed = Cell::new(None);
        let work_path = RefCell::new(None);
        let wav = |point, path: &Path| {
            if matches!(point, WavTestPoint::BeforeAnalysisRun) {
                *work_path.borrow_mut() = Some(path.to_owned());
            }
            Ok(())
        };
        let observe = |point: ProcPoint<'_>| {
            match point {
                ProcPoint::Resumed { process, job } => {
                    resumed.set(resumed.get() + 1);
                    assert_eq!(
                        unsafe { WaitForSingleObject(raw(process), 0) },
                        WAIT_TIMEOUT,
                        "UNVERIFIED: child not observed alive"
                    );
                    assert_eq!(active(job), 1);
                    *held.borrow_mut() = Some(process.try_clone_to_owned().unwrap());
                    let snapshot = ledger(&f.root);
                    let hits = Cell::new(0);
                    let hash = |_| hits.set(hits.get() + 1);
                    let wav = |_, _: &Path| {
                        hits.set(hits.get() + 1);
                        Ok(())
                    };
                    let probe = PraatProbe {
                        wav: Some(&wav),
                        hash: &hash,
                        process: None,
                    };
                    rejected(
                        b.extract_with_probe(
                            f.pcm(),
                            &AnalysisProfile::v1().pitch,
                            deadline(),
                            &CancellationToken::new(),
                            &probe,
                        ),
                        AnalysisErrorKind::ResourceLimit,
                    );
                    rejected(
                        PraatBackend::new_with_probe(
                            f.config("constructor"),
                            deadline(),
                            &CancellationToken::new(),
                            &probe,
                        ),
                        AnalysisErrorKind::ResourceLimit,
                    );
                    assert_eq!(hits.get(), 0);
                    assert!(ledger(&f.root) == snapshot);
                    assert_eq!(
                        unsafe { WaitForSingleObject(raw(process), 0) },
                        WAIT_TIMEOUT,
                        "UNVERIFIED: must still be alive immediately before cancellation"
                    );
                    if cancel_it {
                        requested.set(Some(Instant::now()));
                        token.cancel();
                    }
                }
                ProcPoint::Stopped {
                    process,
                    job,
                    output,
                } => {
                    stopped.set(stopped.get() + 1);
                    // First termination observation through the independently held process handle.
                    let handle = held.borrow();
                    let handle = handle.as_ref().unwrap();
                    assert_eq!(
                        unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle() as isize), 0) },
                        WAIT_OBJECT_0
                    );
                    confirmed.set(Some(Instant::now()));
                    assert_eq!(
                        unsafe { WaitForSingleObject(raw(process), 0) },
                        WAIT_OBJECT_0
                    );
                    assert_eq!(active(job), 0);
                    if !cancel_it {
                        let mut exit_code = u32::MAX;
                        unsafe {
                            windows::Win32::System::Threading::GetExitCodeProcess(
                                raw(process),
                                &mut exit_code,
                            )
                        }
                        .expect(
                            "normal completion must have an independently observable exit code",
                        );
                        assert_eq!(
                            exit_code, 0,
                            "reap injection must follow normal child completion"
                        );
                    }
                    if cancel_it || poison {
                        assert!(output.is_none(), "failed run must not publish output");
                    }
                }
            }
        };
        let process = ProcessProbe {
            observe: &observe,
            withhold_first_reap: poison,
        };
        let probe = PraatProbe {
            wav: Some(&wav),
            hash: &|_| {},
            process: Some(&process),
        };
        let result = backend.extract_with_probe(
            MonoPcm {
                samples: &samples,
                sample_rate: 48000,
            },
            &AnalysisProfile::v1().pitch,
            deadline(),
            &token,
            &probe,
        );
        let returned = Instant::now();
        rejected(
            result,
            if cancel_it {
                AnalysisErrorKind::Cancelled
            } else {
                AnalysisErrorKind::ResourceLimit
            },
        );
        assert_eq!(resumed.get(), 1);
        assert_eq!(stopped.get(), 1);
        assert_eq!(bits(&samples), before);
        if let Some(requested) = requested.get() {
            eprintln!(
                "cancel_to_stop_us={} stop_to_return_us={}",
                confirmed
                    .get()
                    .unwrap()
                    .duration_since(requested)
                    .as_micros(),
                returned
                    .duration_since(confirmed.get().unwrap())
                    .as_micros()
            );
        }
        let wav = work_path.into_inner().unwrap();
        if poison {
            assert!(wav.is_file() && wav.parent().unwrap().join("pitch.praat").is_file());
            assert!(
                delete_access(&f.root.join("A")).is_err(),
                "unconfirmed cleanup must protect parent"
            );
            let snapshot = ledger(&f.root);
            let hits = Cell::new(0);
            let hash = |_| hits.set(hits.get() + 1);
            let wav_hook = |_, _: &Path| {
                hits.set(hits.get() + 1);
                Ok(())
            };
            let probe = PraatProbe {
                wav: Some(&wav_hook),
                hash: &hash,
                process: None,
            };
            for _ in 0..2 {
                rejected(
                    b.extract_with_probe(
                        f.pcm(),
                        &AnalysisProfile::v1().pitch,
                        deadline(),
                        &CancellationToken::new(),
                        &probe,
                    ),
                    AnalysisErrorKind::ResourceLimit,
                );
                rejected(
                    PraatBackend::new_with_probe(
                        f.config("constructor"),
                        deadline(),
                        &CancellationToken::new(),
                        &probe,
                    ),
                    AnalysisErrorKind::ResourceLimit,
                );
            }
            assert_eq!(hits.get(), 0);
            assert!(ledger(&f.root) == snapshot);
            assert!(take_praat_cleanup_warning());
            assert!(!take_praat_cleanup_warning());
            // Compare preservation after excluding precisely this operation's retained directory.
            let retained = wav.parent().unwrap().strip_prefix(&f.root).unwrap();
            let mut preserved = ledger(&f.root);
            preserved.retain(|path, _| !path.starts_with(retained));
            assert!(preserved == f.initial); // Outer removes retained data after process termination.
        } else {
            assert!(!wav.exists() && !wav.parent().unwrap().exists());
            f.clean();
            assert!(!take_praat_cleanup_warning());
            f.retry(&b);
        }
    }
    #[test]
    fn b_live_cancel_reaps_and_releases() {
        isolated("b_live_cancel_reaps_and_releases", |root| {
            b_case(root, false, true)
        });
    }
    #[test]
    fn b_unconfirmed_normal_reap_retains_lease() {
        isolated("b_unconfirmed_normal_reap_retains_lease", |root| {
            b_case(root, true, false)
        });
    }
    #[test]
    fn b_unconfirmed_cancel_reap_preserves_cancel_and_lease() {
        isolated(
            "b_unconfirmed_cancel_reap_preserves_cancel_and_lease",
            |root| b_case(root, true, true),
        );
    }

    // Same ABI and scope as the existing backup export fixture, no dependency change.
    fn peak_working_set(process: HANDLE) -> usize {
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
        #[link(name = "psapi")]
        extern "system" {
            fn GetProcessMemoryInfo(
                process: *mut std::ffi::c_void,
                counters: *mut Counters,
                size: u32,
            ) -> i32;
        }
        let mut counters = Counters::default();
        let size = std::mem::size_of::<Counters>() as u32;
        counters.cb = size;
        assert_ne!(
            unsafe { GetProcessMemoryInfo(process.0 as *mut _, &mut counters, size) },
            0,
            "MISSING final physical-memory observation"
        );
        assert!(
            counters.peak_working > 0,
            "MISSING zero physical-memory observation"
        );
        counters.peak_working
    }
    #[test]
    fn c_maximum_input_measures_real_resources_and_cleanup() {
        isolated(
            "c_maximum_input_measures_real_resources_and_cleanup",
            |outer| {
                let f = Fixture::new(outer);
                let samples = long_pcm();
                let input = bits(&samples);
                let until = deadline();
                let start = Instant::now();
                let phase = Cell::new("version");
                let resumed = Cell::new(0);
                let stopped = Cell::new(0);
                let child_peak = Cell::new(0);
                let wav_path = RefCell::new(None);
                let maximum_logical = Cell::new(0u64);
                let inventory_points = Cell::new(0usize);
                let inventory = |label: &str, wav: &Path| {
                    let expected = ["written", "prelaunch", "resumed", "stopped"];
                    let index = inventory_points.get();
                    assert_eq!(
                        expected.get(index).copied(),
                        Some(label),
                        "file observations must occur once each in contract order"
                    );
                    inventory_points.set(index + 1);
                    let mut files = BTreeMap::new();
                    for entry in fs::read_dir(wav.parent().unwrap()).unwrap() {
                        let entry = entry.unwrap();
                        assert!(entry.file_type().unwrap().is_file());
                        files.insert(
                            entry.file_name().to_string_lossy().into_owned(),
                            entry.metadata().unwrap().len(),
                        );
                    }
                    assert_eq!(
                        files,
                        BTreeMap::from([
                            ("mono.wav".into(), 23_040_058),
                            ("pitch.praat".into(), 570)
                        ])
                    );
                    let total = files.values().sum();
                    maximum_logical.set(maximum_logical.get().max(total));
                    eprintln!("logical_files point={label} files={files:?} total_bytes={total}");
                };
                let wav = |point, path: &Path| {
                    if matches!(
                        point,
                        WavTestPoint::WavWriterClosed | WavTestPoint::BeforeAnalysisRun
                    ) {
                        inventory(
                            if matches!(point, WavTestPoint::WavWriterClosed) {
                                "written"
                            } else {
                                "prelaunch"
                            },
                            path,
                        );
                        *wav_path.borrow_mut() = Some(path.to_owned());
                    }
                    Ok(())
                };
                let observe = |point: ProcPoint<'_>| match point {
                    ProcPoint::Resumed { process, job } => {
                        resumed.set(resumed.get() + 1);
                        let limits = job_memory(job);
                        memory_flags(&limits);
                        assert_eq!(limits.ProcessMemoryLimit, 536_870_912);
                        assert_eq!(limits.JobMemoryLimit, 536_870_912);
                        let peak = peak_working_set(raw(process));
                        child_peak.set(peak);
                        eprintln!(
                            "phase={} point=resumed child_peak_working_bytes={peak}",
                            phase.get()
                        );
                        if let Some(wav) = wav_path.borrow().as_ref() {
                            inventory("resumed", wav);
                        }
                    }
                    ProcPoint::Stopped {
                        process,
                        job,
                        output,
                    } => {
                        stopped.set(stopped.get() + 1);
                        assert_eq!(active(job), 0);
                        assert_eq!(
                            unsafe { WaitForSingleObject(raw(process), 0) },
                            WAIT_OBJECT_0
                        );
                        let output = output.expect("normal run must expose collected output");
                        assert_eq!(output.exit_code, 0);
                        assert!(output.stdout.len() <= 1_048_576);
                        assert!(output.stderr.is_empty());
                        let limits = job_memory(job);
                        assert!((1..=536_870_912).contains(&limits.PeakProcessMemoryUsed));
                        assert!((1..=536_870_912).contains(&limits.PeakJobMemoryUsed));
                        assert_eq!(limits.PeakJobMemoryUsed, output.peak_job_bytes);
                        let final_peak = peak_working_set(raw(process));
                        assert!(final_peak >= child_peak.get());
                        eprintln!("phase={} point=stopped peak_process_commit_bytes={} peak_job_commit_bytes={} child_peak_working_bytes={} stdout_bytes={} stderr_bytes={}", phase.get(), limits.PeakProcessMemoryUsed, limits.PeakJobMemoryUsed, final_peak, output.stdout.len(), output.stderr.len());
                        if let Some(wav) = wav_path.borrow().as_ref() {
                            inventory("stopped", wav);
                        }
                    }
                };
                let process = ProcessProbe {
                    observe: &observe,
                    withhold_first_reap: false,
                };
                let probe = PraatProbe {
                    wav: Some(&wav),
                    hash: &|_| {},
                    process: Some(&process),
                };
                let backend = PraatBackend::new_with_probe(
                    f.config("A"),
                    until,
                    &CancellationToken::new(),
                    &probe,
                )
                .unwrap();
                let version_done = Instant::now();
                phase.set("analysis");
                let track = backend
                    .extract_with_probe(
                        MonoPcm {
                            samples: &samples,
                            sample_rate: 48000,
                        },
                        &AnalysisProfile::v1().pitch,
                        until,
                        &CancellationToken::new(),
                        &probe,
                    )
                    .unwrap();
                let done = Instant::now();
                let parent_peak = peak_working_set(unsafe {
                    windows::Win32::System::Threading::GetCurrentProcess()
                });
                pitch(&track, 60.0);
                assert_eq!(bits(&samples), input);
                assert_eq!(resumed.get(), 2);
                assert_eq!(stopped.get(), 2);
                assert_eq!(inventory_points.get(), 4);
                assert_eq!(maximum_logical.get(), 23_040_628);
                assert!(maximum_logical.get() <= 64 * 1024 * 1024);
                assert!(done < until);
                let wav = wav_path.into_inner().unwrap();
                assert!(!wav.exists() && !wav.parent().unwrap().exists());
                f.clean();
                assert!(!take_praat_cleanup_warning());
                eprintln!("version_ms={} analysis_and_cleanup_ms={} common_ms={} parent_whole_test_peak_working_bytes={parent_peak}; logical bytes are not physical disk allocation; unsampled transient files unverified", version_done.duration_since(start).as_millis(), done.duration_since(version_done).as_millis(), done.duration_since(start).as_millis());
            },
        );
    }

    #[test]
    fn d_two_individually_valid_allocations_share_one_job_cap() {
        isolated(
            "d_two_individually_valid_allocations_share_one_job_cap",
            |outer| {
                use crate::process::{supervise_observed, ProcessLimits, ProcessSpec};
                let executable = std::env::current_exe()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("acoustic-test-child.exe");
                assert!(
                    executable.is_file(),
                    "UNVERIFIED fixture: build acoustic-test-child first"
                );
                let sentinel = outer.join("別所有データ");
                fs::create_dir(&sentinel).unwrap();
                fs::write(sentinel.join("original.bin"), SENTINEL).unwrap();
                let original = ledger(&sentinel);
                for (name, pair) in [("single-one", false), ("single-two", false), ("pair", true)] {
                    let root = outer.join(name);
                    fs::create_dir(&root).unwrap();
                    let stopped = Cell::new(0);
                    let resumed = Cell::new(0);
                    let observe = |point: ProcPoint<'_>| match point {
                        ProcPoint::Resumed { job, .. } => {
                            resumed.set(resumed.get() + 1);
                            let limits = job_memory(job);
                            memory_flags(&limits);
                            assert_eq!(limits.ProcessMemoryLimit, 32 * 1024 * 1024);
                            assert_eq!(limits.JobMemoryLimit, 32 * 1024 * 1024);
                        }
                        ProcPoint::Stopped { process, job, .. } => {
                            stopped.set(stopped.get() + 1);
                            assert_eq!(active(job), 0);
                            assert_eq!(
                                unsafe { WaitForSingleObject(raw(process), 0) },
                                WAIT_OBJECT_0
                            );
                        }
                    };
                    let probe = ProcessProbe {
                        observe: &observe,
                        withhold_first_reap: false,
                    };
                    let result = supervise_observed(
                        &ProcessSpec {
                            executable: executable.clone(),
                            args: vec![
                                "stage3-memory-tree".into(),
                                root.clone().into_os_string(),
                                (if pair { "pair" } else { "single" }).into(),
                            ],
                            cwd: root.clone(),
                        },
                        &ProcessLimits {
                            stdout_bytes: 1_048_576,
                            stderr_bytes: 65_536,
                            memory_bytes: 32 * 1024 * 1024,
                        },
                        Instant::now() + Duration::from_secs(10),
                        &CancellationToken::new(),
                        &probe,
                    );
                    assert!(
                        !crate::process::reap_unconfirmed(),
                        "MemoryLimit must not hide a failed stop/reap"
                    );
                    assert_eq!(resumed.get(), 1);
                    assert_eq!(stopped.get(), 1);
                    if !pair {
                        let output = result.as_ref().unwrap_or_else(|error| {
                            panic!("UNVERIFIED individual allocation fixture: case={name} error={error:?}")
                        });
                        assert_eq!(
                            output.exit_code,
                            0,
                            "UNVERIFIED individual allocation fixture: case={name} stderr={}",
                            String::from_utf8_lossy(&output.stderr)
                        );
                    }
                    let one = root.join("one");
                    assert_eq!(fs::read(one.join("requested.notice")).unwrap(), b"18874368");
                    assert_eq!(fs::read(one.join("held.notice")).unwrap(), b"18874368");
                    assert!(!one.join("denied.notice").exists());
                    assert!(one.join("identity.notice").is_file());
                    if pair {
                        let two = root.join("two");
                        assert!(
                            two.join("identity.notice").is_file(),
                            "both actual processes must have started"
                        );
                        assert_eq!(
                            fs::read(two.join("requested.notice"))
                                .expect("UNREACHED second allocation request"),
                            b"18874368"
                        );
                        assert!(
                            !two.join("held.notice").exists(),
                            "simultaneous successful allocations exceeded aggregate cap"
                        );
                        assert!(!root.join("simultaneous-success.notice").exists());
                        match result {
                            Err(error) => {
                                assert_eq!(error.kind, AnalysisErrorKind::ResourceLimit);
                                assert_eq!(error.reason, ProcessFailureReason::MemoryLimit);
                            }
                            Ok(output) => {
                                assert_eq!(
                                    fs::read(two.join("denied.notice")).unwrap(),
                                    b"18874368"
                                );
                                assert!(root.join("aggregate-denied.notice").is_file());
                                assert!(root.join("tree-complete.notice").is_file());
                                let classified = classify_output(&output)
                                    .expect_err("actual allocation rejection must classify as OOM");
                                assert_eq!(classified.kind, AnalysisErrorKind::ResourceLimit);
                                assert_eq!(classified.reason, ProcessFailureReason::MemoryLimit);
                            }
                        }
                    } else {
                        let output = result
                            .expect("individual 18 MiB control must succeed in same 32 MiB Job");
                        assert_eq!(output.exit_code, 0);
                        assert!(output.stderr.is_empty());
                        assert!(!output.memory_limit_observed);
                        assert!(root.join("tree-complete.notice").is_file());
                        assert!(one.join("released.notice").is_file());
                    }
                    assert!(ledger(&sentinel) == original);
                    eprintln!("D case={name} active_after_stop=0 requested_bytes_per_grandchild=18874368 job_cap_bytes=33554432");
                }
            },
        );
    }
}
