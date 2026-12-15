//! Durable, content-addressed originals. Metadata contains references, never media bytes.

use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const MAX_ASSET_BYTES: usize = 12 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    AudioWav,
    ImagePng,
    ImageBmp,
    ImageGif,
    ImageJpeg,
    InkJson,
    FileBlob,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRef {
    pub id: String,
    pub kind: AssetKind,
    pub bytes: u64,
}
impl AssetRef {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.len() != 64
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.bytes == 0
            || self.bytes > MAX_ASSET_BYTES as u64
        {
            return Err("媒体の参照が不正です。".into());
        }
        Ok(())
    }
    pub(crate) fn filename(&self) -> String {
        format!(
            "{}.{}",
            self.id,
            match self.kind {
                AssetKind::AudioWav => "wav",
                AssetKind::ImagePng => "png",
                AssetKind::ImageBmp => "bmp",
                AssetKind::ImageGif => "gif",
                AssetKind::ImageJpeg => "jpg",
                AssetKind::InkJson => "json",
                AssetKind::FileBlob => "bin",
            }
        )
    }
}

pub(crate) fn validate_asset_bytes(reference: &AssetRef, bytes: &[u8]) -> Result<(), String> {
    reference.validate()?;
    if bytes.len() as u64 != reference.bytes {
        return Err("媒体のサイズが一致しません。".into());
    }
    check_format(reference.kind, bytes)?;
    if sha256(bytes)? != reference.id {
        return Err("媒体の内容が参照と一致しません。".into());
    }
    Ok(())
}

fn check_format(kind: AssetKind, bytes: &[u8]) -> Result<(), String> {
    let valid = !bytes.is_empty()
        && bytes.len() <= MAX_ASSET_BYTES
        && match kind {
            AssetKind::ImagePng => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            AssetKind::ImageBmp => bytes.starts_with(b"BM"),
            AssetKind::ImageGif => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            AssetKind::ImageJpeg => bytes.starts_with(b"\xFF\xD8\xFF"),
            AssetKind::AudioWav => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
            AssetKind::InkJson => {
                serde_json::from_slice::<serde_json::Value>(bytes).is_ok_and(|v| v.is_object())
            }
            AssetKind::FileBlob => true,
        };
    if valid {
        Ok(())
    } else {
        Err("媒体の形式が不正、または12MiBを超えています。".into())
    }
}

fn no_link(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("媒体の保存先にリンクは使用できません。".into());
        }
    }
    if meta.file_type().is_symlink() {
        return Err("媒体の保存先にリンクは使用できません。".into());
    }
    Ok(())
}

/// Windows CNG SHA-256; no credentials, network or custom cryptography.
#[cfg(windows)]
pub fn sha256(bytes: &[u8]) -> Result<String, String> {
    use std::ffi::c_void;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptOpenAlgorithmProvider(
            handle: *mut *mut c_void,
            algorithm: *const u16,
            provider: *const u16,
            flags: u32,
        ) -> i32;
        fn BCryptHash(
            handle: *mut c_void,
            secret: *const u8,
            secret_len: u32,
            input: *const u8,
            input_len: u32,
            output: *mut u8,
            output_len: u32,
        ) -> i32;
        fn BCryptCloseAlgorithmProvider(handle: *mut c_void, flags: u32) -> i32;
    }
    let len = u32::try_from(bytes.len()).map_err(|_| "ハッシュ対象が大きすぎます。")?;
    let name: Vec<u16> = "SHA256\0".encode_utf16().collect();
    let mut handle = std::ptr::null_mut();
    let mut output = [0u8; 32];
    // CNG does not mutate the input. All buffers remain alive for the synchronous call.
    unsafe {
        if BCryptOpenAlgorithmProvider(&mut handle, name.as_ptr(), std::ptr::null(), 0) < 0 {
            return Err("SHA-256を初期化できません。".into());
        }
        let status = BCryptHash(
            handle,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            len,
            output.as_mut_ptr(),
            32,
        );
        BCryptCloseAlgorithmProvider(handle, 0);
        if status < 0 {
            return Err("SHA-256を計算できません。".into());
        }
    }
    Ok(output.iter().map(|b| format!("{b:02x}")).collect())
}
#[cfg(not(windows))]
pub fn sha256(_bytes: &[u8]) -> Result<String, String> {
    Err("媒体保存はWindows専用です。".into())
}

