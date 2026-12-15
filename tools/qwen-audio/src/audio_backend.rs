use crate::{
    audio::{check_cancel, AudioFormat},
    error::err,
    ErrorCode, SafeError,
};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

static CLEANUP_WARNING: AtomicBool = AtomicBool::new(false);
pub fn take_audio_cleanup_warning() -> bool {
    CLEANUP_WARNING.swap(false, Ordering::AcqRel)
}

#[cfg(test)]
#[path = "../tests/internal/history_decode.rs"]
pub(crate) mod history_decode;

const PROBE_LIMIT: usize = 64 * 1024;
const PIPE_CHUNK: usize = 8192;
const AUDIT_CHUNK: usize = 4096;

pub(crate) struct DecodeJob<'a> {
    pub(crate) deadline: Instant,
    pub(crate) work_root: &'a Path,
    // The caller has already charged the transferred snapshot's capacity.
    pub(crate) remaining: usize,
    pub(crate) allow_copy: &'a mut dyn FnMut(u64) -> bool,
    pub(crate) cleanup_warning: &'a mut bool,
}

pub(crate) fn checkpoint(
    cancel: &CancellationToken,
    deadline: Option<Instant>,
) -> Result<(), SafeError> {
    check_cancel(cancel)?;
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(err(ErrorCode::AudioDecodeTimeout));
    }
    Ok(())
}

struct Backend {
    probe: PathBuf,
    decode: PathBuf,
}
impl Backend {
    fn discover() -> Result<Self, SafeError> {
        #[cfg(test)]
        if let Some((probe, decode)) = history_decode::backend() {
            return Ok(Self { probe, decode });
        }
        let mut directories = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                directories.push(parent.join("media-tools"));
            }
        }
        if let Some(path) = std::env::var_os("PATH") {
            directories.extend(std::env::split_paths(&path).filter(|p| p.is_absolute()));
        }
        Self::in_directories(directories)
    }
    fn in_directories(directories: impl IntoIterator<Item = PathBuf>) -> Result<Self, SafeError> {
        for directory in directories {
            if !directory.is_absolute() {
                continue;
            }
            let suffix = std::env::consts::EXE_SUFFIX;
            let probe = directory.join(format!("ffprobe{suffix}"));
            let decode = directory.join(format!("ffmpeg{suffix}"));
            if probe.is_file() && decode.is_file() {
                return Ok(Self { probe, decode });
            }
        }
        Err(err(ErrorCode::AudioBackendUnavailable))
    }
}

struct Input<'a> {
    bytes: &'a [u8],
    path: Option<PathBuf>,
    format: AudioFormat,
}
impl Input<'_> {
    fn arguments(&self) -> Vec<OsString> {
        let demux = match self.format {
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Aac => "aac",
            AudioFormat::Amr => "amr",
            AudioFormat::ThreeGp => "mov",
            AudioFormat::Wav => unreachable!(),
        };
        let mut args: Vec<OsString> = [
            "-protocol_whitelist",
            if self.path.is_some() {
                "file,pipe"
            } else {
                "pipe"
            },
            "-f",
            demux,
        ]
        .iter()
        .map(OsString::from)
        .collect();
        if self.path.is_some() {
            args.extend(
                ["-enable_drefs", "0", "-use_absolute_path", "0"]
                    .iter()
                    .map(OsString::from),
            );
        }
        args.push("-i".into());
        args.push(
            self.path
                .as_ref()
                .map(|p| p.as_os_str().to_owned())
                .unwrap_or_else(|| "pipe:0".into()),
        );
        args
    }
}

// One worker owns the trace. Probe and decode children are strictly sequential.
#[derive(Default)]
pub(crate) struct DecoderTrace {
    spawn_count: u64,
    wait_count: u64,
    lost: bool,
}
impl DecoderTrace {
    pub(crate) fn spawned(&mut self) {
        if self.spawn_count != self.wait_count {
            self.lost = true;
        }
        match self.spawn_count.checked_add(1) {
            Some(n) => self.spawn_count = n,
            None => self.lost = true,
        }
    }
    pub(crate) fn waited(&mut self, success: bool) {
        if !success || self.wait_count >= self.spawn_count {
            self.lost = true;
            return;
        }
        self.wait_count += 1;
    }
    pub(crate) fn stopped(&self) -> bool {
        !self.lost && self.spawn_count == self.wait_count
    }
}

