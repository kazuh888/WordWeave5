use crate::audio_backend::{self, checkpoint, DecodeJob, DecoderTrace};
use crate::{error::err, ErrorCode, SafeError, MAX_AUDIO_BYTES, MAX_REFERENCE_SCALARS};
use std::{io::Read, ops::Range, path::Path, sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioFormat {
    Wav,
    Mp3,
    Aac,
    Amr,
    ThreeGp,
}
impl AudioFormat {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Amr => "amr",
            Self::ThreeGp => "3gp",
        }
    }
}
#[derive(Clone)]
pub struct ReferenceText(String);
impl ReferenceText {
    pub fn new(text: String) -> Result<Self, SafeError> {
        if text.trim().is_empty() || text.chars().count() > MAX_REFERENCE_SCALARS {
            return Err(err(ErrorCode::InvalidReference));
        }
        Ok(Self(text))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct AudioInfo {
    pub byte_len: usize,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
    pub duration_seconds: f64,
}
#[derive(Clone)]
pub struct AudioInput {
    bytes: Arc<[u8]>,
    info: AudioInfo,
    format: AudioFormat,
    playback_wav: Arc<[u8]>,
}
enum Pcm {
    WaveData(Range<usize>),
    Decoded(Vec<u8>),
}
impl std::fmt::Debug for AudioInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioInput")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}
impl AudioInput {
    /// Version of this decoder crate, independent of external tool versions.
    pub const DECODER_VERSION: &'static str = env!("CARGO_PKG_VERSION");

    pub fn parse(bytes: Vec<u8>) -> Result<Self, SafeError> {
        Self::check_size(&bytes)?;
        let (info, _) = Self::wave_info(&bytes)?;
        Ok(Self::wave_input(bytes, info))
    }
    fn wave_input(bytes: Vec<u8>, info: AudioInfo) -> Self {
        let bytes: Arc<[u8]> = bytes.into();
        Self {
            playback_wav: bytes.clone(),
            bytes,
            info,
            format: AudioFormat::Wav,
        }
    }
    fn check_size(bytes: &[u8]) -> Result<(), SafeError> {
        if bytes.len() > MAX_AUDIO_BYTES {
            return Err(err(ErrorCode::AudioTooLarge));
        }
        if bytes.is_empty() {
            return Err(err(ErrorCode::AudioEmpty));
        }
        Ok(())
    }
    fn wave_info(bytes: &[u8]) -> Result<(AudioInfo, Range<usize>), SafeError> {
        let corrupt = || err(ErrorCode::AudioCorrupt);
        if bytes.len() < 12
            || &bytes[..4] != b"RIFF"
            || &bytes[8..12] != b"WAVE"
            || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize != bytes.len() - 8
        {
            return Err(corrupt());
        }
        let mut pos = 12usize;
        let mut format = None;
        let mut data = None;
        while pos < bytes.len() {
            if bytes.len() - pos < 8 {
                return Err(corrupt());
            }
            let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let start = pos + 8;
            let end = start.checked_add(size).ok_or_else(corrupt)?;
            let next = end.checked_add(size % 2).ok_or_else(corrupt)?;
            if next > bytes.len() {
                return Err(corrupt());
            }
            match &bytes[pos..pos + 4] {
                b"fmt " => {
                    if format.is_some() || size < 16 {
                        return Err(corrupt());
                    }
                    format = Some(&bytes[start..end]);
                }
                b"data" => {
                    if data.is_some() {
                        return Err(corrupt());
                    }
                    data = Some(start..end);
                }
                _ => {}
            }
            pos = next;
        }
        let fmt = format.ok_or_else(corrupt)?;
        let data = data.ok_or_else(corrupt)?;
        let size = data.len();
        let u16at = |i| u16::from_le_bytes(fmt[i..i + 2].try_into().unwrap());
        let u32at = |i| u32::from_le_bytes(fmt[i..i + 4].try_into().unwrap());
        let channels = u16at(2);
        let rate = u32at(4);
        if u16at(0) != 1
            || u16at(14) != 16
            || !(1..=2).contains(&channels)
            || !(8000..=48000).contains(&rate)
        {
            return Err(err(ErrorCode::AudioUnsupported));
        }
        let align = channels * 2;
        if u16at(12) != align
            || u32at(8) != rate * u32::from(align)
            || size % usize::from(align) != 0
        {
            return Err(corrupt());
        }
        let frames = (size / usize::from(align)) as u64;
        if frames == 0 {
            return Err(err(ErrorCode::AudioEmpty));
        }
        if frames > u64::from(rate) * 60 {
            return Err(err(ErrorCode::AudioTooLong));
        }
        let info = AudioInfo {
            byte_len: bytes.len(),
            sample_rate: rate,
            channels,
            frames,
            duration_seconds: frames as f64 / rate as f64,
        };
        Ok((info, data))
    }
    /// Validate original bytes and decode a separate PCM preview. Run off the UI thread.
    pub fn decode(bytes: Vec<u8>, cancel: &CancellationToken) -> Result<Self, SafeError> {
        Self::decode_tracked(bytes, cancel, &mut DecoderTrace::default())
    }
    fn decode_tracked(
        bytes: Vec<u8>,
        cancel: &CancellationToken,
        trace: &mut DecoderTrace,
    ) -> Result<Self, SafeError> {
        let (info, format, pcm) = Self::decode_parts(&bytes, cancel, trace, None)?;
        let Pcm::Decoded(pcm) = pcm else {
            return Ok(Self::wave_input(bytes, info));
        };
        let playback_wav = pcm_wav(&pcm, info.sample_rate, info.channels).into();
        Ok(Self {
            bytes: bytes.into(),
            info,
            format,
            playback_wav,
        })
    }

    /// Decode a saved snapshot off the UI thread. The two status flags report
    /// confirmed child termination and a job-local cleanup warning, even on error.
    pub fn decode_observed(
        bytes: Vec<u8>,
        cancel: &CancellationToken,
        deadline: Instant,
        work_root: &Path,
        buffer_budget: usize,
        allow_copy: &mut dyn FnMut(u64) -> bool,
    ) -> (
        Result<(AudioInfo, &'static str, Vec<u8>), SafeError>,
        bool,
        bool,
    ) {
        Self::decode_saved(
            bytes,
            cancel,
            deadline,
            work_root,
            buffer_budget,
            allow_copy,
            |mut bytes, info, format, pcm, _| {
                let pcm = match pcm {
                    Pcm::WaveData(range) => {
                        let len = range.len();
                        bytes.copy_within(range, 0);
                        bytes.truncate(len);
                        #[cfg(test)]
                        audio_backend::history_decode::point(
                            audio_backend::history_decode::Point::Riff,
                        );
                        bytes
                    }
                    Pcm::Decoded(pcm) => pcm,
                };
                Ok((info, format.wire(), pcm))
            },
        )
    }

    /// Validate the saved original for sending and build its playback preview.
    /// As in `decode_observed`, the flags report confirmed child termination
    /// and a job-local cleanup warning, including when assembly fails.
    pub fn decode_for_saved_evaluation(
        bytes: Vec<u8>,
        cancel: &CancellationToken,
        deadline: Instant,
        work_root: &Path,
        buffer_budget: usize,
        allow_copy: &mut dyn FnMut(u64) -> bool,
    ) -> (Result<Self, SafeError>, bool, bool) {
        Self::decode_saved(
            bytes,
            cancel,
            deadline,
            work_root,
            buffer_budget,
            allow_copy,
            |bytes, info, format, pcm, budget| {
                Self::assemble_saved(bytes, info, format, pcm, budget, cancel, deadline)
            },
        )
    }

    fn decode_saved<T>(
        bytes: Vec<u8>,
        cancel: &CancellationToken,
        deadline: Instant,
        work_root: &Path,
        buffer_budget: usize,
        allow_copy: &mut dyn FnMut(u64) -> bool,
        finish: impl FnOnce(Vec<u8>, AudioInfo, AudioFormat, Pcm, usize) -> Result<T, SafeError>,
    ) -> (Result<T, SafeError>, bool, bool) {
        let mut trace = DecoderTrace::default();
        let mut cleanup_warning = false;
        let result = (|| {
            checkpoint(cancel, Some(deadline))?;
            let budget = buffer_budget.min(64 * 1024 * 1024);
            let remaining = budget
                .checked_sub(bytes.capacity())
                .ok_or_else(|| err(ErrorCode::AudioTooLarge))?;
            let job = DecodeJob {
                deadline,
                work_root,
                remaining,
                allow_copy,
                cleanup_warning: &mut cleanup_warning,
            };
            let (info, format, pcm) = Self::decode_parts(&bytes, cancel, &mut trace, Some(job))?;
            let output = finish(bytes, info, format, pcm, budget)?;
            checkpoint(cancel, Some(deadline))?;
            Ok(output)
        })();
        (result, trace.stopped(), cleanup_warning)
    }

    fn assemble_saved(
        bytes: Vec<u8>,
        info: AudioInfo,
        format: AudioFormat,
        pcm: Pcm,
        budget: usize,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Self, SafeError> {
        #[cfg(test)]
        use audio_backend::history_decode::{point, Point};

        // The original Arc stays live throughout. Charge both sides of each
        // copy before allocating, then release the source before the next copy.
        let remaining = budget
            .checked_sub(bytes.len())
            .ok_or_else(|| err(ErrorCode::AudioTooLarge))?;
        let check_pair = |a: usize, b: usize| {
            if a.checked_add(b).is_none_or(|total| total > remaining) {
                Err(err(ErrorCode::AudioTooLarge))
            } else {
                Ok(())
            }
        };
        let pcm_capacity = match &pcm {
            Pcm::WaveData(_) => 0,
            Pcm::Decoded(data) => data.capacity(),
        };
        check_pair(bytes.capacity(), pcm_capacity)?;
        let original: Arc<[u8]> = Arc::from(bytes.as_slice());
        #[cfg(test)]
        point(Point::SavedAssemblyCapacity {
            input: bytes.capacity(),
            pcm: pcm_capacity,
            wav: 0,
            input_arc: original.len(),
            wav_arc: 0,
            scratch: 0,
        });
        drop(bytes);
        checkpoint(cancel, Some(deadline))?;
        let playback_wav = match pcm {
            Pcm::WaveData(_) => {
                #[cfg(test)]
                point(Point::Riff);
                original.clone()
            }
            Pcm::Decoded(pcm) => {
                let wav_len = pcm
                    .len()
                    .checked_add(PCM_WAV_HEADER)
                    .ok_or_else(|| err(ErrorCode::AudioTooLarge))?;
                check_pair(pcm.capacity(), wav_len)?;
                let wav = pcm_wav(&pcm, info.sample_rate, info.channels);
                #[cfg(test)]
                point(Point::SavedAssemblyCapacity {
                    input: 0,
                    pcm: pcm.capacity(),
                    wav: wav.capacity(),
                    input_arc: original.len(),
                    wav_arc: 0,
                    scratch: 0,
                });
                drop(pcm);
                checkpoint(cancel, Some(deadline))?;
                check_pair(wav.capacity(), wav.len())?;
                let playback: Arc<[u8]> = Arc::from(wav.as_slice());
                #[cfg(test)]
                point(Point::SavedAssemblyCapacity {
                    input: 0,
                    pcm: 0,
                    wav: wav.capacity(),
                    input_arc: original.len(),
                    wav_arc: playback.len(),
                    scratch: 0,
                });
                drop(wav);
                playback
            }
        };
        Ok(Self {
            bytes: original,
            info,
            format,
            playback_wav,
        })
    }

    fn decode_parts(
        bytes: &[u8],
        cancel: &CancellationToken,
        trace: &mut DecoderTrace,
        job: Option<DecodeJob<'_>>,
    ) -> Result<(AudioInfo, AudioFormat, Pcm), SafeError> {
        let deadline = job.as_ref().map(|job| job.deadline);
        checkpoint(cancel, deadline)?;
        Self::check_size(bytes)?;
        if bytes.starts_with(b"RIFF") {
            let (info, range) = Self::wave_info(bytes)?;
            checkpoint(cancel, deadline)?;
            return Ok((info, AudioFormat::Wav, Pcm::WaveData(range)));
        }
        let format = crate::audio_parser::validate(bytes)?;
        let (pcm, rate, channels) = audio_backend::decode(bytes, format, cancel, trace, job)?;
        checkpoint(cancel, deadline)?;
        let frames = (pcm.len() / (usize::from(channels) * 2)) as u64;
        let info = AudioInfo {
            byte_len: bytes.len(),
            sample_rate: rate,
            channels,
            frames,
            duration_seconds: frames as f64 / rate as f64,
        };
        Ok((info, format, Pcm::Decoded(pcm)))
    }
    pub fn playback_wav(&self) -> &[u8] {
        &self.playback_wav
    }
    pub fn wire_format(&self) -> &'static str {
        self.format.wire()
    }
    pub fn info(&self) -> &AudioInfo {
        &self.info
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}
pub(crate) fn check_cancel(cancel: &CancellationToken) -> Result<(), SafeError> {
    if cancel.is_cancelled() {
        Err(err(ErrorCode::Cancelled))
    } else {
        Ok(())
    }
}
const PCM_WAV_HEADER: usize = 44;
fn pcm_wav(pcm: &[u8], rate: u32, channels: u16) -> Vec<u8> {
    let mut wav = Vec::with_capacity(pcm.len() + PCM_WAV_HEADER);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(pcm.len() as u32 + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0");
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    wav.extend_from_slice(&(channels * 2).to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}
pub fn read_audio(path: &Path, cancel: &CancellationToken) -> Result<AudioInput, SafeError> {
    read_audio_tracked(
        path,
        cancel,
        &mut crate::audio_backend::DecoderTrace::default(),
    )
}
pub(crate) fn read_audio_tracked(
    path: &Path,
    cancel: &CancellationToken,
    trace: &mut crate::audio_backend::DecoderTrace,
) -> Result<AudioInput, SafeError> {
    check_cancel(cancel)?;
    let mut file = std::fs::File::open(path).map_err(|_| err(ErrorCode::AudioIo))?;
    let metadata = file.metadata().map_err(|_| err(ErrorCode::AudioIo))?;
    if !metadata.is_file() {
        return Err(err(ErrorCode::AudioIo));
    }
    if metadata.len() > MAX_AUDIO_BYTES as u64 {
        return Err(err(ErrorCode::AudioTooLarge));
    }
    let mut bytes = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        check_cancel(cancel)?;
        let available = chunk.len().min(MAX_AUDIO_BYTES + 1 - bytes.len());
        let n = file
            .read(&mut chunk[..available])
            .map_err(|_| err(ErrorCode::AudioIo))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() > MAX_AUDIO_BYTES {
            return Err(err(ErrorCode::AudioTooLarge));
        }
    }
    AudioInput::decode_tracked(bytes, cancel, trace)
}
pub fn read_wav(path: &Path) -> Result<AudioInput, SafeError> {
    let f = std::fs::File::open(path).map_err(|_| err(ErrorCode::AudioIo))?;
    if f.metadata().map_err(|_| err(ErrorCode::AudioIo))?.len() > MAX_AUDIO_BYTES as u64 {
        return Err(err(ErrorCode::AudioTooLarge));
    }
    let mut bytes = Vec::new();
    f.take(MAX_AUDIO_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| err(ErrorCode::AudioIo))?;
    AudioInput::parse(bytes)
}