/// Stream the running host image without holding a copy of the executable.
#[cfg(all(windows, not(feature = "early-trial")))]
pub(crate) fn sha256_stream(
    input: &mut impl Read,
    mut proceed: impl FnMut() -> bool,
) -> Result<String, String> {
    use std::{ffi::c_void, ptr};
    type Handle = *mut c_void;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptOpenAlgorithmProvider(
            handle: *mut Handle,
            algorithm: *const u16,
            provider: *const u16,
            flags: u32,
        ) -> i32;
        fn BCryptCreateHash(
            provider: Handle,
            hash: *mut Handle,
            object: *mut u8,
            size: u32,
            secret: *const u8,
            secret_size: u32,
            flags: u32,
        ) -> i32;
        fn BCryptHashData(hash: Handle, input: *const u8, size: u32, flags: u32) -> i32;
        fn BCryptFinishHash(hash: Handle, output: *mut u8, size: u32, flags: u32) -> i32;
        fn BCryptDestroyHash(hash: Handle) -> i32;
        fn BCryptCloseAlgorithmProvider(handle: Handle, flags: u32) -> i32;
    }
    struct Provider(Handle);
    struct Hash(Handle);
    impl Drop for Provider {
        fn drop(&mut self) {
            // SAFETY: Only constructed for an opened provider, after all hashes drop.
            unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
        }
    }
    impl Drop for Hash {
        fn drop(&mut self) {
            // SAFETY: Owns one CNG-allocated hash object.
            unsafe { BCryptDestroyHash(self.0) };
        }
    }
    fn check(status: i32) -> Result<(), String> {
        if status < 0 {
            return Err("SHA-256を計算できません。".into());
        }
        Ok(())
    }
    let name: Vec<u16> = "SHA256\0".encode_utf16().collect();
    let mut algorithm = ptr::null_mut();
    // SAFETY: NUL-terminated algorithm name. CNG allocates and owns the object
    // buffer until BCryptDestroyHash, with no secret for an unkeyed digest.
    check(unsafe { BCryptOpenAlgorithmProvider(&mut algorithm, name.as_ptr(), ptr::null(), 0) })?;
    let provider = Provider(algorithm);
    let mut handle = ptr::null_mut();
    check(unsafe {
        BCryptCreateHash(
            provider.0,
            &mut handle,
            ptr::null_mut(),
            0,
            ptr::null(),
            0,
            0,
        )
    })?;
    let hash = Hash(handle);
    let mut chunk = [0_u8; 64 * 1024];
    loop {
        if !proceed() {
            return Err("SHA-256の計算を中止しました。".into());
        }
        let n = match input.read(&mut chunk) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result.map_err(|e| e.to_string())?,
        };
        if n == 0 {
            break;
        }
        let data = &chunk[..n];
        // SAFETY: A live hash and an initialized slice bounded by the chunk size.
        check(unsafe { BCryptHashData(hash.0, data.as_ptr(), data.len() as u32, 0) })?;
    }
    let mut output = [0_u8; 32];
    // SAFETY: SHA-256 has a fixed 32-byte output.
    check(unsafe { BCryptFinishHash(hash.0, output.as_mut_ptr(), 32, 0) })?;
    Ok(output.iter().map(|b| format!("{b:02x}")).collect())
}

pub struct AssetStore {
    root: PathBuf,
}