pub(crate) fn decode(
    bytes: &[u8],
    format: AudioFormat,
    cancel: &CancellationToken,
    trace: &mut DecoderTrace,
    job: Option<DecodeJob<'_>>,
) -> Result<(Vec<u8>, u32, u16), SafeError> {
    let outer = job.as_ref().map(|job| job.deadline);
    let remaining = job.as_ref().map_or(usize::MAX, |job| job.remaining);
    checkpoint(cancel, outer)?;
    let backend = Backend::discover()?;
    checkpoint(cancel, outer)?;
    if format == AudioFormat::ThreeGp {
        if let Some(job) = job {
            return decode_job_copy(&backend, bytes, cancel, trace, job);
        }
        let temporary = tempfile::Builder::new()
            .prefix("wordweave-audio-")
            .tempdir()
            .map_err(|_| err(ErrorCode::AudioIo))?;
        let path = temporary.path().join("input.3gp");
        let result = (|| {
            check_cancel(cancel)?;
            // No user path reaches the subprocess. Both invocations use this immutable copy.
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|_| err(ErrorCode::AudioIo))?;
            file.write_all(bytes).map_err(|_| err(ErrorCode::AudioIo))?;
            drop(file);
            decode_input(
                &backend,
                &Input {
                    bytes,
                    path: Some(path),
                    format,
                },
                cancel,
                trace,
                outer,
                remaining,
            )
        })();
        if !trace.stopped() {
            let _ = temporary.keep();
            CLEANUP_WARNING.store(true, Ordering::Release);
            return Err(err(ErrorCode::AudioDecodeFailed));
        }
        finish_cleanup(result, || temporary.close(), &CLEANUP_WARNING)
    } else {
        decode_input(
            &backend,
            &Input {
                bytes,
                path: None,
                format,
            },
            cancel,
            trace,
            outer,
            remaining,
        )
    }
}

fn audio_io(_: std::io::Error) -> SafeError {
    err(ErrorCode::AudioIo)
}

// Pin each directory before descending into it. On Windows even rename of
// an ancestor is denied while the handles are live (no FILE_SHARE_DELETE).
fn pin_work(path: &Path) -> Result<Vec<File>, SafeError> {
    if !path.is_absolute() {
        return Err(err(ErrorCode::AudioIo));
    }
    let mut pins = Vec::new();
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        match component {
            Component::Prefix(_) => continue,
            Component::RootDir | Component::Normal(_) => {}
            _ => return Err(err(ErrorCode::AudioIo)),
        }
        pins.push(pin_directory(&current)?);
    }
    Ok(pins)
}

fn pin_directory(path: &Path) -> Result<File, SafeError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        options
            .share_mode(3)
            .custom_flags(0x0200_0000 | 0x0020_0000);
    }
    let pin = options.open(path).map_err(audio_io)?;
    check_pin(path, &pin, true)?;
    Ok(pin)
}

fn check_work(path: &Path, pins: &[File]) -> Result<(), SafeError> {
    let mut ancestors = path.ancestors();
    for pin in pins.iter().rev() {
        let parent = ancestors.next().ok_or_else(|| err(ErrorCode::AudioIo))?;
        check_pin(parent, pin, true)?;
    }
    Ok(())
}

fn check_pin(path: &Path, pin: &File, directory: bool) -> Result<(), SafeError> {
    let named = fs::symlink_metadata(path).map_err(audio_io)?;
    let held = pin.metadata().map_err(audio_io)?;
    for meta in [&named, &held] {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(err(ErrorCode::AudioIo));
            }
        }
        let expected = if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if meta.file_type().is_symlink() || !expected {
            return Err(err(ErrorCode::AudioIo));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
            return Err(err(ErrorCode::AudioIo));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn remove_owned(path: &Path, pin: File, directory: bool) -> Result<(), SafeError> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};

    #[repr(C)]
    #[derive(Default, PartialEq, Eq)]
    struct FileId {
        volume: u64,
        id: [u8; 16],
    }
    const _: () = assert!(std::mem::size_of::<FileId>() == 24);
    const _: () = assert!(std::mem::align_of::<FileId>() == 8);
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            buffer: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
        fn SetFileInformationByHandle(
            handle: *mut std::ffi::c_void,
            class: i32,
            buffer: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
    }

    fn identity(file: &File) -> Result<FileId, SafeError> {
        let mut id = FileId::default();
        // SAFETY: the live handle and ABI-checked FILE_ID_INFO storage remain
        // valid for this synchronous FileIdInfo query.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                18,
                (&mut id as *mut FileId).cast(),
                std::mem::size_of::<FileId>() as u32,
            )
        };
        if ok == 0 || id.id == [0; 16] {
            return Err(err(ErrorCode::AudioIo));
        }
        Ok(id)
    }

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const DELETE: u32 = 0x0001_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let flags = OPEN_REPARSE_POINT | if directory { BACKUP_SEMANTICS } else { 0 };
    let expected = identity(&pin)?;
    // The original pin denies DELETE. Keep a second handle to the same object
    // alive across the handoff so its ID cannot be recycled after unlink.
    let witness = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(7)
        .custom_flags(flags)
        .open(path)
        .map_err(audio_io)?;
    if identity(&witness)? != expected {
        return Err(err(ErrorCode::AudioIo));
    }
    drop(pin);
    #[cfg(test)]
    history_decode::point(if directory {
        history_decode::Point::DirectoryUnpinned
    } else {
        history_decode::Point::CopyUnpinned
    });

    let target = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | DELETE)
        .share_mode(1)
        .custom_flags(flags)
        .open(path)
        .map_err(audio_io)?;
    check_pin(path, &target, directory)?;
    if identity(&target)? != expected {
        return Err(err(ErrorCode::AudioIo));
    }
    drop(witness);
    let mut delete = 1u8;
    // SAFETY: target owns the checked DELETE handle. FileDispositionInfo
    // takes one Windows BOOLEAN, valid throughout this synchronous call.
    let ok = unsafe {
        SetFileInformationByHandle(
            target.as_raw_handle(),
            4,
            (&mut delete as *mut u8).cast(),
            1,
        )
    };
    if ok == 0 {
        return Err(err(ErrorCode::AudioIo));
    }
    drop(target);
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(err(ErrorCode::AudioIo)),
    }
}

