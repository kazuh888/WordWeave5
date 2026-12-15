use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, ErrorKind},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn create_fixture_dir(
    temp_dir: &Path,
    stem: &str,
    mut create_dir: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    for attempt in 0..64 {
        let candidate = if attempt == 0 {
            temp_dir.join(stem)
        } else {
            temp_dir.join(format!("{stem}-{attempt}"))
        };
        match create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "all fixture directory candidates already exist",
    ))
}

/// One exact case per child: isolates the trial registry and poison state.
pub(crate) fn isolated(exact: &str, body: impl FnOnce(&Path)) {
    const CHILD: &str = "WW5_ET2_CHILD";
    const BASE: &str = "WW5_ET2_BASE";
    if std::env::var(CHILD).as_deref() == Ok(exact) {
        #[link(name = "shell32")]
        extern "system" {
            fn IsUserAnAdmin() -> i32;
        }
        assert_eq!(
            unsafe { IsUserAnAdmin() },
            0,
            "FIXTURE_FAILURE: Administrator must be False"
        );
        let base = PathBuf::from(std::env::var_os(BASE).expect("isolated child base"));
        assert!(base.is_absolute());
        assert_eq!(
            std::env::var_os("LOCALAPPDATA").unwrap(),
            base.join("local")
        );
        body(&base);
        println!("ET2_CASE_COMPLETE:{exact}:Administrator=False");
        return;
    }
    let mut hasher = DefaultHasher::new();
    exact.hash(&mut hasher);
    let case_id = hasher.finish() as u32;
    let stem = format!(
        "ww5-et2-{}-{}-{case_id:08x}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    );
    let base = create_fixture_dir(&std::env::temp_dir(), &stem, |path| fs::create_dir(path))
        .expect("FIXTURE_FAILURE: create synthetic fixture");
    for name in ["local", "temp", "cwd"] {
        fs::create_dir(base.join(name)).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([exact, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, exact)
        .env(BASE, &base)
        .env("LOCALAPPDATA", base.join("local"))
        .env("TEMP", base.join("temp"))
        .env("TMP", base.join("temp"))
        .current_dir(base.join("cwd"))
        .creation_flags(0x08000000)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut timed_out = false;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    eprintln!(
        "ET2_CHILD:{exact}:{}:timeout={timed_out}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    // Only this uniquely created synthetic tree is removed, after child reap.
    fs::remove_dir_all(&base).expect("FIXTURE_FAILURE: synthetic fixture cleanup");
    assert!(!base.exists(), "FIXTURE_FAILURE: fixture remains");
    assert!(
        !timed_out,
        "FIXTURE_FAILURE: child timed out and was reaped"
    );
    assert!(output.status.success(), "child case failed");
    assert!(stdout.contains("running 1 test") && stdout.contains("1 passed; 0 failed"));
    assert!(stdout.contains(&format!("ET2_CASE_COMPLETE:{exact}:Administrator=False")));
}

#[cfg(test)]
mod tests {
    use super::create_fixture_dir;
    use std::{
        fs,
        io::{Error, ErrorKind},
        path::{Path, PathBuf},
    };

    struct FixtureRoot(PathBuf);

    impl Drop for FixtureRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn create_fixture_dir_retries_collision_and_preserves_existing_tree() {
        let root = std::env::temp_dir().join(format!(
            "ww5-fixture-{}-{}-{}",
            std::process::id(),
            module_path!().replace("::", "-"),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&root).expect("create test root");
        let root = FixtureRoot(root);
        let existing = root.0.join("case");
        fs::create_dir(&existing).unwrap();
        let sentinel = existing.join("sentinel");
        fs::write(&sentinel, b"existing fixture").unwrap();

        let created = create_fixture_dir(&root.0, "case", |path| fs::create_dir(path)).unwrap();

        assert_eq!(created, root.0.join("case-1"));
        fs::remove_dir(&created).expect("remove the newly created directory");
        assert_eq!(fs::read(sentinel).unwrap(), b"existing fixture");
    }

    #[test]
    fn create_fixture_dir_stops_after_64_collisions() {
        let root = Path::new("fixture-root");
        let mut candidates = std::iter::once(root.join("case"))
            .chain((1..64).map(|number| root.join(format!("case-{number}"))));

        let error = create_fixture_dir(root, "case", |path| {
            assert_eq!(Some(path.to_owned()), candidates.next());
            Err(ErrorKind::AlreadyExists.into())
        })
        .unwrap_err();

        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(candidates.next(), None);
    }

    #[test]
    fn create_fixture_dir_returns_other_error_without_retry() {
        const ERROR_ACCESS_DENIED: i32 = 5;
        let root = Path::new("fixture-root");
        let mut attempted = false;

        let error = create_fixture_dir(root, "case", |path| {
            assert!(!attempted, "unexpected retry after access denied");
            assert_eq!(path, root.join("case"));
            attempted = true;
            Err(Error::from_raw_os_error(ERROR_ACCESS_DENIED))
        })
        .unwrap_err();

        assert!(attempted);
        assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED));
    }
}