impl AssetStore {
    /// Includes detached originals: removing an attachment is not file deletion.
    pub fn inventory(&self) -> Result<Vec<AssetRef>, String> {
        if !self.root.try_exists().map_err(|e| e.to_string())? {
            return Ok(Vec::new());
        }
        no_link(&self.root)?;
        let mut refs = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with(".tmp-"))
            {
                continue;
            }
            no_link(&path)?;
            let kind = match path.extension().and_then(|s| s.to_str()) {
                Some("wav") => AssetKind::AudioWav,
                Some("png") => AssetKind::ImagePng,
                Some("bmp") => AssetKind::ImageBmp,
                Some("gif") => AssetKind::ImageGif,
                Some("jpg") => AssetKind::ImageJpeg,
                Some("json") => AssetKind::InkJson,
                Some("bin") => AssetKind::FileBlob,
                _ => return Err("媒体フォルダーに未対応ファイルがあります。".into()),
            };
            let reference = AssetRef {
                id: path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .into(),
                kind,
                bytes: fs::metadata(&path).map_err(|e| e.to_string())?.len(),
            };
            self.read(&reference)?;
            refs.push(reference);
        }
        Ok(refs)
    }
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("assets"),
        }
    }

    pub fn put(&self, kind: AssetKind, bytes: &[u8]) -> Result<AssetRef, String> {
        check_format(kind, bytes)?;
        let reference = AssetRef {
            id: sha256(bytes)?,
            kind,
            bytes: bytes.len() as u64,
        };
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        no_link(&self.root)?;
        let path = self.root.join(reference.filename());
        if path.try_exists().map_err(|e| e.to_string())? {
            self.read(&reference)?;
            return Ok(reference);
        }
        let temp = self.root.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let result = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|e| e.to_string())?;
            f.write_all(bytes)
                .and_then(|_| f.sync_all())
                .map_err(|e| e.to_string())?;
            drop(f);
            // A hard link publishes without replacing any previously existing original.
            if let Err(error) = fs::hard_link(&temp, &path) {
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error.to_string());
                }
            }
            self.read(&reference)?;
            Ok(reference)
        })();
        let _ = fs::remove_file(temp);
        result
    }

    pub fn read(&self, reference: &AssetRef) -> Result<Vec<u8>, String> {
        reference.validate()?;
        no_link(&self.root)?;
        let path = self.root.join(reference.filename());
        no_link(&path)?;
        let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
        if f.metadata().map_err(|e| e.to_string())?.len() != reference.bytes {
            return Err("媒体のサイズが一致しません。".into());
        }
        // validate() bounds this length to MAX_ASSET_BYTES. Avoid geometric
        // growth (and overlapping old/new allocations) during history scans.
        let len = reference.bytes as usize;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|e| e.to_string())?;
        if bytes.capacity() > MAX_ASSET_BYTES {
            return Err("媒体の形式が不正、または12MiBを超えています。".into());
        }
        bytes.resize(len, 0);
        if let Err(err) = f.read_exact(&mut bytes) {
            return Err(if err.kind() == std::io::ErrorKind::UnexpectedEof {
                "媒体の破損を検出しました。原本を上書きしません。".into()
            } else {
                err.to_string()
            });
        }
        check_format(reference.kind, &bytes)?;
        if f.read(&mut [0]).map_err(|e| e.to_string())? != 0 || sha256(&bytes)? != reference.id {
            return Err("媒体の破損を検出しました。原本を上書きしません。".into());
        }
        Ok(bytes)
    }

    pub fn export_to(&self, dest: &Path, refs: &[AssetRef]) -> Result<(), String> {
        for reference in refs {
            self.read(reference)?;
        }
        fs::create_dir(dest).map_err(|e| e.to_string())?;
        let target = Self::new(dest.to_owned());
        for reference in refs {
            target.put(reference.kind, &self.read(reference)?)?;
        }
        // Manifest is the completion marker; an interrupted export has no manifest.
        crate::store::atomic_write(
            &dest.join("manifest.json"),
            &serde_json::to_vec_pretty(&serde_json::json!({"format_version":1,"assets":refs}))
                .map_err(|e| e.to_string())?,
        )
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\noriginal image bytes";
    const WAV: &[u8] = b"RIFF\x04\0\0\0WAVE";
    const INK: &[u8] = br#"{"strokes":[[[0.1,0.2],[0.3,0.4]]]}"#;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "wordweave-assets-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn store(&self) -> AssetStore {
            AssetStore::new(self.0.clone())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn preserves_original_bytes_and_deduplicates_identical_content() {
        let f = Fixture::new();
        for (kind, bytes) in [
            (AssetKind::ImagePng, PNG),
            (AssetKind::AudioWav, WAV),
            (AssetKind::InkJson, INK),
        ] {
            let reference = f.store().put(kind, bytes).unwrap();
            assert_eq!(reference.bytes, bytes.len() as u64);
            assert_eq!(reference.id.len(), 64);
            assert_eq!(f.store().read(&reference).unwrap(), bytes);
            assert_eq!(f.store().put(kind, bytes).unwrap(), reference);
        }
        assert_eq!(fs::read_dir(f.0.join("assets")).unwrap().count(), 3);
    }

    #[test]
    fn file_blob_roundtrips_as_content_addressed_bin_and_appears_in_inventory() {
        let f = Fixture::new();
        let original = b"\0\xffarbitrary\r\nbytes";
        let reference = f.store().put(AssetKind::FileBlob, original).unwrap();
        assert_eq!(reference.kind, AssetKind::FileBlob);
        assert_eq!(reference.bytes, original.len() as u64);
        assert_eq!(reference.id, sha256(original).unwrap());
        assert!(f
            .0
            .join("assets")
            .join(format!("{}.bin", reference.id))
            .exists());
        assert_eq!(f.store().read(&reference).unwrap(), original);
        assert_eq!(
            f.store().put(AssetKind::FileBlob, original).unwrap(),
            reference
        );
        assert_eq!(f.store().inventory().unwrap(), vec![reference.clone()]);

        let destination = f.0.join("blob-backup");
        f.store()
            .export_to(&destination, &[reference.clone()])
            .unwrap();
        assert_eq!(
            AssetStore::new(destination).read(&reference).unwrap(),
            original
        );

        let path = f.0.join("assets").join(format!("{}.bin", reference.id));
        let mut corrupted = original.to_vec();
        corrupted[0] ^= 1;
        fs::write(&path, &corrupted).unwrap();
        assert!(f.store().read(&reference).is_err());
        assert!(f.store().put(AssetKind::FileBlob, original).is_err());
        assert_eq!(fs::read(path).unwrap(), corrupted);
    }

    #[test]
    fn rejects_wrong_format_and_oversize_without_creating_originals() {
        let f = Fixture::new();
        assert!(f.store().put(AssetKind::ImagePng, b"not png").is_err());
        assert!(f.store().put(AssetKind::AudioWav, b"RIFF1234AVI ").is_err());
        assert!(f.store().put(AssetKind::InkJson, b"not json").is_err());
        assert!(f.store().put(AssetKind::InkJson, b"[]").is_err());
        assert!(f.store().put(AssetKind::FileBlob, b"").is_err());
        assert!(f
            .store()
            .put(AssetKind::ImagePng, &vec![0; MAX_ASSET_BYTES + 1])
            .is_err());
        assert!(f
            .store()
            .put(AssetKind::FileBlob, &vec![0; MAX_ASSET_BYTES + 1])
            .is_err());
        assert!(!f.0.join("assets").exists());
    }

    #[test]
    fn references_cannot_escape_asset_directory() {
        let f = Fixture::new();
        for id in [
            "../outside",
            "C:\\private",
            "abc:stream",
            &"A".repeat(64),
            &"a".repeat(63),
        ] {
            let reference = AssetRef {
                id: id.into(),
                kind: AssetKind::ImagePng,
                bytes: 24,
            };
            assert!(f.store().read(&reference).is_err());
        }
    }

    #[test]
    fn rejects_changed_size_and_content_instead_of_overwriting() {
        let f = Fixture::new();
        let mut reference = f.store().put(AssetKind::ImagePng, PNG).unwrap();
        reference.bytes += 1;
        assert!(f.store().read(&reference).is_err());
        reference.bytes -= 1;
        let path = f.0.join("assets").join(format!("{}.png", reference.id));
        let mut corrupted = PNG.to_vec();
        *corrupted.last_mut().unwrap() ^= 1;
        fs::write(&path, &corrupted).unwrap();
        assert!(f.store().read(&reference).is_err());
        assert!(f.store().put(AssetKind::ImagePng, PNG).is_err());
        assert_eq!(fs::read(&path).unwrap(), corrupted);
    }

    #[test]
    fn exports_manifest_and_originals_without_overwriting_existing_destination() {
        let f = Fixture::new();
        let reference = f.store().put(AssetKind::ImagePng, PNG).unwrap();
        let dest = f.0.join("backup");
        f.store().export_to(&dest, &[reference.clone()]).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(dest.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["format_version"], 1);
        assert_eq!(manifest["assets"][0]["id"], reference.id);
        assert_eq!(AssetStore::new(dest.clone()).read(&reference).unwrap(), PNG);
        assert!(f.store().export_to(&dest, &[reference]).is_err());
        assert!(dest.join("manifest.json").exists());
    }

    #[test]
    fn missing_original_aborts_export_before_publishing_backup() {
        let f = Fixture::new();
        let reference = AssetRef {
            id: "a".repeat(64),
            kind: AssetKind::ImagePng,
            bytes: 24,
        };
        let dest = f.0.join("backup");
        assert!(f.store().export_to(&dest, &[reference]).is_err());
        assert!(!dest.exists());
    }
}