#[cfg(not(windows))]
fn remove_owned(path: &Path, pin: File, directory: bool) -> Result<(), SafeError> {
    check_pin(path, &pin, directory)?;
    if directory {
        fs::remove_dir(path).map_err(audio_io)
    } else {
        fs::remove_file(path).map_err(audio_io)
    }
}

fn decode_job_copy(
    backend: &Backend,
    bytes: &[u8],
    cancel: &CancellationToken,
    trace: &mut DecoderTrace,
    job: DecodeJob<'_>,
) -> Result<(Vec<u8>, u32, u16), SafeError> {
    let outer = Some(job.deadline);
    let parents = pin_work(job.work_root)?;
    checkpoint(cancel, outer)?;
    // Never recursively delete by name, especially on unwind or lost wait proof.
    let directory = tempfile::Builder::new()
        .prefix("wordweave-audio-")
        .tempdir_in(job.work_root)
        .map_err(audio_io)?
        .keep();
    *job.cleanup_warning = true;
    let pin = pin_directory(&directory)?;
    let path = directory.join("input.3gp");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.read(true).share_mode(1); // Also query FileIdInfo on this exact handle.
    }
    let mut copy = None;
    let result = (|| {
        checkpoint(cancel, outer)?;
        let file = copy.insert(options.open(&path).map_err(audio_io)?);
        checkpoint(cancel, outer)?;
        if !(job.allow_copy)(bytes.len() as u64) {
            return Err(err(ErrorCode::AudioIo));
        }
        checkpoint(cancel, outer)?;
        check_work(job.work_root, &parents)?;
        check_pin(&directory, &pin, true)?;
        check_pin(&path, file, false)?;
        checkpoint(cancel, outer)?;
        file.write_all(bytes).map_err(audio_io)?;
        #[cfg(test)]
        history_decode::point(history_decode::Point::Copied);
        checkpoint(cancel, outer)?;
        check_work(job.work_root, &parents)?;
        check_pin(&directory, &pin, true)?;
        check_pin(&path, file, false)?;
        decode_input(
            backend,
            &Input {
                bytes,
                path: Some(path.clone()),
                format: AudioFormat::ThreeGp,
            },
            cancel,
            trace,
            outer,
            job.remaining,
        )
    })();
    if !trace.stopped() {
        return Err(err(ErrorCode::AudioDecodeFailed));
    }
    let cleanup = (|| {
        check_work(job.work_root, &parents)?;
        check_pin(&directory, &pin, true)?;
        if let Some(file) = copy {
            remove_owned(&path, file, false)?;
        }
        remove_owned(&directory, pin, true)
    })();
    *job.cleanup_warning = cleanup.is_err();
    checkpoint(cancel, outer)?;
    match result {
        Ok(_) if *job.cleanup_warning => Err(err(ErrorCode::AudioCleanup)),
        other => other,
    }
}

fn finish_cleanup<T>(
    result: Result<T, SafeError>,
    close: impl FnOnce() -> std::io::Result<()>,
    warning: &AtomicBool,
) -> Result<T, SafeError> {
    if close().is_err() {
        warning.store(true, Ordering::Release);
        Err(err(ErrorCode::AudioCleanup))
    } else {
        result
    }
}

