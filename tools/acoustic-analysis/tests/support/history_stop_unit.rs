// Read-only Praat stop-evidence checks in an isolated process.
use super::*;

#[test]
fn synthetic_process() {
    // A real, harmless libtest child. No data, network, or audio device access.
}

#[test]
fn repeated_query_preserves_unconfirmed_evidence_in_isolated_process() {
    const CHILD_FLAG: &str = "WW_D_STOP_QUERY_CHILD";
    if std::env::var_os(CHILD_FLAG).is_none() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "praat::history_stop::repeated_query_preserves_unconfirmed_evidence_in_isolated_process", "--nocapture"])
            .env(CHILD_FLAG, "1").stdin(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().expect("isolated test process");
        let until = Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "isolated read-only query contract");
                return;
            }
            if Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("isolated test watchdog expired");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(!reap_unconfirmed(), "fresh process has no unconfirmed reap");
    assert!(
        !reap_unconfirmed(),
        "query does not create missing evidence"
    );
    #[cfg(windows)]
    {
        use crate::process::{ProcessLimits, ProcessProbe, ProcessSpec};
        let temp = tempfile::tempdir().unwrap();
        let spec = ProcessSpec {
            executable: std::env::current_exe().unwrap(),
            args: [
                "--exact",
                "praat::history_stop::synthetic_process",
                "--nocapture",
            ]
            .into_iter()
            .map(std::ffi::OsString::from)
            .collect(),
            cwd: temp.path().to_path_buf(),
        };
        let limits = ProcessLimits {
            stdout_bytes: 65_536,
            stderr_bytes: 65_536,
            memory_bytes: 512 * 1024 * 1024,
        };
        let probe = ProcessProbe {
            observe: &|_| {},
            withhold_first_reap: true,
        };
        // Existing hook first waits for real OS child/Job termination, then withholds proof.
        let result = crate::process::supervise_observed(
            &spec,
            &limits,
            Instant::now() + std::time::Duration::from_secs(5),
            &CancellationToken::new(),
            &probe,
        );
        assert!(
            result.is_err(),
            "withheld wait evidence must reject the operation"
        );
        assert!(
            crate::process::reap_unconfirmed(),
            "fixture established actual sticky evidence loss"
        );
        for _ in 0..3 {
            assert!(reap_unconfirmed(), "true means unconfirmed, never stopped");
            assert!(
                crate::process::reap_unconfirmed(),
                "public reads must not consume evidence"
            );
        }
        let next = crate::process::supervise(
            &spec,
            &limits,
            Instant::now() + std::time::Duration::from_secs(5),
            &CancellationToken::new(),
        );
        assert!(
            next.is_err(),
            "read-only query must not unlock the existing lease"
        );
        assert!(reap_unconfirmed());
    }
}