// AH-AC14/16, I3-P-I1: in-memory reference/content validation only.
#[cfg(all(test, windows))]
mod i3_pi1_tests {
    use super::*;

    const KINDS: [AssetKind; 7] = [
        AssetKind::AudioWav,
        AssetKind::ImagePng,
        AssetKind::ImageBmp,
        AssetKind::ImageGif,
        AssetKind::ImageJpeg,
        AssetKind::InkJson,
        AssetKind::FileBlob,
    ];
    const CAP: usize = 12 * 1024 * 1024;

    // These exercise the existing signature/object predicates. They do not
    // claim to be complete, decodable image/audio files or application ink.
    fn payload(kind: AssetKind) -> &'static [u8] {
        match kind {
            AssetKind::AudioWav => b"RIFF\0\0\0\0WAVEa",
            AssetKind::ImagePng => b"\x89PNG\r\n\x1a\na",
            AssetKind::ImageBmp => b"BMa",
            AssetKind::ImageGif => b"GIF87aa",
            AssetKind::ImageJpeg => b"\xff\xd8\xffa",
            AssetKind::InkJson => br#"{"x":1}"#,
            AssetKind::FileBlob => b"abc",
        }
    }
    fn reference(kind: AssetKind, bytes: &[u8]) -> AssetRef {
        AssetRef {
            id: sha256(bytes).expect("FIXTURE_FAILURE CNG SHA-256"),
            kind,
            bytes: bytes.len() as u64,
        }
    }
    fn check(label: &str, reference: &AssetRef, bytes: &[u8], accepted: bool) {
        let old_reference = reference.clone();
        let old_bytes = bytes.to_vec();
        eprintln!(
            "PI1 begin {label} kind={:?} declared={} actual={} accepted={accepted}",
            reference.kind,
            reference.bytes,
            bytes.len()
        );
        let result = validate_asset_bytes(reference, bytes);
        assert_eq!(result.is_ok(), accepted, "{label}: {result:?}");
        assert_eq!(reference, &old_reference, "reference changed: {label}");
        assert_eq!(bytes, old_bytes, "input bytes changed: {label}");
        eprintln!("PI1 complete {label}");
    }

    #[test]
    fn pi101_seven_kinds_follow_their_existing_format_predicates() {
        // 49 validations: 7 matching kinds plus 6 FileBlob acceptances,
        // and 36 wrong-format refusals. FileBlob accepts every nonempty format.
        for content_kind in KINDS {
            let bytes = payload(content_kind);
            for declared_kind in KINDS {
                let reference = reference(declared_kind, bytes);
                check(
                    &format!("matrix/{content_kind:?}/{declared_kind:?}"),
                    &reference,
                    bytes,
                    declared_kind == content_kind || declared_kind == AssetKind::FileBlob,
                );
            }
        }
    }

    #[test]
    fn pi102_invalid_reference_values_are_rejected_for_every_kind() {
        // 9 invalid references x 7 kinds. Do not freeze error message wording
        // to infer order; reference -> length -> format -> SHA is reviewed statically.
        for kind in KINDS {
            let bytes = payload(kind);
            let valid = reference(kind, bytes);
            for mode in 0..9 {
                let mut invalid = valid.clone();
                match mode {
                    0 => invalid.id = "a".repeat(63),
                    1 => invalid.id = "a".repeat(65),
                    2 => invalid.id = "A".repeat(64),
                    3 => invalid.id = "g".repeat(64),
                    4 => invalid.id = "é".repeat(32),
                    5 => invalid.id = String::new(),
                    6 => invalid.bytes = 0,
                    7 => invalid.bytes = CAP as u64 + 1,
                    _ => invalid.bytes = u64::MAX,
                }
                check(
                    &format!("reference/{kind:?}/{mode}"),
                    &invalid,
                    bytes,
                    false,
                );
            }
        }
    }

    #[test]
    fn pi103_valid_format_and_hash_do_not_override_declared_length() {
        // Actual bytes have a matching digest and accepted format. Only the
        // otherwise valid declared size differs, on both sides of actual size.
        for kind in KINDS {
            let bytes = payload(kind);
            for longer in [false, true] {
                let mut wrong = reference(kind, bytes);
                wrong.bytes = if longer {
                    wrong.bytes + 1
                } else {
                    wrong.bytes - 1
                };
                assert!(
                    wrong.bytes > 0 && wrong.bytes <= CAP as u64,
                    "FIXTURE_FAILURE valid size domain"
                );
                check(&format!("length/{kind:?}/{longer}"), &wrong, bytes, false);
            }
        }
    }

    #[test]
    fn pi104_same_length_valid_content_requires_its_own_sha256() {
        for kind in KINDS {
            let original = payload(kind);
            let old = reference(kind, original);
            if kind == AssetKind::FileBlob {
                assert_eq!(
                    old.id, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                    "FIXTURE_FAILURE SHA-256 abc known answer"
                );
            }
            let mut changed = original.to_vec();
            if kind == AssetKind::InkJson {
                changed[5] = b'2';
            } else {
                let last = changed.len() - 1;
                changed[last] ^= 1;
            }
            let current = reference(kind, &changed);
            assert_eq!(changed.len(), original.len());
            assert_ne!(current.id, old.id);
            check(&format!("hash-positive/{kind:?}"), &current, &changed, true);
            check(&format!("hash-stale/{kind:?}"), &old, &changed, false);
        }
    }

    #[test]
    fn pi105_format_boundaries_and_json_object_only_contract_are_preserved() {
        let minimums: [(AssetKind, &[u8]); 7] = [
            (AssetKind::AudioWav, b"RIFF\0\0\0\0WAVE"),
            (AssetKind::ImagePng, b"\x89PNG\r\n\x1a\n"),
            (AssetKind::ImageBmp, b"BM"),
            (AssetKind::ImageGif, b"GIF87a"),
            (AssetKind::ImageJpeg, b"\xff\xd8\xff"),
            (AssetKind::InkJson, b"{}"),
            (AssetKind::FileBlob, b"\0"),
        ];
        for (kind, bytes) in minimums {
            check(
                &format!("minimum/{kind:?}"),
                &reference(kind, bytes),
                bytes,
                true,
            );
            if kind != AssetKind::FileBlob {
                let short = &bytes[..bytes.len() - 1];
                check(
                    &format!("truncated/{kind:?}"),
                    &reference(kind, short),
                    short,
                    false,
                );
            }
        }
        for (label, bytes, accepted) in [
            ("gif89", b"GIF89a".as_slice(), true),
            ("gif88", b"GIF88a".as_slice(), false),
        ] {
            check(
                label,
                &reference(AssetKind::ImageGif, bytes),
                bytes,
                accepted,
            );
        }
        let object = " \n{\"text\":\"合成\",\"nested\":[1,null,true]}\r\n".as_bytes();
        check(
            "ink-object",
            &reference(AssetKind::InkJson, object),
            object,
            true,
        );
        for (index, bytes) in [
            b"[]".as_slice(),
            b"null",
            b"1",
            b"true",
            b"\"text\"",
            b"{}{}",
        ]
        .into_iter()
        .enumerate()
        {
            check(
                &format!("ink-not-object/{index}"),
                &reference(AssetKind::InkJson, bytes),
                bytes,
                false,
            );
        }
    }

    #[test]
    fn pi106_empty_exact_twelve_mib_and_one_over_are_checked_for_each_kind() {
        for kind in KINDS {
            let mut bytes = vec![b'x'; CAP];
            if kind == AssetKind::InkJson {
                let prefix = b"{\"pad\":\"";
                bytes[..prefix.len()].copy_from_slice(prefix);
                bytes[CAP - 2..].copy_from_slice(b"\"}");
            } else {
                let prefix = payload(kind);
                bytes[..prefix.len()].copy_from_slice(prefix);
            }
            let exact = reference(kind, &bytes);
            check(&format!("cap-exact/{kind:?}"), &exact, &bytes, true);
            // A trailing space retains each signature and valid JSON syntax;
            // the only new invalid condition is the 12 MiB size limit.
            bytes.push(b' ');
            let over = reference(kind, &bytes);
            check(&format!("cap-over/{kind:?}"), &over, &bytes, false);
            check(
                &format!("empty/{kind:?}"),
                &reference(kind, b""),
                b"",
                false,
            );
        }
    }
}