fn decode_input(
    backend: &Backend,
    input: &Input<'_>,
    cancel: &CancellationToken,
    trace: &mut DecoderTrace,
    outer: Option<Instant>,
    remaining: usize,
) -> Result<(Vec<u8>, u32, u16), SafeError> {
    let local = Instant::now() + Duration::from_secs(15);
    let deadline = outer.map_or(local, |end| end.min(local));
    check_pipe_budget(remaining, PROBE_LIMIT, false)?;
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-show_entries",
        "stream=codec_name,codec_type,sample_rate,channels",
        "-of",
        "json",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.extend(input.arguments());
    let json = run(
        &backend.probe,
        &args,
        input,
        PROBE_LIMIT,
        None,
        deadline,
        cancel,
        trace,
    )?;
    #[cfg(test)]
    history_decode::point(history_decode::Point::ProbeDone);
    checkpoint(cancel, Some(deadline))?;
    // The pipe chunk has gone out of scope. Allow scratch for escaped JSON
    // keys and skipped fields, including both sides of an allocator growth.
    if json
        .len()
        .checked_mul(4)
        .and_then(|scratch| json.capacity().checked_add(scratch))
        .is_none_or(|peak| peak > remaining)
    {
        return Err(err(ErrorCode::AudioTooLarge));
    }
    let (rate, channels, wideband) = probe_info(&json, input.format)?;
    drop(json);
    // AAC can signal decoded attributes in-band (e.g. SBR), beyond its ADTS header.
    let audit =
        matches!(input.format, AudioFormat::ThreeGp | AudioFormat::Aac).then_some((rate, channels));
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-loglevel",
        if audit.is_some() { "info" } else { "error" },
        "-xerror",
        "-err_detect",
        "explode",
        "-reinit_filter",
        "0",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    // FFmpeg's native AMR-WB decoder does not implement SID/DTX frames.
    if wideband {
        args.extend(["-c:a", "libopencore_amrwb"].iter().map(OsString::from));
    }
    args.extend(input.arguments());
    args.extend(
        ["-map", "0:a:0", "-vn", "-sn", "-dn"]
            .iter()
            .map(OsString::from),
    );
    if audit.is_some() {
        args.extend(["-af", "ashowinfo"].iter().map(OsString::from));
    }
    args.extend(
        ["-c:a", "pcm_s16le", "-f", "s16le", "pipe:1"]
            .iter()
            .map(OsString::from),
    );
    let align = usize::from(channels) * 2;
    let maximum = rate as usize * align * 60;
    check_pipe_budget(remaining, maximum + align, audit.is_some())?;
    let pcm = run(
        &backend.decode,
        &args,
        input,
        maximum + align,
        audit,
        deadline,
        cancel,
        trace,
    )?;
    #[cfg(test)]
    history_decode::point(history_decode::Point::DecodeDone);
    checkpoint(cancel, Some(deadline))?;
    if pcm.len() > maximum {
        return Err(err(ErrorCode::AudioTooLong));
    }
    if pcm.is_empty() {
        return Err(err(ErrorCode::AudioEmpty));
    }
    if pcm.len() % align != 0 {
        return Err(err(ErrorCode::AudioCorrupt));
    }
    Ok((pcm, rate, channels))
}

fn check_pipe_budget(remaining: usize, limit: usize, audit: bool) -> Result<(), SafeError> {
    // A single fixed-capacity output allocation, reader scratch and (when
    // enabled) exactly two fixed-size arrays in the frame auditor.
    let scratch = PIPE_CHUNK + if audit { 2 * AUDIT_CHUNK } else { 0 };
    if limit
        .checked_add(scratch)
        .is_none_or(|needed| needed > remaining)
    {
        return Err(err(ErrorCode::AudioTooLarge));
    }
    Ok(())
}

// Serde's struct visitor also accepts positional sequences. Delegate only
// maps so JSON arrays cannot stand in for the root or an individual stream.
struct JsonObject<T>(T);

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for JsonObject<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: serde::Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
            type Value = JsonObject<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(JsonObject)
            }
        }
        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

fn probe_info(bytes: &[u8], format: AudioFormat) -> Result<(u32, u16, bool), SafeError> {
    // Borrow the four requested ASCII fields. Never materialize an arbitrary
    // JSON tree or a list of streams alongside the probe's output allocation.
    #[derive(serde::Deserialize)]
    struct Probe<'a> {
        #[serde(borrow)]
        streams: [JsonObject<Stream<'a>>; 1],
    }
    #[derive(serde::Deserialize)]
    struct Stream<'a> {
        #[serde(borrow)]
        codec_name: Option<&'a str>,
        #[serde(borrow)]
        codec_type: Option<&'a str>,
        #[serde(borrow)]
        sample_rate: Option<&'a str>,
        channels: Option<u64>,
    }
    let JsonObject(probe): JsonObject<Probe<'_>> =
        serde_json::from_slice(bytes).map_err(|error| {
            err(if error.is_data() {
                ErrorCode::AudioUnsupported
            } else {
                ErrorCode::AudioDecodeFailed
            })
        })?;
    let [JsonObject(stream)] = probe.streams;
    let codec = stream.codec_name.unwrap_or("");
    let allowed = match format {
        AudioFormat::Mp3 => codec == "mp3",
        AudioFormat::Aac => codec == "aac",
        AudioFormat::Amr => ["amr_nb", "amr_wb"].contains(&codec),
        AudioFormat::ThreeGp => ["aac", "amr_nb", "amr_wb"].contains(&codec),
        AudioFormat::Wav => false,
    };
    if stream.codec_type != Some("audio") || !allowed {
        return Err(err(ErrorCode::AudioUnsupported));
    }
    let rate = stream
        .sample_rate
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| err(ErrorCode::AudioCorrupt))?;
    let channels = stream
        .channels
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| err(ErrorCode::AudioCorrupt))?;
    if !(8000..=48000).contains(&rate) || !(1..=2).contains(&channels) {
        return Err(err(ErrorCode::AudioUnsupported));
    }
    Ok((rate, channels, codec == "amr_wb"))
}

fn run(
    program: &Path,
    args: &[OsString],
    input: &Input<'_>,
    limit: usize,
    audit: Option<(u32, u16)>,
    deadline: Instant,
    cancel: &CancellationToken,
    trace: &mut DecoderTrace,
) -> Result<Vec<u8>, SafeError> {
    run_impl(
        program,
        args,
        input,
        limit,
        audit,
        deadline,
        cancel,
        trace,
        #[cfg(test)]
        None,
    )
}

#[cfg(test)]
fn run_observed(
    program: &Path,
    args: &[OsString],
    input: &Input<'_>,
    limit: usize,
    audit: Option<(u32, u16)>,
    deadline: Instant,
    cancel: &CancellationToken,
    trace: &mut DecoderTrace,
    probe: &history_decode::RunProbe<'_>,
) -> Result<Vec<u8>, SafeError> {
    run_impl(
        program,
        args,
        input,
        limit,
        audit,
        deadline,
        cancel,
        trace,
        Some(probe),
    )
}

fn run_impl(
    program: &Path,
    args: &[OsString],
    input: &Input<'_>,
    limit: usize,
    audit: Option<(u32, u16)>,
    deadline: Instant,
    cancel: &CancellationToken,
    trace: &mut DecoderTrace,
    #[cfg(test)] probe: Option<&history_decode::RunProbe<'_>>,
) -> Result<Vec<u8>, SafeError> {
    checkpoint(cancel, Some(deadline))?;
    let mut command = Command::new(program);
    // A host-level FFREPORT must not create a diagnostic copy of private input metadata.
    command
        .env_remove("FFREPORT")
        .env_remove("AV_LOG_FORCE_COLOR")
        .env("AV_LOG_FORCE_NOCOLOR", "1");
    command
        .args(args)
        .stdin(if input.path.is_none() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(if audit.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    #[cfg(test)]
    history_decode::command(&mut command, limit == PROBE_LIMIT, deadline);
    #[cfg(test)]
    if let Some(probe) = probe {
        (probe.before_spawn)();
    }
    checkpoint(cancel, Some(deadline))?;
    supervise_tracked(command, input, limit, audit, deadline, cancel, || {}, trace)
}

#[cfg(test)]
fn supervise(
    command: Command,
    input: &Input<'_>,
    limit: usize,
    audit: Option<(u32, u16)>,
    deadline: Instant,
    cancel: &CancellationToken,
    spawned: impl FnOnce(),
) -> Result<Vec<u8>, SafeError> {
    supervise_tracked(
        command,
        input,
        limit,
        audit,
        deadline,
        cancel,
        spawned,
        &mut DecoderTrace::default(),
    )
}

fn supervise_tracked(
    mut command: Command,
    input: &Input<'_>,
    limit: usize,
    audit: Option<(u32, u16)>,
    deadline: Instant,
    cancel: &CancellationToken,
    spawned: impl FnOnce(),
    trace: &mut DecoderTrace,
) -> Result<Vec<u8>, SafeError> {
    let mut child = command
        .spawn()
        .map_err(|_| err(ErrorCode::AudioBackendUnavailable))?;
    trace.spawned();
    #[cfg(test)]
    history_decode::point(history_decode::Point::Spawned);
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take();
    let fault = AtomicBool::new(false);
    // Scoped pipe workers borrow the snapshot. The supervisor always reaps before joining them.
    thread::scope(|scope| {
        let writer = thread::Builder::new()
            .spawn_scoped(scope, || -> std::io::Result<()> {
                if let Some(mut stdin) = stdin {
                    stdin.write_all(input.bytes)?;
                }
                Ok(())
            })
            .map_err(|_| stop_child(&mut child, trace))?;
        let reader = thread::Builder::new()
            .spawn_scoped(scope, || read_bounded(stdout, limit, &fault))
            .map_err(|_| stop_child(&mut child, trace))?;
        let auditor = thread::Builder::new()
            .spawn_scoped(scope, || -> Result<(), SafeError> {
                if let (Some(stderr), Some(attributes)) = (stderr, audit) {
                    audit_frames(stderr, attributes, &fault)
                } else {
                    Ok(())
                }
            })
            .map_err(|_| stop_child(&mut child, trace))?;
        spawned();
        let mut result = loop {
            if cancel.is_cancelled() {
                break Err(err(ErrorCode::Cancelled));
            }
            if Instant::now() >= deadline {
                break Err(err(ErrorCode::AudioDecodeTimeout));
            }
            if fault.load(Ordering::Acquire) {
                break Err(err(ErrorCode::AudioDecodeFailed));
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    break if status.success() {
                        Ok(())
                    } else {
                        Err(err(ErrorCode::AudioDecodeFailed))
                    }
                }
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Err(_) => {
                    trace.lost = true;
                    break Err(err(ErrorCode::AudioDecodeFailed));
                }
            }
        };
        if result.is_err() {
            let _ = child.kill();
        }
        let waited = child.wait().is_ok();
        #[cfg(test)]
        let waited = history_decode::waited(waited);
        trace.waited(waited);
        if !waited {
            result = Err(err(ErrorCode::AudioDecodeFailed));
        }
        let wrote = writer.join();
        let read = reader.join();
        let audited = auditor.join();
        checkpoint(cancel, Some(deadline))?;
        if result
            .as_ref()
            .is_err_and(|e| e.code() == ErrorCode::AudioDecodeTimeout)
        {
            return Err(err(ErrorCode::AudioDecodeTimeout));
        }
        // An output limit remains a duration error even if the supervisor killed the child.
        let bytes = read
            .map_err(|_| err(ErrorCode::AudioDecodeFailed))?
            .map_err(|error| {
                if limit == PROBE_LIMIT && error.code() == ErrorCode::AudioTooLong {
                    err(ErrorCode::AudioDecodeFailed)
                } else {
                    error
                }
            })?;
        #[cfg(test)]
        history_decode::point(history_decode::Point::OutputCapacity(bytes.capacity()));
        audited.map_err(|_| err(ErrorCode::AudioDecodeFailed))??;
        result?;
        if let Err(error) = wrote.map_err(|_| err(ErrorCode::AudioDecodeFailed))? {
            // Stream probing may finish after a prefix. The full framing scan and decode
            // remain mandatory; a successful probe need not consume the entire pipe.
            if !(limit == PROBE_LIMIT && error.kind() == std::io::ErrorKind::BrokenPipe) {
                return Err(err(ErrorCode::AudioDecodeFailed));
            }
        }
        Ok(bytes)
    })
}

fn stop_child(child: &mut std::process::Child, trace: &mut DecoderTrace) -> SafeError {
    let _ = child.kill();
    trace.waited(child.wait().is_ok());
    err(ErrorCode::AudioDecodeFailed)
}

fn read_bounded(
    mut stream: impl Read,
    maximum: usize,
    fault: &AtomicBool,
) -> Result<Vec<u8>, SafeError> {
    let mut bytes = Vec::with_capacity(maximum);
    if bytes.capacity() != maximum {
        fault.store(true, Ordering::Release);
        return Err(err(ErrorCode::AudioTooLarge));
    }
    let mut chunk = [0; PIPE_CHUNK];
    loop {
        let n = stream.read(&mut chunk).map_err(|_| {
            fault.store(true, Ordering::Release);
            err(ErrorCode::AudioDecodeFailed)
        })?;
        if n == 0 {
            return Ok(bytes);
        }
        if bytes.len() + n > maximum {
            fault.store(true, Ordering::Release);
            return Err(err(ErrorCode::AudioTooLong));
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
}

// No raw diagnostic is retained or exposed.
fn audit_frames(
    mut stream: impl Read,
    expected: (u32, u16),
    fault: &AtomicBool,
) -> Result<(), SafeError> {
    let result = (|| {
        let mut line = [0; AUDIT_CHUNK];
        let mut used = 0;
        let mut chunk = [0; AUDIT_CHUNK];
        let mut total = 0usize;
        let mut frames = 0usize;
        loop {
            let n = stream
                .read(&mut chunk)
                .map_err(|_| err(ErrorCode::AudioDecodeFailed))?;
            if n == 0 {
                break;
            }
            total += n;
            if total > 2 * 1024 * 1024 {
                return Err(err(ErrorCode::AudioDecodeFailed));
            }
            for byte in &chunk[..n] {
                if *byte == b'\n' || *byte == b'\r' {
                    frames += usize::from(audit_line(&line[..used], expected)?);
                    used = 0;
                } else {
                    if used >= line.len() {
                        return Err(err(ErrorCode::AudioDecodeFailed));
                    }
                    line[used] = *byte;
                    used += 1;
                }
            }
        }
        frames += usize::from(audit_line(&line[..used], expected)?);
        if frames == 0 {
            return Err(err(ErrorCode::AudioDecodeFailed));
        }
        Ok(())
    })();
    if result.is_err() {
        fault.store(true, Ordering::Release);
    }
    result
}

fn audit_line(line: &[u8], expected: (u32, u16)) -> Result<bool, SafeError> {
    if !line.starts_with(b"[Parsed_ashowinfo_") {
        return Ok(false);
    }
    let text = std::str::from_utf8(line).map_err(|_| err(ErrorCode::AudioDecodeFailed))?;
    let number = |key: &str| {
        text.split_ascii_whitespace()
            .find_map(|part| part.strip_prefix(key))
            .and_then(|s| s.parse::<u32>().ok())
    };
    if number("rate:") != Some(expected.0) || number("channels:") != Some(u32::from(expected.1)) {
        return Err(err(ErrorCode::AudioCorrupt));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_ignores_relative_and_missing_directories() {
        assert_eq!(
            Backend::in_directories([PathBuf::from("."), PathBuf::from("media-tools")])
                .err()
                .unwrap()
                .code(),
            ErrorCode::AudioBackendUnavailable
        );
    }
    #[test]
    fn bounded_output_and_audit_fail_closed() {
        let fault = AtomicBool::new(false);
        assert!(read_bounded(&b"12345"[..], 4, &fault).is_err());
        assert!(fault.load(Ordering::Acquire));
        assert!(audit_frames(
            &b"[Parsed_ashowinfo_0 @ x] rate:22050 channels:1\n"[..],
            (16000, 1),
            &fault
        )
        .is_err());
        assert!(audit_frames(
            &b"[Parsed_ashowinfo_0 @ x] rate:16000 channels:1\n"[..],
            (16000, 1),
            &fault
        )
        .is_ok());
    }
    #[test]
    fn cleanup_runs_on_success_failure_and_cancellation_and_warns_on_failure() {
        for code in [
            None,
            Some(ErrorCode::AudioDecodeFailed),
            Some(ErrorCode::Cancelled),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().to_owned();
            std::fs::write(path.join("input"), b"synthetic").unwrap();
            let warning = AtomicBool::new(false);
            let result = finish_cleanup(
                code.map_or(Ok(()), |c| Err(err(c))),
                || temp.close(),
                &warning,
            );
            assert!(!path.exists());
            assert_eq!(result.err().map(|e| e.code()), code);
            assert!(!warning.load(Ordering::Acquire));
        }
        let warning = AtomicBool::new(false);
        let error = finish_cleanup(Ok(()), || Err(std::io::Error::other("injected")), &warning)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::AudioCleanup);
        assert!(warning.load(Ordering::Acquire));
    }
    #[test]
    fn process_fixture() {
        match std::env::var("WORDWEAVE_SYNTHETIC_PROCESS").as_deref() {
            Ok("fail") => std::process::exit(17),
            Ok("large") => {
                let _ = std::io::stdout().write_all(&[0; 8192]);
            }
            Ok("stderr") => {
                let _ = std::io::stderr().write_all(&[b'x'; 8192]);
            }
            Ok("hang") => loop {
                thread::park();
            },
            _ => {}
        }
    }
    fn process_command(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "audio_backend::tests::process_fixture",
                "--nocapture",
            ])
            .env("WORDWEAVE_SYNTHETIC_PROCESS", mode)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
    #[test]
    fn injected_children_fail_timeout_cancel_and_reap_with_bounded_pipes() {
        let input = Input {
            bytes: &[],
            path: Some(PathBuf::new()),
            format: AudioFormat::ThreeGp,
        };
        let cancel = CancellationToken::new();
        let normal = || Instant::now() + Duration::from_secs(5);
        let result = supervise(
            process_command("fail"),
            &input,
            65536,
            None,
            normal(),
            &cancel,
            || {},
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::AudioDecodeFailed);
        let result = supervise(
            process_command("large"),
            &input,
            100,
            None,
            normal(),
            &cancel,
            || {},
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::AudioTooLong);
        let result = supervise(
            process_command("stderr"),
            &input,
            65536,
            Some((16000, 1)),
            normal(),
            &cancel,
            || {},
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::AudioDecodeFailed);
        let result = supervise(
            process_command("hang"),
            &input,
            65536,
            None,
            Instant::now() + Duration::from_millis(100),
            &cancel,
            || {},
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::AudioDecodeTimeout);
        let result = supervise(
            process_command("hang"),
            &input,
            65536,
            None,
            normal(),
            &cancel,
            || cancel.cancel(),
        );
        assert_eq!(result.unwrap_err().code(), ErrorCode::Cancelled);
    }
}

#[cfg(test)]
mod h_d_backend_tests {
    use super::*;

    fn child(mode: &str) -> Command {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args([
            "--exact",
            "audio_backend::tests::process_fixture",
            "--nocapture",
        ])
        .env("WORDWEAVE_SYNTHETIC_PROCESS", mode)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        c
    }

    #[test]
    fn h_d_real_children_reap_even_when_result_is_failure_timeout_or_cancel() {
        let input = Input {
            bytes: &[],
            path: Some(PathBuf::new()),
            format: AudioFormat::ThreeGp,
        };
        for (mode, expected) in [
            ("fail", ErrorCode::AudioDecodeFailed),
            ("timeout", ErrorCode::AudioDecodeTimeout),
            ("cancel", ErrorCode::Cancelled),
        ] {
            let mut trace = DecoderTrace::default();
            // A preceding child models the probe. Its completion cannot cover the next child.
            let token = CancellationToken::new();
            assert!(supervise_tracked(
                child("ok"),
                &input,
                65536,
                None,
                Instant::now() + Duration::from_secs(5),
                &token,
                || {},
                &mut trace
            )
            .is_ok());
            assert!(trace.stopped());
            assert_eq!((trace.spawn_count, trace.wait_count), (1, 1));
            let deadline = if mode == "timeout" {
                Instant::now()
            } else {
                Instant::now() + Duration::from_secs(5)
            };
            let result = supervise_tracked(
                child(if mode == "fail" { "fail" } else { "hang" }),
                &input,
                65536,
                None,
                deadline,
                &token,
                || {
                    if mode == "cancel" {
                        token.cancel();
                    }
                },
                &mut trace,
            );
            assert_eq!(result.unwrap_err().code(), expected);
            assert_eq!((trace.spawn_count, trace.wait_count), (2, 2));
            assert!(
                trace.stopped(),
                "failed decode can still have proven child cleanup"
            );
        }
    }

    #[test]
    fn h_d_spawn_failure_is_uncreated_and_stop_child_records_same_child_wait() {
        let temp = tempfile::tempdir().unwrap();
        let input = Input {
            bytes: &[],
            path: Some(PathBuf::new()),
            format: AudioFormat::ThreeGp,
        };
        let mut trace = DecoderTrace::default();
        let result = supervise_tracked(
            Command::new(temp.path().join("absent-decoder.exe")),
            &input,
            65536,
            None,
            Instant::now() + Duration::from_secs(5),
            &CancellationToken::new(),
            || {},
            &mut trace,
        );
        assert_eq!(
            result.unwrap_err().code(),
            ErrorCode::AudioBackendUnavailable
        );
        assert_eq!((trace.spawn_count, trace.wait_count), (0, 0));
        assert!(trace.stopped());
        let mut process = child("hang").spawn().expect("fixture: local child spawn");
        trace.spawned();
        assert!(!trace.stopped());
        assert_eq!(
            stop_child(&mut process, &mut trace).code(),
            ErrorCode::AudioDecodeFailed
        );
        assert!(
            process.try_wait().unwrap().is_some(),
            "actual child was reaped"
        );
        assert_eq!((trace.spawn_count, trace.wait_count), (1, 1));
        assert!(trace.stopped());
    }

    #[test]
    fn h_d_wait_failure_overflow_and_unmatched_child_remain_lost_after_success() {
        for fault in 0..4 {
            let mut trace = DecoderTrace::default();
            match fault {
                0 => {
                    trace.spawned();
                    trace.waited(false);
                }
                1 => {
                    trace.spawn_count = u64::MAX;
                    trace.wait_count = u64::MAX;
                    trace.spawned();
                }
                2 => {
                    trace.waited(true);
                }
                _ => {
                    trace.spawned();
                    trace.spawned();
                }
            }
            assert!(trace.lost, "fault {fault} must remain evidence loss");
            assert!(!trace.stopped());
            trace.waited(true);
            assert!(!trace.stopped());
            let mut other = DecoderTrace::default();
            other.spawned();
            other.waited(true);
            assert!(other.stopped());
            assert!(!trace.stopped(), "another load cannot repair loss");
        }
    }
}
