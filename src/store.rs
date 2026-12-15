#[cfg(all(test, windows, feature = "early-trial"))]
mod early_trial_paths_tests {
    use super::i2_gate_tests::{tree, Temp};
    use super::*;
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    fn isolated(name: &str, body: impl FnOnce()) {
        let exact = format!("store::early_trial_paths_tests::{name}");
        isolated_full(&exact, body);
    }
    pub(super) fn isolated_full(exact: &str, body: impl FnOnce()) {
        if std::env::var("WW5_ET1_STORE_CHILD").as_deref() == Ok(exact) {
            body();
            return;
        }
        let parent = Temp::new();
        fs::create_dir(parent.root.join("temp")).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([exact, "--exact", "--nocapture", "--test-threads=1"])
            .env("WW5_ET1_STORE_CHILD", exact)
            .env("WW5_I2_GATE_LIB_ROOT", &parent.root)
            .env("LOCALAPPDATA", parent.root.join("local"))
            .env("TEMP", parent.root.join("temp"))
            .env("TMP", parent.root.join("temp"))
            .creation_flags(0x08000000)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut timeout = false;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                timeout = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        eprintln!("{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        assert!(!timeout, "FIXTURE_FAILURE: child killed/reaped");
        assert!(output.status.success());
        assert!(stdout.contains("running 1 test") && stdout.contains("1 passed; 0 failed"));
    }
    pub(super) fn roots(temp: &Temp) -> (PathBuf, PathBuf) {
        let local = temp.root.join("local");
        fs::create_dir(&local).unwrap();
        (
            local.join("WordWeave5-EarlyTrial"),
            local.join("WordWeave5"),
        )
    }

    #[test]
    fn et01_typed_preflight_rejects_equal_contained_and_relative_roots_before_writes() {
        isolated(
            "et01_typed_preflight_rejects_equal_contained_and_relative_roots_before_writes",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                for (trial, normal) in [
                    (trial.clone(), trial.clone()),
                    (normal.join("child"), normal.clone()),
                    (trial.clone(), trial.join("child")),
                    ("relative-trial".into(), normal),
                ] {
                    let before = tree(&temp.root);
                    let error = match open_early_trial(trial, normal) {
                        Ok(_) => panic!("unsafe root opened"),
                        Err(error) => error,
                    };
                    assert!(matches!(error.stage, TrialOpenStage::BeforeWrites));
                    assert!(matches!(error.reason, TrialOpenReason::UnsafeRoot));
                    assert_eq!(tree(&temp.root), before);
                }
            },
        );
    }

    #[test]
    fn et_d01_stage_readonly_recheck_failure_remains_before_writes() {
        isolated(
            "et_d01_stage_readonly_recheck_failure_remains_before_writes",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                fs::create_dir(&trial).unwrap();
                fs::create_dir(&normal).unwrap();
                fs::write(normal.join("keep.txt"), b"synthetic normal data").unwrap();
                let mut checked =
                    external_destination_windows::trial_preflight(&trial, &normal).unwrap();
                assert!(checked.root_exists());
                checked.recheck().unwrap();
                let mut stage = TrialOpenStage::BeforeWrites;
                fs::rename(&trial, trial.with_extension("moved"))
                    .expect("FIXTURE_FAILURE: replace observed trial identity");
                fs::create_dir(&trial).unwrap();
                let before = tree(&temp.root);

                assert!(checked.create_root(&mut stage).is_err());
                assert!(matches!(stage, TrialOpenStage::BeforeWrites));
                assert_eq!(tree(&temp.root), before);
                assert!(!trial.join("app.lock").exists());
            },
        );
    }

    #[test]
    fn et_d01_stage_readonly_failure_after_real_mkdir_keeps_started() {
        isolated(
            "et_d01_stage_readonly_failure_after_real_mkdir_keeps_started",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                fs::create_dir(&normal).unwrap();
                fs::write(normal.join("keep.txt"), b"synthetic normal data").unwrap();
                let normal_before = tree(&normal);
                let mut checked =
                    external_destination_windows::trial_preflight(&trial, &normal).unwrap();
                assert!(!checked.root_exists());
                assert!(!trial.exists());
                let mut stage = TrialOpenStage::BeforeWrites;

                checked.create_root(&mut stage).unwrap();
                assert!(trial.is_dir());
                assert_eq!(fs::read_dir(&trial).unwrap().count(), 0);
                assert!(matches!(
                    stage,
                    TrialOpenStage::StorageInitializationStarted
                ));
                assert_eq!(tree(&normal), normal_before);
                // Reuse the same checked state after a real mkdir. This directly
                // checks sticky stage, not a race within one production call.
                fs::rename(&trial, trial.with_extension("moved"))
                    .expect("FIXTURE_FAILURE: replace created trial identity");
                fs::create_dir(&trial).unwrap();
                let before = tree(&temp.root);

                assert!(checked.create_root(&mut stage).is_err());
                assert!(matches!(
                    stage,
                    TrialOpenStage::StorageInitializationStarted
                ));
                assert_eq!(tree(&temp.root), before);
                assert!(!trial.join("app.lock").exists());
            },
        );
    }

    #[test]
    fn et01_lock_failure_is_initialization_started_and_retry_preserves_progress() {
        isolated(
            "et01_lock_failure_is_initialization_started_and_retry_preserves_progress",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                let held = Storage::at(trial.clone()).unwrap();
                fs::write(trial.join("keep.txt"), b"synthetic unchanged data").unwrap();
                let before = tree(&temp.root);
                let error = match open_early_trial(trial.clone(), normal.clone()) {
                    Ok(_) => panic!("locked store opened"),
                    Err(error) => error,
                };
                assert!(matches!(
                    error.stage,
                    TrialOpenStage::StorageInitializationStarted
                ));
                assert!(matches!(error.reason, TrialOpenReason::StorageIo));
                assert_eq!(tree(&temp.root), before);
                drop(held);
                assert!(open_early_trial(trial, normal).is_ok());
            },
        );
    }

    #[test]
    fn et01_registration_rejects_a_different_root_pair_without_creating_it() {
        isolated(
            "et01_registration_rejects_a_different_root_pair_without_creating_it",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                let storage = open_early_trial(trial.clone(), normal.clone());
                assert!(storage.is_ok());
                drop(storage);
                let before = tree(&temp.root);
                assert!(open_early_trial(
                    temp.root.join("other-trial"),
                    temp.root.join("other-normal")
                )
                .is_err());
                assert_eq!(tree(&temp.root), before);
                assert!(open_early_trial(trial, normal).is_ok());
            },
        );
    }

    #[test]
    fn et05_fixed_temp_cannot_create_the_registered_absent_normal_root() {
        isolated(
            "et05_fixed_temp_cannot_create_the_registered_absent_normal_root",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                let storage = open_early_trial(trial.clone(), normal.clone());
                assert!(storage.is_ok());
                assert!(!normal.exists());
                let caller = temp.root.join("caller");
                fs::create_dir(&caller).unwrap();
                let dest = normal.parent().unwrap().join("export.txt");
                fs::write(&dest, b"old external bytes").unwrap();
                let guard = acquire_external_export().unwrap();
                let checked = prepare_external_destination(
                    &caller,
                    &dest,
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                let before = tree(&temp.root);
                assert!(publish_external_file(&checked, b"new payload", &normal).is_err());
                assert_eq!(tree(&temp.root), before);
                let allowed_temp = dest.with_extension("allowed-temp");
                publish_external_file(&checked, b"new payload", &allowed_temp).unwrap();
                assert_eq!(fs::read(&dest).unwrap(), b"new payload");
                assert!(!allowed_temp.exists());
                assert!(!normal.exists());
            },
        );
    }

    #[test]
    fn et05_final_recheck_observes_caller_and_both_registered_root_identities() {
        isolated(
            "et05_final_recheck_observes_caller_and_both_registered_root_identities",
            || {
                let temp = Temp::new();
                let (trial, normal) = roots(&temp);
                fs::create_dir(&normal).unwrap();
                let storage = open_early_trial(trial.clone(), normal.clone());
                assert!(storage.is_ok());
                // Keep the registered roots, but release app.lock so this
                // fixture can replace the trial directory after prepare.
                drop(storage);
                let caller = temp.root.join("caller");
                let outside = temp.root.join("outside");
                fs::create_dir(&caller).unwrap();
                fs::create_dir(&outside).unwrap();
                for root in [&caller, &normal, &trial] {
                    let guard = acquire_external_export().unwrap();
                    let dest = outside.join("export.txt");
                    let checked = prepare_external_destination(
                        &caller,
                        &dest,
                        ExternalDestinationKind::File,
                        &guard,
                    )
                    .unwrap();
                    let moved = root.with_extension("moved");
                    fs::rename(root, &moved).unwrap_or_else(|error| {
                        panic!("FIXTURE_FAILURE: rename observed root {root:?}: {error}")
                    });
                    fs::create_dir(root).unwrap();
                    let before = tree(&temp.root);
                    assert!(
                        recheck_external_destination(&checked).is_err(),
                        "changed root must invalidate final check: {root:?}"
                    );
                    assert!(publish_external_file(
                        &checked,
                        b"payload",
                        &outside.join("fixed-temp")
                    )
                    .is_err());
                    assert_eq!(tree(&temp.root), before);
                    drop(checked);
                    drop(guard);
                    fs::remove_dir(root).unwrap();
                    fs::rename(&moved, root).unwrap();
                }
            },
        );
    }
}

#[cfg(all(test, windows, feature = "early-trial"))]
mod early_trial_probe_tests {
    use super::*;
    use super::{
        early_trial_paths_tests::{isolated_full, roots},
        i2_gate_tests::{tree, Temp},
    };
    use std::{
        cell::{Cell, RefCell},
        io,
        marker::PhantomData,
        rc::Rc,
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ProbePoint {
        BeforeCreate,
        Created,
        BeforeWrite,
        Written,
        BeforeSync,
        Synced,
        Closed,
        BeforeRemove,
        Removed,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ProbeFault {
        None,
        CreateCollision,
        Write,
        Sync,
        Cleanup,
        WriteAndCleanup,
        SyncAndCleanup,
    }
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct ProbeEvent {
        point: ProbePoint,
        path: PathBuf,
        injected_error: Option<io::ErrorKind>,
    }
    struct Observer {
        fault: ProbeFault,
        events: Vec<ProbeEvent>,
    }
    thread_local! {
        static OBSERVER: RefCell<Option<Observer>> = const { RefCell::new(None) };
        static OBSERVING: Cell<bool> = const { Cell::new(false) };
    }
    struct Registration {
        _local: PhantomData<Rc<()>>,
    }
    impl Registration {
        fn new(fault: ProbeFault) -> Self {
            assert!(
                !OBSERVING.with(Cell::get),
                "FIXTURE_FAILURE: registration during observation"
            );
            OBSERVER.with(|slot| {
                let mut slot = slot.borrow_mut();
                assert!(slot.is_none(), "FIXTURE_FAILURE: nested registration");
                *slot = Some(Observer {
                    fault,
                    events: vec![],
                });
            });
            Self {
                _local: PhantomData,
            }
        }
        fn events(&self) -> Vec<ProbeEvent> {
            OBSERVER.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .expect("registered observer")
                    .events
                    .clone()
            })
        }
    }
    impl Drop for Registration {
        fn drop(&mut self) {
            OBSERVER.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }
    struct Observation;
    impl Drop for Observation {
        fn drop(&mut self) {
            OBSERVING.with(|flag| flag.set(false));
        }
    }

    pub(super) fn observe_probe(point: ProbePoint, path: &Path) -> io::Result<()> {
        assert!(
            !OBSERVING.with(Cell::get),
            "FIXTURE_FAILURE: recursive observer"
        );
        if !OBSERVER.with(|slot| slot.borrow().is_some()) {
            return Ok(());
        }
        assert!(
            !OBSERVING.with(|flag| flag.replace(true)),
            "FIXTURE_FAILURE: recursive observer"
        );
        let _active = Observation;
        assert!(
            path.is_absolute(),
            "FIXTURE_FAILURE: probe path must be absolute"
        );
        // The only observer-side write is a collision sentinel, restricted to
        // the finite child's exclusively created synthetic root.
        let fixture =
            PathBuf::from(std::env::var_os("WW5_I2_GATE_LIB_ROOT").expect("isolated fixture root"));
        assert!(
            path.starts_with(&fixture),
            "FIXTURE_FAILURE: probe escaped synthetic root"
        );
        OBSERVER.with(|slot| {
            let mut slot = slot.borrow_mut();
            let observer = slot.as_mut().unwrap();
            use ProbeFault as F;
            use ProbePoint as P;
            let injected = matches!(
                (point, observer.fault),
                (P::BeforeWrite, F::Write | F::WriteAndCleanup)
                    | (P::BeforeSync, F::Sync | F::SyncAndCleanup)
                    | (
                        P::BeforeRemove,
                        F::Cleanup | F::WriteAndCleanup | F::SyncAndCleanup
                    )
            );
            observer.events.push(ProbeEvent {
                point,
                path: path.to_owned(),
                injected_error: injected.then_some(io::ErrorKind::Other),
            });
            if point == P::BeforeCreate && observer.fault == F::CreateCollision {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .expect("FIXTURE_FAILURE: create collision sentinel");
                file.write_all(b"synthetic collision sentinel\n")
                    .expect("FIXTURE_FAILURE: write collision sentinel");
            }
            if injected {
                Err(io::Error::other("synthetic probe operation failure"))
            } else {
                Ok(())
            }
        })
    }

    const PROBE_BYTES: &[u8] = b"WordWeave5 early-trial storage probe\n";
    fn run_probe(name: &str, fault: ProbeFault, existing: bool) {
        isolated_full(&format!("store::early_trial_probe_tests::{name}"), || {
            let temp = Temp::new();
            let (trial, normal) = roots(&temp);
            fs::create_dir(&normal).unwrap();
            fs::write(normal.join("normal.txt"), b"normal exact sentinel").unwrap();
            if existing {
                fs::create_dir(&trial).unwrap();
                fs::write(trial.join("keep.tsv"), b"trial exact sentinel").unwrap();
            }
            let before = tree(&temp.root);
            let observer = Registration::new(fault);
            let result = open_early_trial(trial.clone(), normal.clone());
            let events = observer.events();
            use ProbeFault as F;
            use ProbePoint as P;
            let points = match fault {
                F::None => vec![
                    P::BeforeCreate,
                    P::Created,
                    P::BeforeWrite,
                    P::Written,
                    P::BeforeSync,
                    P::Synced,
                    P::Closed,
                    P::BeforeRemove,
                    P::Removed,
                ],
                F::CreateCollision => vec![P::BeforeCreate],
                F::Write => vec![
                    P::BeforeCreate,
                    P::Created,
                    P::BeforeWrite,
                    P::Closed,
                    P::BeforeRemove,
                    P::Removed,
                ],
                F::Sync => vec![
                    P::BeforeCreate,
                    P::Created,
                    P::BeforeWrite,
                    P::Written,
                    P::BeforeSync,
                    P::Closed,
                    P::BeforeRemove,
                    P::Removed,
                ],
                F::Cleanup => vec![
                    P::BeforeCreate,
                    P::Created,
                    P::BeforeWrite,
                    P::Written,
                    P::BeforeSync,
                    P::Synced,
                    P::Closed,
                    P::BeforeRemove,
                ],
                F::WriteAndCleanup => vec![
                    P::BeforeCreate,
                    P::Created,
                    P::BeforeWrite,
                    P::Closed,
                    P::BeforeRemove,
                ],
                F::SyncAndCleanup => vec![
                    P::BeforeCreate,
                    P::Created,
                    P::BeforeWrite,
                    P::Written,
                    P::BeforeSync,
                    P::Closed,
                    P::BeforeRemove,
                ],
            };
            assert_eq!(events.iter().map(|e| e.point).collect::<Vec<_>>(), points);
            let path = &events[0].path;
            assert_eq!(path.parent(), Some(trial.as_path()));
            assert!(!path.starts_with(&normal));
            assert!(events.iter().all(|e| &e.path == path));
            let failures: Vec<_> = events
                .iter()
                .filter_map(|e| e.injected_error.map(|kind| (e.point, kind)))
                .collect();
            let expected_failures = match fault {
                F::None | F::CreateCollision => vec![],
                F::Write => vec![(P::BeforeWrite, io::ErrorKind::Other)],
                F::Sync => vec![(P::BeforeSync, io::ErrorKind::Other)],
                F::Cleanup => vec![(P::BeforeRemove, io::ErrorKind::Other)],
                F::WriteAndCleanup => vec![
                    (P::BeforeWrite, io::ErrorKind::Other),
                    (P::BeforeRemove, io::ErrorKind::Other),
                ],
                F::SyncAndCleanup => vec![
                    (P::BeforeSync, io::ErrorKind::Other),
                    (P::BeforeRemove, io::ErrorKind::Other),
                ],
            };
            assert_eq!(failures, expected_failures);
            if fault == F::None {
                assert!(result.is_ok());
            } else {
                let error = match &result {
                    Ok(_) => panic!("probe failure must reject startup"),
                    Err(error) => error,
                };
                assert!(matches!(
                    error.stage,
                    TrialOpenStage::StorageInitializationStarted
                ));
                assert!(matches!(error.reason, TrialOpenReason::StorageIo));
            }
            let mut expected = before;
            expected.insert(trial.strip_prefix(&temp.root).unwrap().to_owned(), vec![]);
            expected.insert(
                trial
                    .join("app.lock")
                    .strip_prefix(&temp.root)
                    .unwrap()
                    .to_owned(),
                0_u64.to_le_bytes().to_vec(),
            );
            let residue = match fault {
                F::CreateCollision => Some(b"synthetic collision sentinel\n".as_slice()),
                F::Cleanup | F::SyncAndCleanup => Some(PROBE_BYTES),
                F::WriteAndCleanup => Some(b"".as_slice()),
                _ => None,
            };
            if let Some(bytes) = residue {
                expected.insert(
                    path.strip_prefix(&temp.root).unwrap().to_owned(),
                    bytes.to_vec(),
                );
            }
            assert_eq!(
                tree(&temp.root),
                expected,
                "only documented initialization and exact residue may differ"
            );
            drop(observer);
            drop(result);
            if fault != F::None {
                // A failed first open must release the lock and must not freeze its pair.
                drop(Storage::at(trial).unwrap());
                assert!(open_early_trial(
                    temp.root.join("retry-trial"),
                    temp.root.join("retry-normal")
                )
                .is_ok());
            }
        });
    }

    #[test]
    fn et01_probe_new_root_completes_real_io_and_removes_file() {
        run_probe(
            "et01_probe_new_root_completes_real_io_and_removes_file",
            ProbeFault::None,
            false,
        );
    }
    #[test]
    fn et01_probe_existing_root_preserves_data_and_removes_file() {
        run_probe(
            "et01_probe_existing_root_preserves_data_and_removes_file",
            ProbeFault::None,
            true,
        );
    }
    #[test]
    fn et01_probe_create_collision_preserves_unowned_sentinel() {
        run_probe(
            "et01_probe_create_collision_preserves_unowned_sentinel",
            ProbeFault::CreateCollision,
            true,
        );
    }
    #[test]
    fn et_d01_probe_write_failure_closes_and_cleans_once() {
        run_probe(
            "et_d01_probe_write_failure_closes_and_cleans_once",
            ProbeFault::Write,
            true,
        );
    }
    #[test]
    fn et_d01_probe_sync_failure_closes_and_cleans_once() {
        run_probe(
            "et_d01_probe_sync_failure_closes_and_cleans_once",
            ProbeFault::Sync,
            true,
        );
    }
    #[test]
    fn et_d01_probe_cleanup_failure_retains_exact_synced_bytes() {
        run_probe(
            "et_d01_probe_cleanup_failure_retains_exact_synced_bytes",
            ProbeFault::Cleanup,
            true,
        );
    }
    #[test]
    fn et_d01_probe_write_and_cleanup_failure_retains_empty_owned_file() {
        run_probe(
            "et_d01_probe_write_and_cleanup_failure_retains_empty_owned_file",
            ProbeFault::WriteAndCleanup,
            true,
        );
    }
    #[test]
    fn et_d01_probe_sync_and_cleanup_failure_retains_exact_written_bytes() {
        run_probe(
            "et_d01_probe_sync_and_cleanup_failure_retains_exact_written_bytes",
            ProbeFault::SyncAndCleanup,
            true,
        );
    }
    #[test]
    fn et04_history_current_and_pending_refuse_before_any_probe_event() {
        isolated_full("store::early_trial_probe_tests::et04_history_current_and_pending_refuse_before_any_probe_event", || {
            let temp = Temp::new();
            let (trial, normal) = roots(&temp);
            fs::create_dir(&trial).unwrap();
            let plain = r#"{"version":2,"audio_history":null,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{}}"#;
            let history = plain.replace("\"audio_history\":null", &format!("\"audio_history\":{{\"sha256\":\"{}\",\"bytes\":12}}", "a".repeat(64)));
            assert!(serde_json::from_str::<Progress>(&history).expect("FIXTURE_FAILURE: structural history").audio_history.is_some());
            for current in [true, false] {
                fs::write(trial.join("progress.json"), if current { &history } else { plain }).unwrap();
                if !current { fs::write(trial.join("pending-material-commit.json"), serde_json::to_vec(&serde_json::json!({"old_deck":null,"old_progress":history,"deck":crate::model::BUILTIN_DECK,"progress":plain})).unwrap()).unwrap(); }
                let before = tree(&temp.root);
                let observer = Registration::new(ProbeFault::None);
                let error = match open_early_trial(trial.clone(), normal.clone()) { Ok(_) => panic!("history must reject"), Err(error) => error };
                assert!(matches!(error.stage, TrialOpenStage::BeforeWrites));
                assert!(observer.events().is_empty());
                assert_eq!(tree(&temp.root), before);
            }
        });
    }
}

use crate::{
    audio_history::{CommittedHistoryHead, HistoryError, HistoryErrorKind, RootRef},
    model::Skill,
    scheduler::{Grade, Memory},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard,
    },
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProgressGateError {
    Poisoned,
    WriteBlocked,
    Reentrant,
}

static PROGRESS_WRITE: Mutex<()> = Mutex::new(());
// Only a holder of PROGRESS_WRITE may inspect or change this flag.
static PROGRESS_WRITE_BLOCKED: AtomicBool = AtomicBool::new(false);
// A one-way notification for the history host. Absence is never authority
// to write: writers must still acquire the guard and call ensure_writable.
#[cfg(all(windows, not(feature = "early-trial")))]
static WRITES_STOPPED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
thread_local! {
    static PROGRESS_WRITE_HELD: Cell<bool> = const { Cell::new(false) };
}

impl ProgressGateError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Poisoned => "保存処理で異常が発生しました。書き込みを停止しています。",
            Self::WriteBlocked => "保存状態の確認が必要です。書き込みを停止しています。",
            Self::Reentrant => "保存処理中に別の保存を開始できません。",
        }
        .into()
    }
}

/// Holds the process-wide writer exclusion. MutexGuard also makes this !Send.
#[derive(Debug)]
pub(crate) struct ProgressWriteGuard {
    _lock: MutexGuard<'static, ()>,
}

pub(crate) fn acquire_progress_write() -> Result<ProgressWriteGuard, ProgressGateError> {
    let guard = acquire_progress_exclusion()?;
    guard.ensure_writable()?;
    #[cfg(all(windows, not(feature = "early-trial"), debug_assertions))]
    {
        use crate::audio_history::jobs::debug_worker;
        debug_worker::event(debug_worker::Event::WriterHeld);
    }
    Ok(guard)
}

fn acquire_progress_exclusion() -> Result<ProgressWriteGuard, ProgressGateError> {
    if PROGRESS_WRITE_HELD.with(Cell::get) {
        return Err(ProgressGateError::Reentrant);
    }
    let lock = PROGRESS_WRITE
        .lock()
        .map_err(|_| ProgressGateError::Poisoned)?;
    PROGRESS_WRITE_HELD.with(|held| held.set(true));
    Ok(ProgressWriteGuard { _lock: lock })
}

impl ProgressWriteGuard {
    pub(crate) fn ensure_writable(&self) -> Result<(), ProgressGateError> {
        if PROGRESS_WRITE_BLOCKED.load(Ordering::Relaxed) {
            Err(ProgressGateError::WriteBlocked)
        } else {
            Ok(())
        }
    }

    pub(crate) fn block_writes(&self) {
        PROGRESS_WRITE_BLOCKED.store(true, Ordering::Relaxed);
        #[cfg(all(windows, not(feature = "early-trial")))]
        let _ = WRITES_STOPPED.set(());
    }
}

impl Drop for ProgressWriteGuard {
    fn drop(&mut self) {
        PROGRESS_WRITE_HELD.with(|held| held.set(false));
        // The field's normal drop releases the mutex, retaining panic poison.
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MigrationError {
    Gate(ProgressGateError),
    InvalidDocument,
    UnsupportedVersion,
    LimitExceeded,
    UnsafePath,
    Conflict,
    Io,
}

impl MigrationError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Gate(error) => return error.message(),
            Self::InvalidDocument => "移行前の学習記録が不正です。元ファイルは変更していません。",
            Self::UnsupportedVersion => {
                "学習記録の版に対応していません。元ファイルは変更していません。"
            }
            Self::LimitExceeded => {
                "移行前の学習記録が保存上限を超えています。元ファイルは変更していません。"
            }
            Self::UnsafePath => {
                "移行退避先に安全でないパスがあります。元ファイルは変更していません。"
            }
            Self::Conflict => "既存の移行退避が元の学習記録と一致しません。上書きしていません。",
            Self::Io => "学習記録の移行退避を確認できません。保存を停止しました。",
        }
        .into()
    }
}

/// Return the original wire version, not the normalized runtime version.
pub(crate) fn progress_wire_version(bytes: &[u8]) -> Result<u32, MigrationError> {
    decode_progress(bytes)
        .map(|decoded| decoded.wire_version)
        .map_err(ProgressReadError::migration_error)
}

pub(crate) fn decode_progress_for_material(bytes: &[u8]) -> Result<(u32, Progress), HistoryError> {
    decode_progress(bytes)
        .map(|decoded| (decoded.wire_version, decoded.progress))
        .map_err(ProgressReadError::history_error)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressFaultError {
    Io,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressCheckpoint {
    BeforeMigrationBackup,
    AfterMigrationBackup,
    BeforePointer,
    AfterPointer,
    BeforeMaterialIntent,
    AfterMaterialIntent,
    BeforeDeck,
    AfterDeck,
    BeforeMaterialProgress,
    AfterMaterialProgress,
    BeforeMaterialFinish,
    AfterMaterialFinish,
}

pub trait ProgressFaults {
    fn check(&self, point: ProgressCheckpoint) -> Result<(), ProgressFaultError>;
}

pub struct NoProgressFaults;

impl ProgressFaults for NoProgressFaults {
    fn check(&self, _point: ProgressCheckpoint) -> Result<(), ProgressFaultError> {
        Ok(())
    }
}

pub(crate) fn preserve_v1_before_v2_under_guard(
    root: &Path,
    old_bytes: Option<&[u8]>,
    next_wire_version: u32,
    limit: u64,
    guard: &ProgressWriteGuard,
    faults: &dyn ProgressFaults,
) -> Result<(), MigrationError> {
    preserve_v1_before_v2_with_publisher(
        root,
        old_bytes,
        next_wire_version,
        limit,
        guard,
        faults,
        atomic_write,
    )
}

fn preserve_v1_before_v2_with_publisher<P>(
    root: &Path,
    old_bytes: Option<&[u8]>,
    next_wire_version: u32,
    limit: u64,
    guard: &ProgressWriteGuard,
    faults: &dyn ProgressFaults,
    publish: P,
) -> Result<(), MigrationError>
where
    P: FnOnce(&Path, &[u8]) -> Result<(), String>,
{
    guard.ensure_writable().map_err(MigrationError::Gate)?;
    match next_wire_version {
        1 => return Ok(()),
        2 => {}
        _ => return Err(MigrationError::UnsupportedVersion),
    }
    let Some(old_bytes) = old_bytes else {
        return Ok(());
    };
    if old_bytes.len() as u64 > limit {
        return Err(MigrationError::LimitExceeded);
    }
    let old = decode_progress(old_bytes).map_err(ProgressReadError::migration_error)?;
    if old.wire_version == 2 {
        return Ok(());
    }
    let hash = crate::assets::sha256(old_bytes).map_err(|_| MigrationError::Io)?;
    let backups = root.join("backups");
    let path = backups.join(format!("progress-v1-{hash}.json"));
    migration_paths(root, &backups, &path)?;
    let existing = migration_read(&path, limit)?;
    if existing.as_deref().is_some_and(|bytes| bytes != old_bytes) {
        return Err(MigrationError::Conflict);
    }
    faults
        .check(ProgressCheckpoint::BeforeMigrationBackup)
        .map_err(|_| MigrationError::Io)?;
    guard.ensure_writable().map_err(MigrationError::Gate)?;
    migration_paths(root, &backups, &path)?;
    // Recheck after the callback; no existing mismatched file can be overwritten.
    let now = migration_read(&path, limit)?;
    if now.as_deref().is_some_and(|bytes| bytes != old_bytes) {
        return Err(MigrationError::Conflict);
    }
    if existing.is_some() && now.is_none() {
        // An already verified backup is never rewritten, including after removal.
        return Err(MigrationError::Io);
    }
    if now.is_none() {
        if migration_metadata(&backups, true)?.is_none() {
            fs::create_dir(&backups).map_err(|_| MigrationError::Io)?;
        }
        migration_paths(root, &backups, &path)?;
        // Return status is not proof of publication: even Err can follow rename.
        let _publication = publish(&path, old_bytes);
    }
    migration_paths(root, &backups, &path)?;
    let readback = migration_read(&path, limit)?.ok_or(MigrationError::Io)?;
    if readback != old_bytes {
        return Err(MigrationError::Conflict);
    }
    faults
        .check(ProgressCheckpoint::AfterMigrationBackup)
        .map_err(|_| MigrationError::Io)
}

fn migration_metadata(
    path: &Path,
    directory: bool,
) -> Result<Option<fs::Metadata>, MigrationError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(MigrationError::Io),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(MigrationError::UnsafePath);
        }
    }
    if metadata.file_type().is_symlink()
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(MigrationError::UnsafePath);
    }
    Ok(Some(metadata))
}

fn migration_root(root: &Path) -> Result<(), MigrationError> {
    let absolute = std::path::absolute(root).map_err(|_| MigrationError::Io)?;
    let ancestors: Vec<_> = absolute.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        migration_metadata(ancestor, true)?.ok_or(MigrationError::Io)?;
    }
    Ok(())
}

fn migration_paths(root: &Path, backups: &Path, leaf: &Path) -> Result<(), MigrationError> {
    migration_root(root)?;
    migration_metadata(backups, true)?;
    migration_metadata(leaf, false)?;
    Ok(())
}

fn migration_read(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, MigrationError> {
    use std::io::Read;
    let Some(metadata) = migration_metadata(path, false)? else {
        return Ok(None);
    };
    if metadata.len() > limit {
        return Err(MigrationError::LimitExceeded);
    }
    let file = File::open(path).map_err(|_| MigrationError::Io)?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| MigrationError::Io)?;
    if bytes.len() as u64 > limit {
        return Err(MigrationError::LimitExceeded);
    }
    if bytes.len() as u64 != metadata.len() {
        return Err(MigrationError::Conflict);
    }
    Ok(Some(bytes))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TintChoice {
    pub rgb: [u8; 3],
    pub depth: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub codex_path: String,
    pub codex_model: String,
    pub codex_effort: String,
    pub examples_per_word: usize,
    pub batch_words: usize,
    pub minutes: u32,
    pub new_per_day: usize,
    pub skills: Vec<Skill>,
    pub topic: String,
    pub font_scale: f32,
    pub ai_daily_limit: u32,
    pub voice_id: String,
    pub slow_speech: bool,
    /// None preserves the old normal/slow selection until the user changes speed.
    pub speech_rate: Option<f64>,
    pub speech_volume: f64,
    pub speech_repeat: bool,
    pub page_tint: TintChoice,
    pub input_tint: TintChoice,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            codex_path: "codex".into(),
            codex_model: String::new(),
            codex_effort: String::new(),
            examples_per_word: 6,
            batch_words: 5,
            minutes: 5,
            new_per_day: 3,
            skills: vec![Skill::Recall, Skill::Usage],
            topic: "すべて".into(),
            font_scale: 0.8,
            ai_daily_limit: 10,
            voice_id: String::new(),
            slow_speech: false,
            speech_rate: None,
            speech_volume: 0.5,
            speech_repeat: false,
            page_tint: TintChoice::default(),
            input_tint: TintChoice::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Review {
    pub key: String,
    pub at: i64,
    pub date: String,
    pub grade: Grade,
    pub assisted: bool,
    pub method: String,
    pub first: bool,
    pub elapsed_days: f64,
    pub seconds: u32,
    pub self_assessed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub version: u32,
    pub settings: Settings,
    pub memories: BTreeMap<String, Memory>,
    pub reviews: Vec<Review>,
    pub suspended: BTreeSet<String>,
    /// Recoverable deletion: hide from library and scheduling, retain all data.
    #[serde(default)]
    pub deleted_entries: BTreeSet<String>,
    #[serde(default)]
    pub chat_action: Option<(String, crate::chat_action::Action)>,
    pub ai_calls: BTreeMap<String, u32>,
    pub study_seconds: BTreeMap<String, u32>,
    #[serde(default)]
    pub deck_versions: BTreeMap<String, String>,
    #[serde(default)]
    pub writing_logs: Vec<WritingLog>,
    #[serde(default)]
    pub japanese_drafts: BTreeMap<String, String>,
    #[serde(default)]
    pub chats: Vec<crate::chat::Conversation>,
    #[serde(default)]
    pub material_draft: Option<crate::material::Draft>,
    #[serde(default)]
    pub material_sources: Vec<crate::material::Source>,
    pub audio_history: Option<RootRef>,
}

impl<'de> Deserialize<'de> for Progress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = ProgressWire::deserialize(deserializer)?;
        normalize_progress(wire)
            .map(|decoded| decoded.progress)
            .map_err(|error| serde::de::Error::custom(error.message()))
    }
}

#[derive(Debug)]
enum HistoryField {
    Missing,
    Present(Option<RootRef>),
}

impl Default for HistoryField {
    fn default() -> Self {
        Self::Missing
    }
}

impl<'de> Deserialize<'de> for HistoryField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Option::<RootRef>::deserialize(deserializer).map(Self::Present)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProgressWire {
    version: u32,
    settings: Settings,
    memories: BTreeMap<String, Memory>,
    reviews: Vec<Review>,
    suspended: BTreeSet<String>,
    #[serde(default)]
    deleted_entries: BTreeSet<String>,
    #[serde(default)]
    chat_action: Option<(String, crate::chat_action::Action)>,
    ai_calls: BTreeMap<String, u32>,
    study_seconds: BTreeMap<String, u32>,
    #[serde(default)]
    deck_versions: BTreeMap<String, String>,
    #[serde(default)]
    writing_logs: Vec<WritingLog>,
    #[serde(default)]
    japanese_drafts: BTreeMap<String, String>,
    #[serde(default)]
    chats: Vec<crate::chat::Conversation>,
    #[serde(default)]
    material_draft: Option<crate::material::Draft>,
    #[serde(default)]
    material_sources: Vec<crate::material::Source>,
    #[serde(default)]
    audio_history: HistoryField,
}

#[derive(Debug)]
struct DecodedProgress {
    wire_version: u32,
    progress: Progress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProgressReadError {
    InvalidDocument,
    UnsupportedVersion,
    LimitExceeded,
    UnsafePath,
    Io,
}

impl ProgressReadError {
    fn message(self) -> &'static str {
        match self {
            Self::InvalidDocument => "学習記録が不正です。元ファイルは変更していません。",
            Self::UnsupportedVersion => {
                "学習記録の版に対応していません。元ファイルは変更していません。"
            }
            Self::LimitExceeded => {
                "学習記録が読取上限を超えています。元ファイルは変更していません。"
            }
            Self::UnsafePath => {
                "学習記録に安全でないパスがあります。元ファイルは変更していません。"
            }
            Self::Io => "学習記録を読み取れません。元ファイルは変更していません。",
        }
    }

    fn migration_error(self) -> MigrationError {
        match self {
            Self::InvalidDocument => MigrationError::InvalidDocument,
            Self::UnsupportedVersion => MigrationError::UnsupportedVersion,
            Self::LimitExceeded => MigrationError::LimitExceeded,
            Self::UnsafePath => MigrationError::UnsafePath,
            Self::Io => MigrationError::Io,
        }
    }

    fn history_error(self) -> HistoryError {
        HistoryError {
            kind: match self {
                Self::InvalidDocument => HistoryErrorKind::InvalidDocument,
                Self::UnsupportedVersion => HistoryErrorKind::UnsupportedVersion,
                Self::LimitExceeded => HistoryErrorKind::LimitExceeded,
                Self::UnsafePath => HistoryErrorKind::UnsafePath,
                Self::Io => HistoryErrorKind::Io,
            },
        }
    }
}

fn normalize_progress(wire: ProgressWire) -> Result<DecodedProgress, ProgressReadError> {
    let audio_history = match (wire.version, wire.audio_history) {
        (1, HistoryField::Missing | HistoryField::Present(None)) => None,
        (2, HistoryField::Present(root)) => root,
        (1 | 2, _) => return Err(ProgressReadError::InvalidDocument),
        _ => return Err(ProgressReadError::UnsupportedVersion),
    };
    let progress = Progress {
        version: 2,
        settings: wire.settings,
        memories: wire.memories,
        reviews: wire.reviews,
        suspended: wire.suspended,
        deleted_entries: wire.deleted_entries,
        chat_action: wire.chat_action,
        ai_calls: wire.ai_calls,
        study_seconds: wire.study_seconds,
        deck_versions: wire.deck_versions,
        writing_logs: wire.writing_logs,
        japanese_drafts: wire.japanese_drafts,
        chats: wire.chats,
        material_draft: wire.material_draft,
        material_sources: wire.material_sources,
        audio_history,
    };
    progress
        .validate()
        .map_err(|_| ProgressReadError::InvalidDocument)?;
    Ok(DecodedProgress {
        wire_version: wire.version,
        progress,
    })
}

fn decode_progress(bytes: &[u8]) -> Result<DecodedProgress, ProgressReadError> {
    let wire = serde_json::from_slice::<ProgressWire>(bytes)
        .map_err(|_| ProgressReadError::InvalidDocument)?;
    normalize_progress(wire)
}

fn progress_metadata(
    path: &Path,
    directory: bool,
) -> Result<Option<fs::Metadata>, ProgressReadError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ProgressReadError::Io),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(ProgressReadError::UnsafePath);
        }
    }
    if metadata.file_type().is_symlink()
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(ProgressReadError::UnsafePath);
    }
    Ok(Some(metadata))
}

fn preserve_daily_backup_with_publisher<D>(
    root: &Path,
    old_bytes: &[u8],
    publish_daily: D,
) -> Result<(), String>
where
    D: FnOnce(&Path, &[u8]) -> Result<(), String>,
{
    let backups = root.join("backups");
    let path = backups.join(format!(
        "progress-{}.json",
        chrono::Local::now().format("%Y-%m-%d")
    ));
    migration_paths(root, &backups, &path).map_err(MigrationError::message)?;
    if migration_metadata(&path, false)
        .map_err(MigrationError::message)?
        .is_some()
    {
        return Ok(());
    }
    if migration_metadata(&backups, true)
        .map_err(MigrationError::message)?
        .is_none()
    {
        fs::create_dir(&backups).map_err(|_| "日別退避先を作成できません。".to_owned())?;
    }
    // Recheck after directory creation; never replace an existing daily backup.
    migration_paths(root, &backups, &path).map_err(MigrationError::message)?;
    if migration_metadata(&path, false)
        .map_err(MigrationError::message)?
        .is_some()
    {
        return Ok(());
    }
    publish_daily(&path, old_bytes)
}

enum ProgressRootPolicy {
    RequireExisting,
    AllowAbsent,
}

fn progress_root_exists(
    absolute_root: &Path,
    policy: ProgressRootPolicy,
) -> Result<bool, ProgressReadError> {
    let ancestors: Vec<_> = absolute_root.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        if progress_metadata(ancestor, true)?.is_none() {
            return match policy {
                ProgressRootPolicy::RequireExisting => Err(ProgressReadError::Io),
                ProgressRootPolicy::AllowAbsent => Ok(false),
            };
        }
    }
    Ok(true)
}

fn read_progress_bytes(root: &Path, limit: u64) -> Result<Option<Vec<u8>>, ProgressReadError> {
    use std::io::Read;
    let absolute = std::path::absolute(root).map_err(|_| ProgressReadError::Io)?;
    progress_root_exists(&absolute, ProgressRootPolicy::RequireExisting)?;
    let path = absolute.join("progress.json");
    let Some(metadata) = progress_metadata(&path, false)? else {
        // Only a missing leaf under verified ordinary ancestors is an empty store.
        return Ok(None);
    };
    if metadata.len() > limit {
        return Err(ProgressReadError::LimitExceeded);
    }
    // Even NotFound here is I/O failure: the previously observed leaf vanished.
    let file = File::open(&path).map_err(|_| ProgressReadError::Io)?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ProgressReadError::Io)?;
    if bytes.len() as u64 > limit {
        return Err(ProgressReadError::LimitExceeded);
    }
    Ok(Some(bytes))
}

fn read_progress_typed(
    root: &Path,
    limit: u64,
) -> Result<Option<DecodedProgress>, ProgressReadError> {
    read_progress_bytes(root, limit)?
        .map(|bytes| decode_progress(&bytes))
        .transpose()
}

pub(crate) fn read_progress_for_backup(root: &Path) -> Result<Option<Progress>, String> {
    let absolute =
        std::path::absolute(root).map_err(|_| ProgressReadError::Io.message().to_owned())?;
    if !progress_root_exists(&absolute, ProgressRootPolicy::AllowAbsent)
        .map_err(|error| error.message().to_owned())?
    {
        return Ok(None);
    }
    if crate::commit::pending_checked(&absolute).map_err(|error| error.message())? {
        return Err("未完了の教材保存があります。バックアップを停止しました。".into());
    }
    // Recheck the ancestors: disappearance after the first check is an I/O error.
    read_progress_typed(&absolute, crate::commit::PROGRESS_LIMIT)
        .map(|decoded| decoded.map(|decoded| decoded.progress))
        .map_err(|error| error.message().to_owned())
}

pub struct ProgressHistoryHead;

impl CommittedHistoryHead for ProgressHistoryHead {
    fn read_current(&self, storage: &Storage) -> Result<Option<RootRef>, HistoryError> {
        read_progress_typed(&storage.dir, crate::commit::PROGRESS_LIMIT)
            .map(|decoded| decoded.and_then(|decoded| decoded.progress.audio_history))
            .map_err(ProgressReadError::history_error)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WritingLog {
    pub key: String,
    pub at: i64,
    pub problem: crate::learning::Exercise,
    pub answer: String,
    pub feedback: String,
    pub revision: bool,
}
impl Default for Progress {
    fn default() -> Self {
        Self {
            version: 2,
            settings: Settings::default(),
            memories: BTreeMap::new(),
            reviews: Vec::new(),
            suspended: BTreeSet::new(),
            deleted_entries: BTreeSet::new(),
            chat_action: None,
            ai_calls: BTreeMap::new(),
            study_seconds: BTreeMap::new(),
            deck_versions: BTreeMap::new(),
            writing_logs: Vec::new(),
            japanese_drafts: BTreeMap::new(),
            chats: Vec::new(),
            material_draft: None,
            material_sources: Vec::new(),
            audio_history: None,
        }
    }
}
impl Progress {
    /// Mutates only the deletion marker. Callers persist a clone before publishing it.
    pub fn set_chat_deleted(&mut self, id: &str, deleted: bool) -> Result<(), String> {
        let index = self
            .chats
            .iter()
            .position(|c| c.id == id)
            .ok_or("会話が見つかりません。")?;
        if self.chats[index].deleted_at.is_some() == deleted {
            return Ok(());
        }
        if deleted
            && (self
                .chat_action
                .as_ref()
                .is_some_and(|(chat_id, _)| chat_id == id)
                || self
                    .material_draft
                    .as_ref()
                    .is_some_and(|draft| draft.source.conversation_id == id))
        {
            return Err(
                "この会話の教材操作・教材案を確定または取り消してから削除してください。".into(),
            );
        }
        let previous = self.chats[index].deleted_at;
        self.chats[index].deleted_at = deleted.then(|| chrono::Utc::now().timestamp());
        if let Err(error) = self.validate() {
            self.chats[index].deleted_at = previous;
            return Err(error);
        }
        Ok(())
    }
    pub fn complete_chat(
        &mut self,
        id: &str,
        question: String,
        reply: crate::chat_action::ChatReply,
    ) -> Result<(), String> {
        let mut next = self.clone();
        let chat = next
            .chats
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("回答の保存先の会話が見つかりません。")?;
        chat.complete(question, reply.answer, reply.execution)?;
        if !chat.title_manual {
            chat.title = reply.title;
        }
        next.chat_action = reply
            .action
            .filter(|a| a.operation != crate::chat_action::Operation::Organize)
            .map(|a| (id.to_owned(), a));
        next.validate()?;
        *self = next;
        Ok(())
    }
    pub fn reconcile_deck(&mut self, deck: &[crate::model::Entry]) -> usize {
        let mut changed = 0;
        for entry in deck {
            let fingerprint = entry.fingerprint();
            if self
                .deck_versions
                .get(&entry.id)
                .is_some_and(|old| old != &fingerprint)
            {
                let prefix = format!("{}:", entry.id);
                self.memories.retain(|key, _| !key.starts_with(&prefix));
                changed += 1;
            }
            self.deck_versions.insert(entry.id.clone(), fingerprint);
        }
        changed
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.settings.page_tint.depth > 100 || self.settings.input_tint.depth > 100 {
            return Err("配色の濃さは0から100までの整数で指定してください。".into());
        }
        if self
            .settings
            .speech_rate
            .is_some_and(|rate| !rate.is_finite() || !(0.5..=4.0).contains(&rate))
            || !self.settings.speech_volume.is_finite()
            || !(0.0..=1.0).contains(&self.settings.speech_volume)
            || self.settings.codex_effort.len() > 64
            || !self
                .settings
                .codex_effort
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err("読み上げ速度・音量またはeffortの設定値が不正です。".into());
        }
        if let Some(draft) = &self.material_draft {
            draft.validate_evidence()?;
        }
        for source in &self.material_sources {
            source.validate()?;
        }
        // An editable proposal may be incomplete; validate it only at commit.
        if serde_json::to_vec(&self.material_draft)
            .map_err(|e| e.to_string())?
            .len()
            > 4_000_000
            || self.material_sources.len() > 10000
        {
            return Err("教材案または会話参照の保存上限を超えました。".into());
        }
        if self.chats.iter().filter(|c| c.deleted_at.is_none()).count() > crate::chat::MAX_CHATS {
            return Err(
                "通常のチャットは50件までです。不要な会話をごみ箱へ移動してください。".into(),
            );
        }
        if self.chats.iter().filter(|c| c.deleted_at.is_some()).count()
            > crate::chat::MAX_TRASH_CHATS
        {
            return Err("チャットごみ箱は500件までです。原本保護のため自動削除せず、この操作を停止しました。".into());
        }
        let mut chat_ids = BTreeSet::new();
        for chat in &self.chats {
            chat.validate()?;
            if !chat_ids.insert(&chat.id) {
                return Err("会話IDが重複しています。".into());
            }
        }
        if let Some((id, action)) = &self.chat_action {
            if !chat_ids.contains(id)
                || action.base.chars().count() > 200
                || action.base.chars().any(char::is_control)
                || action.entry_id.as_ref().is_some_and(|s| s.len() > 1000)
            {
                return Err("保存されたチャット操作が不正です。".into());
            }
        }
        if serde_json::to_vec(&self.chats)
            .map_err(|e| e.to_string())?
            .len()
            > 20_000_000
        {
            return Err("チャットの合計が20MBを超えています。".into());
        }
        if self.version != 2 {
            return Err("対応していないデータ形式です。".into());
        }
        if let Some(root) = &self.audio_history {
            root.validate()
                .map_err(|_| "音声履歴の参照が不正です。".to_owned())?;
        }
        if self.settings.minutes == 0
            || self.settings.minutes > 30
            || self.settings.new_per_day > 20
            || !(3..=12).contains(&self.settings.examples_per_word)
            || !(1..=3000).contains(&self.settings.batch_words)
            || self.settings.skills.is_empty()
            || self.settings.ai_daily_limit > 1000
            || !(0.5..=1.6).contains(&self.settings.font_scale)
        {
            return Err("設定値が範囲外です。".into());
        }
        if self.memories.values().any(|m| {
            !m.stability.is_finite()
                || m.stability <= 0.0
                || m.stability > 180.0
                || m.cue_chars > 2
                || m.last < 0
                || m.due < 0
        }) {
            return Err("復習データが不正です。".into());
        }
        Ok(())
    }
    pub fn record(
        &mut self,
        key: String,
        grade: Grade,
        assisted: bool,
        method: &str,
        now: i64,
        date: &str,
        seconds: u32,
        self_assessed: bool,
    ) {
        let m = self.memories.entry(key.clone()).or_default();
        let first = m.reviews == 0;
        let elapsed_days = if first {
            0.0
        } else {
            now.saturating_sub(m.last).max(0) as f64 / 86400.0
        };
        let effective = if assisted && matches!(grade, Grade::Good | Grade::Easy) {
            Grade::Hard
        } else {
            grade
        };
        m.apply(effective, assisted, now);
        self.reviews.push(Review {
            key,
            at: now,
            date: date.into(),
            grade: effective,
            assisted,
            method: method.into(),
            first,
            elapsed_days,
            seconds,
            self_assessed,
        });
    }
    pub fn observed_retention(&self, days: f64) -> Option<(usize, usize)> {
        let relevant: Vec<_> = self
            .reviews
            .iter()
            .filter(|r| r.elapsed_days >= days && !r.assisted && !r.first)
            .collect();
        let total = relevant.len();
        if total == 0 {
            None
        } else {
            Some((
                relevant
                    .iter()
                    .filter(|r| matches!(r.grade, Grade::Good | Grade::Easy))
                    .count(),
                total,
            ))
        }
    }
}

pub struct Storage {
    pub dir: PathBuf,
    _lock: File,
    #[cfg(feature = "early-trial")]
    early_trial: bool,
}

#[cfg(feature = "early-trial")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrialOpenStage {
    BeforeWrites,
    StorageInitializationStarted,
}

#[cfg(feature = "early-trial")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrialOpenReason {
    RootUnavailable,
    UnsafeRoot,
    HistoryPresent,
    InvalidProgressOrPending,
    StorageIo,
}

#[cfg(feature = "early-trial")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrialOpenFailure {
    stage: TrialOpenStage,
    reason: TrialOpenReason,
}

#[cfg(feature = "early-trial")]
fn open_early_trial(root: PathBuf, normal: PathBuf) -> Result<Storage, TrialOpenFailure> {
    #[cfg(windows)]
    {
        // Serialize validation/initialization/registration with existing storage operations.
        let _guard = acquire_progress_write().map_err(|_| TrialOpenFailure {
            stage: TrialOpenStage::BeforeWrites,
            reason: TrialOpenReason::StorageIo,
        })?;
        let before = |reason| TrialOpenFailure {
            stage: TrialOpenStage::BeforeWrites,
            reason,
        };
        if TRIAL_ROOTS
            .get()
            .is_some_and(|registered| registered.trial != root || registered.normal != normal)
        {
            return Err(before(TrialOpenReason::UnsafeRoot));
        }
        let mut checked = external_destination_windows::trial_preflight(&root, &normal)
            .map_err(|_| before(TrialOpenReason::UnsafeRoot))?;
        if checked.root_exists() {
            check_early_trial_contents(&root).map_err(before)?;
        }
        checked
            .recheck()
            .map_err(|_| before(TrialOpenReason::UnsafeRoot))?;

        let mut stage = TrialOpenStage::BeforeWrites;
        checked
            .create_root(&mut stage)
            .map_err(|error| TrialOpenFailure {
                stage,
                reason: match error {
                    ExternalDestinationError::Io => TrialOpenReason::StorageIo,
                    _ => TrialOpenReason::UnsafeRoot,
                },
            })?;
        checked.recheck().map_err(|_| TrialOpenFailure {
            stage,
            reason: TrialOpenReason::UnsafeRoot,
        })?;
        // Existing roots have not performed I/O that can modify storage yet.
        // Once a mkdir or lock operation starts, keep that stage on every error.
        stage = TrialOpenStage::StorageInitializationStarted;
        let started = |reason| TrialOpenFailure { stage, reason };
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("app.lock"))
            .map_err(|_| started(TrialOpenReason::StorageIo))?;
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| started(TrialOpenReason::StorageIo))?;
        checked
            .recheck()
            .map_err(|_| started(TrialOpenReason::UnsafeRoot))?;
        let path = atomic_temp_path(&root.join(".ww5-early-trial-probe"));
        #[cfg(all(test, windows, feature = "early-trial"))]
        use early_trial_probe_tests::{observe_probe, ProbePoint as P};
        #[cfg(all(test, windows, feature = "early-trial"))]
        observe_probe(P::BeforeCreate, &path).expect("observation only");
        let mut probe = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| started(TrialOpenReason::StorageIo))?;
        #[cfg(all(test, windows, feature = "early-trial"))]
        observe_probe(P::Created, &path).expect("observation only");
        let written = (|| -> std::io::Result<()> {
            #[cfg(all(test, windows, feature = "early-trial"))]
            observe_probe(P::BeforeWrite, &path)?;
            probe.write_all(b"WordWeave5 early-trial storage probe\n")?;
            #[cfg(all(test, windows, feature = "early-trial"))]
            observe_probe(P::Written, &path).expect("observation only");
            #[cfg(all(test, windows, feature = "early-trial"))]
            observe_probe(P::BeforeSync, &path)?;
            probe.sync_all()?;
            #[cfg(all(test, windows, feature = "early-trial"))]
            observe_probe(P::Synced, &path).expect("observation only");
            Ok(())
        })();
        drop(probe);
        #[cfg(all(test, windows, feature = "early-trial"))]
        observe_probe(P::Closed, &path).expect("observation only");
        let removed = (|| -> std::io::Result<()> {
            #[cfg(all(test, windows, feature = "early-trial"))]
            observe_probe(P::BeforeRemove, &path)?;
            fs::remove_file(&path)?;
            #[cfg(all(test, windows, feature = "early-trial"))]
            observe_probe(P::Removed, &path).expect("observation only");
            Ok(())
        })();
        if written.is_err() || removed.is_err() {
            return Err(started(TrialOpenReason::StorageIo));
        }
        checked
            .recheck()
            .map_err(|_| started(TrialOpenReason::UnsafeRoot))?;
        // The guard prevents competing open calls from registering a different pair.
        if TRIAL_ROOTS.get().is_none() {
            TRIAL_ROOTS
                .set(TrialRoots {
                    trial: root.clone(),
                    normal,
                })
                .map_err(|_| started(TrialOpenReason::UnsafeRoot))?;
        }
        Ok(Storage {
            dir: root,
            _lock: lock,
            early_trial: true,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (root, normal);
        Err(TrialOpenFailure {
            stage: TrialOpenStage::BeforeWrites,
            reason: TrialOpenReason::UnsafeRoot,
        })
    }
}

#[cfg(feature = "early-trial")]
struct TrialRoots {
    trial: PathBuf,
    normal: PathBuf,
}

#[cfg(feature = "early-trial")]
static TRIAL_ROOTS: std::sync::OnceLock<TrialRoots> = std::sync::OnceLock::new();

#[cfg(feature = "early-trial")]
fn resolve_early_trial_roots() -> Result<TrialRoots, TrialOpenFailure> {
    if let Some(roots) = TRIAL_ROOTS.get() {
        return Ok(TrialRoots {
            trial: roots.trial.clone(),
            normal: roots.normal.clone(),
        });
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(TrialOpenFailure {
            stage: TrialOpenStage::BeforeWrites,
            reason: TrialOpenReason::RootUnavailable,
        })?;
    Ok(TrialRoots {
        trial: local.join("WordWeave5-EarlyTrial"),
        normal: local.join("WordWeave5"),
    })
}

#[cfg(feature = "early-trial")]
fn check_early_trial_contents(root: &Path) -> Result<(), TrialOpenReason> {
    let progress = read_progress_typed(root, crate::commit::PROGRESS_LIMIT)
        .map_err(|_| TrialOpenReason::InvalidProgressOrPending)?;
    if progress.is_some_and(|decoded| decoded.progress.audio_history.is_some()) {
        return Err(TrialOpenReason::HistoryPresent);
    }
    crate::commit::check_early_trial_recovery(root)
        .map_err(|_| TrialOpenReason::InvalidProgressOrPending)
}

#[cfg(feature = "early-trial")]
impl TrialOpenFailure {
    fn message(self) -> String {
        let reason = match self.reason {
            TrialOpenReason::RootUnavailable => "試用専用の保存先を決定できません。",
            TrialOpenReason::UnsafeRoot => "試用専用の保存先を安全に利用できません。",
            TrialOpenReason::HistoryPresent => "音声履歴を含むため、早期試用では開けません。",
            TrialOpenReason::InvalidProgressOrPending => "試用の学習記録または保存途中の記録を確認できません。音声履歴を含む記録にも対応していません。",
            TrialOpenReason::StorageIo => "試用専用の保存先を読み書きできません。",
        };
        let stage = match self.stage {
            TrialOpenStage::BeforeWrites => "起動前の検査で停止しました。元データは変更していません。",
            TrialOpenStage::StorageInitializationStarted => "試用保存先の初期化を完了できませんでした。試用内に作成済みのフォルダーや確認用ファイルが残っている場合があります。",
        };
        format!("{reason}\n{stage}")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HistoryCommitOutcome {
    Committed(crate::audio_history::CommittedHistory),
    CancelledBeforeCommit,
}

impl Storage {
    #[cfg(all(windows, not(feature = "early-trial")))]
    pub(crate) fn try_clone_for_history(&self) -> Result<Self, HistoryError> {
        Ok(Self {
            dir: self.dir.clone(),
            _lock: self._lock.try_clone().map_err(|_| HistoryError {
                kind: HistoryErrorKind::Io,
            })?,
        })
    }

    #[cfg(all(test, windows, not(feature = "early-trial")))]
    pub(crate) fn commit_history_test(
        &self,
        published: &crate::audio_history::PublishedHistory,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        faults: &dyn ProgressFaults,
    ) -> Result<HistoryCommitOutcome, HistoryError> {
        self.commit_history_with_limit_and_faults(
            published,
            cancel,
            crate::commit::PROGRESS_LIMIT,
            faults,
        )
    }

    pub fn commit_history(
        &self,
        published: &crate::audio_history::PublishedHistory,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<HistoryCommitOutcome, HistoryError> {
        self.commit_history_with_limit_and_faults(
            published,
            cancel,
            crate::commit::PROGRESS_LIMIT,
            &NoProgressFaults,
        )
    }

    fn commit_history_with_limit_and_faults(
        &self,
        published: &crate::audio_history::PublishedHistory,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        limit: u64,
        faults: &dyn ProgressFaults,
    ) -> Result<HistoryCommitOutcome, HistoryError> {
        self.commit_history_with_publisher(published, cancel, limit, faults, atomic_write)
    }

    fn commit_history_with_publisher<P>(
        &self,
        published: &crate::audio_history::PublishedHistory,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        limit: u64,
        faults: &dyn ProgressFaults,
        publish: P,
    ) -> Result<HistoryCommitOutcome, HistoryError>
    where
        P: FnOnce(&Path, &[u8]) -> Result<(), String>,
    {
        self.commit_history_observed(published, cancel, limit, faults, publish)
            .map(|(outcome, _)| outcome)
    }

    #[cfg(all(windows, not(feature = "early-trial")))]
    pub(crate) fn commit_sending(
        &self,
        published: &crate::audio_history::PublishedHistory,
        cancel: &std::sync::atomic::AtomicBool,
        faults: &dyn ProgressFaults,
        #[cfg(test)] after_write: impl FnOnce() -> Result<(), HistoryError>,
    ) -> Result<(HistoryCommitOutcome, bool), HistoryError> {
        self.commit_history_observed(
            published,
            Some(cancel),
            crate::commit::PROGRESS_LIMIT,
            faults,
            |path, bytes| {
                atomic_write(path, bytes)?;
                #[cfg(test)]
                after_write().map_err(|_| "history publisher fault".to_owned())?;
                Ok(())
            },
        )
    }

    // The second value requires a new write AND clean publication under this
    // guard. The ordinary API deliberately recovers idempotent commits as well.
    fn commit_history_observed<P>(
        &self,
        published: &crate::audio_history::PublishedHistory,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        limit: u64,
        faults: &dyn ProgressFaults,
        publish: P,
    ) -> Result<(HistoryCommitOutcome, bool), HistoryError>
    where
        P: FnOnce(&Path, &[u8]) -> Result<(), String>,
    {
        use crate::audio_history::HistoryWriter;

        let guard = acquire_progress_write().map_err(history_commit_gate_error)?;
        history_commit_pending(&self.dir)?;
        let old_bytes =
            read_progress_bytes(&self.dir, limit).map_err(ProgressReadError::history_error)?;
        let mut next = old_bytes
            .as_deref()
            .map(decode_progress)
            .transpose()
            .map_err(ProgressReadError::history_error)?
            .map(|decoded| decoded.progress)
            .unwrap_or_default();

        // A completed operation wins over cancellation, including after intent cleanup.
        match HistoryWriter::confirm_publication(self, published) {
            Ok(committed) => {
                self.history_commit_snapshot_unchanged(old_bytes.as_deref(), limit)?;
                if next.audio_history.as_ref() != Some(&committed.current) {
                    return Err(HistoryError {
                        kind: HistoryErrorKind::Conflict,
                    });
                }
                return Ok((HistoryCommitOutcome::Committed(committed), false));
            }
            Err(error) if error.kind == HistoryErrorKind::Busy => {}
            Err(error) => return Err(error),
        }
        if next.audio_history != published.base {
            return Err(HistoryError {
                kind: HistoryErrorKind::Conflict,
            });
        }
        // Busy is only a candidate: strict intent and exact mutation authority remain mandatory.
        HistoryWriter::verify_publication_under_guard(self, published, &guard)?;
        self.history_commit_snapshot_unchanged(old_bytes.as_deref(), limit)?;
        next.audio_history = Some(published.next.clone());
        next.validate().map_err(|_| HistoryError {
            kind: HistoryErrorKind::InvalidDocument,
        })?;
        let next_bytes = serde_json::to_vec_pretty(&next).map_err(|_| HistoryError {
            kind: HistoryErrorKind::InvalidDocument,
        })?;
        if next_bytes.len() as u64 > limit {
            return Err(HistoryError {
                kind: HistoryErrorKind::LimitExceeded,
            });
        }
        preserve_v1_before_v2_under_guard(
            &self.dir,
            old_bytes.as_deref(),
            2,
            limit,
            &guard,
            faults,
        )
        .map_err(history_commit_migration_error)?;

        if faults.check(ProgressCheckpoint::BeforePointer).is_err() {
            return self
                .history_commit_readback(
                    published,
                    old_bytes.as_deref(),
                    &next_bytes,
                    limit,
                    &guard,
                    true,
                )
                .map(|outcome| (outcome, false));
        }
        self.history_commit_snapshot_unchanged(old_bytes.as_deref(), limit)?;
        guard.ensure_writable().map_err(history_commit_gate_error)?;
        let path = self.dir.join("progress.json");
        // No callback, wait or further validation may intervene after this final acquire load.
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            return Ok((HistoryCommitOutcome::CancelledBeforeCommit, false));
        }
        let publish_failed = publish(&path, &next_bytes).is_err();
        let after_failed = faults.check(ProgressCheckpoint::AfterPointer).is_err();
        self.history_commit_readback(
            published,
            old_bytes.as_deref(),
            &next_bytes,
            limit,
            &guard,
            publish_failed || after_failed,
        )
        .map(|outcome| (outcome, !publish_failed && !after_failed))
    }

    fn history_commit_snapshot_unchanged(
        &self,
        old_bytes: Option<&[u8]>,
        limit: u64,
    ) -> Result<(), HistoryError> {
        history_commit_pending(&self.dir)?;
        let current =
            read_progress_bytes(&self.dir, limit).map_err(ProgressReadError::history_error)?;
        if current.as_deref() != old_bytes {
            return Err(HistoryError {
                kind: HistoryErrorKind::Conflict,
            });
        }
        Ok(())
    }

    fn history_commit_readback(
        &self,
        published: &crate::audio_history::PublishedHistory,
        old_bytes: Option<&[u8]>,
        next_bytes: &[u8],
        limit: u64,
        guard: &ProgressWriteGuard,
        failed: bool,
    ) -> Result<HistoryCommitOutcome, HistoryError> {
        // Any failure to prove exact old or exact new is an unknown outcome, never a rollback.
        let observed = (|| {
            history_commit_pending(&self.dir)?;
            let actual =
                read_progress_bytes(&self.dir, limit).map_err(ProgressReadError::history_error)?;
            let decoded = actual
                .as_deref()
                .map(decode_progress)
                .transpose()
                .map_err(ProgressReadError::history_error)?;
            if actual.as_deref() == Some(next_bytes) {
                let committed =
                    crate::audio_history::HistoryWriter::confirm_publication(self, published)?;
                if committed.current != published.next {
                    return Err(HistoryError {
                        kind: HistoryErrorKind::Conflict,
                    });
                }
                self.history_commit_snapshot_unchanged(Some(next_bytes), limit)?;
                Ok(Some(committed))
            } else if actual.as_deref() == old_bytes {
                if let Some(root) = decoded.and_then(|decoded| decoded.progress.audio_history) {
                    crate::audio_history::HistoryReader::with_limits(
                        self,
                        crate::audio_history::HistoryLimits {
                            max_nodes: 100_000,
                            max_total_bytes: u64::MAX,
                        },
                    )?
                    .verify_closure(&root)?;
                }
                self.history_commit_snapshot_unchanged(old_bytes, limit)?;
                Ok(None)
            } else {
                Err(HistoryError {
                    kind: HistoryErrorKind::Conflict,
                })
            }
        })();
        match observed {
            Ok(Some(committed)) => Ok(HistoryCommitOutcome::Committed(committed)),
            Ok(None) => Err(HistoryError {
                kind: if failed {
                    HistoryErrorKind::Io
                } else {
                    HistoryErrorKind::Busy
                },
            }),
            Err(_) => {
                guard.block_writes();
                Err(HistoryError {
                    kind: HistoryErrorKind::Io,
                })
            }
        }
    }
}

fn history_commit_gate_error(error: ProgressGateError) -> HistoryError {
    HistoryError {
        kind: match error {
            ProgressGateError::Reentrant => HistoryErrorKind::Busy,
            ProgressGateError::Poisoned | ProgressGateError::WriteBlocked => HistoryErrorKind::Io,
        },
    }
}

fn history_commit_migration_error(error: MigrationError) -> HistoryError {
    HistoryError {
        kind: match error {
            MigrationError::Gate(error) => return history_commit_gate_error(error),
            MigrationError::InvalidDocument => HistoryErrorKind::InvalidDocument,
            MigrationError::UnsupportedVersion => HistoryErrorKind::UnsupportedVersion,
            MigrationError::LimitExceeded => HistoryErrorKind::LimitExceeded,
            MigrationError::UnsafePath => HistoryErrorKind::UnsafePath,
            MigrationError::Conflict => HistoryErrorKind::Conflict,
            MigrationError::Io => HistoryErrorKind::Io,
        },
    }
}

fn history_commit_pending(root: &Path) -> Result<(), HistoryError> {
    let pending = crate::commit::pending_checked(root).map_err(|error| HistoryError {
        kind: match error {
            crate::commit::PendingCheckError::UnsafePath => HistoryErrorKind::UnsafePath,
            crate::commit::PendingCheckError::Io => HistoryErrorKind::Io,
        },
    })?;
    if pending {
        return Err(HistoryError {
            kind: HistoryErrorKind::PendingMaterial,
        });
    }
    Ok(())
}

impl Storage {
    #[cfg(all(windows, not(feature = "early-trial")))]
    pub fn progress_writes_blocked(&self) -> bool {
        WRITES_STOPPED.get().is_some() || PROGRESS_WRITE.is_poisoned()
    }

    pub fn save_progress(&self, candidate: &Progress) -> Result<Progress, String> {
        self.save_progress_with_limit_and_faults(
            candidate,
            crate::commit::PROGRESS_LIMIT,
            &NoProgressFaults,
        )
    }

    fn save_progress_with_limit_and_faults(
        &self,
        candidate: &Progress,
        limit: u64,
        faults: &dyn ProgressFaults,
    ) -> Result<Progress, String> {
        self.save_progress_with_publisher(candidate, limit, faults, atomic_write)
    }

    fn save_progress_with_publisher<P>(
        &self,
        candidate: &Progress,
        limit: u64,
        faults: &dyn ProgressFaults,
        publish: P,
    ) -> Result<Progress, String>
    where
        P: FnOnce(&Path, &[u8]) -> Result<(), String>,
    {
        self.save_progress_with_publishers(candidate, limit, faults, publish, atomic_write)
    }

    fn save_progress_with_publishers<P, D>(
        &self,
        candidate: &Progress,
        limit: u64,
        faults: &dyn ProgressFaults,
        publish: P,
        publish_daily: D,
    ) -> Result<Progress, String>
    where
        P: FnOnce(&Path, &[u8]) -> Result<(), String>,
        D: FnOnce(&Path, &[u8]) -> Result<(), String>,
    {
        let guard = acquire_progress_write().map_err(ProgressGateError::message)?;
        if crate::commit::pending_checked(&self.dir)
            .map_err(crate::commit::PendingCheckError::message)?
        {
            return Err(
                "教材の保存途中です。ほかの記録を上書きせず再起動して復旧してください。".into(),
            );
        }
        // Decode the same raw snapshot used by migration, daily backup and readback.
        let old_bytes =
            read_progress_bytes(&self.dir, limit).map_err(|error| error.message().to_owned())?;
        let old = old_bytes
            .as_deref()
            .map(decode_progress)
            .transpose()
            .map_err(|error| error.message().to_owned())?;
        let latest_root = old.and_then(|decoded| decoded.progress.audio_history);
        if let Some(root) = &latest_root {
            crate::audio_history::HistoryReader::new(self)
                .verify_closure(root)
                .map_err(|_| {
                    "現在の音声履歴を確認できません。学習記録は変更していません。".to_owned()
                })?;
        }
        let mut next = candidate.clone();
        next.audio_history = latest_root;
        next.validate()?;
        let next_bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
        if next_bytes.len() as u64 > limit {
            return Err("学習記録が保存上限を超えています。元ファイルは変更していません。".into());
        }
        preserve_v1_before_v2_under_guard(
            &self.dir,
            old_bytes.as_deref(),
            next.version,
            limit,
            &guard,
            faults,
        )
        .map_err(MigrationError::message)?;
        if let Some(bytes) = &old_bytes {
            preserve_daily_backup_with_publisher(&self.dir, bytes, publish_daily)?;
        }
        guard
            .ensure_writable()
            .map_err(ProgressGateError::message)?;
        // A publisher error may follow a successful replace; its text is not evidence.
        let _published = publish(&self.dir.join("progress.json"), &next_bytes);
        match read_progress_bytes(&self.dir, limit) {
            Ok(actual) if actual.as_deref() == Some(next_bytes.as_slice()) => Ok(next),
            Ok(actual) if actual == old_bytes => {
                Err("学習記録は保存されていません。元の記録を保持しています。".into())
            }
            _ => {
                guard.block_writes();
                Err("保存結果を確認できません。回復確認が必要なため書き込みを停止しました。".into())
            }
        }
    }

    pub fn read_progress(&self) -> Result<Progress, String> {
        read_progress_typed(&self.dir, crate::commit::PROGRESS_LIMIT)
            .map(|decoded| decoded.map(|decoded| decoded.progress).unwrap_or_default())
            .map_err(|error| error.message().to_owned())
    }

    pub fn open() -> Result<Self, String> {
        #[cfg(feature = "early-trial")]
        {
            let roots = resolve_early_trial_roots().map_err(TrialOpenFailure::message)?;
            open_early_trial(roots.trial, roots.normal).map_err(TrialOpenFailure::message)
        }
        #[cfg(not(feature = "early-trial"))]
        Self::at(resolve_storage_root()?)
    }
    pub fn at(dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("app.lock"))
            .map_err(|e| e.to_string())?;
        fs2::FileExt::try_lock_exclusive(&lock)
            .map_err(|_| "ほかのWordWeave 5が起動中です。閉じてから再起動してください。")?;
        Ok(Self {
            dir,
            _lock: lock,
            #[cfg(feature = "early-trial")]
            early_trial: false,
        })
    }
    pub fn load(&self) -> Result<Progress, String> {
        let guard = acquire_progress_write().map_err(ProgressGateError::message)?;
        #[cfg(feature = "early-trial")]
        if self.early_trial {
            #[cfg(windows)]
            {
                let roots = TRIAL_ROOTS.get().ok_or("試用保存先を確認できません。")?;
                let checked =
                    external_destination_windows::trial_preflight(&self.dir, &roots.normal)
                        .map_err(ExternalDestinationError::message)?;
                check_early_trial_contents(&self.dir).map_err(|reason| {
                    TrialOpenFailure {
                        stage: TrialOpenStage::BeforeWrites,
                        reason,
                    }
                    .message()
                })?;
                checked
                    .recheck()
                    .map_err(ExternalDestinationError::message)?;
            }
            #[cfg(not(windows))]
            return Err("試用保存先を確認できません。".into());
        }
        crate::commit::recover_under_guard(&self.dir, &guard)?;
        self.read_progress()
    }
    pub fn save(&self, p: &Progress) -> Result<(), String> {
        self.save_with_limit(p, crate::commit::PROGRESS_LIMIT)
    }

    fn save_with_limit(&self, p: &Progress, limit: u64) -> Result<(), String> {
        self.save_with_limit_and_faults(p, limit, &NoProgressFaults)
    }

    fn save_with_limit_and_faults(
        &self,
        p: &Progress,
        limit: u64,
        faults: &dyn ProgressFaults,
    ) -> Result<(), String> {
        self.save_progress_with_limit_and_faults(p, limit, faults)
            .map(|_| ())
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    atomic_write_with_temp(path, bytes, &atomic_temp_path(path))
}

fn atomic_temp_path(path: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    path.with_extension(format!("tmp-{}-{stamp}", std::process::id()))
}

fn atomic_write_with_temp(path: &Path, bytes: &[u8], temp: &Path) -> Result<(), String> {
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e: std::io::Error| e.to_string())
}

pub fn resolve_storage_root() -> Result<PathBuf, String> {
    #[cfg(feature = "early-trial")]
    {
        return resolve_early_trial_roots()
            .map(|roots| roots.trial)
            .map_err(TrialOpenFailure::message);
    }
    #[cfg(not(feature = "early-trial"))]
    {
        let root = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATAが見つかりません。")?;
        Ok(Path::new(&root).join("WordWeave5"))
    }
}

pub fn write_external_file(root: &Path, dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let guard = acquire_external_export().map_err(ProgressGateError::message)?;
    write_external_file_under_guard(root, dest, bytes, &guard)
}

pub fn create_external_directory(root: &Path, dest: &Path) -> Result<(), String> {
    let guard = acquire_external_export().map_err(ProgressGateError::message)?;
    create_external_directory_under_guard(root, dest, &guard).map(|_| ())
}

pub fn write_external_bundle(
    root: &Path,
    dest: &Path,
    files: &[(&str, &[u8])],
    completion: (&str, &[u8]),
) -> Result<(), String> {
    let guard = acquire_external_export().map_err(ProgressGateError::message)?;
    validate_external_bundle_names(files, completion).map_err(ExternalDestinationError::message)?;
    let resolved = create_external_directory_under_guard(root, dest, &guard)?;
    #[cfg(all(test, windows))]
    i2_export_bundle_tests::observe_bundle(
        i2_export_bundle_tests::BundleStage::AfterDirectory,
        &resolved,
        &guard,
    );
    for (name, bytes) in files {
        write_external_file_under_guard(root, &resolved.join(name), bytes, &guard)?;
    }
    #[cfg(all(test, windows))]
    i2_export_bundle_tests::observe_bundle(
        i2_export_bundle_tests::BundleStage::BeforeCompletion,
        &resolved,
        &guard,
    );
    write_external_file_under_guard(root, &resolved.join(completion.0), completion.1, &guard)
}

fn validate_external_bundle_names(
    files: &[(&str, &[u8])],
    completion: (&str, &[u8]),
) -> Result<(), ExternalDestinationError> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        for (name, _) in files.iter().chain(std::iter::once(&completion)) {
            external_destination_windows::validate_bundle_leaf(OsStr::new(name))?;
        }
        for (index, (name, _)) in files.iter().enumerate() {
            for (other, _) in files[index + 1..]
                .iter()
                .chain(std::iter::once(&completion))
            {
                if external_destination_windows::same_planned_name(
                    OsStr::new(name),
                    OsStr::new(other),
                )? {
                    return Err(ExternalDestinationError::UnsafePath);
                }
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (files, completion);
        Err(ExternalDestinationError::IdentityUnavailable)
    }
}

#[derive(Debug)]
pub(crate) struct ExternalExportGuard {
    _guard: ProgressWriteGuard,
}

pub(crate) struct RestoreTarget<'s, 'g> {
    storage: &'s Storage,
    guard: &'g ProgressWriteGuard,
    #[cfg(windows)]
    state: external_destination_windows::RestoreState,
    _local: std::marker::PhantomData<std::rc::Rc<()>>,
}

pub(crate) fn observe_restore_target_under_guard<'s, 'g>(
    storage: &'s Storage,
    guard: &'g ProgressWriteGuard,
) -> Result<RestoreTarget<'s, 'g>, String> {
    #[cfg(all(windows, not(feature = "early-trial")))]
    {
        guard
            .ensure_writable()
            .map_err(ProgressGateError::message)?;
        let state = external_destination_windows::RestoreState::observe(storage)
            .map_err(|_| "復元先の安全性を確認できません。".to_owned())?;
        let target = RestoreTarget {
            storage,
            guard,
            state,
            _local: std::marker::PhantomData,
        };
        target.recheck()?;
        Ok(target)
    }
    #[cfg(any(not(windows), feature = "early-trial"))]
    {
        let _ = (storage, guard);
        Err("この環境では復元先を利用できません。".into())
    }
}

impl RestoreTarget<'_, '_> {
    pub(crate) fn recheck(&self) -> Result<(), String> {
        #[cfg(all(windows, not(feature = "early-trial")))]
        {
            self.state.recheck(self.storage, self.guard)
        }
        #[cfg(any(not(windows), feature = "early-trial"))]
        Err("この環境では復元先を利用できません。".into())
    }

    pub(crate) fn available_bytes(&self) -> Result<u64, String> {
        #[cfg(all(windows, not(feature = "early-trial")))]
        {
            restore_available_bytes_with(self, external_destination_windows::available_on_directory)
        }
        #[cfg(any(not(windows), feature = "early-trial"))]
        Err("この環境では復元先を利用できません。".into())
    }
}

impl RestoreTarget<'_, '_> {
    pub(crate) fn publish_history(
        &mut self,
        reference: &practice_history::BlobRef,
        bytes: &[u8],
    ) -> Result<(), String> {
        publish_restore_leaf_with(
            self,
            RestoreLeaf::History(reference),
            bytes,
            chrono::Utc::now().timestamp_nanos_opt(),
            &mut |_, _| Ok(()),
        )
    }

    pub(crate) fn publish_media(
        &mut self,
        reference: &crate::assets::AssetRef,
        bytes: &[u8],
    ) -> Result<(), String> {
        publish_restore_leaf_with(
            self,
            RestoreLeaf::Media(reference),
            bytes,
            chrono::Utc::now().timestamp_nanos_opt(),
            &mut |_, _| Ok(()),
        )
    }

    pub(crate) fn preserve_memory(&mut self, bytes: &[u8]) -> Result<(), String> {
        publish_restore_leaf_with(
            self,
            RestoreLeaf::Memory,
            bytes,
            chrono::Utc::now().timestamp_nanos_opt(),
            &mut |_, _| Ok(()),
        )
    }

    pub(crate) fn recheck_memory(&self, expected: &[u8]) -> Result<(), String> {
        self.recheck()?;
        #[cfg(all(windows, not(feature = "early-trial")))]
        {
            external_destination_windows::recheck_restore_memory(self, expected)
        }
        #[cfg(any(not(windows), feature = "early-trial"))]
        {
            let _ = expected;
            Err("この環境では復元先を利用できません。".into())
        }
    }

    pub(crate) fn check_media(
        &self,
        reference: &crate::assets::AssetRef,
        expected: &[u8],
    ) -> Result<bool, String> {
        check_media_with(self, reference, expected, &mut |_, _| Ok(()))
    }
}

enum RestoreIoPoint {
    BeforeDirectoryCreate,
    AfterDirectoryCreate,
    BeforeTempCreate,
    AfterTempCreate,
    BeforeWrite,
    AfterWrite,
    BeforeSync,
    AfterSync,
    BeforeRename,
    AfterRename,
    BeforeRead,
    AfterRead,
}

enum RestoreLeaf<'a> {
    Media(&'a crate::assets::AssetRef),
    History(&'a practice_history::BlobRef),
    Memory,
}

fn validate_restore_memory(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() as u64 > crate::commit::PROGRESS_LIMIT {
        return Err("復元前の学習状態のサイズが不正です。".into());
    }
    Ok(())
}

fn publish_restore_leaf_with<F>(
    target: &mut RestoreTarget<'_, '_>,
    leaf: RestoreLeaf<'_>,
    bytes: &[u8],
    stamp: Option<i64>,
    observer: &mut F,
) -> Result<(), String>
where
    F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
{
    target.recheck()?;
    let input = match &leaf {
        RestoreLeaf::Media(reference) => crate::assets::validate_asset_bytes(reference, bytes),
        RestoreLeaf::History(reference) => reference
            .validate()
            .map_err(|_| "履歴の参照が不正です。".to_owned())
            .and_then(|()| {
                crate::assets::validate_asset_bytes(
                    &crate::assets::AssetRef {
                        id: reference.sha256.as_str().to_owned(),
                        kind: crate::assets::AssetKind::FileBlob,
                        bytes: reference.bytes,
                    },
                    bytes,
                )
            }),
        RestoreLeaf::Memory => validate_restore_memory(bytes),
    };
    target.recheck()?;
    input?;
    #[cfg(all(windows, not(feature = "early-trial")))]
    {
        external_destination_windows::publish_restore_leaf(target, leaf, bytes, stamp, observer)
    }
    #[cfg(any(not(windows), feature = "early-trial"))]
    {
        let _ = (leaf, stamp, observer);
        Err("この環境では復元先を利用できません。".into())
    }
}

fn check_media_with<F>(
    target: &RestoreTarget<'_, '_>,
    reference: &crate::assets::AssetRef,
    expected: &[u8],
    observer: &mut F,
) -> Result<bool, String>
where
    F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
{
    target.recheck()?;
    let input = crate::assets::validate_asset_bytes(reference, expected);
    target.recheck()?;
    input?;
    #[cfg(all(windows, not(feature = "early-trial")))]
    {
        external_destination_windows::check_restore_media(target, reference, expected, observer)
    }
    #[cfg(any(not(windows), feature = "early-trial"))]
    {
        let _ = observer;
        Err("この環境では復元先を利用できません。".into())
    }
}

fn check_restore_access(guard: &ProgressWriteGuard, root: &Path) -> Result<(), String> {
    guard
        .ensure_writable()
        .map_err(ProgressGateError::message)?;
    if crate::commit::pending_checked(root).map_err(|error| error.message())? {
        return Err("未完了の教材保存があるため復元を開始できません。".into());
    }
    Ok(())
}

fn restore_available_bytes_with<Q>(target: &RestoreTarget<'_, '_>, query: Q) -> Result<u64, String>
where
    Q: FnOnce(&Path) -> std::io::Result<u64>,
{
    target.recheck()?;
    #[cfg(all(windows, not(feature = "early-trial")))]
    {
        // A failed query must not skip revocation for changes made during it.
        let result = query(target.state.path());
        target.recheck()?;
        result.map_err(|error| error.to_string())
    }
    #[cfg(any(not(windows), feature = "early-trial"))]
    {
        let _ = query;
        Err("この環境では復元先を利用できません。".into())
    }
}

pub(crate) struct NewExternalDirectory<'g> {
    checked: CheckedExternalDestination<'g>,
    invalid: Cell<bool>,
}

pub(crate) struct CreatedExternalDirectory<'g> {
    _guard: &'g ExternalExportGuard,
    #[cfg(windows)]
    state: external_destination_windows::CreatedState,
}

pub(crate) fn plan_new_external_directory<'g>(
    root: &Path,
    dest: &Path,
    guard: &'g ExternalExportGuard,
) -> Result<NewExternalDirectory<'g>, String> {
    let checked =
        prepare_external_destination(root, dest, ExternalDestinationKind::Directory, guard)
            .map_err(ExternalDestinationError::message)?;
    recheck_external_destination(&checked).map_err(ExternalDestinationError::message)?;
    Ok(NewExternalDirectory {
        checked,
        invalid: Cell::new(false),
    })
}

impl<'g> NewExternalDirectory<'g> {
    pub(crate) fn available_bytes(&self) -> Result<u64, String> {
        #[cfg(windows)]
        {
            available_bytes_with(self, external_destination_windows::available_on_directory)
        }
        #[cfg(not(windows))]
        Err(ExternalDestinationError::IdentityUnavailable.message())
    }

    pub(crate) fn create(self) -> Result<CreatedExternalDirectory<'g>, String> {
        create_external_directory_with(self, &mut |_, _| Ok(()))
    }

    fn recheck(&self) -> Result<(), String> {
        if self.invalid.get() {
            return Err(ExternalDestinationError::Changed.message());
        }
        recheck_external_destination(&self.checked).map_err(|error| {
            self.invalid.set(true);
            error.message()
        })
    }
}

impl CreatedExternalDirectory<'_> {
    pub(crate) fn create_child(&mut self, relative: &Path) -> Result<(), String> {
        create_external_child_with(self, relative, &mut |_, _| Ok(()))
    }

    pub(crate) fn recheck(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            self.state.recheck()
        }
        #[cfg(not(windows))]
        Err(ExternalDestinationError::IdentityUnavailable.message())
    }

    pub(crate) fn with_checked_path<T>(
        &self,
        read: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        self.recheck()?;
        #[cfg(windows)]
        {
            let result = read(self.state.path());
            self.recheck()?;
            result
        }
        #[cfg(not(windows))]
        {
            let _ = read;
            Err(ExternalDestinationError::IdentityUnavailable.message())
        }
    }
}

pub(crate) fn write_new_external_file_under_guard(
    output: &CreatedExternalDirectory<'_>,
    relative: &Path,
    bytes: &[u8],
) -> Result<(), String> {
    write_new_external_file_with(output, relative, bytes, &mut |_, _| Ok(()))
}

fn available_bytes_with<Q>(plan: &NewExternalDirectory<'_>, query: Q) -> Result<u64, String>
where
    Q: FnOnce(&Path) -> std::io::Result<u64>,
{
    plan.recheck()?;
    let parent = plan
        .checked
        .destination
        .parent()
        .ok_or_else(|| ExternalDestinationError::UnsafePath.message())?;
    let result = query(parent);
    plan.recheck()?;
    result.map_err(|error| error.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExternalIoPoint {
    BeforeDirectoryCreate,
    AfterDirectoryCreate,
    BeforeTempCreate,
    AfterTempCreate,
    BeforeWrite,
    AfterWrite,
    BeforeSync,
    AfterSync,
    BeforeRename,
    AfterRename,
}

fn create_external_directory_with<'g, F>(
    plan: NewExternalDirectory<'g>,
    observer: &mut F,
) -> Result<CreatedExternalDirectory<'g>, String>
where
    F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
{
    plan.recheck()?;
    #[cfg(windows)]
    {
        external_destination_windows::create_output(plan, observer)
    }
    #[cfg(not(windows))]
    {
        let _ = observer;
        Err(ExternalDestinationError::IdentityUnavailable.message())
    }
}

fn create_external_child_with<F>(
    output: &mut CreatedExternalDirectory<'_>,
    relative: &Path,
    observer: &mut F,
) -> Result<(), String>
where
    F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
{
    output.recheck()?;
    #[cfg(windows)]
    {
        output.state.create_child(relative, observer)
    }
    #[cfg(not(windows))]
    {
        let _ = (relative, observer);
        Err(ExternalDestinationError::IdentityUnavailable.message())
    }
}

fn write_new_external_file_with<F>(
    output: &CreatedExternalDirectory<'_>,
    relative: &Path,
    bytes: &[u8],
    observer: &mut F,
) -> Result<(), String>
where
    F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
{
    output.recheck()?;
    #[cfg(windows)]
    {
        output.state.write_file(relative, bytes, observer)
    }
    #[cfg(not(windows))]
    {
        let _ = (relative, bytes, observer);
        Err(ExternalDestinationError::IdentityUnavailable.message())
    }
}

pub(crate) fn acquire_external_export() -> Result<ExternalExportGuard, ProgressGateError> {
    Ok(ExternalExportGuard {
        _guard: acquire_progress_exclusion()?,
    })
}

pub(crate) fn write_external_file_under_guard(
    root: &Path,
    dest: &Path,
    bytes: &[u8],
    guard: &ExternalExportGuard,
) -> Result<(), String> {
    let checked = prepare_external_destination(root, dest, ExternalDestinationKind::File, guard)
        .map_err(ExternalDestinationError::message)?;
    let temp = atomic_temp_path(&checked.destination);
    publish_external_file(&checked, bytes, &temp)
}

pub(crate) fn create_external_directory_under_guard(
    root: &Path,
    dest: &Path,
    guard: &ExternalExportGuard,
) -> Result<PathBuf, String> {
    let checked =
        prepare_external_destination(root, dest, ExternalDestinationKind::Directory, guard)
            .map_err(ExternalDestinationError::message)?;
    create_checked_external_directory(&checked)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExternalDestinationKind {
    File,
    Directory,
}

#[derive(Debug)]
enum ExternalDestinationError {
    UnsafePath,
    ProtectedRoot,
    IdentityUnavailable,
    Io,
    Changed,
    AlreadyExists,
}

impl ExternalDestinationError {
    fn message(self) -> String {
        match self {
            Self::Changed => "保存先が変更されました。別の外部保存先を選んでください。",
            Self::AlreadyExists => "保存先が既に存在します。別の外部保存先を選んでください。",
            _ => "安全な保存先を確認できません。別の外部保存先を選んでください。",
        }
        .into()
    }
}

struct CheckedExternalDestination<'g> {
    _guard: &'g ExternalExportGuard,
    kind: ExternalDestinationKind,
    destination: PathBuf,
    #[cfg(windows)]
    state: external_destination_windows::CheckedState,
}

fn prepare_external_destination<'g>(
    root: &Path,
    dest: &Path,
    kind: ExternalDestinationKind,
    guard: &'g ExternalExportGuard,
) -> Result<CheckedExternalDestination<'g>, ExternalDestinationError> {
    #[cfg(windows)]
    {
        let cwd = std::env::current_dir().map_err(|_| ExternalDestinationError::Io)?;
        let roots = vec![root.to_owned()];
        #[cfg(feature = "early-trial")]
        let roots = {
            let mut roots = roots;
            if let Some(registered) = TRIAL_ROOTS.get() {
                roots.push(registered.trial.clone());
                roots.push(registered.normal.clone());
            }
            roots
        };
        external_destination_windows::prepare(&roots, dest, kind, guard, &cwd)
    }
    #[cfg(not(windows))]
    {
        let _ = (root, dest, kind, guard);
        Err(ExternalDestinationError::IdentityUnavailable)
    }
}

fn recheck_external_destination(
    checked: &CheckedExternalDestination<'_>,
) -> Result<(), ExternalDestinationError> {
    #[cfg(windows)]
    {
        external_destination_windows::recheck(&checked.state)
    }
    #[cfg(not(windows))]
    {
        let _ = checked;
        Err(ExternalDestinationError::IdentityUnavailable)
    }
}

fn publish_external_file(
    checked: &CheckedExternalDestination<'_>,
    bytes: &[u8],
    temp: &Path,
) -> Result<(), String> {
    if checked.kind != ExternalDestinationKind::File {
        return Err(ExternalDestinationError::UnsafePath.message());
    }
    #[cfg(windows)]
    {
        let checked_temp = external_destination_windows::prepare(
            &checked.state.roots,
            temp,
            ExternalDestinationKind::File,
            checked._guard,
            &checked.state.cwd,
        )
        .map_err(ExternalDestinationError::message)?;
        if checked_temp.state.leaf_present
            || checked_temp.state.parent_identity != checked.state.parent_identity
            || external_destination_windows::same_planned_name(
                checked_temp
                    .destination
                    .file_name()
                    .ok_or_else(|| ExternalDestinationError::UnsafePath.message())?,
                checked
                    .destination
                    .file_name()
                    .ok_or_else(|| ExternalDestinationError::UnsafePath.message())?,
            )
            .map_err(ExternalDestinationError::message)?
        {
            return Err(ExternalDestinationError::UnsafePath.message());
        }
        recheck_external_destination(&checked_temp).map_err(ExternalDestinationError::message)?;
        recheck_external_destination(checked).map_err(ExternalDestinationError::message)?;
        atomic_write_with_temp(&checked.destination, bytes, &checked_temp.destination)
    }
    #[cfg(not(windows))]
    {
        let _ = (bytes, temp);
        Err(ExternalDestinationError::IdentityUnavailable.message())
    }
}

fn create_checked_external_directory(
    checked: &CheckedExternalDestination<'_>,
) -> Result<PathBuf, String> {
    if checked.kind != ExternalDestinationKind::Directory {
        return Err(ExternalDestinationError::UnsafePath.message());
    }
    recheck_external_destination(checked).map_err(ExternalDestinationError::message)?;
    fs::create_dir(&checked.destination).map_err(|error| error.to_string())?;
    Ok(checked.destination.clone())
}

#[cfg(windows)]
mod external_destination_windows {
    use super::*;
    use std::{
        ffi::{c_void, OsStr, OsString},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
            io::{AsRawHandle, FromRawHandle},
        },
        path::{Component, Prefix},
    };

    type Error = ExternalDestinationError;

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root_directory: *mut c_void,
        object_name: *mut UnicodeString,
        attributes: u32,
        security_descriptor: *mut c_void,
        security_quality_of_service: *mut c_void,
    }

    #[repr(C)]
    union IoStatus {
        status: i32,
        pointer: *mut c_void,
    }

    #[repr(C)]
    struct IoStatusBlock {
        status: IoStatus,
        information: usize,
    }

    #[repr(C)]
    struct FileRenameInformation {
        flags: u32,
        root_directory: *mut c_void,
        file_name_length: u32,
        file_name: [u16; 1],
    }

    pub(super) fn available_on_directory(path: &Path) -> std::io::Result<u64> {
        validate_path(path).map_err(io_path_error)?;
        let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
        name.push(0);
        let mut available = 0u64;
        // SAFETY: the name is NUL-terminated and the u64 output remains live.
        // The optional volume-total/free outputs are deliberately not requested.
        if unsafe {
            GetDiskFreeSpaceExW(
                name.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(available)
    }

    fn open_bound_parent(path: &Path, expected: FileIdentity) -> std::io::Result<File> {
        validate_path(path).map_err(io_path_error)?;
        if !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Verbatim(name) if volume_guid(name)))
        {
            return Err(io_path_error(Error::UnsafePath));
        }
        let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
        if !name.starts_with(&[92, 92, 63, 92]) {
            return Err(io_path_error(Error::UnsafePath));
        }
        // Only the checked Volume GUID namespace is converted to its NT form.
        name[1] = 63;
        let file = nt_file(None, &mut name, true, false, |_| {})?;
        let fingerprint = fingerprint_handle(&file).map_err(io_path_error)?;
        if !fingerprint.directory || fingerprint.identity != expected {
            return Err(io_path_error(Error::Changed));
        }
        Ok(file)
    }

    fn create_directory_at(parent: &File, leaf: &OsStr) -> std::io::Result<File> {
        create_directory_at_observed(parent, leaf, |_| {})
    }

    fn create_temp_at(parent: &File, leaf: &OsStr) -> std::io::Result<File> {
        create_temp_at_observed(parent, leaf, |_| {})
    }

    fn rename_new_at(file: &File, parent: &File, leaf: &OsStr) -> std::io::Result<()> {
        rename_new_at_observed(file, parent, leaf, |_| {})
    }

    fn fingerprint_handle(handle: &File) -> Result<Fingerprint, ExternalDestinationError> {
        let mut information: HandleInformation = unsafe { std::mem::zeroed() };
        let mut identity = FileIdentity {
            volume_serial: 0,
            file_id: [0; 16],
        };
        // SAFETY: the live File owns the handle; both repr(C) output buffers have
        // the Windows ABI layout/size asserted below. FileIdInfo is class 18.
        unsafe {
            if GetFileType(handle.as_raw_handle()) != 1 {
                return Err(Error::UnsafePath);
            }
            if GetFileInformationByHandle(handle.as_raw_handle(), &mut information) == 0
                || GetFileInformationByHandleEx(
                    handle.as_raw_handle(),
                    18,
                    (&mut identity as *mut FileIdentity).cast(),
                    std::mem::size_of::<FileIdentity>() as u32,
                ) == 0
            {
                return Err(Error::IdentityUnavailable);
            }
        }
        if information.attributes & 0x400 != 0 {
            return Err(Error::UnsafePath);
        }
        Ok(Fingerprint {
            identity,
            directory: information.attributes & 0x10 != 0,
            links: information.links,
        })
    }

    fn create_directory_at_observed<F>(
        parent: &File,
        leaf: &OsStr,
        observed: F,
    ) -> std::io::Result<File>
    where
        F: FnOnce(i32),
    {
        let mut name = native_leaf(leaf)?;
        nt_file(Some(parent), &mut name, true, true, observed)
    }

    fn create_temp_at_observed<F>(parent: &File, leaf: &OsStr, observed: F) -> std::io::Result<File>
    where
        F: FnOnce(i32),
    {
        let mut name = native_leaf(leaf)?;
        nt_file(Some(parent), &mut name, false, true, observed)
    }

    fn rename_new_at_observed<F>(
        file: &File,
        parent: &File,
        leaf: &OsStr,
        observed: F,
    ) -> std::io::Result<()>
    where
        F: FnOnce(i32),
    {
        let name = native_leaf(leaf)?;
        let name_bytes = name
            .len()
            .checked_mul(2)
            .ok_or_else(|| io_path_error(Error::UnsafePath))?;
        let offset = std::mem::offset_of!(FileRenameInformation, file_name);
        let bytes = std::mem::size_of::<FileRenameInformation>()
            .checked_add(name_bytes)
            .ok_or_else(|| io_path_error(Error::UnsafePath))?;
        let ffi_bytes = u32::try_from(bytes).map_err(|_| io_path_error(Error::UnsafePath))?;
        let word = std::mem::size_of::<usize>();
        let words = bytes
            .checked_add(word - 1)
            .ok_or_else(|| io_path_error(Error::UnsafePath))?
            / word;
        // A usize allocation has the header's pointer alignment. Zero all storage,
        // including header padding and the tail beyond the counted WCHAR name.
        let mut storage = vec![0usize; words];
        let header = storage.as_mut_ptr().cast::<FileRenameInformation>();
        let mut status = IoStatusBlock {
            status: IoStatus { status: 0x103 }, // STATUS_PENDING until completion is reported.
            information: 0,
        };
        // SAFETY: allocation is aligned for this repr(C) header and at least
        // sizeof(header) + name_bytes long. Both handles, the counted name, and
        // IO_STATUS_BLOCK remain live for this synchronous native call.
        let raw = unsafe {
            (*header).flags = 0; // ReplaceIfExists=false; no extended rename flags.
            (*header).root_directory = parent.as_raw_handle();
            (*header).file_name_length =
                u32::try_from(name_bytes).map_err(|_| io_path_error(Error::UnsafePath))?;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                storage.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>(),
                name.len(),
            );
            NtSetInformationFile(
                file.as_raw_handle(),
                &mut status,
                storage.as_mut_ptr().cast(),
                ffi_bytes,
                10, // FileRenameInformation
            )
        };
        // SAFETY: the i32 union arm was initialized above and this synchronous
        // operation reports completion through IO_STATUS_BLOCK.Status.
        let completion = unsafe { status.status.status };
        // Capture both native results before notification. STATUS_PENDING and
        // any other non-success value are errors, not asynchronous success.
        let result = if raw == 0 && completion == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "NtSetInformationFile NTSTATUS=0x{:08X}; IO_STATUS_BLOCK.Status=0x{:08X}; synchronous completion required",
                raw as u32, completion as u32,
            )))
        };
        observed(raw);
        result
    }

    fn io_path_error(error: Error) -> std::io::Error {
        std::io::Error::other(error.message())
    }

    fn native_leaf(leaf: &OsStr) -> std::io::Result<Vec<u16>> {
        validate_bundle_leaf(leaf).map_err(io_path_error)?;
        let name: Vec<u16> = leaf.encode_wide().collect();
        native_name_bytes(&name)?;
        Ok(name)
    }

    fn native_name_bytes(name: &[u16]) -> std::io::Result<u16> {
        if name.is_empty() || name.contains(&0) {
            return Err(io_path_error(Error::UnsafePath));
        }
        name.len()
            .checked_mul(2)
            .and_then(|bytes| u16::try_from(bytes).ok())
            .ok_or_else(|| io_path_error(Error::UnsafePath))
    }

    fn nt_file(
        parent: Option<&File>,
        name: &mut [u16],
        directory: bool,
        create: bool,
        observed: impl FnOnce(i32),
    ) -> std::io::Result<File> {
        let length = native_name_bytes(name)?;
        let mut unicode = UnicodeString {
            length,
            maximum_length: length,
            buffer: name.as_mut_ptr(),
        };
        let mut attributes = ObjectAttributes {
            length: std::mem::size_of::<ObjectAttributes>() as u32,
            root_directory: parent.map_or(std::ptr::null_mut(), |file| file.as_raw_handle()),
            object_name: &mut unicode,
            attributes: 0x40, // OBJ_CASE_INSENSITIVE
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        };
        let mut status = IoStatusBlock {
            status: IoStatus {
                pointer: std::ptr::null_mut(),
            },
            information: 0,
        };
        let mut handle = std::ptr::null_mut();
        let access = if directory {
            0x80 | 0x20 | 0x0010_0000
        } else {
            0x4000_0000 | 0x0001_0000 | 0x80 | 0x0010_0000
        };
        // SAFETY: native repr(C) inputs/outputs and the counted UTF-16 slice live
        // throughout this synchronous call. No allocation/EA/security pointer is used.
        let raw = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &mut attributes,
                &mut status,
                std::ptr::null(),
                0,
                7,
                if create { 2 } else { 1 },
                if directory { 0x1 | 0x20 } else { 0x40 | 0x20 },
                std::ptr::null(),
                0,
            )
        };
        // Establish the sole RAII owner before notification (including a panic).
        let file = if raw >= 0 && !handle.is_null() && handle as isize != -1 {
            // SAFETY: NtCreateFile returned this new successful owned handle once.
            Some(unsafe { File::from_raw_handle(handle) })
        } else {
            None
        };
        observed(raw);
        if raw < 0 {
            return Err(std::io::Error::other(format!(
                "NtCreateFile NTSTATUS=0x{:08X}",
                raw as u32
            )));
        }
        let file = file.ok_or_else(|| io_path_error(Error::IdentityUnavailable))?;
        if status.information != if create { 2 } else { 1 } {
            return Err(io_path_error(Error::IdentityUnavailable));
        }
        let fingerprint = fingerprint_handle(&file).map_err(io_path_error)?;
        if fingerprint.directory != directory || (!directory && fingerprint.links != 1) {
            return Err(io_path_error(Error::UnsafePath));
        }
        Ok(file)
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct FileIdentity {
        volume_serial: u64,
        file_id: [u8; 16],
    }

    #[repr(C)]
    struct HandleInformation {
        attributes: u32,
        creation_time: [u32; 2],
        access_time: [u32; 2],
        write_time: [u32; 2],
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }

    const _: () = assert!(std::mem::size_of::<FileIdentity>() == 24);
    const _: () = assert!(std::mem::align_of::<FileIdentity>() == 8);
    const _: () = assert!(std::mem::size_of::<HandleInformation>() == 52);

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
        fn GetFileInformationByHandleEx(
            handle: *mut c_void,
            class: i32,
            information: *mut c_void,
            size: u32,
        ) -> i32;
        fn GetFileInformationByHandle(
            handle: *mut c_void,
            information: *mut HandleInformation,
        ) -> i32;
        fn GetFileType(handle: *mut c_void) -> u32;
        fn GetFinalPathNameByHandleW(
            handle: *mut c_void,
            path: *mut u16,
            capacity: u32,
            flags: u32,
        ) -> u32;
        fn CompareStringOrdinal(
            first: *const u16,
            first_length: i32,
            second: *const u16,
            second_length: i32,
            ignore_case: i32,
        ) -> i32;
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtSetInformationFile(
            file: *mut c_void,
            status: *mut IoStatusBlock,
            information: *mut c_void,
            length: u32,
            class: i32,
        ) -> i32;
        fn NtCreateFile(
            handle: *mut *mut c_void,
            desired_access: u32,
            attributes: *mut ObjectAttributes,
            status: *mut IoStatusBlock,
            allocation: *const i64,
            file_attributes: u32,
            share_access: u32,
            disposition: u32,
            options: u32,
            ea: *const c_void,
            ea_length: u32,
        ) -> i32;
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Fingerprint {
        identity: FileIdentity,
        directory: bool,
        links: u32,
    }

    struct Observation {
        path: PathBuf,
        fingerprint: Option<Fingerprint>,
        // Keeping the handle alive also prevents recycling an observed file ID.
        handle: Option<File>,
    }

    enum ProtectedRoot {
        Existing(FileIdentity),
        Planned {
            ancestor: FileIdentity,
            suffix: Vec<OsString>,
        },
    }

    pub(super) struct CheckedState {
        pub(super) roots: Vec<PathBuf>,
        pub(super) cwd: PathBuf,
        pub(super) parent_identity: FileIdentity,
        pub(super) leaf_present: bool,
        observations: Vec<Observation>,
    }

    struct BoundEntry {
        path: PathBuf,
        fingerprint: Fingerprint,
        handle: File,
    }

    impl BoundEntry {
        fn created(path: PathBuf, handle: File, directory: bool) -> Result<Self, Error> {
            let fingerprint = fingerprint_handle(&handle)?;
            if fingerprint.directory != directory || (!directory && fingerprint.links != 1) {
                return Err(Error::Changed);
            }
            let entry = Self {
                path,
                fingerprint,
                handle,
            };
            entry.check_at(&entry.path)?;
            Ok(entry)
        }

        fn check_at(&self, path: &Path) -> Result<(), Error> {
            if fingerprint_handle(&self.handle)? != self.fingerprint
                || observe(path)?.fingerprint != Some(self.fingerprint)
            {
                return Err(Error::Changed);
            }
            Ok(())
        }
    }

    fn open_restore_read_at(parent: &File, leaf: &OsStr) -> std::io::Result<File> {
        let mut name = native_leaf(leaf)?;
        let length = native_name_bytes(&name)?;
        let mut unicode = UnicodeString {
            length,
            maximum_length: length,
            buffer: name.as_mut_ptr(),
        };
        let mut attributes = ObjectAttributes {
            length: std::mem::size_of::<ObjectAttributes>() as u32,
            root_directory: parent.as_raw_handle(),
            object_name: &mut unicode,
            attributes: 0x40,
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        };
        let mut status = IoStatusBlock {
            status: IoStatus { status: 0x103 },
            information: 0,
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: counted leaf, parent and ABI buffers remain live until synchronous completion.
        let raw = unsafe {
            NtCreateFile(
                &mut handle,
                0x0010_0081, // READ_DATA | READ_ATTRIBUTES | SYNCHRONIZE
                &mut attributes,
                &mut status,
                std::ptr::null(),
                0,
                7,
                1,           // FILE_OPEN
                0x0020_0060, // OPEN_REPARSE_POINT | NON_DIRECTORY_FILE | SYNCHRONOUS_IO_NONALERT
                std::ptr::null(),
                0,
            )
        };
        let file = if raw >= 0 && !handle.is_null() && handle as isize != -1 {
            // SAFETY: this successful native open transferred one owned handle.
            Some(unsafe { File::from_raw_handle(handle) })
        } else {
            None
        };
        // SAFETY: the status arm was initialized and used by the synchronous call.
        let completion = unsafe { status.status.status };
        if raw != 0 || completion != 0 || status.information != 1 {
            return Err(std::io::Error::other(format!(
                "復元先の読取に失敗しました: NTSTATUS=0x{:08X}, completion=0x{:08X}",
                raw as u32, completion as u32,
            )));
        }
        let file = file.ok_or_else(|| io_path_error(Error::IdentityUnavailable))?;
        let fingerprint = fingerprint_handle(&file).map_err(io_path_error)?;
        if fingerprint.directory || fingerprint.links != 1 {
            return Err(io_path_error(Error::UnsafePath));
        }
        Ok(file)
    }

    fn restore_checked<T>(
        target: &RestoreTarget<'_, '_>,
        result: Result<T, String>,
    ) -> Result<T, String> {
        if result.is_err() {
            target.state.invalid.set(true);
        }
        result
    }

    fn restore_parent<'a, 's, 'g>(
        target: &'a RestoreTarget<'s, 'g>,
        path: &Path,
    ) -> Result<&'a BoundEntry, String> {
        restore_checked(
            target,
            target
                .state
                .directories
                .iter()
                .find(|entry| entry.path == path)
                .ok_or_else(|| Error::Changed.message()),
        )
    }

    fn check_restore_entry(
        target: &RestoreTarget<'_, '_>,
        entry: &BoundEntry,
        path: &Path,
    ) -> Result<(), String> {
        target.recheck()?;
        let result = entry.check_at(path);
        target.recheck()?;
        restore_checked(target, result.map_err(Error::message))
    }

    fn observe_restore_leaf(
        target: &RestoreTarget<'_, '_>,
        path: &Path,
    ) -> Result<Observation, String> {
        target.recheck()?;
        let result = observe(path);
        target.recheck()?;
        restore_checked(target, result.map_err(Error::message))
    }

    fn check_restore_observation(
        target: &RestoreTarget<'_, '_>,
        prior: &Observation,
    ) -> Result<(), String> {
        target.recheck()?;
        let result = check_restore_observation_identity(prior);
        target.recheck()?;
        restore_checked(target, result.map_err(Error::message))
    }

    fn read_restore_exact(file: &File, expected: &[u8]) -> std::io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut reader = file;
        reader.seek(SeekFrom::Start(0))?;
        if reader.metadata()?.len() != expected.len() as u64 {
            return Err(io_path_error(Error::Changed));
        }
        let mut buffer = [0u8; 64 * 1024];
        for chunk in expected.chunks(buffer.len()) {
            reader.read_exact(&mut buffer[..chunk.len()])?;
            if &buffer[..chunk.len()] != chunk {
                return Err(io_path_error(Error::Changed));
            }
        }
        if reader.read(&mut buffer[..1])? != 0 {
            return Err(io_path_error(Error::Changed));
        }
        Ok(())
    }

    enum RestoreReadIdentity {
        Held(Fingerprint),
        ContentOnly,
    }

    fn read_restore_leaf_with<F>(
        target: &RestoreTarget<'_, '_>,
        parent: &BoundEntry,
        leaf: &OsStr,
        expected: &[u8],
        observer: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
    {
        read_restore_leaf_bound_with(
            target,
            parent,
            leaf,
            expected,
            RestoreReadIdentity::ContentOnly,
            observer,
            open_restore_read_at,
        )
    }

    fn read_restore_leaf_bound_with<F, O>(
        target: &RestoreTarget<'_, '_>,
        parent: &BoundEntry,
        leaf: &OsStr,
        expected: &[u8],
        identity: RestoreReadIdentity,
        observer: &mut F,
        open: O,
    ) -> Result<(), String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
        O: FnOnce(&File, &OsStr) -> std::io::Result<File>,
    {
        target.recheck()?;
        let held = restore_parent(target, &parent.path)?;
        restore_checked(
            target,
            if held.fingerprint == parent.fingerprint {
                Ok(())
            } else {
                Err(Error::Changed.message())
            },
        )?;
        check_restore_entry(target, parent, &parent.path)?;
        let opened = open(&parent.handle, leaf);
        target.recheck()?;
        let file = restore_checked(target, opened.map_err(|error| error.to_string()))?;
        let fingerprint =
            restore_checked(target, fingerprint_handle(&file).map_err(Error::message))?;
        restore_checked(
            target,
            if fingerprint.directory
                || fingerprint.links != 1
                || matches!(identity, RestoreReadIdentity::Held(expected) if expected != fingerprint)
            {
                Err(Error::Changed.message())
            } else {
                Ok(())
            },
        )?;
        let entry = BoundEntry {
            path: parent.path.join(leaf),
            fingerprint,
            handle: file,
        };
        check_restore_entry(target, &entry, &entry.path)?;
        let before = observer(RestoreIoPoint::BeforeRead, &entry.path);
        check_restore_entry(target, &entry, &entry.path)?;
        before.map_err(|error| error.to_string())?;
        let first = read_restore_exact(&entry.handle, expected);
        let after = observer(RestoreIoPoint::AfterRead, &entry.path);
        check_restore_entry(target, &entry, &entry.path)?;
        // Same identity does not imply the same bytes, including after observer Err.
        let second = read_restore_exact(&entry.handle, expected);
        check_restore_entry(target, &entry, &entry.path)?;
        restore_checked(target, first.map_err(|error| error.to_string()))?;
        restore_checked(target, second.map_err(|error| error.to_string()))?;
        after.map_err(|error| error.to_string())
    }

    fn read_observed_restore_leaf<F>(
        target: &RestoreTarget<'_, '_>,
        observed: &Observation,
        expected: &[u8],
        observer: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
    {
        check_restore_observation(target, observed)?;
        let fingerprint = restore_checked(
            target,
            observed
                .fingerprint
                .filter(|_| observed.handle.is_some())
                .ok_or_else(|| Error::Changed.message()),
        )?;
        let parent_path = observed
            .path
            .parent()
            .ok_or_else(|| Error::UnsafePath.message())?;
        let leaf = observed
            .path
            .file_name()
            .ok_or_else(|| Error::UnsafePath.message())?;
        let result = read_restore_leaf_bound_with(
            target,
            restore_parent(target, parent_path)?,
            leaf,
            expected,
            RestoreReadIdentity::Held(fingerprint),
            observer,
            open_restore_read_at,
        );
        check_restore_observation(target, observed)?;
        result
    }

    pub(super) fn check_restore_media<F>(
        target: &RestoreTarget<'_, '_>,
        reference: &crate::assets::AssetRef,
        expected: &[u8],
        observer: &mut F,
    ) -> Result<bool, String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
    {
        let observed = observe_restore_leaf(
            target,
            &target
                .state
                .path()
                .join("assets")
                .join(reference.filename()),
        )?;
        if observed.fingerprint.is_none() {
            check_restore_observation(target, &observed)?;
            return Ok(false);
        }
        read_observed_restore_leaf(target, &observed, expected, observer)?;
        Ok(true)
    }

    enum RestoreFilePhase {
        Write,
        Sync,
        Rename,
    }

    fn check_restore_file_state(
        target: &RestoreTarget<'_, '_>,
        entry: &BoundEntry,
        destination: &Path,
        published: bool,
    ) -> Result<(), String> {
        target.recheck()?;
        let result = (|| {
            let parent_path = destination.parent().ok_or(Error::UnsafePath)?;
            if entry.path.parent() != Some(parent_path) {
                return Err(Error::UnsafePath);
            }
            let parent = target
                .state
                .directories
                .iter()
                .find(|parent| parent.path == parent_path)
                .ok_or(Error::Changed)?;
            parent.check_at(parent_path)?;
            if published {
                entry.check_at(destination)?;
                absent(&entry.path)?;
            } else {
                entry.check_at(&entry.path)?;
                absent(destination)?;
            }
            Ok(())
        })();
        target.recheck()?;
        restore_checked(target, result.map_err(Error::message))
    }

    fn restore_file_step<F, A>(
        target: &RestoreTarget<'_, '_>,
        entry: &BoundEntry,
        destination: &Path,
        phase: RestoreFilePhase,
        observer: &mut F,
        action: A,
    ) -> Result<(), String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
        A: FnOnce(&File) -> std::io::Result<()>,
    {
        let (before_point, after_point, rename) = match phase {
            RestoreFilePhase::Write => (
                RestoreIoPoint::BeforeWrite,
                RestoreIoPoint::AfterWrite,
                false,
            ),
            RestoreFilePhase::Sync => {
                (RestoreIoPoint::BeforeSync, RestoreIoPoint::AfterSync, false)
            }
            RestoreFilePhase::Rename => (
                RestoreIoPoint::BeforeRename,
                RestoreIoPoint::AfterRename,
                true,
            ),
        };
        check_restore_file_state(target, entry, destination, false)?;
        let path = if rename { destination } else { &entry.path };
        let before = observer(before_point, path);
        check_restore_file_state(target, entry, destination, false)?;
        before.map_err(|error| error.to_string())?;
        let result = action(&entry.handle);
        let after = observer(after_point, path);
        check_restore_file_state(target, entry, destination, rename && result.is_ok())?;
        result.map_err(|error| error.to_string())?;
        after.map_err(|error| error.to_string())
    }

    fn adopt_restore_directory(
        target: &mut RestoreTarget<'_, '_>,
        relative: &Path,
        file: File,
    ) -> Result<(), String> {
        // The new leaf alone may differ from the captured absence. No other slot can move.
        let result = (|| {
            if target.state.invalid.get() {
                return Err(Error::Changed.message());
            }
            target
                .state
                .check_storage_path(target.storage)
                .map_err(Error::message)?;
            check_restore_access(target.guard, target.state.path())?;
            let path = target.state.path().join(relative);
            let original = target
                .state
                .original_lock_path
                .parent()
                .ok_or_else(|| Error::UnsafePath.message())?
                .join(relative);
            let entry = BoundEntry::created(path.clone(), file, true).map_err(Error::message)?;
            let mut replacements = Vec::new();
            for (index, prior) in target.state.observations.iter().enumerate() {
                if prior.path == path || prior.path == original {
                    if prior.fingerprint.is_some() {
                        return Err(Error::Changed.message());
                    }
                    let next = observe(&prior.path).map_err(Error::message)?;
                    if next.fingerprint != Some(entry.fingerprint) {
                        return Err(Error::Changed.message());
                    }
                    replacements.push((index, next));
                } else {
                    check_restore_observation_identity(prior).map_err(Error::message)?;
                }
            }
            if replacements.len() != 2 {
                return Err(Error::Changed.message());
            }
            for parent in &target.state.directories {
                parent.check_at(&parent.path).map_err(Error::message)?;
            }
            RestoreState::observe_lock(
                target.storage,
                target.state.lock_fingerprint,
                &target.state.original_lock_path,
                &target.state.expected_lock_path,
            )
            .map_err(Error::message)?;
            entry.check_at(&entry.path).map_err(Error::message)?;
            check_restore_access(target.guard, target.state.path())?;
            target
                .state
                .check_storage_path(target.storage)
                .map_err(Error::message)?;
            Ok((entry, replacements))
        })();
        let (entry, replacements) = restore_checked(target, result)?;
        for (index, observation) in replacements {
            target.state.observations[index] = observation;
        }
        target.state.directories.push(entry);
        target.recheck()
    }

    fn check_restore_observation_identity(prior: &Observation) -> Result<(), Error> {
        recheck_observations(std::slice::from_ref(prior))?;
        if let Some(handle) = &prior.handle {
            if Some(fingerprint_handle(handle)?) != prior.fingerprint {
                return Err(Error::Changed);
            }
        }
        Ok(())
    }

    fn ensure_restore_directory<F>(
        target: &mut RestoreTarget<'_, '_>,
        relative: &Path,
        observer: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
    {
        target.recheck()?;
        let path = target.state.path().join(relative);
        if target
            .state
            .directories
            .iter()
            .any(|entry| entry.path == path)
        {
            return Ok(());
        }
        let parent_path = path.parent().ok_or_else(|| Error::UnsafePath.message())?;
        let parent = restore_parent(target, parent_path)?;
        let before = observer(RestoreIoPoint::BeforeDirectoryCreate, &path);
        target.recheck()?;
        before.map_err(|error| error.to_string())?;
        let created = create_directory_at(
            &parent.handle,
            path.file_name()
                .ok_or_else(|| Error::UnsafePath.message())?,
        );
        let after = observer(RestoreIoPoint::AfterDirectoryCreate, &path);
        match created {
            Ok(file) => adopt_restore_directory(target, relative, file)?,
            Err(error) => {
                target.recheck()?;
                return Err(error.to_string());
            }
        }
        after.map_err(|error| error.to_string())
    }

    fn check_restore_absences(
        target: &RestoreTarget<'_, '_>,
        paths: &[&Path],
    ) -> Result<(), String> {
        target.recheck()?;
        let result = paths.iter().try_for_each(|path| absent(path));
        target.recheck()?;
        restore_checked(target, result.map_err(Error::message))
    }

    fn create_restore_temp<F>(
        target: &RestoreTarget<'_, '_>,
        parent: &BoundEntry,
        destination: &Path,
        stamp: i64,
        observer: &mut F,
    ) -> Result<BoundEntry, String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
    {
        let path = parent
            .path
            .join(format!(".tmp-restore-{}-{stamp}", std::process::id()));
        check_restore_absences(target, &[&path, destination])?;
        let before = observer(RestoreIoPoint::BeforeTempCreate, &path);
        check_restore_absences(target, &[&path, destination])?;
        before.map_err(|error| error.to_string())?;
        let created = create_temp_at(
            &parent.handle,
            path.file_name()
                .ok_or_else(|| Error::UnsafePath.message())?,
        );
        let after = observer(RestoreIoPoint::AfterTempCreate, &path);
        target.recheck()?;
        let file = match created {
            Ok(file) => file,
            Err(error) => {
                check_restore_absences(target, &[&path, destination])?;
                return Err(error.to_string());
            }
        };
        let entry = restore_checked(
            target,
            BoundEntry::created(path, file, false).map_err(Error::message),
        )?;
        check_restore_file_state(target, &entry, destination, false)?;
        after.map_err(|error| error.to_string())?;
        Ok(entry)
    }

    struct MemorySeal {
        leaf: OsString,
        sha256: String,
        bytes: u64,
        complete: bool,
    }

    pub(super) fn publish_restore_leaf<F>(
        target: &mut RestoreTarget<'_, '_>,
        leaf: RestoreLeaf<'_>,
        bytes: &[u8],
        stamp: Option<i64>,
        observer: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(RestoreIoPoint, &Path) -> std::io::Result<()>,
    {
        target.recheck()?;
        let memory = matches!(&leaf, RestoreLeaf::Memory);
        let (relative, name) = match leaf {
            RestoreLeaf::Media(reference) => ("assets", reference.filename()),
            RestoreLeaf::History(reference) => (
                "audio-history/assets",
                format!("{}.bin", reference.sha256.as_str()),
            ),
            RestoreLeaf::Memory => {
                if target.state.memory.is_some() {
                    return Err("復元前の学習状態は既に保全を開始しています。".into());
                }
                let stamp =
                    stamp.ok_or_else(|| "保全ファイルの時刻を取得できません。".to_owned())?;
                (
                    "backups",
                    format!(
                        "progress-memory-before-restore-{}-{stamp}.json",
                        std::process::id()
                    ),
                )
            }
        };
        let destination = target.state.path().join(relative).join(&name);
        let observed = observe_restore_leaf(target, &destination)?;
        if observed.fingerprint.is_some() {
            if memory {
                return Err("保全先ファイルが既に存在します。".into());
            }
            return read_observed_restore_leaf(target, &observed, bytes, observer);
        }
        let stamp = stamp.ok_or_else(|| "復元ファイルの時刻を取得できません。".to_owned())?;
        if memory {
            let hash = crate::assets::sha256(bytes)?;
            target.recheck()?;
            target.state.memory = Some(MemorySeal {
                leaf: OsString::from(&name),
                sha256: hash,
                bytes: bytes.len() as u64,
                complete: false,
            });
        }
        if relative == "audio-history/assets" {
            ensure_restore_directory(target, Path::new("audio-history"), observer)?;
        }
        ensure_restore_directory(target, Path::new(relative), observer)?;
        check_restore_observation(target, &observed)?;
        let parent = restore_parent(
            target,
            destination
                .parent()
                .ok_or_else(|| Error::UnsafePath.message())?,
        )?;
        let entry = create_restore_temp(target, parent, &destination, stamp, observer)?;
        restore_file_step(
            target,
            &entry,
            &destination,
            RestoreFilePhase::Write,
            observer,
            |file| {
                let mut writer = file;
                writer.write_all(bytes)
            },
        )?;
        restore_file_step(
            target,
            &entry,
            &destination,
            RestoreFilePhase::Sync,
            observer,
            File::sync_all,
        )?;
        let mut published = None;
        let result = restore_file_step(
            target,
            &entry,
            &destination,
            RestoreFilePhase::Rename,
            observer,
            |file| {
                let result = rename_new_at(file, &parent.handle, OsStr::new(&name));
                published = Some(result.is_ok());
                result
            },
        );
        if published == Some(true) {
            check_restore_file_state(target, &entry, &destination, true)?;
            let mut read_observer = |point, path: &Path| {
                if result.is_ok() {
                    observer(point, path)
                } else {
                    Ok(())
                }
            };
            let read = read_restore_leaf_bound_with(
                target,
                parent,
                OsStr::new(&name),
                bytes,
                RestoreReadIdentity::Held(entry.fingerprint),
                &mut read_observer,
                open_restore_read_at,
            );
            check_restore_file_state(target, &entry, &destination, true)?;
            read?;
        }
        result?;
        if memory {
            // File handles stay local; the completed seal retains content and its fixed name only.
            let seal = target
                .state
                .memory
                .as_mut()
                .ok_or_else(|| Error::Changed.message())?;
            seal.complete = true;
        }
        target.recheck()
    }

    pub(super) fn recheck_restore_memory(
        target: &RestoreTarget<'_, '_>,
        expected: &[u8],
    ) -> Result<(), String> {
        target.recheck()?;
        let matched = (|| {
            validate_restore_memory(expected)?;
            let seal = target
                .state
                .memory
                .as_ref()
                .ok_or_else(|| "復元前の学習状態の保全が完了していません。".to_owned())?;
            if !seal.complete
                || seal.bytes != expected.len() as u64
                || seal.sha256 != crate::assets::sha256(expected)?
            {
                return Err("保全した学習状態と確認内容が一致しません。".into());
            }
            Ok(seal)
        })();
        target.recheck()?;
        let seal = restore_checked(target, matched)?;
        let parent = restore_parent(target, &target.state.path().join("backups"))?;
        read_restore_leaf_with(target, parent, &seal.leaf, expected, &mut |_, _| Ok(()))
    }

    pub(super) struct RestoreState {
        observations: Vec<Observation>,
        directories: Vec<BoundEntry>,
        invalid: Cell<bool>,
        lock_fingerprint: Fingerprint,
        original_lock_path: PathBuf,
        expected_lock_path: PathBuf,
        storage_dir_at_capture: PathBuf,
        cwd_at_capture: Option<PathBuf>,
        absolute_at_capture: PathBuf,
        memory: Option<MemorySeal>,
    }

    impl RestoreState {
        pub(super) fn observe(storage: &Storage) -> Result<Self, Error> {
            validate_path(&storage.dir)?;
            let storage_dir_at_capture = storage.dir.clone();
            let cwd_at_capture = if storage.dir.is_absolute() {
                None
            } else {
                Some(std::env::current_dir().map_err(|_| Error::Io)?)
            };
            let absolute = match &cwd_at_capture {
                Some(cwd) => absolute_unobserved(&storage.dir, cwd)?,
                None => storage.dir.clone(),
            };
            validate_path(&absolute)?;
            let mut observations = Vec::new();
            let original = walk(&absolute, true, false, &mut observations)?;
            let root = observations.last().ok_or(Error::IdentityUnavailable)?;
            let fingerprint = root.fingerprint.ok_or(Error::IdentityUnavailable)?;
            let resolved = final_path(root.handle.as_ref().ok_or(Error::IdentityUnavailable)?)?;
            validate_path(&resolved)?;
            walk(&resolved, true, false, &mut observations)?;
            if observations.last().and_then(|entry| entry.fingerprint) != Some(fingerprint) {
                return Err(Error::Changed);
            }

            // Observe canonical leaves with attributes-only handles. The live
            // exclusive handle remains owned by Storage throughout the token.
            let lock_fingerprint = fingerprint_handle(&storage._lock)?;
            let original_lock_path = original.join("app.lock");
            let expected_lock_path = resolved.join("app.lock");
            observations.extend(Self::observe_lock(
                storage,
                lock_fingerprint,
                &original_lock_path,
                &expected_lock_path,
            )?);
            let lock_parent = expected_lock_path.parent().ok_or(Error::UnsafePath)?;
            walk(lock_parent, true, false, &mut observations)?;
            if observations.last().and_then(|entry| entry.fingerprint) != Some(fingerprint) {
                return Err(Error::Changed);
            }

            let mut directories = vec![BoundEntry::created(
                resolved.clone(),
                open_bound_parent(&resolved, fingerprint.identity).map_err(|_| Error::Io)?,
                true,
            )?];
            for relative in ["assets", "audio-history", "audio-history/assets", "backups"] {
                let original_entry = observe(&original.join(relative))?;
                let resolved_path = resolved.join(relative);
                let resolved_entry = observe(&resolved_path)?;
                if original_entry.fingerprint != resolved_entry.fingerprint {
                    return Err(Error::Changed);
                }
                if let Some(fingerprint) = resolved_entry.fingerprint {
                    if !fingerprint.directory {
                        return Err(Error::UnsafePath);
                    }
                    directories.push(BoundEntry::created(
                        resolved_path.clone(),
                        open_bound_parent(&resolved_path, fingerprint.identity)
                            .map_err(|_| Error::Io)?,
                        true,
                    )?);
                }
                observations.push(original_entry);
                observations.push(resolved_entry);
            }
            Ok(Self {
                observations,
                directories,
                invalid: Cell::new(false),
                lock_fingerprint,
                original_lock_path,
                expected_lock_path,
                storage_dir_at_capture,
                cwd_at_capture,
                absolute_at_capture: absolute,
                memory: None,
            })
        }

        fn same_lock_path(actual: &Path, expected: &Path) -> Result<bool, Error> {
            validate_path(actual)?;
            validate_path(expected)?;
            let mut expected_parts = expected.components();
            for actual_part in actual.components() {
                let Some(expected_part) = expected_parts.next() else {
                    return Ok(false);
                };
                if !same_planned_name(actual_part.as_os_str(), expected_part.as_os_str())? {
                    return Ok(false);
                }
            }
            Ok(expected_parts.next().is_none())
        }

        fn observe_lock(
            storage: &Storage,
            expected: Fingerprint,
            original_path: &Path,
            resolved_path: &Path,
        ) -> Result<[Observation; 2], Error> {
            let check_live = || {
                let fingerprint = fingerprint_handle(&storage._lock)?;
                if fingerprint.directory
                    || fingerprint.links != 1
                    || fingerprint != expected
                    || !Self::same_lock_path(&final_path(&storage._lock)?, resolved_path)?
                {
                    return Err(Error::Changed);
                }
                Ok(())
            };
            check_live()?;
            let original = observe(original_path)?;
            let resolved = observe(resolved_path)?;
            if original.fingerprint != Some(expected) || resolved.fingerprint != Some(expected) {
                return Err(Error::Changed);
            }
            // Bracket canonical path observation with the same live handle/name
            // checks, including when the lock is renamed within the same root.
            check_live()?;
            Ok([original, resolved])
        }

        fn check_storage_path(&self, storage: &Storage) -> Result<(), Error> {
            if storage.dir != self.storage_dir_at_capture {
                return Err(Error::Changed);
            }
            let absolute = match &self.cwd_at_capture {
                Some(captured) => {
                    let current = std::env::current_dir().map_err(|_| Error::Io)?;
                    if current != *captured {
                        return Err(Error::Changed);
                    }
                    absolute_unobserved(&storage.dir, &current)?
                }
                None => storage.dir.clone(),
            };
            if absolute != self.absolute_at_capture {
                return Err(Error::Changed);
            }
            Ok(())
        }

        pub(super) fn path(&self) -> &Path {
            &self.directories[0].path
        }

        fn check_identity(&self, storage: &Storage) -> Result<(), Error> {
            recheck_observations(&self.observations)?;
            for prior in &self.observations {
                if let Some(handle) = &prior.handle {
                    if Some(fingerprint_handle(handle)?) != prior.fingerprint {
                        return Err(Error::Changed);
                    }
                }
            }
            for entry in &self.directories {
                entry.check_at(&entry.path)?;
            }
            Self::observe_lock(
                storage,
                self.lock_fingerprint,
                &self.original_lock_path,
                &self.expected_lock_path,
            )?;
            Ok(())
        }

        pub(super) fn recheck(
            &self,
            storage: &Storage,
            guard: &ProgressWriteGuard,
        ) -> Result<(), String> {
            if self.invalid.get() {
                return Err("復元先が変更されたため、この復元処理は継続できません。".into());
            }
            let result = (|| {
                self.check_storage_path(storage)
                    .map_err(|_| "復元先の基準経路が変更されました。".to_owned())?;
                check_restore_access(guard, self.path())?;
                self.check_identity(storage)
                    .map_err(|_| "復元先の安全性を確認できません。".to_owned())?;
                check_restore_access(guard, self.path())?;
                self.check_storage_path(storage)
                    .map_err(|_| "復元先の基準経路が変更されました。".to_owned())
            })();
            if result.is_err() {
                self.invalid.set(true);
            }
            result
        }
    }

    pub(super) struct CreatedState {
        original: CheckedState,
        // This is the NtCreateFile parent used to create the root, not a re-open
        // of the subsequently observed path. Keep it until the output is dropped.
        _parent: File,
        directories: Vec<BoundEntry>,
        invalid: Cell<bool>,
    }

    fn absent(path: &Path) -> Result<(), Error> {
        if observe(path)?.fingerprint.is_some() {
            return Err(Error::AlreadyExists);
        }
        Ok(())
    }

    // Only the intended leaf's original/resolved absences may transition.
    // Every other observation, including absent protected roots, stays intact.
    fn adopt_created_root(state: &mut CheckedState, entry: &BoundEntry) -> Result<(), Error> {
        let leaf = entry.path.file_name().ok_or(Error::UnsafePath)?;
        let mut indices = Vec::new();
        for (index, prior) in state.observations.iter().enumerate() {
            if prior.fingerprint.is_some() {
                continue;
            }
            let (Some(parent), Some(name)) = (prior.path.parent(), prior.path.file_name()) else {
                continue;
            };
            if same_planned_name(leaf, name)?
                && state.observations.iter().any(|value| {
                    value.path == parent
                        && value
                            .fingerprint
                            .is_some_and(|fp| fp.directory && fp.identity == state.parent_identity)
                })
            {
                entry.check_at(&prior.path)?;
                indices.push(index);
            }
        }
        if indices.is_empty() {
            return Err(Error::IdentityUnavailable);
        }
        for index in indices {
            let prior = &mut state.observations[index];
            prior.fingerprint = Some(entry.fingerprint);
            // Duplicate the creation handle, never adopt a path's replacement.
            prior.handle = Some(entry.handle.try_clone().map_err(|_| Error::Io)?);
        }
        recheck(state)
    }

    pub(super) fn create_output<'g, F>(
        mut plan: NewExternalDirectory<'g>,
        observer: &mut F,
    ) -> Result<CreatedExternalDirectory<'g>, String>
    where
        F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
    {
        let path = plan.checked.destination.clone();
        let parent_path = path.parent().ok_or_else(|| Error::UnsafePath.message())?;
        plan.recheck()?;
        let parent = open_bound_parent(parent_path, plan.checked.state.parent_identity);
        plan.recheck()?;
        let parent = parent.map_err(|error| error.to_string())?;
        let before = observer(ExternalIoPoint::BeforeDirectoryCreate, &path);
        plan.recheck()?;
        before.map_err(|error| error.to_string())?;
        let result = create_directory_at(
            &parent,
            path.file_name()
                .ok_or_else(|| Error::UnsafePath.message())?,
        );
        let after = observer(ExternalIoPoint::AfterDirectoryCreate, &path);
        // Always check the actual operation outcome after the callback, even
        // when the callback or syscall failed. No failure triggers cleanup.
        let entry = match result {
            Ok(handle) => {
                let entry = BoundEntry::created(path, handle, true).map_err(Error::message)?;
                adopt_created_root(&mut plan.checked.state, &entry).map_err(Error::message)?;
                entry
            }
            Err(error) => {
                plan.recheck()?;
                return Err(error.to_string());
            }
        };
        let output = CreatedExternalDirectory {
            _guard: plan.checked._guard,
            state: CreatedState {
                original: plan.checked.state,
                _parent: parent,
                directories: vec![entry],
                invalid: Cell::new(false),
            },
        };
        output.recheck()?;
        after.map_err(|error| error.to_string())?;
        Ok(output)
    }

    impl CreatedState {
        pub(super) fn path(&self) -> &Path {
            &self.directories[0].path
        }

        fn enforce(&self, result: Result<(), Error>) -> Result<(), String> {
            result.map_err(|error| {
                self.invalid.set(true);
                error.message()
            })
        }

        pub(super) fn recheck(&self) -> Result<(), String> {
            if self.invalid.get() {
                return Err(Error::Changed.message());
            }
            self.enforce((|| {
                recheck(&self.original)?;
                for entry in &self.directories {
                    entry.check_at(&entry.path)?;
                }
                Ok(())
            })())
        }

        fn resolve(&self, relative: &Path) -> Result<(PathBuf, &BoundEntry), String> {
            // Inspect raw components too: Path::components otherwise erases
            // interior '.' components before the strict leaf validator sees them.
            let units: Vec<u16> = relative.as_os_str().encode_wide().collect();
            for name in units.split(|unit| *unit == 92 || *unit == 47) {
                validate_bundle_leaf(&OsString::from_wide(name)).map_err(Error::message)?;
            }
            for part in relative.components() {
                if !matches!(part, Component::Normal(_)) {
                    return Err(Error::UnsafePath.message());
                }
            }
            let path = self.path().join(relative);
            let parent = path.parent().ok_or_else(|| Error::UnsafePath.message())?;
            let bound = self
                .directories
                .iter()
                .find(|entry| entry.path == parent)
                .ok_or_else(|| Error::UnsafePath.message())?;
            Ok((path, bound))
        }

        pub(super) fn create_child<F>(
            &mut self,
            relative: &Path,
            observer: &mut F,
        ) -> Result<(), String>
        where
            F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
        {
            self.recheck()?;
            let (path, parent) = self.resolve(relative)?;
            absent(&path).map_err(Error::message)?;
            let before = observer(ExternalIoPoint::BeforeDirectoryCreate, &path);
            self.recheck()?;
            self.enforce(absent(&path))?;
            before.map_err(|error| error.to_string())?;
            let result = create_directory_at(
                &parent.handle,
                path.file_name()
                    .ok_or_else(|| Error::UnsafePath.message())?,
            );
            let after = observer(ExternalIoPoint::AfterDirectoryCreate, &path);
            self.recheck()?;
            match result {
                Ok(handle) => {
                    let entry = BoundEntry::created(path, handle, true).map_err(|error| {
                        self.invalid.set(true);
                        error.message()
                    })?;
                    self.directories.push(entry);
                    self.recheck()?;
                }
                Err(error) => {
                    self.enforce(absent(&path))?;
                    return Err(error.to_string());
                }
            }
            after.map_err(|error| error.to_string())
        }

        fn check_file(
            &self,
            entry: &BoundEntry,
            destination: &Path,
            published: bool,
        ) -> Result<(), String> {
            self.recheck()?;
            self.enforce((|| {
                if published {
                    entry.check_at(destination)?;
                    absent(&entry.path)?;
                } else {
                    entry.check_at(&entry.path)?;
                    absent(destination)?;
                }
                Ok(())
            })())
        }

        fn file_step<F>(
            &self,
            entry: &BoundEntry,
            destination: &Path,
            points: (ExternalIoPoint, ExternalIoPoint),
            publish: bool,
            observer: &mut F,
            action: impl FnOnce() -> std::io::Result<()>,
        ) -> Result<(), String>
        where
            F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
        {
            let path = if publish { destination } else { &entry.path };
            let before = observer(points.0, path);
            self.check_file(entry, destination, false)?;
            before.map_err(|error| error.to_string())?;
            let result = action();
            let after = observer(points.1, path);
            self.check_file(entry, destination, publish && result.is_ok())?;
            result.map_err(|error| error.to_string())?;
            after.map_err(|error| error.to_string())
        }

        pub(super) fn write_file<F>(
            &self,
            relative: &Path,
            bytes: &[u8],
            observer: &mut F,
        ) -> Result<(), String>
        where
            F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>,
        {
            self.recheck()?;
            let (destination, parent) = self.resolve(relative)?;
            absent(&destination).map_err(Error::message)?;
            let temp = atomic_temp_path(&destination);
            let temp_leaf = temp
                .file_name()
                .ok_or_else(|| Error::UnsafePath.message())?;
            validate_bundle_leaf(temp_leaf).map_err(Error::message)?;
            if same_planned_name(
                temp_leaf,
                destination
                    .file_name()
                    .ok_or_else(|| Error::UnsafePath.message())?,
            )
            .map_err(Error::message)?
            {
                return Err(Error::UnsafePath.message());
            }
            absent(&temp).map_err(Error::message)?;
            let before = observer(ExternalIoPoint::BeforeTempCreate, &temp);
            self.recheck()?;
            self.enforce(absent(&destination))?;
            self.enforce(absent(&temp))?;
            before.map_err(|error| error.to_string())?;
            let result = create_temp_at(&parent.handle, temp_leaf);
            let after = observer(ExternalIoPoint::AfterTempCreate, &temp);
            self.recheck()?;
            self.enforce(absent(&destination))?;
            let entry = match result {
                Ok(handle) => BoundEntry::created(temp, handle, false).map_err(|error| {
                    self.invalid.set(true);
                    error.message()
                })?,
                Err(error) => {
                    self.enforce(absent(&temp))?;
                    return Err(error.to_string());
                }
            };
            self.check_file(&entry, &destination, false)?;
            after.map_err(|error| error.to_string())?;
            self.file_step(
                &entry,
                &destination,
                (ExternalIoPoint::BeforeWrite, ExternalIoPoint::AfterWrite),
                false,
                observer,
                || (&entry.handle).write_all(bytes),
            )?;
            self.file_step(
                &entry,
                &destination,
                (ExternalIoPoint::BeforeSync, ExternalIoPoint::AfterSync),
                false,
                observer,
                || entry.handle.sync_all(),
            )?;
            self.file_step(
                &entry,
                &destination,
                (ExternalIoPoint::BeforeRename, ExternalIoPoint::AfterRename),
                true,
                observer,
                || {
                    rename_new_at(
                        &entry.handle,
                        &parent.handle,
                        destination
                            .file_name()
                            .ok_or_else(|| io_path_error(Error::UnsafePath))?,
                    )
                },
            )
        }
    }

    fn observe(path: &Path) -> Result<Observation, Error> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Observation {
                    path: path.to_owned(),
                    fingerprint: None,
                    handle: None,
                });
            }
            Err(_) => return Err(Error::Io),
        };
        if metadata.file_attributes() & 0x400 != 0
            || metadata.file_type().is_symlink()
            || (!metadata.is_dir() && !metadata.is_file())
        {
            return Err(Error::UnsafePath);
        }
        let handle = OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES, without a content-read request.
            .share_mode(7) // READ | WRITE | DELETE, including during replacement.
            .custom_flags(0x0020_0000 | 0x0200_0000) // OPEN_REPARSE_POINT | BACKUP_SEMANTICS
            .open(path)
            .map_err(|_| Error::Io)?;
        let fingerprint = fingerprint_handle(&handle)?;
        Ok(Observation {
            path: path.to_owned(),
            fingerprint: Some(fingerprint),
            handle: Some(handle),
        })
    }

    fn final_path(handle: &File) -> Result<PathBuf, Error> {
        let mut buffer = vec![0u16; 260];
        loop {
            // SAFETY: handle is live and buffer exposes capacity writable u16s.
            // FILE_NAME_NORMALIZED (0) | VOLUME_NAME_GUID (1) is mandatory.
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    handle.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    1,
                )
            } as usize;
            if length == 0 || length > 32768 {
                return Err(Error::IdentityUnavailable);
            }
            if length >= buffer.len() {
                buffer.resize(length + 1, 0);
                continue;
            }
            let path = PathBuf::from(OsString::from_wide(&buffer[..length]));
            if !matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Verbatim(name) if volume_guid(name)))
            {
                return Err(Error::IdentityUnavailable);
            }
            return Ok(path);
        }
    }

    fn volume_guid(name: &OsStr) -> bool {
        let Some(name) = name.to_str() else {
            return false;
        };
        let bytes = name.as_bytes();
        bytes.len() == 44
            && bytes[..7].eq_ignore_ascii_case(b"Volume{")
            && bytes[43] == b'}'
            && bytes[7..43].iter().enumerate().all(|(index, byte)| {
                if [8, 13, 18, 23].contains(&index) {
                    *byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            })
    }

    pub(super) fn validate_bundle_leaf(name: &OsStr) -> Result<(), Error> {
        let mut components = Path::new(name).components();
        if name.is_empty()
            || name == OsStr::new(".")
            || name == OsStr::new("..")
            || name.encode_wide().any(|unit| {
                [b'/', b'\\', b'~']
                    .iter()
                    .any(|byte| unit == u16::from(*byte))
            })
            || !matches!(components.next(), Some(Component::Normal(_)))
            || components.next().is_some()
        {
            return Err(Error::UnsafePath);
        }
        validate_name(name)
    }

    fn validate_name(name: &OsStr) -> Result<(), Error> {
        let units: Vec<u16> = name.encode_wide().collect();
        if units == [46] || units == [46, 46] {
            return Ok(());
        }
        if units.is_empty()
            || matches!(units.last(), Some(32 | 46))
            || units.iter().any(|unit| {
                *unit < 32
                    || [b':', b'/', b'\\', b'<', b'>', b'"', b'|', b'?', b'*']
                        .iter()
                        .any(|byte| *unit == u16::from(*byte))
            })
        {
            return Err(Error::UnsafePath);
        }
        let stem: Vec<u16> = units
            .iter()
            .take_while(|unit| **unit != 46)
            .map(|unit| {
                if (97..=122).contains(unit) {
                    *unit - 32
                } else {
                    *unit
                }
            })
            .collect();
        let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
            .iter()
            .any(|name| stem.iter().copied().eq(name.encode_utf16()));
        let numbered = stem.len() == 4
            && (stem[..3] == [67, 79, 77] || stem[..3] == [76, 80, 84])
            && matches!(stem[3], 49..=57 | 0xb9 | 0xb2 | 0xb3);
        if reserved || numbered {
            return Err(Error::UnsafePath);
        }
        Ok(())
    }

    fn validate_path(path: &Path) -> Result<(), Error> {
        if path.as_os_str().is_empty() || path.as_os_str().encode_wide().any(|unit| unit == 0) {
            return Err(Error::UnsafePath);
        }
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_) if path.has_root() => {}
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        validate_name(server)?;
                        validate_name(share)?;
                    }
                    Prefix::Verbatim(name) if volume_guid(name) && path.has_root() => {}
                    _ => return Err(Error::UnsafePath),
                },
                Component::Normal(name) => validate_name(name)?,
                _ => {}
            }
        }
        Ok(())
    }

    // Observe each existing component before processing '..'. Canonicalizing
    // first would hide a junction in, for example, junction/../safe-output.
    fn walk(
        absolute: &Path,
        leaf_directory: bool,
        allow_missing: bool,
        observations: &mut Vec<Observation>,
    ) -> Result<PathBuf, Error> {
        let mut path = PathBuf::new();
        let mut parts = absolute.components().peekable();
        while let Some(component) = parts.next() {
            match component {
                Component::Prefix(prefix) => {
                    path.push(prefix.as_os_str());
                    continue;
                }
                Component::RootDir => path.push(component.as_os_str()),
                Component::CurDir => continue,
                Component::ParentDir => {
                    // The preceding component was inspected as a directory.
                    if observations
                        .last()
                        .and_then(|value| value.fingerprint)
                        .is_none()
                    {
                        return Err(Error::UnsafePath);
                    }
                    path.pop();
                }
                Component::Normal(name) if name == OsStr::new(".") => continue,
                Component::Normal(name) if name == OsStr::new("..") => {
                    if observations
                        .last()
                        .and_then(|value| value.fingerprint)
                        .is_none()
                    {
                        return Err(Error::UnsafePath);
                    }
                    path.pop();
                }
                Component::Normal(name) => path.push(name),
            }
            let observed = observe(&path)?;
            let require_directory = leaf_directory || parts.peek().is_some();
            match observed.fingerprint {
                Some(value) if require_directory && !value.directory => {
                    return Err(Error::UnsafePath);
                }
                None if !allow_missing && parts.peek().is_some() => return Err(Error::Io),
                _ => {}
            }
            observations.push(observed);
        }
        Ok(path)
    }

    pub(super) fn same_planned_name(first: &OsStr, second: &OsStr) -> Result<bool, Error> {
        let first: Vec<u16> = first.encode_wide().collect();
        let second: Vec<u16> = second.encode_wide().collect();
        let first_len = i32::try_from(first.len()).map_err(|_| Error::UnsafePath)?;
        let second_len = i32::try_from(second.len()).map_err(|_| Error::UnsafePath)?;
        // SAFETY: these slices remain live for their explicitly supplied lengths.
        match unsafe {
            CompareStringOrdinal(first.as_ptr(), first_len, second.as_ptr(), second_len, 1)
        } {
            0 => Err(Error::IdentityUnavailable),
            2 => Ok(true),
            _ => Ok(false),
        }
    }

    fn protected_root(root: &Path, observations: &[Observation]) -> Result<ProtectedRoot, Error> {
        let mut suffix = Vec::new();
        for path in root.ancestors() {
            let observed = observations
                .iter()
                .rev()
                .find(|value| value.path == path)
                .ok_or(Error::IdentityUnavailable)?;
            if let Some(value) = observed.fingerprint {
                // Require GUID support for the protected anchor as well.
                final_path(observed.handle.as_ref().ok_or(Error::IdentityUnavailable)?)?;
                if suffix.is_empty() {
                    return Ok(ProtectedRoot::Existing(value.identity));
                }
                suffix.reverse();
                return Ok(ProtectedRoot::Planned {
                    ancestor: value.identity,
                    suffix,
                });
            }
            suffix.push(path.file_name().ok_or(Error::UnsafePath)?.to_owned());
        }
        Err(Error::IdentityUnavailable)
    }

    fn check_region(
        protected: &ProtectedRoot,
        destination: &Path,
        ancestors: &[Observation],
    ) -> Result<(), Error> {
        for observed in ancestors {
            let identity = observed
                .fingerprint
                .ok_or(Error::IdentityUnavailable)?
                .identity;
            match protected {
                ProtectedRoot::Existing(root) if identity == *root => {
                    return Err(Error::ProtectedRoot);
                }
                ProtectedRoot::Planned { ancestor, suffix } if identity == *ancestor => {
                    let relative = destination
                        .strip_prefix(&observed.path)
                        .map_err(|_| Error::IdentityUnavailable)?;
                    let names: Vec<_> =
                        relative.components().map(|part| part.as_os_str()).collect();
                    let mut common = true;
                    for (first, second) in suffix.iter().zip(&names) {
                        if !same_planned_name(first, second)? {
                            common = false;
                            break;
                        }
                    }
                    // Reject both descendants and uncreated ancestors of the planned root.
                    if common {
                        return Err(Error::ProtectedRoot);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    // PathBuf::join normalizes relative components on a verbatim base. Keep
    // every unobserved component until walk has checked its filesystem entry.
    fn absolute_unobserved(path: &Path, cwd: &Path) -> Result<PathBuf, Error> {
        if path.is_absolute() {
            return Ok(path.to_owned());
        }
        let Some(Component::Prefix(prefix)) = cwd.components().next() else {
            return Err(Error::UnsafePath);
        };
        let verbatim = matches!(
            prefix.kind(),
            Prefix::Verbatim(_) | Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _)
        );
        let mut absolute = if path.has_root() {
            prefix.as_os_str().to_owned()
        } else {
            let mut base = cwd.as_os_str().to_owned();
            base.push("\\");
            base
        };
        if verbatim {
            // Ordinary relative input accepts '/', but a verbatim path does
            // not. Convert separators only; retain '.'/'..' and their order.
            let units: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .map(|unit| if unit == 47 { 92 } else { unit })
                .collect();
            absolute.push(OsString::from_wide(&units));
        } else {
            absolute.push(path.as_os_str());
        }
        Ok(PathBuf::from(absolute))
    }

    pub(super) fn prepare<'g>(
        roots: &[PathBuf],
        dest: &Path,
        kind: ExternalDestinationKind,
        guard: &'g ExternalExportGuard,
        cwd: &Path,
    ) -> Result<CheckedExternalDestination<'g>, Error> {
        validate_path(dest)?;
        let absolute_dest = absolute_unobserved(dest, cwd)?;
        validate_path(&absolute_dest)?;
        let mut observations = Vec::new();
        let mut absolute_roots = Vec::new();
        let mut protected = Vec::new();
        for root in roots {
            validate_path(root)?;
            let absolute_root = absolute_unobserved(root, cwd)?;
            validate_path(&absolute_root)?;
            let normalized_root = walk(&absolute_root, true, true, &mut observations)?;
            protected.push(protected_root(&normalized_root, &observations)?);
            absolute_roots.push(absolute_root);
        }
        let normalized_dest = walk(&absolute_dest, false, false, &mut observations)?;
        let leaf = observations.last().ok_or(Error::UnsafePath)?.fingerprint;
        match (kind, leaf) {
            (ExternalDestinationKind::Directory, Some(_)) => return Err(Error::AlreadyExists),
            (ExternalDestinationKind::File, Some(value)) if value.directory || value.links != 1 => {
                return Err(Error::UnsafePath);
            }
            _ => {}
        }
        let parent = normalized_dest.parent().ok_or(Error::UnsafePath)?;
        let parent_observed = observations
            .iter()
            .rev()
            .find(|value| value.path == parent)
            .ok_or(Error::IdentityUnavailable)?;
        let parent_identity = parent_observed
            .fingerprint
            .filter(|value| value.directory)
            .ok_or(Error::Io)?
            .identity;
        let resolved_parent = final_path(parent_observed.handle.as_ref().ok_or(Error::Io)?)?;
        let destination =
            resolved_parent.join(normalized_dest.file_name().ok_or(Error::UnsafePath)?);
        let mut resolved_ancestors = Vec::new();
        for ancestor in resolved_parent.ancestors() {
            let observed = observe(ancestor)?;
            if !observed.fingerprint.is_some_and(|value| value.directory) {
                return Err(Error::IdentityUnavailable);
            }
            resolved_ancestors.push(observed);
        }
        if resolved_ancestors
            .first()
            .and_then(|value| value.fingerprint)
            .map(|value| value.identity)
            != Some(parent_identity)
        {
            return Err(Error::Changed);
        }
        for root in &protected {
            check_region(root, &destination, &resolved_ancestors)?;
        }
        observations.extend(resolved_ancestors);
        let resolved_leaf = observe(&destination)?;
        if resolved_leaf.fingerprint != leaf {
            return Err(Error::Changed);
        }
        observations.push(resolved_leaf);
        Ok(CheckedExternalDestination {
            _guard: guard,
            kind,
            destination,
            state: CheckedState {
                // Preserve the original traversal (including '..') for temp preparation.
                roots: absolute_roots,
                cwd: cwd.to_owned(),
                parent_identity,
                leaf_present: leaf.is_some(),
                observations,
            },
        })
    }

    pub(super) fn recheck(state: &CheckedState) -> Result<(), Error> {
        recheck_observations(&state.observations)
    }

    fn recheck_observations(observations: &[Observation]) -> Result<(), Error> {
        for prior in observations {
            let now = observe(&prior.path).map_err(|error| match error {
                Error::UnsafePath => Error::Changed,
                other => other,
            })?;
            if now.fingerprint != prior.fingerprint {
                return Err(Error::Changed);
            }
        }
        Ok(())
    }

    #[cfg(feature = "early-trial")]
    pub(super) struct TrialPreflight {
        root: PathBuf,
        missing_directories: Vec<PathBuf>,
        observations: Vec<Observation>,
    }

    #[cfg(feature = "early-trial")]
    impl TrialPreflight {
        pub(super) fn root_exists(&self) -> bool {
            self.missing_directories.is_empty()
        }

        pub(super) fn recheck(&self) -> Result<(), Error> {
            recheck_observations(&self.observations)
        }

        pub(super) fn create_root(
            &mut self,
            stage: &mut super::TrialOpenStage,
        ) -> Result<(), Error> {
            // Only the trial traversal contributes creation targets. Normal-root
            // observations remain read-only, including an absent normal root.
            for path in std::mem::take(&mut self.missing_directories) {
                self.recheck()?;
                *stage = super::TrialOpenStage::StorageInitializationStarted;
                fs::create_dir(&path).map_err(|_| Error::Io)?;
                let created = observe(&path)?;
                if !created.fingerprint.is_some_and(|value| value.directory) {
                    return Err(Error::Changed);
                }
                // Replace only absences changed by this successful mkdir. Keep
                // every pre-existing handle and identity through initialization.
                self.observations
                    .retain(|prior| prior.path != path || prior.fingerprint.is_some());
                self.observations.push(created);
            }
            self.recheck()?;
            // An existing lock was inspected with the tree. Observe an absent
            // lock as well before the caller opens it, without reading its bytes.
            let lock = observe(&self.root.join("app.lock"))?;
            if lock
                .fingerprint
                .is_some_and(|value| value.directory || value.links != 1)
            {
                return Err(Error::UnsafePath);
            }
            if lock.fingerprint.is_some() {
                self.observations.push(lock);
            }
            Ok(())
        }
    }

    #[cfg(feature = "early-trial")]
    pub(super) fn trial_preflight(root: &Path, normal: &Path) -> Result<TrialPreflight, Error> {
        if !root.is_absolute() || !normal.is_absolute() {
            return Err(Error::UnsafePath);
        }
        validate_path(root)?;
        validate_path(normal)?;
        let mut trial_observations = Vec::new();
        let root = walk(root, true, true, &mut trial_observations)?;
        let mut normal_observations = Vec::new();
        let normal = walk(normal, true, true, &mut normal_observations)?;
        let trial_region = protected_root(&root, &trial_observations)?;
        let normal_region = protected_root(&normal, &normal_observations)?;
        // Include the existing leaf itself, not only its parents. Planned roots
        // compare suffixes at a verified identity anchor (case-insensitively).
        let check = |protected: &ProtectedRoot, path: &Path, observed: &[Observation]| {
            for ancestor in observed.iter().filter(|value| value.fingerprint.is_some()) {
                check_region(protected, path, std::slice::from_ref(ancestor))?;
            }
            Ok::<(), Error>(())
        };
        check(&normal_region, &root, &trial_observations)?;
        check(&trial_region, &normal, &normal_observations)?;
        let missing_directories: Vec<_> = trial_observations
            .iter()
            .filter(|value| value.fingerprint.is_none())
            .map(|value| value.path.clone())
            .collect();
        let existing = missing_directories.is_empty();
        trial_observations.extend(normal_observations);
        let mut checked = TrialPreflight {
            root: root.clone(),
            missing_directories,
            observations: trial_observations,
        };
        if existing {
            let mut directories = vec![root];
            while let Some(directory) = directories.pop() {
                checked.recheck()?;
                for entry in fs::read_dir(directory).map_err(|_| Error::Io)? {
                    let path = entry.map_err(|_| Error::Io)?.path();
                    let observed = observe(&path)?;
                    let fingerprint = observed.fingerprint.ok_or(Error::Changed)?;
                    if fingerprint.directory {
                        directories.push(path);
                    } else if fingerprint.links != 1 {
                        return Err(Error::UnsafePath);
                    }
                    checked.observations.push(observed);
                }
            }
        }
        checked.recheck()?;
        Ok(checked)
    }

    // Independent native-I/O and ABI regression tests for I3-E-D / AH-AC16.
    // Access to adapter internals is confined to this test module.
    #[cfg(all(test, windows))]
    mod i3_ed_adapter_tests {
        use super::*;
        use crate::store::i2_gate_tests::Temp;
        use crate::store::i3_ed_tests::{identity, isolated, ledger, PAYLOAD};
        use std::{
            io,
            mem::{align_of, offset_of, size_of, size_of_val},
        };

        fn parent_handle(path: &Path) -> File {
            let observed = observe(path).expect("FIXTURE_FAILURE: observe ordinary parent");
            let expected = observed.fingerprint.unwrap().identity;
            let resolved = final_path(observed.handle.as_ref().unwrap()).unwrap();
            let parent = open_bound_parent(&resolved, expected)
                .expect("E-D behavior prerequisite: NtCreateFile FILE_OPEN parent; later syscall checks not yet reached");
            let fingerprint = fingerprint_handle(&parent).unwrap();
            assert!(fingerprint.directory);
            assert_eq!(fingerprint.identity, expected);
            let independent = identity(path);
            assert_eq!(
                (
                    fingerprint.identity.volume_serial,
                    fingerprint.identity.file_id
                ),
                (independent.volume, independent.id)
            );
            assert_eq!(identity(path), identity(&resolved));
            parent
        }

        fn collision(temp: &mut Temp, parent: &Path, kind: &str) -> PathBuf {
            let leaf = parent.join("occupied");
            match kind {
                "file" => fs::write(&leaf, b"existing file bytes").unwrap(),
                "directory" => {
                    fs::create_dir(&leaf).unwrap();
                    fs::write(leaf.join("sentinel"), b"existing directory child bytes").unwrap();
                }
                "hardlink" => {
                    let original = temp.root.join("hardlink-origin");
                    fs::write(&original, b"shared existing bytes").unwrap();
                    fs::hard_link(&original, &leaf).expect("FIXTURE_FAILURE: local hardlink");
                    assert_eq!(identity(&original), identity(&leaf));
                }
                "junction" => {
                    let target = temp.root.join("junction-target");
                    fs::create_dir(&target).unwrap();
                    fs::write(target.join("sentinel"), b"junction target bytes").unwrap();
                    temp.junction(&leaf, &target);
                    assert_ne!(identity(&leaf), identity(&target));
                }
                _ => unreachable!(),
            }
            leaf
        }

        #[test]
        fn eda01_windows_sdk_native_layout_sizes_alignments_offsets_and_widths() {
            // Oracle: Windows SDK 10.0.26100.0 um/winternl.h and um/WinBase.h.
            // Values below are fixed independently, not computed from production offsets.
            let p = size_of::<usize>();
            assert!(p == 4 || p == 8);
            // SAFETY for the four zeroed layouts below: their SDK fields are integer,
            // raw pointer, union or WCHAR storage; nulls are never dereferenced.
            let unicode: UnicodeString = unsafe { std::mem::zeroed() };
            assert_eq!(size_of_val(&unicode.length), 2);
            assert_eq!(size_of_val(&unicode.maximum_length), 2);
            assert_eq!(size_of_val(&unicode.buffer), p);
            assert_eq!(align_of::<UnicodeString>(), p);
            assert_eq!(offset_of!(UnicodeString, length), 0);
            assert_eq!(offset_of!(UnicodeString, maximum_length), 2);
            assert_eq!(
                offset_of!(UnicodeString, buffer),
                if p == 8 { 8 } else { 4 }
            );
            assert_eq!(size_of::<UnicodeString>(), if p == 8 { 16 } else { 8 });

            let attributes: ObjectAttributes = unsafe { std::mem::zeroed() };
            assert_eq!(size_of_val(&attributes.length), 4);
            assert_eq!(size_of_val(&attributes.attributes), 4);
            assert_eq!(size_of_val(&attributes.root_directory), p);
            assert_eq!(size_of_val(&attributes.object_name), p);
            assert_eq!(size_of_val(&attributes.security_descriptor), p);
            assert_eq!(size_of_val(&attributes.security_quality_of_service), p);
            assert_eq!(align_of::<ObjectAttributes>(), p);
            assert_eq!(size_of::<ObjectAttributes>(), if p == 8 { 48 } else { 24 });
            let offsets = [
                offset_of!(ObjectAttributes, length),
                offset_of!(ObjectAttributes, root_directory),
                offset_of!(ObjectAttributes, object_name),
                offset_of!(ObjectAttributes, attributes),
                offset_of!(ObjectAttributes, security_descriptor),
                offset_of!(ObjectAttributes, security_quality_of_service),
            ];
            assert_eq!(
                offsets,
                if p == 8 {
                    [0, 8, 16, 24, 32, 40]
                } else {
                    [0, 4, 8, 12, 16, 20]
                }
            );

            let status: IoStatusBlock = unsafe { std::mem::zeroed() };
            assert_eq!(
                size_of_val(&status.status),
                p,
                "status/pointer union, not NTSTATUS alone"
            );
            assert_eq!(size_of_val(&status.information), p);
            assert_eq!(align_of::<IoStatusBlock>(), p);
            assert_eq!(size_of::<IoStatusBlock>(), if p == 8 { 16 } else { 8 });
            assert_eq!(offset_of!(IoStatusBlock, status), 0);
            assert_eq!(
                offset_of!(IoStatusBlock, information),
                if p == 8 { 8 } else { 4 }
            );

            let rename: FileRenameInformation = unsafe { std::mem::zeroed() };
            assert_eq!(
                size_of_val(&rename.flags),
                4,
                "native BOOLEAN/ULONG union storage"
            );
            assert_eq!(rename.flags, 0);
            assert_eq!(size_of_val(&rename.root_directory), p);
            assert_eq!(size_of_val(&rename.file_name_length), 4);
            assert_eq!(size_of_val(&rename.file_name), 2);
            assert_eq!(align_of::<FileRenameInformation>(), p);
            assert_eq!(
                size_of::<FileRenameInformation>(),
                if p == 8 { 24 } else { 16 }
            );
            assert_eq!(offset_of!(FileRenameInformation, flags), 0);
            assert_eq!(
                offset_of!(FileRenameInformation, root_directory),
                if p == 8 { 8 } else { 4 }
            );
            assert_eq!(
                offset_of!(FileRenameInformation, file_name_length),
                if p == 8 { 16 } else { 8 }
            );
            assert_eq!(
                offset_of!(FileRenameInformation, file_name),
                if p == 8 { 20 } else { 12 }
            );
        }

        #[test]
        fn eda02_real_directory_and_temp_creation_reach_nt_once_and_return_same_object() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda02_real_directory_and_temp_creation_reach_nt_once_and_return_same_object", || {
                for directory in [true, false] {
                    let temp = Temp::new();
                    let parent = parent_handle(&temp.root);
                    let mut raw = Vec::new();
                    let name = OsStr::new("新規-🦀.entry");
                    let file = if directory {
                        create_directory_at_observed(&parent, name, |status| raw.push(status))
                    } else { create_temp_at_observed(&parent, name, |status| raw.push(status)) }.unwrap();
                    assert_eq!(raw.len(), 1, "must reach real NtCreateFile exactly once");
                    assert!(raw[0] >= 0, "NT success, got {}", raw[0]);
                    let created = temp.root.join(name);
                    let handle_fp = fingerprint_handle(&file).unwrap();
                    let path_fp = observe(&created).unwrap().fingerprint.unwrap();
                    assert!(handle_fp == path_fp);
                    let independent = identity(&created);
                    assert_eq!((handle_fp.identity.volume_serial, handle_fp.identity.file_id),
                        (independent.volume, independent.id));
                    assert_eq!(handle_fp.directory, directory);
                    if !directory {
                        let mut writer = &file; writer.write_all(PAYLOAD).unwrap(); file.sync_all().unwrap();
                        assert_eq!(fs::read(&created).unwrap(), PAYLOAD);
                        assert_eq!(handle_fp.links, 1);
                    }
                    let before_drop = ledger(&temp.root);
                    drop(file); drop(parent);
                    assert_eq!(ledger(&temp.root), before_drop, "no DELETE_ON_CLOSE");
                    eprintln!("I3_ED_REAL_CREATE:directory={directory};raw={raw:?};same-object=true");
                }
            });
        }

        #[test]
        fn eda03_real_file_create_collisions_preserve_file_directory_hardlink_and_reparse() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda03_real_file_create_collisions_preserve_file_directory_hardlink_and_reparse", || {
                for directory in [true, false] {
                    for kind in ["file", "directory", "hardlink", "junction"] {
                        let mut temp = Temp::new(); let parent_path = temp.root.join("parent");
                        fs::create_dir(&parent_path).unwrap();
                        collision(&mut temp, &parent_path, kind);
                        let parent = parent_handle(&parent_path); let before = ledger(&temp.root);
                        let mut raw = Vec::new();
                        let result = if directory {
                            create_directory_at_observed(&parent, OsStr::new("occupied"), |s| raw.push(s))
                        } else { create_temp_at_observed(&parent, OsStr::new("occupied"), |s| raw.push(s)) };
                        assert_eq!(raw.len(), 1, "upper precheck is not OS collision evidence");
                        assert!(raw[0] < 0, "existing {kind} requires failure NTSTATUS: {raw:?}");
                        assert!(result.is_err());
                        assert_eq!(ledger(&temp.root), before, "directory={directory};{kind}");
                        eprintln!("I3_ED_REAL_CREATE_COLLISION:directory={directory};kind={kind};raw={raw:?}");
                    }
                }
            });
        }

        #[test]
        fn eda04_real_relative_rename_reaches_os_once_preserves_identity_and_unicode_name() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda04_real_relative_rename_reaches_os_once_preserves_identity_and_unicode_name", || {
                let temp = Temp::new(); let parent = parent_handle(&temp.root);
                let mut file = create_temp_at(&parent, OsStr::new("source.tmp")).unwrap();
                file.write_all(PAYLOAD).unwrap(); file.sync_all().unwrap();
                let before = identity(&temp.root.join("source.tmp"));
                let mut raw = Vec::new(); let name = OsStr::new("新規-🦀.bin");
                let result = rename_new_at_observed(&file, &parent, name, |value| raw.push(value));
                eprintln!("I3_ED_R2_RENAME_NORMAL:raw={raw:?};result={result:?}");
                assert_eq!(raw.len(), 1);
                assert_eq!(raw[0], 0, "native STATUS_SUCCESS is exactly zero");
                result.expect("E-D normal native rename must succeed; API errors are not collisions");
                assert_eq!(identity(&temp.root.join(name)), before);
                assert_eq!(fs::read(temp.root.join(name)).unwrap(), PAYLOAD);
                assert_eq!(fs::symlink_metadata(temp.root.join("source.tmp")).unwrap_err().kind(), io::ErrorKind::NotFound);
                assert_eq!(fs::read_dir(&temp.root).unwrap().count(), 1);
                eprintln!("I3_ED_REAL_RENAME:raw={raw:?};source-name-absent=true;same-object=true");
            });
        }

        #[test]
        fn eda05_real_no_replace_collision_keeps_temp_name_identity_and_every_target_type() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda05_real_no_replace_collision_keeps_temp_name_identity_and_every_target_type", || {
                const COLLISION: i32 = 0xc000_0035u32 as i32;
                let mut outcomes = Vec::new();
                for kind in ["file", "directory", "hardlink", "junction"] {
                    let mut temp = Temp::new(); let parent_path = temp.root.join("parent"); fs::create_dir(&parent_path).unwrap();
                    let occupied = collision(&mut temp, &parent_path, kind);
                    let parent = parent_handle(&parent_path);
                    // Same parent/access/handle/buffer construction, absent destination first.
                    let mut control = create_temp_at(&parent, OsStr::new("control.tmp")).unwrap();
                    control.write_all(PAYLOAD).unwrap(); control.sync_all().unwrap();
                    let control_id = identity(&parent_path.join("control.tmp"));
                    let control_before = ledger(&temp.root);
                    let mut control_raw = Vec::new();
                    let control_result = rename_new_at_observed(&control, &parent, OsStr::new("fresh"), |value| control_raw.push(value));
                    assert_eq!(control_raw.len(), 1, "normal control must reach syscall");
                    let control_ok = control_raw == [0] && control_result.is_ok();
                    if control_result.is_ok() {
                        assert_eq!(identity(&parent_path.join("fresh")), control_id);
                        assert_eq!(fs::read(parent_path.join("fresh")).unwrap(), PAYLOAD);
                        assert_eq!(fs::symlink_metadata(parent_path.join("control.tmp")).unwrap_err().kind(), io::ErrorKind::NotFound);
                    } else {
                        assert_eq!(ledger(&temp.root), control_before, "failed normal operation must preserve its source");
                    }
                    let mut file = create_temp_at(&parent, OsStr::new("source.tmp")).unwrap();
                    file.write_all(PAYLOAD).unwrap(); file.sync_all().unwrap();
                    assert_ne!(identity(&parent_path.join("source.tmp")), identity(&occupied), "FIXTURE_FAILURE: source and occupied target must differ");
                    let before = ledger(&temp.root);
                    let mut raw = Vec::new();
                    let result = rename_new_at_observed(&file, &parent, OsStr::new("occupied"), |value| {
                        raw.push(value);
                        // Native status must not be replaced by this thread-local Win32 error.
                        assert!(File::open(temp.root.join("definitely-absent")).is_err());
                    });
                    assert_eq!(raw.len(), 1, "collision must reach syscall exactly once");
                    assert_eq!(ledger(&temp.root), before);
                    let collision_ok = raw == [COLLISION] && result.as_ref().is_err_and(|error|
                        error.raw_os_error().is_none() && error.to_string().to_ascii_uppercase().contains("C0000035"));
                    eprintln!("I3_ED_R2_RENAME_PAIR:kind={kind};control_raw={control_raw:?};control_result={control_result:?};collision_raw={raw:?};collision_result={result:?};ledger_unchanged=true;control_ok={control_ok};collision_ok={collision_ok}");
                    outcomes.push((kind, control_ok, collision_ok));
                }
                assert_eq!(outcomes.len(), 4);
                eprintln!("I3_ED_R2_RENAME_REACHED:normal=4;collision=4;expected_collision=0xC0000035");
                assert!(outcomes.iter().all(|(_, _, collision)| *collision), "must reject API errors/BOOL=0 as collision evidence: {outcomes:?}");
                assert!(outcomes.iter().all(|(_, normal, _)| *normal), "every collision requires matching successful normal control: {outcomes:?}");
            });
        }

        #[test]
        fn eda06_invalid_leaf_is_rejected_without_a_syscall_or_mutation() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda06_invalid_leaf_is_rejected_without_a_syscall_or_mutation", || {
                let temp = Temp::new(); let parent = parent_handle(&temp.root);
                let mut file = create_temp_at(&parent, OsStr::new("source.tmp")).unwrap();
                file.write_all(PAYLOAD).unwrap(); file.sync_all().unwrap();
                let before = ledger(&temp.root);
                let overlong = "a".repeat(32_768); // 65,536 UTF-16 bytes cannot fit UNICODE_STRING.Length.
                for name in ["", ".", "..", "x/y", "x\\y", "x:stream", "NUL", "x.", "x ", "x\0y", overlong.as_str()] {
                    let mut calls = 0;
                    assert!(create_directory_at_observed(&parent, OsStr::new(name), |_| calls += 1).is_err());
                    assert!(create_temp_at_observed(&parent, OsStr::new(name), |_| calls += 1).is_err());
                    assert!(rename_new_at_observed(&file, &parent, OsStr::new(name), |_| calls += 1).is_err());
                    assert_eq!(calls, 0, "invalid buffer/name never reaches FFI: {name:?}");
                    assert_eq!(ledger(&temp.root), before);
                }
            });
        }

        #[test]
        fn eda07_bound_parent_rejects_identity_mismatch_before_create() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda07_bound_parent_rejects_identity_mismatch_before_create", || {
                let temp = Temp::new(); let first = temp.root.join("first"); let second = temp.root.join("second");
                fs::create_dir(&first).unwrap(); fs::create_dir(&second).unwrap();
                let first_observed = observe(&first).unwrap(); let second_observed = observe(&second).unwrap();
                let first_id = first_observed.fingerprint.unwrap().identity;
                let second_path = final_path(second_observed.handle.as_ref().unwrap()).unwrap();
                let before = ledger(&temp.root);
                assert!(open_bound_parent(&second_path, first_id).is_err());
                assert_eq!(ledger(&temp.root), before);
            });
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum ObservationSlot {
            Original(usize),
            BoundDirectory(usize),
        }

        fn replace_observed_path(
            state: &mut CreatedState,
            slot: ObservationSlot,
            replacement: PathBuf,
        ) -> PathBuf {
            match slot {
                ObservationSlot::Original(index) => {
                    std::mem::replace(&mut state.original.observations[index].path, replacement)
                }
                ObservationSlot::BoundDirectory(index) => {
                    std::mem::replace(&mut state.directories[index].path, replacement)
                }
            }
        }

        fn slot_path(state: &CreatedState, slot: ObservationSlot) -> &Path {
            match slot {
                ObservationSlot::Original(index) => &state.original.observations[index].path,
                ObservationSlot::BoundDirectory(index) => &state.directories[index].path,
            }
        }

        fn fully_published_output<'g>(
            temp: &Temp,
            guard: &'g ExternalExportGuard,
        ) -> (PathBuf, PathBuf, PathBuf, CreatedExternalDirectory<'g>) {
            let (root, parent, dest) = crate::store::i3_ed_tests::paths(temp);
            let mut output = plan_new_external_directory(&root, &dest, guard)
                .unwrap()
                .create()
                .unwrap();
            for child in ["assets", "audio-history", "audio-history/assets"] {
                output.create_child(Path::new(child)).unwrap();
            }
            for relative in [
                "deck.json",
                "assets/a.bin",
                "audio-history/history.json",
                "audio-history/assets/blob",
            ] {
                write_new_external_file_under_guard(&output, Path::new(relative), PAYLOAD).unwrap();
                assert_eq!(fs::read(dest.join(relative)).unwrap(), PAYLOAD);
            }
            output.recheck().unwrap();
            (root, parent, dest, output)
        }

        fn all_target_slots(
            output: &CreatedExternalDirectory<'_>,
            source: &Path,
            parent: &Path,
            dest: &Path,
        ) -> Vec<(ObservationSlot, &'static str)> {
            let targets = [
                ("source", identity(source)),
                ("parent", identity(parent)),
                ("output-root", identity(dest)),
            ];
            let mut slots = Vec::new();
            for (index, observed) in output.state.original.observations.iter().enumerate() {
                if let Some(fp) = observed.fingerprint {
                    for (role, expected) in &targets {
                        if (fp.identity.volume_serial, fp.identity.file_id)
                            == (expected.volume, expected.id)
                        {
                            assert!(fp.directory);
                            assert_eq!(identity(&observed.path), *expected);
                            slots.push((ObservationSlot::Original(index), *role));
                        }
                    }
                }
            }
            assert!(
                slots.iter().any(|(_, role)| *role == "source"),
                "protected source observation required"
            );
            for role in ["parent", "output-root"] {
                assert!(
                    slots.iter().filter(|(_, actual)| *actual == role).count() >= 2,
                    "both original and resolved observations required: {role}"
                );
                let paths = slots
                    .iter()
                    .filter_map(|(slot, actual)| {
                        if *actual != role {
                            return None;
                        }
                        match slot {
                            ObservationSlot::Original(index) => {
                                Some(output.state.original.observations[*index].path.clone())
                            }
                            ObservationSlot::BoundDirectory(_) => unreachable!(),
                        }
                    })
                    .collect::<std::collections::BTreeSet<_>>();
                let input = if role == "parent" { parent } else { dest };
                assert!(
                    paths.contains(input),
                    "original input path observation required: {role}"
                );
                assert!(
                    paths.len() >= 2,
                    "distinct original and resolved path slots required: {role}"
                );
            }
            let children = ["", "assets", "audio-history", "audio-history/assets"];
            assert_eq!(output.state.directories.len(), children.len());
            for (index, relative) in children.into_iter().enumerate() {
                let entry = &output.state.directories[index];
                let path = if relative.is_empty() {
                    dest.to_owned()
                } else {
                    dest.join(relative)
                };
                assert_eq!(identity(&entry.path), identity(&path));
                slots.push((ObservationSlot::BoundDirectory(index), relative));
            }
            slots
        }

        #[test]
        fn eda08_each_original_and_bound_slot_compares_real_identity_and_stays_revoked() {
            isolated("store::external_destination_windows::i3_ed_adapter_tests::eda08_each_original_and_bound_slot_compares_real_identity_and_stays_revoked", || {
                // Each slot has a fresh, fully published real state; a previous invalidation
                // must never mask whether a later slot is actually compared.
                let planned = {
                    let seed = Temp::new(); let guard = acquire_external_export().unwrap();
                    let (source, parent, dest, output) = fully_published_output(&seed, &guard);
                    all_target_slots(&output, &source, &parent, &dest)
                };
                let original_count = planned.iter().filter(|(slot, _)| matches!(slot, ObservationSlot::Original(_))).count();
                let bound_count = planned.len() - original_count;
                assert_eq!(bound_count, 4);
                eprintln!("I3_ED_R4_SLOT_PLAN:original={original_count};bound={bound_count};total={};slots={planned:?}", planned.len());
                let mut completed = Vec::new();
                for (slot, role) in &planned {
                    let temp = Temp::new(); let guard = acquire_external_export().unwrap();
                    let (source, parent, dest, mut output) = fully_published_output(&temp, &guard);
                    assert_eq!(all_target_slots(&output, &source, &parent, &dest), planned);
                    let prior_path = slot_path(&output.state, *slot).to_owned();
                    let prior_identity = identity(&prior_path);
                    let donor = temp.root.join("donor");
                    crate::store::i3_ed_tests::copy_plain_directory(&prior_path, &donor);
                    assert_ne!(identity(&donor), prior_identity, "FIXTURE_FAILURE: donor must be a different real directory");
                    assert_eq!(crate::store::i3_ed_tests::plain_contents(&donor), crate::store::i3_ed_tests::plain_contents(&prior_path));
                    output.recheck().unwrap();
                    assert!(!output.state.invalid.get());
                    let fingerprints = output.state.original.observations.iter().map(|v| v.fingerprint).collect::<Vec<_>>();
                    let directory_fingerprints = output.state.directories.iter().map(|v| v.fingerprint).collect::<Vec<_>>();
                    let original_handles = output.state.original.observations.iter().map(|v| v.handle.as_ref().map(AsRawHandle::as_raw_handle)).collect::<Vec<_>>();
                    let directory_handles = output.state.directories.iter().map(|v| v.handle.as_raw_handle()).collect::<Vec<_>>();
                    let parent_handle = output.state._parent.as_raw_handle();
                    let before = ledger(&temp.root);
                    eprintln!("I3_ED_R4_SLOT_START:slot={slot:?};role={role};original={prior_path:?};donor={donor:?};same_contents=true;different_identity=true;physical_rename=false");
                    let saved_path = replace_observed_path(&mut output.state, *slot, donor.clone());
                    assert_eq!(saved_path, prior_path);
                    assert!(output.state.original.observations.iter().map(|v| v.fingerprint).collect::<Vec<_>>() == fingerprints);
                    assert!(output.state.directories.iter().map(|v| v.fingerprint).collect::<Vec<_>>() == directory_fingerprints);
                    assert_eq!(output.state.original.observations.iter().map(|v| v.handle.as_ref().map(AsRawHandle::as_raw_handle)).collect::<Vec<_>>(), original_handles);
                    assert_eq!(output.state.directories.iter().map(|v| v.handle.as_raw_handle()).collect::<Vec<_>>(), directory_handles);
                    assert_eq!(output.state._parent.as_raw_handle(), parent_handle);
                    assert!(!output.state.invalid.get(), "test helper must not set invalid");
                    assert!(output.recheck().is_err(), "real donor comparison must fail for {slot:?}");
                    assert!(output.state.invalid.get(), "production recheck must invalidate for {slot:?}");
                    assert!(output.state.original.observations.iter().map(|v| v.fingerprint).collect::<Vec<_>>() == fingerprints);
                    assert!(output.state.directories.iter().map(|v| v.fingerprint).collect::<Vec<_>>() == directory_fingerprints);
                    assert_eq!(ledger(&temp.root), before);
                    assert_eq!(replace_observed_path(&mut output.state, *slot, saved_path), donor);
                    assert_eq!(identity(slot_path(&output.state, *slot)), prior_identity);
                    assert!(output.recheck().is_err(), "restoring only the path must not revive {slot:?}");
                    assert!(write_new_external_file_under_guard(&output, Path::new("later-file"), PAYLOAD).is_err());
                    assert!(output.create_child(Path::new("later-child")).is_err());
                    assert_eq!(ledger(&temp.root), before);
                    completed.push((*slot, *role));
                    eprintln!("I3_ED_R4_SLOT_COMPLETE:slot={slot:?};role={role};real_compare_err=true;permanently_revoked=true;ledger_unchanged=true");
                }
                assert_eq!(completed, planned);
                eprintln!("I3_ED_R4_SLOT_MATRIX:completed={};expected={};original={original_count};bound={bound_count};physical_rename=false", completed.len(), planned.len());
            });
        }
    }
    #[cfg(all(test, not(feature = "early-trial")))]
    mod i3_pi2_adapter_tests {
        use super::*;
        use crate::store::i2_gate_tests::Temp;
        use crate::store::i3_ed_tests::{identity, isolated};
        use crate::store::i3_pi2_fixtures::ledger;
        use crate::store::i3_pi2_tests::{assert_revoked, fixture, DIRECTORIES};
        use std::collections::BTreeSet;

        #[derive(Clone, Copy, Debug)]
        enum Slot {
            Observation(usize),
            Directory(usize),
        }

        fn slot_path(state: &RestoreState, slot: Slot) -> &Path {
            match slot {
                Slot::Observation(index) => &state.observations[index].path,
                Slot::Directory(index) => &state.directories[index].path,
            }
        }

        fn replace_path(state: &mut RestoreState, slot: Slot, path: PathBuf) -> PathBuf {
            match slot {
                Slot::Observation(index) => {
                    std::mem::replace(&mut state.observations[index].path, path)
                }
                Slot::Directory(index) => {
                    std::mem::replace(&mut state.directories[index].path, path)
                }
            }
        }

        // Check coverage as a set: ordering and harmless duplicate observations are not contracts.
        fn all_slots(target: &RestoreTarget<'_, '_>, root: &Path, mask: u8) -> Vec<Slot> {
            let state = &target.state;
            let root_id = identity(root);
            let bound_root = state
                .directories
                .iter()
                .find(|entry| {
                    let fp = entry.fingerprint.identity;
                    (fp.volume_serial, fp.file_id) == (root_id.volume, root_id.id)
                })
                .expect("P-I2 root must retain a bound native directory handle");
            let resolved = &bound_root.path;
            assert!(resolved
                .as_os_str()
                .to_string_lossy()
                .starts_with(r"\\?\Volume{"));
            assert_eq!(identity(resolved), root_id);
            let observed_paths: BTreeSet<_> = state
                .observations
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            for base in [root, resolved.as_path()] {
                for ancestor in base.ancestors() {
                    assert!(
                        observed_paths.contains(ancestor),
                        "all original/resolved ancestor paths required: {ancestor:?}"
                    );
                }
                for (index, relative) in DIRECTORIES.iter().enumerate() {
                    let path = base.join(relative);
                    let matches = state
                        .observations
                        .iter()
                        .filter(|entry| entry.path == path)
                        .collect::<Vec<_>>();
                    assert!(
                        !matches.is_empty(),
                        "each permitted original/resolved path must be observed: {path:?}"
                    );
                    for entry in matches {
                        assert_eq!(entry.fingerprint.is_some(), mask & (1 << index) != 0);
                        assert_eq!(entry.handle.is_some(), entry.fingerprint.is_some());
                    }
                }
            }
            let expected_dirs: BTreeSet<_> = std::iter::once(resolved.clone())
                .chain(
                    DIRECTORIES
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| mask & (1 << index) != 0)
                        .map(|(_, relative)| resolved.join(relative)),
                )
                .collect();
            assert_eq!(
                state
                    .directories
                    .iter()
                    .map(|entry| entry.path.clone())
                    .collect::<BTreeSet<_>>(),
                expected_dirs
            );
            let mut slots = (0..state.observations.len())
                .map(Slot::Observation)
                .collect::<Vec<_>>();
            slots.extend((0..state.directories.len()).map(Slot::Directory));
            slots
        }

        fn check_every_slot(mask: u8) {
            let expected_count = {
                let temp = Temp::new();
                let storage = fixture(&temp, mask);
                let guard = acquire_progress_write().unwrap();
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                all_slots(&target, &storage.dir, mask).len()
            };
            assert!(expected_count > 0);
            let mut completed = 0;
            for selected in 0..expected_count {
                // New real state for every slot: an earlier revocation cannot mask a comparison.
                let temp = Temp::new();
                let storage = fixture(&temp, mask);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let slots = all_slots(&target, &storage.dir, mask);
                assert_eq!(
                    slots.len(),
                    expected_count,
                    "fixture topology must remain stable"
                );
                let slot = slots[selected];
                let prior = slot_path(&target.state, slot).to_owned();
                let donor = temp.root.join("donor");
                fs::create_dir(&donor).unwrap();
                if prior.exists() {
                    assert_ne!(identity(&prior), identity(&donor));
                }
                target.recheck().unwrap();
                let fingerprints = target
                    .state
                    .observations
                    .iter()
                    .map(|entry| entry.fingerprint)
                    .collect::<Vec<_>>();
                let bound_fingerprints = target
                    .state
                    .directories
                    .iter()
                    .map(|entry| entry.fingerprint)
                    .collect::<Vec<_>>();
                let handles = target
                    .state
                    .observations
                    .iter()
                    .map(|entry| entry.handle.as_ref().map(AsRawHandle::as_raw_handle))
                    .collect::<Vec<_>>();
                let bound_handles = target
                    .state
                    .directories
                    .iter()
                    .map(|entry| entry.handle.as_raw_handle())
                    .collect::<Vec<_>>();
                let before = ledger(&temp.root);
                let saved = replace_path(&mut target.state, slot, donor.clone());
                assert_eq!(saved, prior);
                assert!(
                    !target.state.invalid.get(),
                    "test injection changes only a path"
                );
                assert!(
                    target
                        .state
                        .observations
                        .iter()
                        .map(|entry| entry.fingerprint)
                        .collect::<Vec<_>>()
                        == fingerprints
                );
                assert!(
                    target
                        .state
                        .directories
                        .iter()
                        .map(|entry| entry.fingerprint)
                        .collect::<Vec<_>>()
                        == bound_fingerprints
                );
                assert_eq!(
                    target
                        .state
                        .observations
                        .iter()
                        .map(|entry| entry.handle.as_ref().map(AsRawHandle::as_raw_handle))
                        .collect::<Vec<_>>(),
                    handles
                );
                assert_eq!(
                    target
                        .state
                        .directories
                        .iter()
                        .map(|entry| entry.handle.as_raw_handle())
                        .collect::<Vec<_>>(),
                    bound_handles
                );
                assert!(
                    target.recheck().is_err(),
                    "native identity/existence comparison required for {slot:?}, {prior:?}"
                );
                assert!(
                    target.state.invalid.get(),
                    "production comparison must revoke {slot:?}"
                );
                assert_eq!(ledger(&temp.root), before);
                assert_eq!(replace_path(&mut target.state, slot, saved), donor);
                assert_revoked(&target);
                assert_eq!(ledger(&temp.root), before);
                assert_eq!(guard.ensure_writable(), Ok(()));
                completed += 1;
                eprintln!("PI2_SLOT_COMPLETE:mask={mask};index={selected};slot={slot:?};path={prior:?};physical_move=false;permanent=true;ledger_unchanged=true");
            }
            assert_eq!(completed, expected_count);
            eprintln!(
                "PI2_SLOT_MATRIX:mask={mask};completed={completed};expected={expected_count}"
            );
        }

        #[test]
        fn pi2a_01_every_existing_original_resolved_ancestor_root_and_bound_slot_compares_identity()
        {
            isolated("store::external_destination_windows::i3_pi2_adapter_tests::pi2a_01_every_existing_original_resolved_ancestor_root_and_bound_slot_compares_identity", || {
                check_every_slot(15);
            });
        }

        #[test]
        fn pi2a_02_every_missing_original_and_resolved_allowed_path_is_retained_and_compared() {
            isolated("store::external_destination_windows::i3_pi2_adapter_tests::pi2a_02_every_missing_original_and_resolved_allowed_path_is_retained_and_compared", || {
                check_every_slot(0);
            });
        }

        #[test]
        fn pi2a_03_capacity_error_still_marks_new_guard_violation_permanently_invalid() {
            isolated("store::external_destination_windows::i3_pi2_adapter_tests::pi2a_03_capacity_error_still_marks_new_guard_violation_permanently_invalid", || {
                guard_postcheck(true);
            });
        }

        #[test]
        fn pi2a_04_capacity_ok_marks_new_guard_violation_permanently_invalid() {
            isolated("store::external_destination_windows::i3_pi2_adapter_tests::pi2a_04_capacity_ok_marks_new_guard_violation_permanently_invalid", || {
                guard_postcheck(false);
            });
        }

        fn guard_postcheck(query_fails: bool) {
            let temp = Temp::new();
            let storage = fixture(&temp, 15);
            let guard = acquire_progress_write().unwrap();
            let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
            let before = ledger(&temp.root);
            let mut calls = 0;
            assert!(restore_available_bytes_with(&target, |path| {
                calls += 1;
                let available = available_on_directory(path).unwrap();
                guard.block_writes();
                if query_fails {
                    Err(std::io::Error::other(
                        "synthetic capacity error after blocking",
                    ))
                } else {
                    Ok(available)
                }
            })
            .is_err());
            assert_eq!(calls, 1);
            // Inspect immediately, before another recheck could mask a skipped postcheck.
            assert!(target.state.invalid.get());
            assert_eq!(ledger(&temp.root), before);
            assert_eq!(
                guard.ensure_writable(),
                Err(ProgressGateError::WriteBlocked)
            );
        }
    }
    #[cfg(all(test, not(feature = "early-trial")))]
    mod i3_pi2_lock_adapter_tests {
        use super::*;
        use crate::store::i2_gate_tests::Temp;
        use crate::store::i3_ed_tests::{identity, isolated};
        use crate::store::i3_pi2_lock_cwd_tests::ledger_for_locks;
        use crate::store::i3_pi2_tests::{assert_revoked, fixture};

        #[repr(C)]
        struct ObjectBasicInformation {
            attributes: u32,
            granted_access: u32,
            handle_count: u32,
            pointer_count: u32,
            reserved: [u32; 10],
        }

        #[link(name = "ntdll")]
        extern "system" {
            fn NtQueryObject(
                handle: *mut c_void,
                class: i32,
                information: *mut c_void,
                information_length: u32,
                return_length: *mut u32,
            ) -> i32;
        }

        fn granted_access(file: &File) -> u32 {
            // PUBLIC_OBJECT_BASIC_INFORMATION: documented ULONG/ACCESS_MASK layout.
            // https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntqueryobject
            assert_eq!(std::mem::size_of::<ObjectBasicInformation>(), 56);
            assert_eq!(std::mem::align_of::<ObjectBasicInformation>(), 4);
            let mut info = ObjectBasicInformation {
                attributes: 0,
                granted_access: 0,
                handle_count: 0,
                pointer_count: 0,
                reserved: [0; 10],
            };
            let mut returned = 0;
            // SAFETY: live handle and correctly sized/aligned writable integer-only
            // buffer; ObjectBasicInformation is class 0, with synchronous output.
            let status = unsafe {
                NtQueryObject(
                    file.as_raw_handle(),
                    0,
                    (&mut info as *mut ObjectBasicInformation).cast(),
                    56,
                    &mut returned,
                )
            };
            assert_eq!(
                status, 0,
                "FIXTURE_FAILURE: NtQueryObject basic information"
            );
            assert_eq!(
                returned, 56,
                "FIXTURE_FAILURE: object basic information length"
            );
            info.granted_access
        }

        #[test]
        fn lca01_original_and_resolved_canonical_lock_observations_hold_attribute_only_handles() {
            isolated("store::external_destination_windows::i3_pi2_lock_adapter_tests::lca01_original_and_resolved_canonical_lock_observations_hold_attribute_only_handles", || {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let canonical = storage.dir.join("app.lock");
                let independent_id = identity(&canonical);
                let guard = acquire_progress_write().unwrap();
                let before = ledger_for_locks(&temp.root, &[independent_id]);
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let resolved = target.state.path().join("app.lock");
                assert_ne!(canonical, resolved, "FIXTURE_FAILURE: input and Volume GUID paths differ");
                assert_eq!(final_path(&storage._lock).unwrap(), resolved);
                for path in [&canonical, &resolved] {
                    let observations = target.state.observations.iter().filter(|entry| entry.path == *path).collect::<Vec<_>>();
                    assert!(!observations.is_empty(), "canonical lock leaf must be retained: {path:?}");
                    for entry in observations {
                        let fp = entry.fingerprint.expect("canonical file fingerprint required");
                        assert!(!fp.directory);
                        assert_eq!(fp.links, 1);
                        assert_eq!((fp.identity.volume_serial, fp.identity.file_id), (independent_id.volume, independent_id.id));
                        let handle = entry.handle.as_ref().expect("canonical attribute handle must remain live");
                        let access = granted_access(handle);
                        assert_ne!(access & 0x80, 0, "FILE_READ_ATTRIBUTES is required");
                        // SYNCHRONIZE may accompany a synchronous Windows handle; no
                        // content-read, content-write, append, delete or other rights.
                        assert_eq!(access & !0x0010_0080, 0, "canonical observation must not request content/relock authority: {access:#x}");
                        eprintln!("PI2_LC_ATTRIBUTE_HANDLE:path={path:?};granted_access={access:#x};content_access=false");
                    }
                }
                target.recheck().unwrap();
                target.available_bytes().unwrap();
                assert_eq!(ledger_for_locks(&temp.root, &[independent_id]), before);
                assert_eq!(guard.ensure_writable(), Ok(()));
            });
        }

        #[repr(C)]
        struct Disposition {
            delete_file: u8,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn SetFileInformationByHandle(
                handle: *mut c_void,
                class: i32,
                information: *mut c_void,
                length: u32,
            ) -> i32;
        }

        struct PendingDeletion {
            file: File,
            active: bool,
        }

        impl PendingDeletion {
            fn set(&self, active: bool) -> std::io::Result<()> {
                let mut info = Disposition {
                    delete_file: u8::from(active),
                };
                // SAFETY: live DELETE handle, class 4 FILE_DISPOSITION_INFO has a
                // one-byte BOOLEAN, and this stack buffer lives through the call.
                let ok = unsafe {
                    SetFileInformationByHandle(
                        self.file.as_raw_handle(),
                        4,
                        (&mut info as *mut Disposition).cast(),
                        std::mem::size_of::<Disposition>() as u32,
                    )
                };
                if ok == 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            }

            fn new(path: &Path) -> std::io::Result<Self> {
                let file = OpenOptions::new()
                    .access_mode(0x0001_0000)
                    .share_mode(7)
                    .open(path)?;
                let mut pending = Self {
                    file,
                    active: false,
                };
                pending.set(true)?;
                pending.active = true;
                Ok(pending)
            }

            fn restore(&mut self) -> std::io::Result<()> {
                if self.active {
                    self.set(false)?;
                    self.active = false;
                }
                Ok(())
            }
        }

        impl Drop for PendingDeletion {
            fn drop(&mut self) {
                if let Err(error) = self.restore() {
                    eprintln!(
                        "FIXTURE_FAILURE: clear reversible lock disposition before close: {error}"
                    );
                    if !std::thread::panicking() {
                        panic!("FIXTURE_FAILURE: lock disposition restoration");
                    }
                }
            }
        }

        fn open_attributes(path: &Path) -> std::io::Result<File> {
            OpenOptions::new()
                .access_mode(0x80)
                .share_mode(7)
                .custom_flags(0x0020_0000 | 0x0200_0000)
                .open(path)
        }

        fn attribute_denial(after_acquisition: bool) {
            let temp = Temp::new();
            let storage = fixture(&temp, 15);
            let canonical = storage.dir.join("app.lock");
            let original_id = identity(&canonical);
            let guard = acquire_progress_write().unwrap();
            drop(
                open_attributes(&canonical).expect(
                    "FIXTURE_FAILURE: normal attribute-only open with exclusive lock alive",
                ),
            );
            let target = if after_acquisition {
                Some(observe_restore_target_under_guard(&storage, &guard).unwrap())
            } else {
                None
            };
            let before = ledger_for_locks(&temp.root, &[original_id]);
            let mut pending = PendingDeletion::new(&canonical)
                .expect("FIXTURE_FAILURE: reversible app.lock deletion-pending state");
            let denial = match open_attributes(&canonical) {
                Err(error) => error,
                Ok(handle) => {
                    drop(handle);
                    pending.restore().expect(
                        "FIXTURE_FAILURE: restore disposition after unsupported denial fixture",
                    );
                    panic!("FIXTURE_FAILURE: independent FILE_READ_ATTRIBUTES did not fail");
                }
            };
            if denial.raw_os_error() != Some(5) {
                pending
                    .restore()
                    .expect("FIXTURE_FAILURE: restore disposition after unexpected denial");
                panic!("FIXTURE_FAILURE: expected Win32 5 attribute denial, got {denial}");
            }
            eprintln!("PI2_LC_ATTRIBUTE_DENIAL:canonical_name=true;old_lock_alive=true;READ_ATTRIBUTES_win32=5;after_acquisition={after_acquisition}");
            let calls = Cell::new(0);
            let refused = if let Some(target) = &target {
                restore_available_bytes_with(target, |_| {
                    calls.set(calls.get() + 1);
                    Ok(1)
                })
                .is_err()
            } else {
                observe_restore_target_under_guard(&storage, &guard).is_err()
            };
            pending
                .restore()
                .expect("FIXTURE_FAILURE: restore canonical lock before result assertions");
            drop(pending);
            assert_eq!(identity(&canonical), original_id);
            assert_eq!(ledger_for_locks(&temp.root, &[original_id]), before);
            assert!(
                refused,
                "unobservable canonical lock cannot authorize restore"
            );
            assert_eq!(calls.get(), 0);
            if let Some(target) = &target {
                assert_revoked(target);
            }
            observe_restore_target_under_guard(&storage, &guard)
                .unwrap()
                .recheck()
                .unwrap();
            assert_eq!(guard.ensure_writable(), Ok(()));
        }

        #[test]
        fn lca02_canonical_lock_attribute_denial_refuses_acquisition_without_repair() {
            isolated("store::external_destination_windows::i3_pi2_lock_adapter_tests::lca02_canonical_lock_attribute_denial_refuses_acquisition_without_repair", || attribute_denial(false));
        }

        #[test]
        fn lca03_canonical_lock_attribute_denial_revokes_even_after_restoration() {
            isolated("store::external_destination_windows::i3_pi2_lock_adapter_tests::lca03_canonical_lock_attribute_denial_revokes_even_after_restoration", || attribute_denial(true));
        }
    }
    // P-I3 native adapter acceptance. This module owns tests only.
    #[cfg(all(test, windows, not(feature = "early-trial")))]
    mod i3_pi3_adapter_tests {
        use super::*;
        use crate::store::i2_gate_tests::Temp;
        use crate::store::i3_ed_tests::{identity, isolated};
        use crate::store::i3_pi2_fixtures::ledger;
        use crate::store::i3_pi2_tests::fixture;
        use crate::store::i3_pi3_tests::{
            fault, history, media, point, rejected_without_more_writes, temp_name, BYTES, HASH,
            STAMP,
        };
        use std::io::{self, Read, Seek, SeekFrom, Write};

        fn run(name: &str, body: impl FnOnce()) {
            isolated(
                &format!("store::external_destination_windows::i3_pi3_adapter_tests::{name}"),
                body,
            );
        }
        fn assets<'a, 's, 'g>(target: &'a RestoreTarget<'s, 'g>) -> &'a BoundEntry {
            target
                .state
                .directories
                .iter()
                .find(|entry| {
                    entry.path.ends_with("assets")
                        && entry.path.parent() == Some(target.state.path())
                })
                .expect("fixture assets parent held by actual RestoreTarget")
        }
        fn temporary(target: &RestoreTarget<'_, '_>) -> BoundEntry {
            let parent = assets(target);
            let name = temp_name(STAMP);
            let mut statuses = Vec::new();
            let file =
                create_temp_at_observed(&parent.handle, OsStr::new(&name), |s| statuses.push(s))
                    .expect("FIXTURE_FAILURE: native temporary file");
            assert_eq!(statuses.len(), 1);
            assert!(statuses[0] >= 0);
            eprintln!(
                "P-I3 native temp fixture NTSTATUS={:#x} calls=1",
                statuses[0]
            );
            BoundEntry::created(parent.path.join(name), file, false)
                .unwrap_or_else(|_| panic!("FIXTURE_FAILURE: created temp binding"))
        }
        fn final_path_for(target: &RestoreTarget<'_, '_>) -> PathBuf {
            assets(target).path.join(format!("{HASH}.bin"))
        }
        fn phase(index: usize) -> RestoreFilePhase {
            match index {
                0 => RestoreFilePhase::Write,
                1 => RestoreFilePhase::Sync,
                2 => RestoreFilePhase::Rename,
                _ => unreachable!(),
            }
        }
        fn real_action(index: usize, file: &File, parent: &File, dest: &Path) -> io::Result<()> {
            match index {
                0 => {
                    let mut file = file;
                    file.write_all(BYTES)
                }
                1 => file.sync_all(),
                2 => rename_new_at(file, parent, dest.file_name().unwrap()),
                _ => unreachable!(),
            }
        }
        fn initial_bytes(entry: &BoundEntry, phase: usize) {
            if phase != 0 {
                let mut writer = &entry.handle;
                writer.write_all(BYTES).unwrap();
            }
        }

        #[repr(C)]
        struct AccessInformation {
            granted: u32,
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn NtQueryInformationFile(
                file: *mut c_void,
                status: *mut IoStatusBlock,
                information: *mut c_void,
                length: u32,
                class: u32,
            ) -> i32;
        }

        #[test]
        fn pi3a_01_native_readonly_open_exact_access_real_read_and_write_delete_denial() {
            run(
                "pi3a_01_native_readonly_open_exact_access_real_read_and_write_delete_denial",
                || {
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let dest = storage.dir.join("assets").join(format!("{HASH}.bin"));
                    fs::write(&dest, BYTES).unwrap();
                    let guard = acquire_progress_write().unwrap();
                    let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let parent = assets(&target);
                    let before = ledger(&temp.root);
                    let mut file = open_restore_read_at(&parent.handle, dest.file_name().unwrap())
                        .expect(
                            "P-I3 native readonly FILE_OPEN must succeed with ordinary permissions",
                        );
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes).unwrap();
                    assert_eq!(bytes, BYTES);
                    let independent = identity(&dest);
                    let fp = fingerprint_handle(&file)
                        .unwrap_or_else(|_| panic!("readonly handle fingerprint"));
                    assert_eq!(
                        (fp.identity.volume_serial, fp.identity.file_id),
                        (independent.volume, independent.id)
                    );
                    assert!(!fp.directory);
                    assert_eq!(fp.links, 1);
                    let mut info = AccessInformation { granted: 0 };
                    let mut status = IoStatusBlock {
                        status: IoStatus { status: 0x103 },
                        information: 0,
                    };
                    // SAFETY: live handle and SDK FILE_ACCESS_INFORMATION (u32), synchronous output storage.
                    let raw = unsafe {
                        NtQueryInformationFile(
                            file.as_raw_handle(),
                            &mut status,
                            (&mut info as *mut AccessInformation).cast(),
                            4,
                            8,
                        )
                    };
                    assert!(
                        raw >= 0,
                        "FIXTURE_FAILURE: query actual access NTSTATUS={raw:#x}"
                    );
                    assert_eq!(
                        info.granted, 0x0010_0081,
                        "exact FILE_READ_DATA|FILE_READ_ATTRIBUTES|SYNCHRONIZE access, no write/delete"
                    );
                    file.seek(SeekFrom::Start(0)).unwrap();
                    assert_eq!(file.write(BYTES).unwrap_err().raw_os_error(), Some(5));
                    let mut statuses = Vec::new();
                    assert!(rename_new_at_observed(
                        &file,
                        &parent.handle,
                        OsStr::new("must-not-rename"),
                        |s| statuses.push(s)
                    )
                    .is_err());
                    assert_eq!(statuses.len(), 1);
                    assert_eq!(
                        statuses[0] as u32, 0xc0000022,
                        "real access denied for rename without DELETE"
                    );
                    assert_eq!(ledger(&temp.root), before);
                    eprintln!(
                        "P-I3 readonly access={:#x}, rename NTSTATUS={:#x}, reached=1",
                        info.granted, statuses[0]
                    );
                },
            );
        }

        #[test]
        fn pi3a_02_native_create_and_no_replace_rename_collisions_reach_os_once() {
            run(
                "pi3a_02_native_create_and_no_replace_rename_collisions_reach_os_once",
                || {
                    for kind in 0..4 {
                        let mut temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let occupied = storage.dir.join("assets/occupied");
                        match kind {
                            0 => fs::write(&occupied, BYTES).unwrap(),
                            1 => {
                                fs::create_dir(&occupied).unwrap();
                                fs::write(occupied.join("sentinel"), BYTES).unwrap();
                            }
                            2 => {
                                let source = temp.root.join("link-origin");
                                fs::write(&source, BYTES).unwrap();
                                fs::hard_link(&source, &occupied)
                                    .expect("FIXTURE_FAILURE: hardlink collision");
                            }
                            3 => {
                                let source = temp.root.join("junction-origin");
                                fs::create_dir(&source).unwrap();
                                fs::write(source.join("sentinel"), BYTES).unwrap();
                                temp.junction(&occupied, &source);
                            }
                            _ => unreachable!(),
                        }
                        let guard = acquire_progress_write().unwrap();
                        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let parent = assets(&target);
                        let mut control_raw = Vec::new();
                        let directory = create_directory_at_observed(
                            &parent.handle,
                            OsStr::new("normal-directory"),
                            |s| control_raw.push(s),
                        )
                        .expect("normal directory control must succeed before collision evidence");
                        drop(directory);
                        let mut control = create_temp_at_observed(
                            &parent.handle,
                            OsStr::new("control-temp"),
                            |s| control_raw.push(s),
                        )
                        .expect("normal temp control must succeed before collision evidence");
                        control.write_all(BYTES).unwrap();
                        let control_id = identity(&parent.path.join("control-temp"));
                        rename_new_at_observed(
                            &control,
                            &parent.handle,
                            OsStr::new("control-final"),
                            |s| control_raw.push(s),
                        )
                        .expect("normal rename control must succeed before collision evidence");
                        assert_eq!(control_raw, [0, 0, 0]);
                        assert_eq!(identity(&parent.path.join("control-final")), control_id);
                        assert_eq!(fs::read(parent.path.join("control-final")).unwrap(), BYTES);
                        assert!(!parent.path.join("control-temp").exists());
                        eprintln!("P-I3 native create/directory/rename controls={control_raw:?}");
                        let entry = temporary(&target);
                        let mut writer = &entry.handle;
                        writer.write_all(b"temp original").unwrap();
                        let before = ledger(&temp.root);
                        for operation in 0..3 {
                            let mut statuses = Vec::new();
                            let result = match operation {
                                0 => create_directory_at_observed(
                                    &parent.handle,
                                    OsStr::new("occupied"),
                                    |s| statuses.push(s),
                                )
                                .map(drop),
                                1 => create_temp_at_observed(
                                    &parent.handle,
                                    OsStr::new("occupied"),
                                    |s| statuses.push(s),
                                )
                                .map(drop),
                                2 => rename_new_at_observed(
                                    &entry.handle,
                                    &parent.handle,
                                    OsStr::new("occupied"),
                                    |s| statuses.push(s),
                                ),
                                _ => unreachable!(),
                            };
                            assert!(result.is_err());
                            assert_eq!(
                                statuses.len(),
                                1,
                                "must reach real syscall, not upper absence gate"
                            );
                            assert!(statuses[0] < 0, "native collision must fail");
                            if operation == 2 {
                                assert_eq!(statuses[0] as u32, 0xc0000035, "rename must report STATUS_OBJECT_NAME_COLLISION, not an unrelated API/access error");
                            }
                            assert_eq!(ledger(&temp.root), before);
                            eprintln!("P-I3 real collision kind={kind} operation={operation} NTSTATUS={:#x} calls=1", statuses[0]);
                        }
                    }
                },
            );
        }

        #[test]
        fn pi3a_03_file_step_before_error_has_zero_action_zero_after() {
            run(
                "pi3a_03_file_step_before_error_has_zero_action_zero_after",
                || {
                    for index in 0..3 {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let guard = acquire_progress_write().unwrap();
                        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let entry = temporary(&target);
                        initial_bytes(&entry, index);
                        let dest = final_path_for(&target);
                        let before = ledger(&temp.root);
                        let mut actions = 0;
                        let mut events = Vec::new();
                        assert!(restore_file_step(
                            &target,
                            &entry,
                            &dest,
                            phase(index),
                            &mut |p, path| {
                                events.push(point(p));
                                assert_eq!(path, if index == 2 { &dest } else { &entry.path });
                                Err(fault())
                            },
                            |_| {
                                actions += 1;
                                Ok(())
                            }
                        )
                        .is_err());
                        assert_eq!(actions, 0);
                        assert_eq!(events, [4 + index * 2]);
                        assert_eq!(ledger(&temp.root), before);
                        target.recheck().unwrap();
                        assert_eq!(guard.ensure_writable(), Ok(()));
                    }
                },
            );
        }

        #[test]
        fn pi3a_04_real_partial_write_and_real_sync_then_error_fire_after_once() {
            run(
                "pi3a_04_real_partial_write_and_real_sync_then_error_fire_after_once",
                || {
                    for index in 0..2 {
                        let mut returned = Vec::new();
                        for observer_error in [false, true] {
                            let temp = Temp::new();
                            let storage = fixture(&temp, 15);
                            let guard = acquire_progress_write().unwrap();
                            let target =
                                observe_restore_target_under_guard(&storage, &guard).unwrap();
                            let entry = temporary(&target);
                            initial_bytes(&entry, index);
                            let dest = final_path_for(&target);
                            let mut events = Vec::new();
                            let mut actions = 0;
                            let mut after = None;
                            let result = restore_file_step(
                                &target,
                                &entry,
                                &dest,
                                phase(index),
                                &mut |p, path| {
                                    let p = point(p);
                                    events.push(p);
                                    assert_eq!(path, &entry.path);
                                    if p == 5 + index * 2 {
                                        after = Some(ledger(&temp.root));
                                        if observer_error {
                                            return Err(fault());
                                        }
                                    }
                                    Ok(())
                                },
                                |file| {
                                    actions += 1;
                                    if index == 0 {
                                        let mut writer = file;
                                        writer.write_all(b"a")?;
                                    } else {
                                        file.sync_all()?;
                                    }
                                    Err(io::Error::other(
                                        "P-I3 native-action synthetic failure after real effect",
                                    ))
                                },
                            );
                            let error = result.unwrap_err();
                            returned.push(error);
                            assert_eq!(actions, 1);
                            assert_eq!(events, [4 + index * 2, 5 + index * 2]);
                            assert_eq!(
                                fs::read(&entry.path).unwrap(),
                                if index == 0 { b"a".as_slice() } else { BYTES }
                            );
                            assert!(!dest.exists());
                            assert_eq!(ledger(&temp.root), after.unwrap());
                            target.recheck().unwrap();
                            assert_eq!(guard.ensure_writable(), Ok(()));
                        }
                        assert_eq!(
                            returned[0], returned[1],
                            "After observer error must not replace the same native error"
                        );
                    }
                },
            );
        }

        #[test]
        fn pi3a_05_real_action_success_then_after_error_preserves_actual_phase_state() {
            run(
                "pi3a_05_real_action_success_then_after_error_preserves_actual_phase_state",
                || {
                    for index in 0..3 {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let guard = acquire_progress_write().unwrap();
                        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let entry = temporary(&target);
                        initial_bytes(&entry, index);
                        let dest = final_path_for(&target);
                        let original = identity(&entry.path);
                        let mut actions = 0;
                        let mut events = Vec::new();
                        let mut after = None;
                        assert!(restore_file_step(
                            &target,
                            &entry,
                            &dest,
                            phase(index),
                            &mut |p, path| {
                                let p = point(p);
                                events.push(p);
                                assert_eq!(path, if index == 2 { &dest } else { &entry.path });
                                if p == 5 + index * 2 {
                                    after = Some(ledger(&temp.root));
                                    Err(fault())
                                } else {
                                    Ok(())
                                }
                            },
                            |file| {
                                actions += 1;
                                real_action(index, file, &assets(&target).handle, &dest)
                            }
                        )
                        .is_err());
                        assert_eq!(actions, 1);
                        assert_eq!(events, [4 + index * 2, 5 + index * 2]);
                        assert_eq!(ledger(&temp.root), after.unwrap());
                        let actual = if index == 2 {
                            assert!(!entry.path.exists());
                            &dest
                        } else {
                            assert!(!dest.exists());
                            &entry.path
                        };
                        assert_eq!(identity(actual), original);
                        assert_eq!(fs::read(actual).unwrap(), BYTES);
                        target.recheck().unwrap();
                        assert_eq!(guard.ensure_writable(), Ok(()));
                    }
                },
            );
        }

        #[test]
        fn pi3a_06_rename_error_with_unchanged_temp_is_known_failure_not_revocation() {
            run(
                "pi3a_06_rename_error_with_unchanged_temp_is_known_failure_not_revocation",
                || {
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let guard = acquire_progress_write().unwrap();
                    let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let entry = temporary(&target);
                    initial_bytes(&entry, 2);
                    let dest = final_path_for(&target);
                    let before = ledger(&temp.root);
                    let mut actions = 0;
                    let mut events = Vec::new();
                    assert!(restore_file_step(
                        &target,
                        &entry,
                        &dest,
                        RestoreFilePhase::Rename,
                        &mut |p, _| {
                            events.push(point(p));
                            Ok(())
                        },
                        |_| {
                            actions += 1;
                            Err(fault())
                        }
                    )
                    .is_err());
                    assert_eq!(actions, 1);
                    assert_eq!(events, [8, 9]);
                    target.recheck().unwrap();
                    assert_eq!(ledger(&temp.root), before);
                },
            );
        }

        #[test]
        fn pi3a_07_real_rename_then_reported_error_is_uncertain_and_permanently_revokes() {
            run(
                "pi3a_07_real_rename_then_reported_error_is_uncertain_and_permanently_revokes",
                || {
                    for observer_error in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let entry = temporary(&target);
                        initial_bytes(&entry, 2);
                        let dest = final_path_for(&target);
                        let id = identity(&entry.path);
                        let mut actions = 0;
                        let mut events = Vec::new();
                        let mut after = None;
                        assert!(restore_file_step(
                            &target,
                            &entry,
                            &dest,
                            RestoreFilePhase::Rename,
                            &mut |p, _| {
                                let p = point(p);
                                events.push(p);
                                if p == 9 {
                                    after = Some(ledger(&temp.root));
                                    if observer_error {
                                        return Err(fault());
                                    }
                                }
                                Ok(())
                            },
                            |file| {
                                actions += 1;
                                rename_new_at(
                                    file,
                                    &assets(&target).handle,
                                    dest.file_name().unwrap(),
                                )?;
                                Err(io::Error::other(
                                    "synthetic reported failure after actual rename",
                                ))
                            }
                        )
                        .is_err());
                        assert_eq!(actions, 1);
                        assert_eq!(events, [8, 9]);
                        assert!(!entry.path.exists());
                        assert_eq!(identity(&dest), id);
                        assert_eq!(ledger(&temp.root), after.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                        assert_eq!(guard.ensure_writable(), Ok(()));
                    }
                },
            );
        }

        #[test]
        fn pi3a_08_real_rename_collision_inside_action_still_fires_after_and_preserves_both() {
            run(
                "pi3a_08_real_rename_collision_inside_action_still_fires_after_and_preserves_both",
                || {
                    for error in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let entry = temporary(&target);
                        initial_bytes(&entry, 2);
                        let dest = final_path_for(&target);
                        let mut native = Vec::new();
                        let mut events = Vec::new();
                        let mut after = None;
                        assert!(restore_file_step(
                            &target,
                            &entry,
                            &dest,
                            RestoreFilePhase::Rename,
                            &mut |p, _| {
                                let p = point(p);
                                events.push(p);
                                if p == 9 {
                                    after = Some(ledger(&temp.root));
                                    if error {
                                        return Err(fault());
                                    }
                                }
                                Ok(())
                            },
                            |file| {
                                fs::write(&dest, b"intruder bytes")?;
                                rename_new_at_observed(
                                    file,
                                    &assets(&target).handle,
                                    dest.file_name().unwrap(),
                                    |s| native.push(s),
                                )
                            }
                        )
                        .is_err());
                        assert_eq!(native.len(), 1);
                        assert_eq!(native[0] as u32, 0xc0000035);
                        assert_eq!(events, [8, 9]);
                        assert_eq!(fs::read(&entry.path).unwrap(), BYTES);
                        assert_eq!(fs::read(&dest).unwrap(), b"intruder bytes");
                        assert_eq!(ledger(&temp.root), after.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                        eprintln!("P-I3 step rename collision native={:#x} after=1", native[0]);
                    }
                },
            );
        }

        #[test]
        fn pi3a_09_file_step_before_ok_and_err_recheck_temp_and_other_directory() {
            run(
                "pi3a_09_file_step_before_ok_and_err_recheck_temp_and_other_directory",
                || {
                    for index in 0..3 {
                        for change_temp in [false, true] {
                            for error in [false, true] {
                                let temp = Temp::new();
                                let storage = fixture(&temp, 15);
                                let guard = acquire_progress_write().unwrap();
                                let mut target =
                                    observe_restore_target_under_guard(&storage, &guard).unwrap();
                                let entry = temporary(&target);
                                initial_bytes(&entry, index);
                                let dest = final_path_for(&target);
                                let mut actions = 0;
                                let mut events = Vec::new();
                                let mut injected = None;
                                assert!(restore_file_step(
                                    &target,
                                    &entry,
                                    &dest,
                                    phase(index),
                                    &mut |p, _| {
                                        events.push(point(p));
                                        if change_temp {
                                            fs::rename(&entry.path, temp.root.join("parked"))
                                                .expect("FIXTURE_FAILURE: temp rename");
                                            fs::write(&entry.path, b"intruder").unwrap();
                                        } else {
                                            crate::store::i3_pi3_tests::swap(
                                                &storage.dir.join("backups"),
                                            );
                                        }
                                        injected = Some(ledger(&temp.root));
                                        if error {
                                            Err(fault())
                                        } else {
                                            Ok(())
                                        }
                                    },
                                    |_| {
                                        actions += 1;
                                        Ok(())
                                    }
                                )
                                .is_err());
                                assert_eq!(actions, 0);
                                assert_eq!(events, [4 + index * 2]);
                                assert_eq!(ledger(&temp.root), injected.unwrap());
                                rejected_without_more_writes(&mut target, &temp.root);
                            }
                        }
                    }
                },
            );
        }

        #[test]
        fn pi3a_10_shared_read_body_exact_read_and_after_mutation_ok_err_rechecks() {
            run(
                "pi3a_10_shared_read_body_exact_read_and_after_mutation_ok_err_rechecks",
                || {
                    for change in [false, true] {
                        for error in [false, true] {
                            let temp = Temp::new();
                            let storage = fixture(&temp, 15);
                            let dest = storage.dir.join("assets").join(format!("{HASH}.bin"));
                            fs::write(&dest, BYTES).unwrap();
                            let guard = acquire_progress_write().unwrap();
                            let mut target =
                                observe_restore_target_under_guard(&storage, &guard).unwrap();
                            let id = identity(&dest);
                            let mut events = Vec::new();
                            let mut injected = None;
                            let result = read_restore_leaf_with(
                                &target,
                                assets(&target),
                                dest.file_name().unwrap(),
                                BYTES,
                                &mut |p, path| {
                                    let p = point(p);
                                    events.push(p);
                                    if p == 11 {
                                        assert_eq!(fs::read(path).unwrap(), BYTES);
                                        if change {
                                            fs::write(path, b"xyz").unwrap();
                                            assert_eq!(identity(path), id);
                                        }
                                        injected = Some(ledger(&temp.root));
                                        if error {
                                            return Err(fault());
                                        }
                                    }
                                    Ok(())
                                },
                            );
                            assert_eq!(events, [10, 11]);
                            assert_eq!(result.is_err(), change || error);
                            assert_eq!(ledger(&temp.root), injected.unwrap());
                            if change {
                                rejected_without_more_writes(&mut target, &temp.root);
                            } else {
                                target.recheck().unwrap();
                            }
                        }
                    }
                },
            );
        }

        #[test]
        fn pi3a_11_successful_directory_creation_adopts_only_created_handle_and_slot() {
            run(
                "pi3a_11_successful_directory_creation_adopts_only_created_handle_and_slot",
                || {
                    for fail_after in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 0);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let mut seen = Vec::new();
                        let result = publish_restore_leaf_with(
                            &mut target,
                            RestoreLeaf::History(&history()),
                            BYTES,
                            Some(STAMP),
                            &mut |p, path| {
                                if point(p) == 1 {
                                    seen.push((path.to_owned(), identity(path)));
                                    if fail_after {
                                        return Err(fault());
                                    }
                                }
                                Ok(())
                            },
                        );
                        assert_eq!(result.is_err(), fail_after);
                        assert_eq!(seen.len(), if fail_after { 1 } else { 2 });
                        for (path, id) in seen {
                            let entry = target.state.directories.iter().find(|entry| entry.path == path).expect("created directory must be adopted from returned handle even on observer Err");
                            let fp = fingerprint_handle(&entry.handle)
                                .unwrap_or_else(|_| panic!("created directory handle"));
                            assert_eq!(
                                (fp.identity.volume_serial, fp.identity.file_id),
                                (id.volume, id.id)
                            );
                            assert_eq!(identity(&path), id);
                            let original = storage
                                .dir
                                .join(path.strip_prefix(target.state.path()).unwrap());
                            let observations: Vec<_> = target
                                .state
                                .observations
                                .iter()
                                .filter(|o| o.path == path || o.path == original)
                                .collect();
                            assert_eq!(
                                observations.len(),
                                2,
                                "both original/resolved absence slots updated"
                            );
                            assert!(observations.iter().all(|o| o.fingerprint == Some(fp)));
                        }
                        for relative in ["assets", "backups"] {
                            let wanted = target.state.path().join(relative);
                            assert!(!target.state.directories.iter().any(|e| e.path == wanted));
                            assert!(
                                target
                                    .state
                                    .observations
                                    .iter()
                                    .filter(|o| o.path == wanted
                                        || o.path == storage.dir.join(relative))
                                    .all(|o| o.fingerprint.is_none())
                            );
                        }
                        target.recheck().unwrap();
                        assert_eq!(guard.ensure_writable(), Ok(()));
                    }
                },
            );
        }

        #[test]
        fn pi3a_13_partial_write_or_sync_error_still_checks_after_observer_identity_change() {
            run(
                "pi3a_13_partial_write_or_sync_error_still_checks_after_observer_identity_change",
                || {
                    for index in 0..2 {
                        for error in [false, true] {
                            let temp = Temp::new();
                            let storage = fixture(&temp, 15);
                            let guard = acquire_progress_write().unwrap();
                            let mut target =
                                observe_restore_target_under_guard(&storage, &guard).unwrap();
                            let entry = temporary(&target);
                            initial_bytes(&entry, index);
                            let dest = final_path_for(&target);
                            let backups = storage.dir.join("backups");
                            let mut parked = None;
                            let mut injected = None;
                            let mut actions = 0;
                            let mut events = Vec::new();
                            assert!(restore_file_step(
                                &target,
                                &entry,
                                &dest,
                                phase(index),
                                &mut |p, _| {
                                    let p = point(p);
                                    events.push(p);
                                    if p == 5 + index * 2 {
                                        parked = Some(crate::store::i3_pi3_tests::swap(&backups));
                                        injected = Some(ledger(&temp.root));
                                        if error {
                                            return Err(fault());
                                        }
                                    }
                                    Ok(())
                                },
                                |file| {
                                    actions += 1;
                                    if index == 0 {
                                        let mut file = file;
                                        file.write_all(b"a")?;
                                    } else {
                                        file.sync_all()?;
                                    }
                                    Err(io::Error::other(
                                        "synthetic failure after real partial write or sync",
                                    ))
                                }
                            )
                            .is_err());
                            assert_eq!(actions, 1);
                            assert_eq!(events, [4 + index * 2, 5 + index * 2]);
                            assert!(target.state.invalid.get());
                            assert_eq!(ledger(&temp.root), injected.unwrap());
                            rejected_without_more_writes(&mut target, &temp.root);
                            crate::store::i3_pi3_tests::repair(&backups, &parked.unwrap());
                            rejected_without_more_writes(&mut target, &temp.root);
                            assert_eq!(guard.ensure_writable(), Ok(()));
                        }
                    }
                },
            );
        }

        #[test]
        fn pi3a_12_all_original_resolved_ancestor_root_and_directory_slots_block_publish_after_restore(
        ) {
            run("pi3a_12_all_original_resolved_ancestor_root_and_directory_slots_block_publish_after_restore", || {
                    // Deliberate in-memory observation-path mismatch, not a claim that an open root was moved.
                    let count = {
                        let temp = Temp::new(); let storage = fixture(&temp, 15); let guard = acquire_progress_write().unwrap(); let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                        target.state.observations.iter().filter(|o| o.fingerprint.is_some_and(|f| f.directory)).count()
                    };
                    assert!(count >= 10, "original/resolved ancestors and allowed directories must be present");
                    for selected in 0..count {
                        let temp = Temp::new(); let storage = fixture(&temp, 15); let donor = temp.root.join("different-directory"); fs::create_dir(&donor).unwrap(); let guard = acquire_progress_write().unwrap(); let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap(); let slot = target.state.observations.iter().enumerate().filter(|(_, o)| o.fingerprint.is_some_and(|f| f.directory)).nth(selected).unwrap().0;
                        let old = target.state.observations[slot].path.clone(); assert_ne!(identity(&old), identity(&donor)); target.state.observations[slot].path = donor; let before = ledger(&temp.root);
                        assert!(target.publish_media(&media(), BYTES).is_err()); assert!(target.state.invalid.get()); assert_eq!(ledger(&temp.root), before); target.state.observations[slot].path = old; rejected_without_more_writes(&mut target, &temp.root);
                    }
                    eprintln!("P-I3 tested observation path comparison slots={count}; physical ancestor/root move not claimed");
                });
        }
    }
    // Independent P-I3 §8: retained A must be compared directly to the actual open B.
    #[cfg(all(test, windows, not(feature = "early-trial")))]
    mod i3_pi3_aba_tests {
        use super::*;
        use crate::store::i2_gate_tests::Temp;
        use crate::store::i3_ed_tests::{identity, isolated, Identity};
        use crate::store::i3_pi2_fixtures::ledger;
        use crate::store::i3_pi2_tests::fixture;
        use crate::store::i3_pi3_tests::{
            fault, memory_name, point, rejected_without_more_writes, temp_name, BYTES, HASH, STAMP,
        };
        use std::io::{self, Write};

        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandleEx(
                handle: *mut c_void,
                class: i32,
                buffer: *mut c_void,
                size: u32,
            ) -> i32;
        }

        // Independent FileIdInfo of the exact File returned by real readonly open.
        // Neither production fingerprint_handle nor a second path-open supplies this oracle.
        fn opened_identity(file: &File) -> Identity {
            let mut result = Identity {
                volume: 0,
                id: [0; 16],
            };
            assert_eq!(std::mem::size_of::<Identity>(), 24);
            // SAFETY: the live File and initialized SDK-layout FileIdInfo buffer outlive this call.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    18,
                    (&mut result as *mut Identity).cast(),
                    24,
                )
            };
            assert_ne!(
                ok,
                0,
                "FIXTURE_FAILURE: exact opened handle FileIdInfo: {}",
                io::Error::last_os_error()
            );
            result
        }

        fn run(name: &str, body: impl FnOnce()) {
            isolated(
                &format!("store::external_destination_windows::i3_pi3_aba_tests::{name}"),
                body,
            );
        }

        fn destination(target: &RestoreTarget<'_, '_>, kind: usize) -> PathBuf {
            match kind {
                0 => target
                    .state
                    .path()
                    .join("assets")
                    .join(format!("{HASH}.bin")),
                1 => target
                    .state
                    .path()
                    .join("audio-history/assets")
                    .join(format!("{HASH}.bin")),
                2 => target.state.path().join("backups").join(memory_name(STAMP)),
                _ => unreachable!(),
            }
        }

        fn retained_matches(expected: Fingerprint, id: Identity) {
            assert_eq!(
                (expected.identity.volume_serial, expected.identity.file_id),
                (id.volume, id.id)
            );
            assert!(!expected.directory);
            assert_eq!(expected.links, 1);
        }

        // A is genuinely held by an Observation or the native-created published entry.
        // B stays at the canonical name until the shared body has returned.
        fn exercise_read(
            target: &mut RestoreTarget<'_, '_>,
            root: &Path,
            selected: &Path,
            held_a: &File,
            expected_a: Fingerprint,
            replace: bool,
            observer_error: bool,
            content_only: bool,
            label: &str,
        ) {
            let parent = target
                .state
                .directories
                .iter()
                .find(|entry| Some(entry.path.as_path()) == selected.parent())
                .unwrap();
            let a = identity(selected);
            assert_eq!(opened_identity(held_a), a);
            retained_matches(expected_a, a);
            assert_eq!(fs::read(selected).unwrap(), BYTES);
            let donor = root.join("aba-donor-b.bin");
            let parked = root.join("aba-retained-a.bin");
            fs::write(&donor, BYTES).unwrap();
            let b = identity(&donor);
            assert_ne!(
                a, b,
                "FIXTURE_FAILURE: two live ordinary files must have different identity"
            );
            assert_eq!(fs::read(&donor).unwrap(), BYTES);
            let before = ledger(root);
            let mut opens = 0;
            let mut returned = None;
            let mut events = Vec::new();
            let mut injected = None;
            let mode = if content_only {
                RestoreReadIdentity::ContentOnly
            } else {
                RestoreReadIdentity::Held(expected_a)
            };
            let result = read_restore_leaf_bound_with(
                target,
                parent,
                selected.file_name().unwrap(),
                BYTES,
                mode,
                &mut |p, path| {
                    let p = point(p);
                    events.push(p);
                    assert_eq!(path, selected);
                    if observer_error {
                        Err(fault())
                    } else {
                        Ok(())
                    }
                },
                |opened_parent, leaf| {
                    opens += 1;
                    assert_eq!(opened_parent.as_raw_handle(), parent.handle.as_raw_handle());
                    assert_eq!(leaf, selected.file_name().unwrap());
                    assert_eq!(opened_identity(held_a), a);
                    if replace {
                        fs::rename(selected, &parked).expect(
                            "FIXTURE_FAILURE: real A rename while its original handle remains held",
                        );
                        fs::rename(&donor, selected)
                            .expect("FIXTURE_FAILURE: real same-bytes B rename to canonical name");
                        assert_eq!(identity(&parked), a);
                        assert_eq!(identity(selected), b);
                        assert_eq!(opened_identity(held_a), a);
                        assert_eq!(fs::read(selected).unwrap(), BYTES);
                    }
                    let file = open_restore_read_at(opened_parent, leaf).expect(
                        "FIXTURE_FAILURE: real native readonly open of canonical ordinary file",
                    );
                    let actual = opened_identity(&file);
                    assert_eq!(
                        actual,
                        if replace { b } else { a },
                        "returned File itself must be the intended A or B"
                    );
                    returned = Some(actual);
                    injected = Some(ledger(root));
                    eprintln!("PI3_ABA {label} open_calls={opens} retained_A={a:?} actual_open={actual:?} B={b:?} replace={replace} content_only={content_only}");
                    Ok(file)
                },
            );
            assert_eq!(
                opens, 1,
                "actual open may not be repeated to repair mismatch"
            );
            assert_eq!(returned, Some(if replace { b } else { a }));
            retained_matches(expected_a, a);
            assert_eq!(
                opened_identity(held_a),
                a,
                "the original A holder remains live through the body"
            );
            assert_eq!(
                identity(selected),
                if replace { b } else { a },
                "B must stay canonical until inner inspection has returned"
            );
            assert_eq!(
                ledger(root),
                injected.unwrap(),
                "read body must not write/restore/delete either tree"
            );
            if replace {
                fs::rename(selected, &donor)
                    .expect("FIXTURE_FAILURE: restore B to its donor name after body returns");
                fs::rename(&parked, selected)
                    .expect("FIXTURE_FAILURE: restore held A to canonical name after body returns");
                assert_eq!(identity(selected), a);
                assert_eq!(identity(&donor), b);
                assert_eq!(
                    ledger(root),
                    before,
                    "fixture alone restores the exact original ledger"
                );
            }
            let restored = ledger(root);
            let revoked = target.recheck().is_err();
            eprintln!("PI3_ABA {label} restored_A=true result={result:?} events={events:?} revoked={revoked} observer_error={observer_error}");
            if replace && !content_only {
                assert!(
                    result.is_err(),
                    "{label}: same bytes do not authorize an opened file different from held A"
                );
                assert_eq!(events, Vec::<usize>::new(), "{label}: Held mismatch must precede BeforeRead/AfterRead, including an Err callback");
                assert!(revoked, "{label}: restoring A must not resurrect the token");
                rejected_without_more_writes(target, root);
            } else {
                assert_eq!(
                    result.is_err(),
                    observer_error,
                    "{label}: valid same-A/content-only result"
                );
                assert_eq!(
                    events,
                    if observer_error {
                        vec![10]
                    } else {
                        vec![10, 11]
                    },
                    "{label}: normal read has one event pair; BeforeRead Err stops before AfterRead"
                );
                assert!(
                    !revoked,
                    "{label}: a safe standalone observer error does not revoke"
                );
            }
            assert_eq!(
                ledger(root),
                restored,
                "post-restoration checks must not write or clean up"
            );
            eprintln!("PI3_ABA {label} complete");
        }

        fn observed_case(replace: bool, observer_error: bool) {
            for kind in [0, 1] {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let selected = destination(&target, kind);
                fs::write(&selected, BYTES).unwrap();
                let observation =
                    observe(&selected).expect("FIXTURE_FAILURE: original A observation");
                let expected = observation
                    .fingerprint
                    .expect("FIXTURE_FAILURE: original observed file exists");
                let held = observation.handle.as_ref().expect(
                    "FIXTURE_FAILURE: original observation must retain its attribute handle",
                );
                exercise_read(
                    &mut target,
                    &temp.root,
                    &selected,
                    held,
                    expected,
                    replace,
                    observer_error,
                    false,
                    &format!("observation-kind-{kind}"),
                );
                assert_eq!(opened_identity(held), identity(&selected));
                assert_eq!(guard.ensure_writable(), Ok(()));
            }
        }

        fn published_case(
            replace: bool,
            read_observer_error: bool,
            rename_observer_error: bool,
            content_only: bool,
        ) {
            for kind in if content_only { vec![2] } else { vec![0, 1, 2] } {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let selected = destination(&target, kind);
                let parent = target
                    .state
                    .directories
                    .iter()
                    .find(|entry| Some(entry.path.as_path()) == selected.parent())
                    .unwrap();
                let mut native_create = Vec::new();
                let file = create_temp_at_observed(
                    &parent.handle,
                    OsStr::new(&temp_name(STAMP)),
                    |status| native_create.push(status),
                )
                .expect("FIXTURE_FAILURE: FILE_CREATE for original published A");
                assert_eq!(native_create, [0]);
                let entry =
                    BoundEntry::created(parent.path.join(temp_name(STAMP)), file, false).unwrap();
                let a = opened_identity(&entry.handle);
                retained_matches(entry.fingerprint, a);
                let mut writer = &entry.handle;
                writer.write_all(BYTES).unwrap();
                entry.handle.sync_all().unwrap();
                let mut native_rename = Vec::new();
                let mut rename_events = Vec::new();
                let renamed = restore_file_step(
                    &target,
                    &entry,
                    &selected,
                    RestoreFilePhase::Rename,
                    &mut |p, path| {
                        let p = point(p);
                        rename_events.push(p);
                        assert_eq!(path, &selected);
                        if p == 9 && rename_observer_error {
                            Err(fault())
                        } else {
                            Ok(())
                        }
                    },
                    |file| {
                        rename_new_at_observed(
                            file,
                            &parent.handle,
                            selected.file_name().unwrap(),
                            |status| native_rename.push(status),
                        )
                    },
                );
                assert_eq!(
                    native_rename,
                    [0],
                    "actual native rename must succeed independently of observer result"
                );
                assert_eq!(rename_events, [8, 9]);
                assert_eq!(renamed.is_err(), rename_observer_error);
                assert!(!entry.path.exists());
                assert_eq!(identity(&selected), a);
                assert_eq!(fs::read(&selected).unwrap(), BYTES);
                target.recheck().unwrap();
                eprintln!("PI3_ABA published-kind-{kind} native_create={native_create:?} native_rename={native_rename:?} rename_observer_error={rename_observer_error} kept_result={renamed:?}");
                // Retain the exact FILE_CREATE-owned entry handle and fingerprint through readback.
                // When rename observer failed, the readback callback is no-op apart from observation.
                exercise_read(
                    &mut target,
                    &temp.root,
                    &selected,
                    &entry.handle,
                    entry.fingerprint,
                    replace,
                    read_observer_error,
                    content_only,
                    &format!("published-kind-{kind}-rename-error-{rename_observer_error}"),
                );
                assert_eq!(
                    renamed.is_err(),
                    rename_observer_error,
                    "readback must not synthesize a success from an already-held rename observer error"
                );
                assert_eq!(opened_identity(&entry.handle), a);
                assert_eq!(guard.ensure_writable(), Ok(()));
                // This fixture owns an actual published file, not the production memory-completion
                // transition. That call-site guard and existing pi3_26 are separate acceptance evidence.
            }
        }

        #[test]
        fn aba01_observed_same_a_passes_and_safe_observer_err_keeps_token() {
            run(
                "aba01_observed_same_a_passes_and_safe_observer_err_keeps_token",
                || {
                    observed_case(false, false);
                    observed_case(false, true);
                },
            );
        }
        #[test]
        fn aba02_observed_a_opened_same_bytes_b_ok_callback_is_rejected_before_read() {
            run(
                "aba02_observed_a_opened_same_bytes_b_ok_callback_is_rejected_before_read",
                || observed_case(true, false),
            );
        }
        #[test]
        fn aba03_observed_a_opened_same_bytes_b_err_callback_is_never_called() {
            run(
                "aba03_observed_a_opened_same_bytes_b_err_callback_is_never_called",
                || observed_case(true, true),
            );
        }
        #[test]
        fn aba04_published_same_a_passes_with_rename_ok_and_preserved_observer_err() {
            run(
                "aba04_published_same_a_passes_with_rename_ok_and_preserved_observer_err",
                || {
                    published_case(false, false, false, false);
                    published_case(false, false, true, false);
                },
            );
        }
        #[test]
        fn aba05_published_a_opened_same_bytes_b_ok_callback_is_rejected_before_read() {
            run(
                "aba05_published_a_opened_same_bytes_b_ok_callback_is_rejected_before_read",
                || published_case(true, false, false, false),
            );
        }
        #[test]
        fn aba06_published_a_opened_same_bytes_b_err_callback_is_never_called() {
            run(
                "aba06_published_a_opened_same_bytes_b_err_callback_is_never_called",
                || published_case(true, true, false, false),
            );
        }
        #[test]
        fn aba07_published_a_rename_observer_err_does_not_allow_opened_b() {
            run(
                "aba07_published_a_rename_observer_err_does_not_allow_opened_b",
                || published_case(true, false, true, false),
            );
        }
        #[test]
        fn aba08_content_only_same_backups_same_bytes_opened_b_is_allowed() {
            run(
                "aba08_content_only_same_backups_same_bytes_opened_b_is_allowed",
                || published_case(true, false, false, true),
            );
        }
    }
}

// Independent P-I2 acceptance tests. Production/stub ownership is separate.
#[cfg(all(test, windows))]
mod i3_pi2_fixtures {
    use super::*;
    use crate::store::i3_ed_tests::{identity, Identity, Ledger};
    use std::{collections::BTreeMap, os::windows::fs::MetadataExt};

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum Entry {
        Directory(Identity),
        EmptyLockedFile(Identity),
        Leaf(Ledger),
    }

    // The live exclusive app.lock cannot be read, even by its owning process.
    // Its ordinary-file type and zero length prove exact empty bytes; keep its
    // independent identity as well. All other leaves retain the existing oracle.
    pub(super) fn ledger(base: &Path) -> BTreeMap<PathBuf, Entry> {
        fn visit(base: &Path, path: &Path, output: &mut BTreeMap<PathBuf, Entry>) {
            let metadata = fs::symlink_metadata(path).unwrap();
            let ordinary = metadata.file_attributes() & 0x400 == 0;
            let relative = path.strip_prefix(base).unwrap().to_owned();
            if ordinary && metadata.is_dir() {
                output.insert(relative, Entry::Directory(identity(path)));
                for child in fs::read_dir(path).unwrap() {
                    visit(base, &child.unwrap().path(), output);
                }
            } else if path.file_name() == Some(std::ffi::OsStr::new("app.lock")) {
                assert!(
                    ordinary && metadata.is_file(),
                    "P-I2 app.lock must remain an ordinary file"
                );
                assert_eq!(
                    metadata.len(),
                    0,
                    "P-I2 app.lock must retain exact empty bytes"
                );
                output.insert(relative, Entry::EmptyLockedFile(identity(path)));
            } else {
                output.insert(
                    relative,
                    Entry::Leaf(crate::store::i3_ed_tests::ledger(path)),
                );
            }
        }
        let mut result = BTreeMap::new();
        visit(base, base, &mut result);
        result
    }
}

#[cfg(all(test, windows, not(feature = "early-trial")))]
mod i3_pi2_tests {
    use super::*;
    use crate::store::i2_gate_tests::Temp;
    use crate::store::i3_ed_tests::{identity, isolated};
    use crate::store::i3_pi2_fixtures::ledger;
    use std::io;

    pub(super) const DIRECTORIES: [&str; 4] =
        ["assets", "audio-history", "audio-history/assets", "backups"];

    pub(super) fn fixture(temp: &Temp, mask: u8) -> Storage {
        assert!(mask & 4 == 0 || mask & 2 != 0);
        let storage = Storage::at(temp.root.join("host"))
            .expect("FIXTURE_FAILURE: isolated Storage with real exclusive app.lock");
        for (index, relative) in DIRECTORIES.iter().enumerate() {
            if mask & (1 << index) != 0 {
                fs::create_dir(storage.dir.join(relative)).unwrap();
            }
        }
        for (relative, bytes) in [
            ("progress.json", b"synthetic progress preserved".as_slice()),
            (
                "custom.tsv",
                b"synthetic teaching material preserved".as_slice(),
            ),
            ("recording", b"synthetic unsaved audio preserved".as_slice()),
            ("ink", b"synthetic ink preserved".as_slice()),
        ] {
            fs::write(storage.dir.join(relative), bytes).unwrap();
        }
        storage
    }

    fn query_error() -> io::Error {
        io::Error::other("P-I2 synthetic error after real capacity query")
    }

    pub(super) fn assert_revoked(target: &RestoreTarget<'_, '_>) {
        assert!(target.recheck().is_err(), "revocation must survive repair");
        let calls = Cell::new(0);
        assert!(restore_available_bytes_with(target, |_| {
            calls.set(calls.get() + 1);
            Ok(123)
        })
        .is_err());
        assert_eq!(calls.get(), 0, "revoked token must refuse before query");
        assert!(target.available_bytes().is_err());
    }

    #[test]
    fn pi2_01_observe_all_valid_directory_presence_states_is_read_only() {
        isolated(
            "store::i3_pi2_tests::pi2_01_observe_all_valid_directory_presence_states_is_read_only",
            || {
                let mut completed = 0;
                for mask in 0..16 {
                    if mask & 4 != 0 && mask & 2 == 0 {
                        continue;
                    }
                    let temp = Temp::new();
                    let storage = fixture(&temp, mask);
                    let guard = acquire_progress_write().unwrap();
                    let before = ledger(&temp.root);
                    let target = observe_restore_target_under_guard(&storage, &guard).expect(
                        "P-I2 behavior: ordinary root with valid existing/missing directories",
                    );
                    target.recheck().unwrap();
                    target.recheck().unwrap();
                    assert_eq!(
                        ledger(&temp.root),
                        before,
                        "observe/recheck must not mkdir: mask={mask}"
                    );
                    assert_eq!(guard.ensure_writable(), Ok(()));
                    completed += 1;
                }
                assert_eq!(completed, 12);
            },
        );
    }

    #[test]
    fn pi2_02_live_lock_parent_must_match_root_even_when_app_lock_path_exists() {
        isolated("store::i3_pi2_tests::pi2_02_live_lock_parent_must_match_root_even_when_app_lock_path_exists", || {
            let temp = Temp::new();
            let mut storage = fixture(&temp, 15);
            let mut other = Storage::at(temp.root.join("other-host")).unwrap();
            let guard = acquire_progress_write().unwrap();
            observe_restore_target_under_guard(&storage, &guard).unwrap().recheck().unwrap();
            assert_ne!(identity(&storage.dir), identity(&other.dir));
            // Both on-disk app.lock paths remain valid. Only the actual held handles differ.
            std::mem::swap(&mut storage._lock, &mut other._lock);
            let before = ledger(&temp.root);
            assert!(observe_restore_target_under_guard(&storage, &guard).is_err());
            assert_eq!(ledger(&temp.root), before);
            std::mem::swap(&mut storage._lock, &mut other._lock);
            observe_restore_target_under_guard(&storage, &guard).unwrap().recheck().unwrap();
            assert_eq!(guard.ensure_writable(), Ok(()));
        });
    }

    #[test]
    fn pi2_03_missing_file_reparse_and_wrong_root_are_rejected_without_writes() {
        isolated("store::i3_pi2_tests::pi2_03_missing_file_reparse_and_wrong_root_are_rejected_without_writes", || {
            for kind in ["missing", "file", "junction", "ancestor-junction", "other-root"] {
                let mut temp = Temp::new();
                let mut storage = fixture(&temp, 15);
                let real_root = storage.dir.clone();
                let candidate = temp.root.join("candidate");
                match kind {
                    "missing" => {},
                    "file" => fs::write(&candidate, b"do not replace").unwrap(),
                    "junction" => temp.junction(&candidate, &real_root),
                    "ancestor-junction" => {
                        let actual = temp.root.join("actual");
                        fs::create_dir(&actual).unwrap();
                        fs::create_dir(actual.join("child")).unwrap();
                        temp.junction(&candidate, &actual);
                    },
                    "other-root" => { fs::create_dir(&candidate).unwrap(); },
                    _ => unreachable!(),
                }
                storage.dir = if kind == "ancestor-junction" { candidate.join("child") } else { candidate };
                let guard = acquire_progress_write().unwrap();
                let before = ledger(&temp.root);
                assert!(observe_restore_target_under_guard(&storage, &guard).is_err(), "kind={kind}");
                assert_eq!(ledger(&temp.root), before);
                storage.dir = real_root;
                observe_restore_target_under_guard(&storage, &guard).unwrap().recheck().unwrap();
            }
        });
    }

    #[test]
    fn pi2_04_every_allowed_directory_rejects_file_and_reparse_on_observation() {
        isolated("store::i3_pi2_tests::pi2_04_every_allowed_directory_rejects_file_and_reparse_on_observation", || {
            for relative in DIRECTORIES {
                for junction in [false, true] {
                    let mut temp = Temp::new();
                    let storage = fixture(&temp, if relative == "audio-history/assets" { 2 } else { 0 });
                    let candidate = storage.dir.join(relative);
                    if junction {
                        let donor = temp.root.join("donor");
                        fs::create_dir(&donor).unwrap();
                        fs::write(donor.join("preserved"), b"synthetic donor").unwrap();
                        temp.junction(&candidate, &donor);
                    } else {
                        fs::write(&candidate, b"never replace this file").unwrap();
                    }
                    let before = ledger(&temp.root);
                    let guard = acquire_progress_write().unwrap();
                    assert!(observe_restore_target_under_guard(&storage, &guard).is_err(), "{relative};junction={junction}");
                    assert_eq!(ledger(&temp.root), before);
                    assert_eq!(guard.ensure_writable(), Ok(()));
                }
            }
        });
    }

    #[test]
    fn pi2_05_known_missing_directory_appearance_revokes_even_after_removal() {
        isolated("store::i3_pi2_tests::pi2_05_known_missing_directory_appearance_revokes_even_after_removal", || {
            for relative in DIRECTORIES {
                let temp = Temp::new();
                let storage = fixture(&temp, if relative == "audio-history/assets" { 2 } else { 0 });
                let guard = acquire_progress_write().unwrap();
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                target.recheck().unwrap();
                let path = storage.dir.join(relative);
                fs::create_dir(&path).unwrap();
                let injected = ledger(&temp.root);
                assert!(target.recheck().is_err(), "external creation must not be adopted: {relative}");
                assert_eq!(ledger(&temp.root), injected);
                fs::remove_dir(&path).unwrap();
                let repaired = ledger(&temp.root);
                assert_revoked(&target);
                assert_eq!(ledger(&temp.root), repaired);
                assert_eq!(guard.ensure_writable(), Ok(()));
            }
        });
    }

    #[test]
    fn pi2_06_pending_file_directory_and_reparse_refuse_observe_without_recovery() {
        isolated("store::i3_pi2_tests::pi2_06_pending_file_directory_and_reparse_refuse_observe_without_recovery", || {
            for kind in ["file", "directory", "junction"] {
                let mut temp = Temp::new();
                let storage = fixture(&temp, 15);
                let pending = storage.dir.join("pending-material-commit.json");
                match kind {
                    "file" => fs::write(&pending, b"malformed pending must not be recovered").unwrap(),
                    "directory" => fs::create_dir(&pending).unwrap(),
                    "junction" => {
                        let donor = temp.root.join("donor");
                        fs::create_dir(&donor).unwrap();
                        temp.junction(&pending, &donor);
                    },
                    _ => unreachable!(),
                }
                let guard = acquire_progress_write().unwrap();
                let before = ledger(&temp.root);
                assert!(observe_restore_target_under_guard(&storage, &guard).is_err());
                assert_eq!(ledger(&temp.root), before);
                assert_eq!(guard.ensure_writable(), Ok(()));
            }
        });
    }

    #[test]
    fn pi2_07_pending_precheck_skips_query_and_permanently_revokes() {
        isolated(
            "store::i3_pi2_tests::pi2_07_pending_precheck_skips_query_and_permanently_revokes",
            || {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let pending = storage.dir.join("pending-material-commit.json");
                fs::write(&pending, b"preserve pending bytes").unwrap();
                let before = ledger(&temp.root);
                let calls = Cell::new(0);
                assert!(restore_available_bytes_with(&target, |_| {
                    calls.set(calls.get() + 1);
                    Ok(7)
                })
                .is_err());
                assert_eq!(
                    calls.get(),
                    0,
                    "pending must refuse before the capacity query"
                );
                assert_revoked(&target);
                assert_eq!(ledger(&temp.root), before);
                fs::remove_file(pending).unwrap();
                let repaired = ledger(&temp.root);
                assert_revoked(&target);
                assert_eq!(ledger(&temp.root), repaired);
                assert_eq!(guard.ensure_writable(), Ok(()));
            },
        );
    }

    #[test]
    fn pi2_08_existing_write_block_refuses_observe_and_existing_token() {
        isolated(
            "store::i3_pi2_tests::pi2_08_existing_write_block_refuses_observe_and_existing_token",
            || {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                guard.block_writes();
                let before = ledger(&temp.root);
                assert!(observe_restore_target_under_guard(&storage, &guard).is_err());
                assert_revoked(&target);
                assert_eq!(ledger(&temp.root), before);
                assert_eq!(
                    guard.ensure_writable(),
                    Err(ProgressGateError::WriteBlocked)
                );
            },
        );
    }

    #[test]
    fn pi2_09_real_capacity_success_zero_and_error_preserve_tree_and_allow_retry() {
        isolated("store::i3_pi2_tests::pi2_09_real_capacity_success_zero_and_error_preserve_tree_and_allow_retry", || {
            let temp = Temp::new();
            let storage = fixture(&temp, 15);
            let guard = acquire_progress_write().unwrap();
            let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
            let before = ledger(&temp.root);
            let mut calls = 0;
            let mut observed = None;
            let got = restore_available_bytes_with(&target, |path| {
                calls += 1;
                assert_eq!(identity(path), identity(&storage.dir));
                assert!(path.as_os_str().to_string_lossy().starts_with(r"\\?\Volume{"));
                let bytes = external_destination_windows::available_on_directory(path)
                    .expect("FIXTURE_FAILURE: real GetDiskFreeSpaceExW must succeed");
                observed = Some(bytes);
                Ok(bytes)
            }).unwrap();
            assert_eq!(calls, 1);
            assert_eq!(Some(got), observed, "return the exact query result, no second sample comparison");
            assert_eq!(restore_available_bytes_with(&target, |path| {
                external_destination_windows::available_on_directory(path)?;
                Ok(0)
            }).unwrap(), 0);
            let error = restore_available_bytes_with(&target, |path| {
                external_destination_windows::available_on_directory(path)?;
                Err(query_error())
            }).unwrap_err();
            assert!(error.contains("P-I2 synthetic error"), "preserve query failure: {error}");
            target.recheck().unwrap();
            target.available_bytes().expect("a query error with unchanged state allows retry");
            assert_eq!(ledger(&temp.root), before);
            assert_eq!(guard.ensure_writable(), Ok(()));
        });
    }

    #[test]
    fn pi2_10_query_ok_and_err_recheck_real_replaced_leaf_directories() {
        isolated(
            "store::i3_pi2_tests::pi2_10_query_ok_and_err_recheck_real_replaced_leaf_directories",
            || {
                for relative in ["assets", "audio-history/assets", "backups"] {
                    for query_fails in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let path = storage.dir.join(relative);
                        fs::write(path.join("sentinel"), b"same synthetic contents").unwrap();
                        let parked = temp.root.join("parked");
                        let donor = temp.root.join("donor");
                        crate::store::i3_ed_tests::copy_plain_directory(&path, &donor);
                        assert_eq!(
                            crate::store::i3_ed_tests::plain_contents(&path),
                            crate::store::i3_ed_tests::plain_contents(&donor)
                        );
                        let old_identity = identity(&path);
                        assert_ne!(old_identity, identity(&donor));
                        let guard = acquire_progress_write().unwrap();
                        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let mut calls = 0;
                        let mut after_injection = None;
                        let result = restore_available_bytes_with(&target, |resolved| {
                            calls += 1;
                            let available =
                                external_destination_windows::available_on_directory(resolved)
                                    .expect(
                                        "FIXTURE_FAILURE: real capacity query before replacement",
                                    );
                            fs::rename(&path, &parked).expect("FIXTURE_FAILURE: real terminal directory rename; do not retry or relax sharing");
                            fs::rename(&donor, &path).expect("FIXTURE_FAILURE: donor installation");
                            assert_eq!(identity(&parked), old_identity);
                            assert_ne!(identity(&path), old_identity);
                            after_injection = Some(ledger(&temp.root));
                            if query_fails {
                                Err(query_error())
                            } else {
                                Ok(available)
                            }
                        });
                        assert_eq!(calls, 1);
                        assert!(
                            result.is_err(),
                            "postcheck must override query result: {relative};err={query_fails}"
                        );
                        assert_eq!(ledger(&temp.root), after_injection.unwrap());
                        fs::rename(&path, &donor).unwrap();
                        fs::rename(&parked, &path).unwrap();
                        assert_eq!(identity(&path), old_identity);
                        let repaired = ledger(&temp.root);
                        assert_revoked(&target);
                        assert_eq!(ledger(&temp.root), repaired);
                        assert_eq!(guard.ensure_writable(), Ok(()));
                        eprintln!("PI2_REAL_SWAP_COMPLETE:leaf={relative};query_err={query_fails};calls=1;permanent=true;ledger_unchanged=true");
                    }
                }
            },
        );
    }

    #[test]
    fn pi2_11_query_ok_and_err_recheck_pending_then_refuse_retry() {
        isolated(
            "store::i3_pi2_tests::pi2_11_query_ok_and_err_recheck_pending_then_refuse_retry",
            || {
                for query_fails in [false, true] {
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let guard = acquire_progress_write().unwrap();
                    let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let pending = storage.dir.join("pending-material-commit.json");
                    let mut after_injection = None;
                    let mut calls = 0;
                    assert!(restore_available_bytes_with(&target, |path| {
                        calls += 1;
                        let available =
                            external_destination_windows::available_on_directory(path).unwrap();
                        fs::write(&pending, b"pending appeared in capacity query").unwrap();
                        after_injection = Some(ledger(&temp.root));
                        if query_fails {
                            Err(query_error())
                        } else {
                            Ok(available)
                        }
                    })
                    .is_err());
                    assert_eq!(calls, 1);
                    assert_eq!(ledger(&temp.root), after_injection.unwrap());
                    fs::remove_file(&pending).unwrap();
                    let repaired = ledger(&temp.root);
                    assert_revoked(&target);
                    assert_eq!(ledger(&temp.root), repaired);
                    assert_eq!(guard.ensure_writable(), Ok(()));
                }
            },
        );
    }

    #[test]
    fn pi2_12_query_ok_rechecks_new_write_block_without_clearing_it() {
        isolated(
            "store::i3_pi2_tests::pi2_12_query_ok_rechecks_new_write_block_without_clearing_it",
            || {
                query_blocks_writes(false);
            },
        );
    }

    #[test]
    fn pi2_13_query_err_rechecks_new_write_block_without_clearing_it() {
        isolated(
            "store::i3_pi2_tests::pi2_13_query_err_rechecks_new_write_block_without_clearing_it",
            || {
                query_blocks_writes(true);
            },
        );
    }

    fn query_blocks_writes(query_fails: bool) {
        let temp = Temp::new();
        let storage = fixture(&temp, 15);
        let guard = acquire_progress_write().unwrap();
        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        let before = ledger(&temp.root);
        let mut calls = 0;
        assert!(restore_available_bytes_with(&target, |path| {
            calls += 1;
            let available = external_destination_windows::available_on_directory(path).unwrap();
            guard.block_writes();
            if query_fails {
                Err(query_error())
            } else {
                Ok(available)
            }
        })
        .is_err());
        assert_eq!(calls, 1);
        assert_revoked(&target);
        assert_eq!(ledger(&temp.root), before);
        assert_eq!(
            guard.ensure_writable(),
            Err(ProgressGateError::WriteBlocked)
        );
    }

    #[test]
    fn pi2_15_existing_directory_disappearance_file_and_reparse_skip_query_and_revoke() {
        isolated("store::i3_pi2_tests::pi2_15_existing_directory_disappearance_file_and_reparse_skip_query_and_revoke", || {
            for relative in DIRECTORIES {
                for kind in ["missing", "file", "junction"] {
                    let mut temp = Temp::new();
                    // audio-history has no open child: root/ancestor moves are not assumed.
                    let storage = fixture(&temp, if relative == "audio-history" { 2 } else { 15 });
                    let path = storage.dir.join(relative);
                    let parked = temp.root.join("parked");
                    let donor = temp.root.join("donor");
                    fs::create_dir(&donor).unwrap();
                    let original_id = identity(&path);
                    let guard = acquire_progress_write().unwrap();
                    let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    fs::rename(&path, &parked).expect("FIXTURE_FAILURE: terminal directory rename must succeed");
                    match kind {
                        "missing" => {},
                        "file" => fs::write(&path, b"new file must remain intact").unwrap(),
                        "junction" => temp.junction(&path, &donor),
                        _ => unreachable!(),
                    }
                    let injected = ledger(&temp.root);
                    let calls = Cell::new(0);
                    assert!(restore_available_bytes_with(&target, |_| {
                        calls.set(calls.get() + 1);
                        Ok(9)
                    }).is_err(), "{relative};{kind}");
                    assert_eq!(calls.get(), 0);
                    assert_eq!(ledger(&temp.root), injected);
                    match kind {
                        "missing" => {},
                        "file" => fs::remove_file(&path).unwrap(),
                        "junction" => fs::remove_dir(&path).unwrap(),
                        _ => unreachable!(),
                    }
                    fs::rename(&parked, &path).unwrap();
                    assert_eq!(identity(&path), original_id);
                    let repaired = ledger(&temp.root);
                    assert_revoked(&target);
                    assert_eq!(ledger(&temp.root), repaired);
                    assert_eq!(guard.ensure_writable(), Ok(()));
                }
            }
        });
    }
}

#[cfg(all(test, windows, not(feature = "early-trial")))]
mod i3_pi2_lock_cwd_tests {
    use super::*;
    use crate::store::i2_gate_tests::Temp;
    use crate::store::i3_ed_tests::{identity, isolated, Identity};
    use crate::store::i3_pi2_fixtures::Entry;
    use crate::store::i3_pi2_tests::{assert_revoked, fixture};
    use std::{collections::BTreeMap, io, os::windows::fs::MetadataExt};

    // A live lock may no longer be named app.lock. Identify the known, empty
    // locked objects by their independently captured IDs, never by their names.
    pub(super) fn ledger_for_locks(base: &Path, locks: &[Identity]) -> BTreeMap<PathBuf, Entry> {
        fn visit(base: &Path, path: &Path, locks: &[Identity], out: &mut BTreeMap<PathBuf, Entry>) {
            let metadata = fs::symlink_metadata(path).unwrap();
            let ordinary = metadata.file_attributes() & 0x400 == 0;
            let relative = path.strip_prefix(base).unwrap().to_owned();
            let id = identity(path);
            if ordinary && metadata.is_dir() {
                out.insert(relative, Entry::Directory(id));
                for child in fs::read_dir(path).unwrap() {
                    visit(base, &child.unwrap().path(), locks, out);
                }
            } else if locks.contains(&id) {
                assert!(
                    ordinary && metadata.is_file(),
                    "known lock must remain an ordinary file"
                );
                assert_eq!(
                    metadata.len(),
                    0,
                    "known lock must retain exact empty bytes"
                );
                out.insert(relative, Entry::EmptyLockedFile(id));
            } else {
                out.insert(
                    relative,
                    Entry::Leaf(crate::store::i3_ed_tests::ledger(path)),
                );
            }
        }
        let mut output = BTreeMap::new();
        visit(base, base, locks, &mut output);
        output
    }

    struct ReplacedLock {
        // Both Storage objects keep their real exclusive locks throughout repair.
        _second: Storage,
        original: Identity,
        replacement: Identity,
        canonical: PathBuf,
        retired: PathBuf,
        displaced: PathBuf,
    }

    impl ReplacedLock {
        fn install(storage: &Storage) -> Self {
            let canonical = storage.dir.join("app.lock");
            let original = identity(&canonical);
            let retired = storage.dir.join("retired-app.lock");
            let displaced = storage.dir.join("second-app.lock");
            fs::rename(&canonical, &retired).expect(
                "FIXTURE_FAILURE: same-parent rename with the original exclusive lock alive",
            );
            assert_eq!(identity(&retired), original);
            let second = Storage::at(storage.dir.clone()).expect(
                "FIXTURE_FAILURE: a second Storage must acquire the new canonical exclusive lock",
            );
            let replacement = identity(&canonical);
            assert_ne!(
                replacement, original,
                "FIXTURE_FAILURE: two distinct live lock files"
            );
            eprintln!("PI2_LC_LOCK_REPLACED:same_parent=true;old_lock_alive=true;new_exclusive_lock_acquired=true");
            Self {
                _second: second,
                original,
                replacement,
                canonical,
                retired,
                displaced,
            }
        }

        fn ids(&self) -> [Identity; 2] {
            [self.original, self.replacement]
        }

        fn restore(&self) {
            fs::rename(&self.canonical, &self.displaced)
                .expect("FIXTURE_FAILURE: move second locked file without closing it");
            fs::rename(&self.retired, &self.canonical).expect(
                "FIXTURE_FAILURE: restore original canonical lock without closing either lock",
            );
            assert_eq!(identity(&self.canonical), self.original);
            assert_eq!(identity(&self.displaced), self.replacement);
            eprintln!("PI2_LC_LOCK_RESTORED:both_exclusive_locks_alive=true;original_identity_restored=true");
        }
    }

    #[test]
    fn lc01_same_parent_rename_and_new_exclusive_lock_refuse_old_storage_observation() {
        isolated("store::i3_pi2_lock_cwd_tests::lc01_same_parent_rename_and_new_exclusive_lock_refuse_old_storage_observation", || {
            let temp = Temp::new();
            let storage = fixture(&temp, 15);
            let guard = acquire_progress_write().unwrap();
            let changed = ReplacedLock::install(&storage);
            let injected = ledger_for_locks(&temp.root, &changed.ids());
            observe_restore_target_under_guard(&changed._second, &guard).unwrap().recheck().unwrap();
            let old_rejected = observe_restore_target_under_guard(&storage, &guard).is_err();
            assert_eq!(ledger_for_locks(&temp.root, &changed.ids()), injected);
            changed.restore();
            let repaired = ledger_for_locks(&temp.root, &changed.ids());
            observe_restore_target_under_guard(&storage, &guard).unwrap().recheck().unwrap();
            assert_eq!(ledger_for_locks(&temp.root, &changed.ids()), repaired);
            assert!(old_rejected, "a matching parent does not authorize a renamed live lock");
            assert_eq!(guard.ensure_writable(), Ok(()));
        });
    }

    fn exercise_lock_replacement(query_fails: Option<bool>) {
        let temp = Temp::new();
        let storage = fixture(&temp, 15);
        let guard = acquire_progress_write().unwrap();
        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        let mut changed = None;
        let mut injected = None;
        let mut calls = 0;
        let result = if let Some(query_fails) = query_fails {
            restore_available_bytes_with(&target, |path| {
                calls += 1;
                let available = external_destination_windows::available_on_directory(path)
                    .expect("FIXTURE_FAILURE: real capacity query before same-parent lock rename");
                changed = Some(ReplacedLock::install(&storage));
                injected = Some(ledger_for_locks(
                    &temp.root,
                    &changed.as_ref().unwrap().ids(),
                ));
                if query_fails {
                    Err(io::Error::other(
                        "LC synthetic query error after lock rename",
                    ))
                } else {
                    Ok(available)
                }
            })
            .map(|_| ())
        } else {
            changed = Some(ReplacedLock::install(&storage));
            injected = Some(ledger_for_locks(
                &temp.root,
                &changed.as_ref().unwrap().ids(),
            ));
            restore_available_bytes_with(&target, |_| {
                calls += 1;
                Ok(1)
            })
            .map(|_| ())
        };
        let changed = changed.unwrap();
        assert_eq!(
            ledger_for_locks(&temp.root, &changed.ids()),
            injected.unwrap()
        );
        changed.restore();
        let repaired = ledger_for_locks(&temp.root, &changed.ids());
        assert!(
            result.is_err(),
            "renamed lock must invalidate before returning a capacity result"
        );
        assert_eq!(calls, usize::from(query_fails.is_some()));
        assert_revoked(&target);
        observe_restore_target_under_guard(&storage, &guard)
            .unwrap()
            .recheck()
            .unwrap();
        assert_eq!(ledger_for_locks(&temp.root, &changed.ids()), repaired);
        assert_eq!(guard.ensure_writable(), Ok(()));
    }

    #[test]
    fn lc02_renamed_lock_precheck_skips_query_and_remains_revoked_after_repair() {
        isolated("store::i3_pi2_lock_cwd_tests::lc02_renamed_lock_precheck_skips_query_and_remains_revoked_after_repair", || exercise_lock_replacement(None));
    }

    #[test]
    fn lc03_query_ok_after_real_lock_rename_and_relock_permanently_revokes() {
        isolated("store::i3_pi2_lock_cwd_tests::lc03_query_ok_after_real_lock_rename_and_relock_permanently_revokes", || exercise_lock_replacement(Some(false)));
    }

    #[test]
    fn lc04_query_err_after_real_lock_rename_and_relock_permanently_revokes() {
        isolated("store::i3_pi2_lock_cwd_tests::lc04_query_err_after_real_lock_rename_and_relock_permanently_revokes", || exercise_lock_replacement(Some(true)));
    }

    fn reject_canonical_leaf(kind: &str) {
        let mut temp = Temp::new();
        let storage = fixture(&temp, 15);
        let canonical = storage.dir.join("app.lock");
        let original = identity(&canonical);
        let guard = acquire_progress_write().unwrap();
        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        let retired = storage.dir.join("retired-app.lock");
        fs::rename(&canonical, &retired)
            .expect("FIXTURE_FAILURE: same-parent live-lock rename for canonical-leaf fixture");
        assert_eq!(identity(&retired), original);
        match kind {
            "missing" => {}
            "file" => {
                fs::write(&canonical, b"new canonical file must survive").unwrap();
            }
            "directory" => {
                fs::create_dir(&canonical).unwrap();
            }
            "junction" => {
                let donor = temp.root.join("junction-donor");
                fs::create_dir(&donor).unwrap();
                fs::write(donor.join("sentinel"), b"preserved junction target").unwrap();
                temp.junction(&canonical, &donor);
            }
            "hardlink" => {
                let donor = temp.root.join("hardlink-donor");
                fs::write(&donor, b"shared canonical bytes").unwrap();
                fs::hard_link(&donor, &canonical)
                    .expect("FIXTURE_FAILURE: real canonical hardlink");
                assert_eq!(identity(&donor), identity(&canonical));
            }
            _ => unreachable!(),
        }
        let injected = ledger_for_locks(&temp.root, &[original]);
        let new_rejected = observe_restore_target_under_guard(&storage, &guard).is_err();
        let calls = Cell::new(0);
        let old_rejected = restore_available_bytes_with(&target, |_| {
            calls.set(calls.get() + 1);
            Ok(1)
        })
        .is_err();
        assert_eq!(ledger_for_locks(&temp.root, &[original]), injected);
        assert!(
            new_rejected,
            "canonical leaf must refuse acquisition: {kind}"
        );
        assert!(
            old_rejected,
            "canonical leaf must revoke the old token: {kind}"
        );
        assert_eq!(calls.get(), 0);
        assert_revoked(&target);
        assert_eq!(guard.ensure_writable(), Ok(()));
    }

    #[test]
    fn lc05_missing_canonical_leaf_refuses_acquisition_and_old_token() {
        isolated("store::i3_pi2_lock_cwd_tests::lc05_missing_canonical_leaf_refuses_acquisition_and_old_token", || reject_canonical_leaf("missing"));
    }

    #[test]
    fn lc06_different_canonical_file_refuses_acquisition_and_old_token() {
        isolated("store::i3_pi2_lock_cwd_tests::lc06_different_canonical_file_refuses_acquisition_and_old_token", || reject_canonical_leaf("file"));
    }

    #[test]
    fn lc07_canonical_directory_refuses_acquisition_and_old_token() {
        isolated("store::i3_pi2_lock_cwd_tests::lc07_canonical_directory_refuses_acquisition_and_old_token", || reject_canonical_leaf("directory"));
    }

    #[test]
    fn lc08_canonical_junction_refuses_acquisition_and_old_token() {
        isolated("store::i3_pi2_lock_cwd_tests::lc08_canonical_junction_refuses_acquisition_and_old_token", || reject_canonical_leaf("junction"));
    }

    #[test]
    fn lc09_canonical_hardlink_refuses_acquisition_and_old_token() {
        isolated("store::i3_pi2_lock_cwd_tests::lc09_canonical_hardlink_refuses_acquisition_and_old_token", || reject_canonical_leaf("hardlink"));
    }

    struct CwdRestore(PathBuf);
    impl Drop for CwdRestore {
        fn drop(&mut self) {
            if let Err(error) = std::env::set_current_dir(&self.0) {
                eprintln!("FIXTURE_FAILURE: restore isolated child CWD: {error}");
                if !std::thread::panicking() {
                    panic!("FIXTURE_FAILURE: CWD restoration");
                }
            }
        }
    }

    fn cwd_fixture(
        temp: &Temp,
        relative: bool,
    ) -> (CwdRestore, Storage, Storage, PathBuf, PathBuf) {
        let a = temp.root.join("A");
        let b = temp.root.join("B");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let restore = CwdRestore(std::env::current_dir().unwrap());
        std::env::set_current_dir(&a).expect("FIXTURE_FAILURE: set isolated CWD A");
        let input = if relative {
            PathBuf::from("host")
        } else {
            a.join("host")
        };
        let storage = Storage::at(input).expect("FIXTURE_FAILURE: original Storage A/host");
        let peer =
            Storage::at(b.join("host")).expect("FIXTURE_FAILURE: independent Storage B/host");
        for root in [a.join("host"), b.join("host")] {
            fs::write(
                root.join("sentinel"),
                b"same synthetic contents in both hosts",
            )
            .unwrap();
        }
        assert_eq!(
            fs::read(a.join("host/sentinel")).unwrap(),
            fs::read(b.join("host/sentinel")).unwrap()
        );
        assert_ne!(identity(&a.join("host")), identity(&b.join("host")));
        (restore, storage, peer, a, b)
    }

    #[test]
    fn lc11_relative_root_without_cwd_change_preserves_query_ok_and_err_retry() {
        isolated("store::i3_pi2_lock_cwd_tests::lc11_relative_root_without_cwd_change_preserves_query_ok_and_err_retry", || {
            for query_fails in [false, true] {
                let temp = Temp::new();
                let (_cwd, storage, _peer, a, b) = cwd_fixture(&temp, true);
                let ids = [identity(&a.join("host/app.lock")), identity(&b.join("host/app.lock"))];
                let before = ledger_for_locks(&temp.root, &ids);
                let guard = acquire_progress_write().unwrap();
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let mut calls = 0;
                let mut measured = None;
                let result = restore_available_bytes_with(&target, |path| {
                    calls += 1;
                    assert_eq!(identity(path), identity(&a.join("host")));
                    let value = external_destination_windows::available_on_directory(path)
                        .expect("FIXTURE_FAILURE: relative root real capacity query");
                    measured = Some(value);
                    if query_fails { Err(io::Error::other("LC unchanged CWD query error")) }
                    else { Ok(value) }
                });
                assert_eq!(calls, 1);
                if query_fails { assert!(result.unwrap_err().contains("LC unchanged CWD query error")); }
                else { assert_eq!(Some(result.unwrap()), measured); }
                target.recheck().unwrap();
                target.available_bytes().unwrap();
                assert_eq!(storage.dir, PathBuf::from("host"));
                assert_eq!(ledger_for_locks(&temp.root, &ids), before);
                assert_eq!(guard.ensure_writable(), Ok(()));
            }
        });
    }

    fn exercise_cwd_change(relative: bool, query_fails: Option<bool>) {
        let temp = Temp::new();
        let (_cwd, storage, _peer, a, b) = cwd_fixture(&temp, relative);
        let original_input = storage.dir.clone();
        let ids = [
            identity(&a.join("host/app.lock")),
            identity(&b.join("host/app.lock")),
        ];
        let before = ledger_for_locks(&temp.root, &ids);
        let guard = acquire_progress_write().unwrap();
        let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        let mut calls = 0;
        let mut measured = None;
        let result = if let Some(query_fails) = query_fails {
            restore_available_bytes_with(&target, |path| {
                calls += 1;
                assert_eq!(identity(path), identity(&a.join("host")));
                let value = external_destination_windows::available_on_directory(path)
                    .expect("FIXTURE_FAILURE: real capacity query before CWD change");
                measured = Some(value);
                std::env::set_current_dir(&b).expect("FIXTURE_FAILURE: move isolated CWD to B");
                if query_fails {
                    Err(io::Error::other("LC query error after CWD change"))
                } else {
                    Ok(value)
                }
            })
        } else {
            std::env::set_current_dir(&b).expect("FIXTURE_FAILURE: move isolated CWD to B");
            target.recheck().map(|()| 0)
        };
        assert_eq!(std::env::current_dir().unwrap(), b);
        let fresh_at_b_rejected = observe_restore_target_under_guard(&storage, &guard).is_err();
        assert_eq!(ledger_for_locks(&temp.root, &ids), before);
        std::env::set_current_dir(&a)
            .expect("FIXTURE_FAILURE: restore CWD A before checking permanent invalidation");
        assert_eq!(calls, usize::from(query_fails.is_some()));
        if relative {
            assert!(
                result.is_err(),
                "relative Storage cannot outlive its captured CWD"
            );
            assert!(
                fresh_at_b_rejected,
                "new preview must not adopt B/host using A's lock"
            );
            assert_revoked(&target);
        } else {
            assert!(
                !fresh_at_b_rejected,
                "absolute Storage must not depend on unrelated CWD"
            );
            match query_fails {
                Some(true) => assert!(result
                    .unwrap_err()
                    .contains("LC query error after CWD change")),
                Some(false) => assert_eq!(Some(result.unwrap()), measured),
                None => assert_eq!(result.unwrap(), 0),
            }
            target.recheck().unwrap();
            target.available_bytes().unwrap();
        }
        observe_restore_target_under_guard(&storage, &guard)
            .unwrap()
            .recheck()
            .unwrap();
        assert_eq!(storage.dir, original_input);
        assert_eq!(ledger_for_locks(&temp.root, &ids), before);
        assert_eq!(guard.ensure_writable(), Ok(()));
        eprintln!("PI2_LC_CWD_COMPLETE:relative={relative};query={query_fails:?};calls={calls};cwd_restored=true;tree_unchanged=true");
    }

    #[test]
    fn lc12_relative_root_cwd_change_revokes_old_token_and_refuses_new_preview() {
        isolated("store::i3_pi2_lock_cwd_tests::lc12_relative_root_cwd_change_revokes_old_token_and_refuses_new_preview", || exercise_cwd_change(true, None));
    }

    #[test]
    fn lc13_relative_root_query_ok_cwd_change_permanently_revokes() {
        isolated("store::i3_pi2_lock_cwd_tests::lc13_relative_root_query_ok_cwd_change_permanently_revokes", || exercise_cwd_change(true, Some(false)));
    }

    #[test]
    fn lc14_relative_root_query_err_cwd_change_permanently_revokes() {
        isolated("store::i3_pi2_lock_cwd_tests::lc14_relative_root_query_err_cwd_change_permanently_revokes", || exercise_cwd_change(true, Some(true)));
    }

    #[test]
    fn lc15_absolute_root_ignores_unrelated_cwd_change_and_query_ok() {
        isolated("store::i3_pi2_lock_cwd_tests::lc15_absolute_root_ignores_unrelated_cwd_change_and_query_ok", || {
            exercise_cwd_change(false, None);
            exercise_cwd_change(false, Some(false));
        });
    }

    #[test]
    fn lc16_absolute_root_query_err_after_cwd_change_allows_retry() {
        isolated("store::i3_pi2_lock_cwd_tests::lc16_absolute_root_query_err_after_cwd_change_allows_retry", || exercise_cwd_change(false, Some(true)));
    }
}

#[cfg(all(test, windows, feature = "early-trial"))]
mod i3_pi2_early_trial_tests {
    use super::*;
    use crate::store::i2_gate_tests::Temp;
    use crate::store::i3_ed_tests::isolated;
    use crate::store::i3_pi2_fixtures::ledger;

    #[test]
    fn pi2_14_early_trial_build_refuses_open_and_explicit_storage() {
        isolated("store::i3_pi2_early_trial_tests::pi2_14_early_trial_build_refuses_open_and_explicit_storage", || {
            let temp = Temp::new();
            let trial = Storage::open().expect("FIXTURE_FAILURE: isolated real early-trial open");
            let explicit = Storage::at(temp.root.join("explicit-host"))
                .expect("FIXTURE_FAILURE: isolated explicit Storage with real app.lock");
            assert!(trial.early_trial);
            assert!(!explicit.early_trial);
            let guard = acquire_progress_write().unwrap();
            let before_trial = ledger(&trial.dir);
            let before_explicit = ledger(&temp.root);
            assert!(observe_restore_target_under_guard(&trial, &guard).is_err());
            assert!(observe_restore_target_under_guard(&explicit, &guard).is_err(),
                "the entire early-trial build refuses tokens, including Storage::at");
            assert_eq!(ledger(&trial.dir), before_trial);
            assert_eq!(ledger(&temp.root), before_explicit);
            assert_eq!(guard.ensure_writable(), Ok(()));
        });
    }
}

#[cfg(all(test, windows))]
mod i2_export_bundle_tests {
    use super::*;
    use crate::store::i2_gate_tests::{tree, Temp};
    use std::{
        cell::{Cell, RefCell},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const FILES: [(&str, &[u8]); 3] = [
        ("ink.json", b"synthetic ink\x00\xff"),
        ("background.png", b"synthetic background"),
        ("composite.png", b"synthetic composite"),
    ];
    const COMPLETE: (&str, &[u8]) = ("complete.json", b"opaque completion bytes\n");
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum BundleStage {
        AfterDirectory,
        BeforeCompletion,
    }
    #[derive(Clone, Copy)]
    enum Fault {
        None,
        SecondMemberDirectory,
        CompletionDirectory,
        Panic,
    }
    struct Observer {
        fault: Fault,
        seen: Vec<(BundleStage, PathBuf, usize)>,
    }
    thread_local! {
        static OBSERVER: RefCell<Option<Observer>> = const { RefCell::new(None) };
        static IN_OBSERVER: Cell<bool> = const { Cell::new(false) };
    }
    struct Registration;
    impl Registration {
        fn new(fault: Fault) -> Self {
            assert!(
                !IN_OBSERVER.with(Cell::get),
                "observer registration during callback"
            );
            OBSERVER.with(|slot| {
                let mut slot = slot.borrow_mut();
                assert!(slot.is_none(), "observer already registered");
                *slot = Some(Observer {
                    fault,
                    seen: Vec::new(),
                });
            });
            Self
        }
        fn seen(&self) -> Vec<(BundleStage, PathBuf, usize)> {
            OBSERVER.with(|s| s.borrow().as_ref().unwrap().seen.clone())
        }
    }
    impl Drop for Registration {
        fn drop(&mut self) {
            OBSERVER.with(|s| {
                s.borrow_mut().take();
            });
        }
    }
    struct Callback;
    impl Drop for Callback {
        fn drop(&mut self) {
            IN_OBSERVER.with(|v| v.set(false));
        }
    }

    // The only production-visible test seam. No references escape the call.
    pub(super) fn observe_bundle(stage: BundleStage, resolved: &Path, guard: &ExternalExportGuard) {
        assert!(!IN_OBSERVER.with(|v| v.replace(true)), "recursive observer");
        let _callback = Callback;
        OBSERVER.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(observer) = slot.as_mut() else {
                return;
            };
            assert!(
                resolved.is_absolute(),
                "M-AC2 resolved output directory must be absolute"
            );
            assert!(matches!(
                acquire_progress_write(),
                Err(ProgressGateError::Reentrant)
            ));
            assert!(matches!(
                acquire_external_export(),
                Err(ProgressGateError::Reentrant)
            ));
            observer
                .seen
                .push((stage, resolved.to_owned(), guard as *const _ as usize));
            match stage {
                BundleStage::AfterDirectory => {
                    assert!(
                        tree(resolved).is_empty(),
                        "first observation precedes all members"
                    );
                    match observer.fault {
                        Fault::SecondMemberDirectory => {
                            fs::create_dir(resolved.join("background.png")).unwrap()
                        }
                        Fault::Panic => panic!("synthetic observer unwind"),
                        _ => (),
                    }
                }
                BundleStage::BeforeCompletion => {
                    let expected: BTreeMap<PathBuf, Vec<u8>> = FILES
                        .iter()
                        .map(|(n, b)| (PathBuf::from(n), b.to_vec()))
                        .collect();
                    assert_eq!(
                        tree(resolved),
                        expected,
                        "M-AC2 every member exact, completion absent, no temp"
                    );
                    if matches!(observer.fault, Fault::CompletionDirectory) {
                        fs::create_dir(resolved.join(COMPLETE.0)).unwrap();
                    }
                }
            }
        });
    }

    fn paths(temp: &Temp) -> (PathBuf, PathBuf) {
        let root = temp.root.join("root");
        let outside = temp.root.join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(root.join("progress.json"), b"synthetic protected progress").unwrap();
        fs::write(
            root.join("pending-material-commit.json"),
            b"pending must remain",
        )
        .unwrap();
        (root, outside)
    }
    fn isolated(name: &str, body: impl FnOnce()) {
        let case = format!("store::i2_export_bundle_tests::{name}");
        if std::env::var("WW5_BUNDLE_CHILD").as_deref() == Ok(case.as_str()) {
            body();
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([&case, "--exact", "--nocapture", "--test-threads=1"])
            .env("WW5_BUNDLE_CHILD", &case)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("child timed out: {case}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{case}\n{out}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(out.contains("running 1 test") && out.contains("1 passed; 0 failed"));
    }
    fn stages(reg: &Registration, expected: &[BundleStage]) {
        let seen = reg.seen();
        assert_eq!(seen.iter().map(|x| x.0).collect::<Vec<_>>(), expected);
        assert!(
            seen.iter().all(|x| x.1 == seen[0].1 && x.2 == seen[0].2),
            "same resolved directory and guard at both boundaries"
        );
    }
    fn complete_bytes(dest: &Path) {
        let expected: BTreeMap<PathBuf, Vec<u8>> = FILES
            .iter()
            .copied()
            .chain([COMPLETE])
            .map(|(n, b)| (PathBuf::from(n), b.to_vec()))
            .collect();
        assert_eq!(tree(dest), expected);
    }

    #[test]
    fn m06_single_guard_resolved_path_members_then_completion_and_release() {
        isolated(
            "m06_single_guard_resolved_path_members_then_completion_and_release",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let protected = tree(&root);
                // Resolve from a relative caller path. Later writes must use the returned path.
                let old = std::env::current_dir().unwrap();
                struct Cwd(PathBuf);
                impl Drop for Cwd {
                    fn drop(&mut self) {
                        std::env::set_current_dir(&self.0).unwrap();
                    }
                }
                let _cwd = Cwd(old);
                std::env::set_current_dir(&outside).unwrap();
                let registration = Registration::new(Fault::None);
                write_external_bundle(&root, Path::new("日本語 bundle"), &FILES, COMPLETE).unwrap();
                stages(
                    &registration,
                    &[BundleStage::AfterDirectory, BundleStage::BeforeCompletion],
                );
                assert_eq!(
                    fs::canonicalize(&registration.seen()[0].1).unwrap(),
                    fs::canonicalize(outside.join("日本語 bundle")).unwrap()
                );
                complete_bytes(&outside.join("日本語 bundle"));
                assert_eq!(tree(&root), protected);
                drop(acquire_progress_write().unwrap());
                drop(acquire_external_export().unwrap());
                drop(registration);
                assert!(OBSERVER.with(|s| s.borrow().is_none()));
            },
        );
    }
    #[test]
    fn m06_second_member_boundary_failure_retains_prefix_and_allows_new_destination_retry() {
        isolated(
            "m06_second_member_boundary_failure_retains_prefix_and_allows_new_destination_retry",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let protected = tree(&root);
                let dest = outside.join("partial");
                let registration = Registration::new(Fault::SecondMemberDirectory);
                assert!(write_external_bundle(&root, &dest, &FILES, COMPLETE).is_err());
                stages(&registration, &[BundleStage::AfterDirectory]);
                let expected: BTreeMap<PathBuf, Vec<u8>> = [
                    (PathBuf::from("ink.json"), FILES[0].1.to_vec()),
                    (PathBuf::from("background.png"), Vec::new()),
                ]
                .into();
                assert_eq!(
                    tree(&dest),
                    expected,
                    "only first production member and injected directory remain"
                );
                assert!(dest.join("background.png").is_dir());
                assert_eq!(tree(&root), protected);
                drop(acquire_progress_write().unwrap());
                drop(acquire_external_export().unwrap());
                drop(registration);
                let before = tree(&temp.root);
                assert!(write_external_bundle(&root, &dest, &FILES, COMPLETE).is_err());
                assert_eq!(
                    tree(&temp.root),
                    before,
                    "same destination must not merge/retry"
                );
                let retry = outside.join("explicit-retry");
                write_external_bundle(&root, &retry, &FILES, COMPLETE).unwrap();
                complete_bytes(&retry);
                assert_eq!(tree(&dest), expected);
                assert_eq!(tree(&root), protected);
            },
        );
    }
    #[test]
    fn m06_completion_boundary_failure_is_err_with_all_originals_preserved() {
        isolated(
            "m06_completion_boundary_failure_is_err_with_all_originals_preserved",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let protected = tree(&root);
                let dest = outside.join("partial");
                let registration = Registration::new(Fault::CompletionDirectory);
                assert!(write_external_bundle(&root, &dest, &FILES, COMPLETE).is_err());
                stages(
                    &registration,
                    &[BundleStage::AfterDirectory, BundleStage::BeforeCompletion],
                );
                for (name, bytes) in FILES {
                    assert_eq!(fs::read(dest.join(name)).unwrap(), bytes);
                }
                assert!(
                    dest.join(COMPLETE.0).is_dir(),
                    "injected directory is not a completed marker"
                );
                assert_eq!(tree(&dest).len(), 4, "no temporary or extra output");
                assert_eq!(tree(&root), protected);
                drop(acquire_progress_write().unwrap());
                drop(acquire_external_export().unwrap());
            },
        );
    }
    #[test]
    fn m06_observer_unwind_releases_registration_without_clearing_gate_poison() {
        isolated(
            "m06_observer_unwind_releases_registration_without_clearing_gate_poison",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let result = std::panic::catch_unwind(|| {
                    let _registration = Registration::new(Fault::Panic);
                    write_external_bundle(&root, &outside.join("unwind"), &FILES, COMPLETE)
                        .unwrap();
                });
                let panic = result.expect_err("registered observer must unwind");
                let message = panic
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
                assert_eq!(message, Some("synthetic observer unwind"));
                assert!(OBSERVER.with(|s| s.borrow().is_none()));
                assert!(!IN_OBSERVER.with(Cell::get));
                let _registration = Registration::new(Fault::None);
                assert!(tree(&outside.join("unwind")).is_empty());
                assert!(matches!(
                    acquire_external_export(),
                    Err(ProgressGateError::Poisoned)
                ));
            },
        );
    }
    #[test]
    fn m07_write_block_allows_bundle_but_remains_after_completion() {
        isolated(
            "m07_write_block_allows_bundle_but_remains_after_completion",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let protected = tree(&root);
                let guard = acquire_progress_write().unwrap();
                guard.block_writes();
                drop(guard);
                let dest = outside.join("recovery");
                write_external_bundle(&root, &dest, &FILES, COMPLETE).unwrap();
                complete_bytes(&dest);
                assert_eq!(tree(&root), protected);
                assert!(matches!(
                    acquire_progress_write(),
                    Err(ProgressGateError::WriteBlocked)
                ));
                drop(acquire_external_export().unwrap());
                assert!(matches!(
                    acquire_progress_write(),
                    Err(ProgressGateError::WriteBlocked)
                ));
            },
        );
    }
    #[test]
    fn m09_all_invalid_names_are_preflighted_in_first_last_and_completion_positions() {
        let temp = Temp::new();
        let (root, outside) = paths(&temp);
        let invalid = [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "a/",
            "a\\",
            "a/.",
            "a\\.",
            "/absolute",
            "\\absolute",
            "C:\\absolute",
            "C:relative",
            "\\\\server\\share",
            "x:stream",
            "NUL",
            "con.txt",
            "PRN",
            "AUX",
            "COM1",
            "LPT9.txt",
            "COM¹.txt",
            "LPT²",
            "nul\0x",
            "a\u{1}",
            "tail.",
            "tail ",
            "a<b",
            "a>b",
            "a\"b",
            "a|b",
            "a?b",
            "a*b",
            "LONGNA~1.TXT",
        ];
        let before = tree(&temp.root);
        for name in invalid {
            for position in 0..3 {
                let mut files = vec![("one", b"first".as_slice()), ("two", b"second".as_slice())];
                let mut completion = ("done", b"marker".as_slice());
                if position == 2 {
                    completion.0 = name;
                } else {
                    files[position].0 = name;
                }
                assert!(
                    write_external_bundle(&root, &outside.join("absent"), &files, completion)
                        .is_err(),
                    "invalid {name:?} at {position}"
                );
                assert_eq!(
                    tree(&temp.root),
                    before,
                    "whole-name preflight {name:?} at {position}"
                );
            }
        }
    }
    #[test]
    fn m09_member_and_completion_collisions_use_windows_ordinal_case_rules() {
        let temp = Temp::new();
        let (root, outside) = paths(&temp);
        let before = tree(&temp.root);
        for (left, right) in [
            ("ink.json", "ink.json"),
            ("ink.json", "INK.JSON"),
            ("é.txt", "É.TXT"),
        ] {
            assert!(write_external_bundle(
                &root,
                &outside.join("absent"),
                &[(left, b"one"), (right, b"two")],
                COMPLETE
            )
            .is_err());
            assert_eq!(tree(&temp.root), before);
            assert!(write_external_bundle(
                &root,
                &outside.join("absent"),
                &[(left, b"one")],
                (right, b"marker")
            )
            .is_err());
            assert_eq!(tree(&temp.root), before);
        }
    }
    #[test]
    fn m09_empty_members_empty_bytes_and_distinct_japanese_names_are_valid() {
        let temp = Temp::new();
        let (root, outside) = paths(&temp);
        let protected = tree(&root);
        let first = outside.join("completion-only");
        write_external_bundle(&root, &first, &[], ("完了.json", b"")).unwrap();
        assert_eq!(tree(&first), [(PathBuf::from("完了.json"), vec![])].into());
        let second = outside.join("日本語");
        write_external_bundle(
            &root,
            &second,
            &[
                ("原文.txt", b"".as_slice()),
                ("筆跡.json", b"{}".as_slice()),
            ],
            ("完了.json", b"ok"),
        )
        .unwrap();
        assert_eq!(
            tree(&second),
            [
                (PathBuf::from("原文.txt"), vec![]),
                (PathBuf::from("筆跡.json"), b"{}".to_vec()),
                (PathBuf::from("完了.json"), b"ok".to_vec())
            ]
            .into()
        );
        assert_eq!(tree(&root), protected);
    }
    #[test]
    fn m01_bundle_destination_preflight_preserves_root_existing_directory_and_missing_parent() {
        let temp = Temp::new();
        let (root, outside) = paths(&temp);
        let before = tree(&temp.root);
        for dest in [
            root.clone(),
            root.join("new"),
            outside.clone(),
            outside.join("missing/new"),
        ] {
            assert!(write_external_bundle(&root, &dest, &FILES, COMPLETE).is_err());
            assert_eq!(tree(&temp.root), before);
        }
        let planned_root = outside.join("future/root");
        assert!(
            write_external_bundle(&planned_root, &outside.join("future"), &FILES, COMPLETE)
                .is_err()
        );
        assert_eq!(
            tree(&temp.root),
            before,
            "must not create an ancestor of a future protected root"
        );
    }
}

#[cfg(all(test, windows))]
mod i2_export_destination_tests {
    use super::*;
    use crate::store::i2_gate_tests::{tree, Temp};
    use std::{
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        process::{Command, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    const PAYLOAD: &[u8] = "外部退避の未保存内容\n".as_bytes();
    const CHILD: &str = "WW5_EXPORT_LIB_CHILD";

    fn isolated(name: &str, body: impl FnOnce()) {
        let case = format!("store::i2_export_destination_tests::{name}");
        if std::env::var(CHILD).as_deref() == Ok(case.as_str()) {
            body();
            println!("WW5_H_LIB_CHILD_OK:{case}");
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, &case)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut timeout = false;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timeout = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!(
            "WW5_H_LIB_PARENT:{case}:exit={}:timeout={timeout}\n{stdout}\n{stderr}",
            output.status
        );
        assert!(!timeout, "child killed/reaped after 20 seconds");
        assert!(output.status.success(), "child behavior/fixture failure");
        assert!(
            stdout.contains("running 1 test")
                && stdout.contains("1 passed; 0 failed")
                && stdout.contains(&format!("WW5_H_LIB_CHILD_OK:{case}"))
        );
    }

    fn paths(temp: &Temp) -> (PathBuf, PathBuf) {
        let root = temp.root.join("host");
        let outside = temp.root.join("external");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(root.join("progress.json"), b"protected exact bytes").unwrap();
        fs::write(root.join("pending-material-commit.json"), b"do not recover").unwrap();
        (root, outside)
    }

    #[test]
    fn h05_write_block_allows_external_file_directory_and_keeps_normal_block() {
        isolated(
            "h05_write_block_allows_external_file_directory_and_keeps_normal_block",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let protected = tree(&root);
                let guard = acquire_progress_write().unwrap();
                guard.block_writes();
                drop(guard);
                write_external_file(&root, &outside.join("saved.txt"), PAYLOAD).unwrap();
                create_external_directory(&root, &outside.join("bundle")).unwrap();
                assert_eq!(fs::read(outside.join("saved.txt")).unwrap(), PAYLOAD);
                assert!(outside.join("bundle").is_dir());
                assert_eq!(tree(&root), protected);
                for _ in 0..2 {
                    assert!(matches!(
                        acquire_progress_write(),
                        Err(ProgressGateError::WriteBlocked)
                    ));
                }
                let ext = acquire_external_export().unwrap();
                write_external_file_under_guard(&root, &outside.join("second.txt"), PAYLOAD, &ext)
                    .unwrap();
                drop(ext);
                assert!(matches!(
                    acquire_progress_write(),
                    Err(ProgressGateError::WriteBlocked)
                ));
            },
        );
    }

    #[test]
    fn h05_poison_refuses_both_gate_entries_and_public_export_without_mutation() {
        isolated(
            "h05_poison_refuses_both_gate_entries_and_public_export_without_mutation",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let before = tree(&temp.root);
                assert!(std::panic::catch_unwind(|| {
                    let _guard = acquire_progress_write().unwrap();
                    panic!("intentional isolated gate poison");
                })
                .is_err());
                for _ in 0..2 {
                    assert!(matches!(
                        acquire_progress_write(),
                        Err(ProgressGateError::Poisoned)
                    ));
                    assert!(matches!(
                        acquire_external_export(),
                        Err(ProgressGateError::Poisoned)
                    ));
                    assert!(write_external_file(&root, &outside.join("file"), PAYLOAD).is_err());
                    assert!(create_external_directory(&root, &outside.join("directory")).is_err());
                }
                assert_eq!(tree(&temp.root), before);
            },
        );
    }

    #[test]
    fn h05_external_guard_panic_poison_is_shared_with_normal_writer() {
        isolated(
            "h05_external_guard_panic_poison_is_shared_with_normal_writer",
            || {
                assert!(std::panic::catch_unwind(|| {
                    let _guard = acquire_external_export().unwrap();
                    panic!("intentional isolated external poison");
                })
                .is_err());
                assert!(matches!(
                    acquire_external_export(),
                    Err(ProgressGateError::Poisoned)
                ));
                assert!(matches!(
                    acquire_progress_write(),
                    Err(ProgressGateError::Poisoned)
                ));
            },
        );
    }

    #[test]
    fn h05_reentry_both_directions_is_bounded_and_drop_restores_ownership() {
        isolated(
            "h05_reentry_both_directions_is_bounded_and_drop_restores_ownership",
            || {
                let normal = acquire_progress_write().unwrap();
                assert!(matches!(
                    acquire_external_export(),
                    Err(ProgressGateError::Reentrant)
                ));
                drop(normal);
                let external = acquire_external_export().unwrap();
                assert!(matches!(
                    acquire_progress_write(),
                    Err(ProgressGateError::Reentrant)
                ));
                assert!(matches!(
                    acquire_external_export(),
                    Err(ProgressGateError::Reentrant)
                ));
                drop(external);
                drop(acquire_progress_write().unwrap());
                drop(acquire_external_export().unwrap());
            },
        );
    }

    #[test]
    fn h05_one_external_guard_supports_directory_then_repeated_files() {
        isolated(
            "h05_one_external_guard_supports_directory_then_repeated_files",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let protected = tree(&root);
                let guard = acquire_external_export().unwrap();
                let resolved =
                    create_external_directory_under_guard(&root, &outside.join("bundle"), &guard)
                        .unwrap();
                assert!(resolved.is_absolute());
                assert_eq!(
                    fs::canonicalize(&resolved).unwrap(),
                    fs::canonicalize(outside.join("bundle")).unwrap()
                );
                for name in ["custom.tsv", "progress.json", "complete.json"] {
                    write_external_file_under_guard(&root, &resolved.join(name), PAYLOAD, &guard)
                        .unwrap();
                    assert_eq!(fs::read(resolved.join(name)).unwrap(), PAYLOAD);
                }
                drop(guard);
                assert_eq!(tree(&root), protected);
                drop(acquire_progress_write().unwrap());
            },
        );
    }

    #[test]
    fn h05_external_guard_excludes_other_thread_normal_writer_until_drop() {
        isolated(
            "h05_external_guard_excludes_other_thread_normal_writer_until_drop",
            || {
                let external = acquire_external_export().unwrap();
                let (started_tx, started_rx) = mpsc::channel();
                let (entered_tx, entered_rx) = mpsc::channel();
                let join = thread::spawn(move || {
                    started_tx.send(()).unwrap();
                    let _normal = acquire_progress_write().unwrap();
                    entered_tx.send(()).unwrap();
                });
                started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                assert_eq!(
                    entered_rx.recv_timeout(Duration::from_millis(200)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                drop(external);
                entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                join.join().unwrap();
            },
        );
    }

    #[test]
    fn h05_normal_guard_excludes_other_thread_external_writer_until_drop() {
        isolated(
            "h05_normal_guard_excludes_other_thread_external_writer_until_drop",
            || {
                let normal = acquire_progress_write().unwrap();
                let (started_tx, started_rx) = mpsc::channel();
                let (entered_tx, entered_rx) = mpsc::channel();
                let join = thread::spawn(move || {
                    started_tx.send(()).unwrap();
                    let _external = acquire_external_export().unwrap();
                    entered_tx.send(()).unwrap();
                });
                started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                assert_eq!(
                    entered_rx.recv_timeout(Duration::from_millis(200)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                drop(normal);
                entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                join.join().unwrap();
            },
        );
    }

    #[test]
    fn h04_legacy_atomic_write_remains_gate_free_under_both_guards() {
        isolated(
            "h04_legacy_atomic_write_remains_gate_free_under_both_guards",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let normal = acquire_progress_write().unwrap();
                atomic_write(&outside.join("normal.txt"), PAYLOAD).unwrap();
                drop(normal);
                let external = acquire_external_export().unwrap();
                atomic_write(&outside.join("external.txt"), PAYLOAD).unwrap();
                drop(external);
                assert_eq!(fs::read(outside.join("normal.txt")).unwrap(), PAYLOAD);
                assert_eq!(fs::read(outside.join("external.txt")).unwrap(), PAYLOAD);
                assert_eq!(
                    fs::read(root.join("progress.json")).unwrap(),
                    b"protected exact bytes"
                );
            },
        );
    }

    #[test]
    fn h06_prepare_is_read_only_and_typed_initial_refusals_are_distinct() {
        isolated(
            "h06_prepare_is_read_only_and_typed_initial_refusals_are_distinct",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let before = tree(&temp.root);
                let guard = acquire_external_export().unwrap();
                assert!(matches!(
                    prepare_external_destination(
                        &root,
                        &root.join("new"),
                        ExternalDestinationKind::File,
                        &guard
                    ),
                    Err(ExternalDestinationError::ProtectedRoot)
                ));
                assert!(matches!(
                    prepare_external_destination(
                        &root,
                        &outside.join("NUL.txt"),
                        ExternalDestinationKind::File,
                        &guard
                    ),
                    Err(ExternalDestinationError::UnsafePath)
                ));
                assert!(matches!(
                    prepare_external_destination(
                        &root,
                        &outside,
                        ExternalDestinationKind::Directory,
                        &guard
                    ),
                    Err(ExternalDestinationError::AlreadyExists)
                ));
                let checked = prepare_external_destination(
                    &root,
                    &outside.join("new.txt"),
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                assert!(recheck_external_destination(&checked).is_ok());
                assert_eq!(tree(&temp.root), before);
            },
        );
    }

    fn changed_file(which: &str) {
        let temp = Temp::new();
        let (mut root, outside) = paths(&temp);
        let dest = outside.join("target.txt");
        let present = matches!(
            which,
            "leaf_replace" | "leaf_disappear" | "hardlink_add" | "leaf_becomes_directory"
        );
        if present {
            fs::write(&dest, b"old destination").unwrap();
        }
        if which == "root_appears" {
            root = temp.root.join("planned");
        }
        if which == "planned_ancestor_appears" {
            root = temp.root.join("planned/deeper");
        }
        let guard = acquire_external_export().unwrap();
        let checked =
            prepare_external_destination(&root, &dest, ExternalDestinationKind::File, &guard)
                .unwrap();
        match which {
            "parent_replace" => {
                fs::rename(&outside, temp.root.join("parked-parent")).unwrap();
                fs::create_dir(&outside).unwrap();
            }
            "leaf_replace" => {
                fs::rename(&dest, outside.join("old-leaf")).unwrap();
                fs::write(&dest, b"replacement by fixture").unwrap();
            }
            "leaf_disappear" => {
                fs::rename(&dest, outside.join("old-leaf")).unwrap();
            }
            "leaf_appears" => {
                fs::write(&dest, b"created by fixture").unwrap();
            }
            "hardlink_add" => {
                fs::hard_link(&dest, outside.join("alias")).unwrap();
            }
            "leaf_becomes_directory" => {
                fs::rename(&dest, outside.join("old-leaf")).unwrap();
                fs::create_dir(&dest).unwrap();
            }
            "root_appears" => fs::create_dir(&root).unwrap(),
            "planned_ancestor_appears" => fs::create_dir(root.parent().unwrap()).unwrap(),
            "root_moves" => {
                fs::rename(&root, temp.root.join("parked-root")).unwrap();
                fs::create_dir(&root).unwrap();
            }
            _ => unreachable!(),
        }
        let before = tree(&temp.root); // Fixture mutations are the new baseline.
        assert!(
            matches!(
                recheck_external_destination(&checked),
                Err(ExternalDestinationError::Changed)
            ),
            "expected Changed after {which}"
        );
        assert!(publish_external_file(&checked, PAYLOAD, &outside.join("fixed-temp")).is_err());
        assert_eq!(
            tree(&temp.root),
            before,
            "export changed fixture after {which}"
        );
        drop(checked);
        drop(guard);
        if matches!(
            which,
            "leaf_replace"
                | "leaf_disappear"
                | "leaf_appears"
                | "parent_replace"
                | "root_appears"
                | "planned_ancestor_appears"
                | "root_moves"
        ) {
            write_external_file(&root, &dest, PAYLOAD).unwrap();
            assert_eq!(
                fs::read(&dest).unwrap(),
                PAYLOAD,
                "a new explicit operation may accept the new safe identity"
            );
        }
    }
    #[test]
    fn h06_file_parent_replaced_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_file_parent_replaced_is_changed_and_retry_is_fresh",
            || {
                changed_file("parent_replace");
            },
        );
    }
    #[test]
    fn h06_file_leaf_replaced_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_file_leaf_replaced_is_changed_and_retry_is_fresh",
            || {
                changed_file("leaf_replace");
            },
        );
    }
    #[test]
    fn h06_file_leaf_disappeared_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_file_leaf_disappeared_is_changed_and_retry_is_fresh",
            || {
                changed_file("leaf_disappear");
            },
        );
    }
    #[test]
    fn h06_file_absent_leaf_created_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_file_absent_leaf_created_is_changed_and_retry_is_fresh",
            || {
                changed_file("leaf_appears");
            },
        );
    }
    #[test]
    fn h06_file_hardlink_added_is_changed() {
        isolated("h06_file_hardlink_added_is_changed", || {
            changed_file("hardlink_add");
        });
    }
    #[test]
    fn h06_file_leaf_became_directory_is_changed() {
        isolated("h06_file_leaf_became_directory_is_changed", || {
            changed_file("leaf_becomes_directory");
        });
    }
    #[test]
    fn h06_planned_root_appeared_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_planned_root_appeared_is_changed_and_retry_is_fresh",
            || {
                changed_file("root_appears");
            },
        );
    }
    #[test]
    fn h06_planned_ancestor_appeared_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_planned_ancestor_appeared_is_changed_and_retry_is_fresh",
            || {
                changed_file("planned_ancestor_appears");
            },
        );
    }
    #[test]
    fn h06_existing_root_replaced_is_changed_and_retry_is_fresh() {
        isolated(
            "h06_existing_root_replaced_is_changed_and_retry_is_fresh",
            || {
                changed_file("root_moves");
            },
        );
    }

    fn changed_directory(which: &str) {
        let temp = Temp::new();
        let (mut root, outside) = paths(&temp);
        let dest = outside.join("bundle");
        if which == "root_appears" {
            root = temp.root.join("planned");
        }
        let guard = acquire_external_export().unwrap();
        let checked =
            prepare_external_destination(&root, &dest, ExternalDestinationKind::Directory, &guard)
                .unwrap();
        match which {
            "parent_replace" => {
                fs::rename(&outside, temp.root.join("parked-parent")).unwrap();
                fs::create_dir(&outside).unwrap();
            }
            "leaf_appears" => {
                fs::create_dir(&dest).unwrap();
                fs::write(dest.join("sentinel"), b"fixture bytes").unwrap();
            }
            "root_appears" => fs::create_dir(&root).unwrap(),
            _ => unreachable!(),
        }
        let before = tree(&temp.root);
        assert!(matches!(
            recheck_external_destination(&checked),
            Err(ExternalDestinationError::Changed)
        ));
        assert!(create_checked_external_directory(&checked).is_err());
        assert_eq!(tree(&temp.root), before);
    }
    #[test]
    fn h06_directory_parent_replaced_is_changed() {
        isolated("h06_directory_parent_replaced_is_changed", || {
            changed_directory("parent_replace");
        });
    }
    #[test]
    fn h06_directory_absent_leaf_created_is_changed() {
        isolated("h06_directory_absent_leaf_created_is_changed", || {
            changed_directory("leaf_appears");
        });
    }
    #[test]
    fn h06_directory_planned_root_appeared_is_changed() {
        isolated("h06_directory_planned_root_appeared_is_changed", || {
            changed_directory("root_appears");
        });
    }

    #[test]
    fn h06_real_identity_denial_is_not_absence_when_fixture_is_available() {
        isolated(
            "h06_real_identity_denial_is_not_absence_when_fixture_is_available",
            || {
                #[repr(C)]
                #[derive(Debug, PartialEq, Eq)]
                struct Identity {
                    volume: u64,
                    id: [u8; 16],
                }
                #[repr(C)]
                struct Disposition {
                    delete_file: u8,
                }
                const _: () = assert!(std::mem::size_of::<Identity>() == 24);
                const _: () = assert!(std::mem::align_of::<Identity>() == 8);
                const _: () = assert!(std::mem::size_of::<Disposition>() == 1);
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
                fn open_attributes(path: &Path) -> std::io::Result<File> {
                    OpenOptions::new()
                        .access_mode(0x80)
                        .share_mode(7)
                        .custom_flags(0x0020_0000)
                        .open(path)
                }
                fn probe(path: &Path) -> std::io::Result<Identity> {
                    let file = open_attributes(path)?;
                    let mut id = Identity {
                        volume: 0,
                        id: [0; 16],
                    };
                    // SAFETY: FileIdInfo is class 18; repr(C) storage is 24 bytes with 8-byte alignment.
                    let ok = unsafe {
                        GetFileInformationByHandleEx(
                            file.as_raw_handle(),
                            18,
                            (&mut id as *mut Identity).cast(),
                            std::mem::size_of::<Identity>() as u32,
                        )
                    };
                    if ok == 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(id)
                    }
                }
                struct PendingDeletion {
                    file: File,
                    active: bool,
                }
                impl PendingDeletion {
                    fn set(&self, pending: bool) -> std::io::Result<()> {
                        let mut info = Disposition {
                            delete_file: u8::from(pending),
                        };
                        // SAFETY: live DELETE handle; FileDispositionInfo is class 4,
                        // with one-byte BOOLEAN storage that outlives this call.
                        let ok = unsafe {
                            SetFileInformationByHandle(
                                self.file.as_raw_handle(),
                                4,
                                (&mut info as *mut Disposition).cast(),
                                std::mem::size_of::<Disposition>() as u32,
                            )
                        };
                        if ok == 0 {
                            Err(std::io::Error::last_os_error())
                        } else {
                            Ok(())
                        }
                    }
                    fn new(path: &Path) -> std::io::Result<Self> {
                        let file = OpenOptions::new()
                            .access_mode(0x0001_0000) // DELETE, without DELETE_ON_CLOSE.
                            .share_mode(7)
                            .open(path)?;
                        let mut pending = Self {
                            file,
                            active: false,
                        };
                        pending.set(true)?;
                        pending.active = true;
                        Ok(pending)
                    }
                    fn restore(&mut self) -> std::io::Result<()> {
                        if self.active {
                            self.set(false)?;
                            self.active = false;
                            eprintln!(
                                "WW5_H_IDENTITY_RESTORED:DeleteFile=FALSE before handle close"
                            );
                        }
                        Ok(())
                    }
                }
                impl Drop for PendingDeletion {
                    fn drop(&mut self) {
                        if let Err(error) = self.restore() {
                            eprintln!("FIXTURE_FAILURE:h06 pending deletion restoration:{error}");
                            // A previous panic already fails the test; avoid a double panic.
                            if !std::thread::panicking() {
                                panic!("FIXTURE_FAILURE: pending deletion restoration failed");
                            }
                        }
                    }
                }
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let dest = outside.join("target.txt");
                fs::write(&dest, b"preserved exact target").unwrap();
                let original_identity = probe(&dest)
                    .expect("FIXTURE_FAILURE: normal attributes/identity probe must succeed");
                let guard = acquire_external_export().unwrap();
                let checked = prepare_external_destination(
                    &root,
                    &dest,
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                let before = tree(&temp.root);
                let fixed_temp = outside.join("fixed-temp");
                let mut pending = PendingDeletion::new(&dest)
                    .expect("FIXTURE_FAILURE: reversible pending deletion must succeed");
                let denial = open_attributes(&dest)
                    .expect_err("FIXTURE_FAILURE: independent FILE_READ_ATTRIBUTES must fail");
                assert_eq!(denial.kind(), std::io::ErrorKind::PermissionDenied);
                assert_eq!(denial.raw_os_error(), Some(5));
                eprintln!("WW5_H_FIXTURE_CONFIRMED:h06_real_identity_denial:FILE_READ_ATTRIBUTES win32=5 PermissionDenied");
                let rechecked = recheck_external_destination(&checked);
                let published = publish_external_file(&checked, PAYLOAD, &fixed_temp);
                pending
                    .restore()
                    .expect("FIXTURE_FAILURE: clear pending deletion before handle close");
                drop(pending);
                eprintln!("WW5_H_IDENTITY_RESULTS:recheck={rechecked:?};publish={published:?}");
                assert!(matches!(
                    rechecked,
                    Err(ExternalDestinationError::Io
                        | ExternalDestinationError::IdentityUnavailable)
                ));
                assert!(published.is_err());
                assert_eq!(probe(&dest).unwrap(), original_identity);
                assert_eq!(fs::read(&dest).unwrap(), b"preserved exact target");
                assert_eq!(tree(&temp.root), before);
                assert_eq!(
                    fs::symlink_metadata(&fixed_temp).unwrap_err().kind(),
                    std::io::ErrorKind::NotFound
                );
                eprintln!(
                    "WW5_H_IDENTITY_UNCHANGED:identity/bytes/ledger matched;fixed-temp absent"
                );
                drop(checked);
                drop(guard);
                write_external_file(&root, &dest, PAYLOAD).unwrap();
                assert_eq!(fs::read(&dest).unwrap(), PAYLOAD);
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
                eprintln!("WW5_H_IDENTITY_RETRY:exact PAYLOAD;outside entries=1");
            },
        );
    }

    #[test]
    fn h07_fixed_temp_equal_to_planned_root_is_rejected_before_io() {
        isolated(
            "h07_fixed_temp_equal_to_planned_root_is_rejected_before_io",
            || {
                let temp = Temp::new();
                let (_, outside) = paths(&temp);
                let planned = outside.join("note.tmp-fixed");
                let dest = outside.join("note.txt");
                fs::write(&dest, b"existing destination").unwrap();
                let before = tree(&temp.root);
                let guard = acquire_external_export().unwrap();
                let checked = prepare_external_destination(
                    &planned,
                    &dest,
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                assert!(publish_external_file(&checked, PAYLOAD, &planned).is_err());
                assert_eq!(tree(&temp.root), before);
                assert!(!planned.exists());
            },
        );
    }
    #[test]
    fn h07_absent_destination_cannot_be_its_own_temp() {
        isolated("h07_absent_destination_cannot_be_its_own_temp", || {
            let temp = Temp::new();
            let (root, outside) = paths(&temp);
            let dest = outside.join("absent-destination.txt");
            assert!(matches!(
                fs::symlink_metadata(&dest),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ));
            let before = tree(&temp.root);
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            let guard = acquire_external_export().unwrap();
            let checked =
                prepare_external_destination(&root, &dest, ExternalDestinationKind::File, &guard)
                    .unwrap();
            assert_eq!(tree(&temp.root), before, "prepare must not create a temp");
            println!("WW5_H_TEMP1_PREPARED_ABSENT");
            assert!(publish_external_file(&checked, PAYLOAD, &dest).is_err());
            assert!(matches!(
                fs::symlink_metadata(&dest),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ));
            assert_eq!(tree(&temp.root), before);
            assert_eq!(
                fs::read_dir(&outside).unwrap().count(),
                0,
                "temp increment must be zero"
            );
            println!("WW5_H_TEMP1_REJECTED_UNCHANGED");
        });
    }
    #[test]
    fn h07_existing_temp_sentinel_is_not_deleted_or_replaced() {
        isolated(
            "h07_existing_temp_sentinel_is_not_deleted_or_replaced",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let dest = outside.join("note.txt");
                let fixed = outside.join("fixed-temp");
                fs::write(&dest, b"old destination").unwrap();
                fs::write(&fixed, b"existing temp sentinel").unwrap();
                let before = tree(&temp.root);
                let guard = acquire_external_export().unwrap();
                let checked = prepare_external_destination(
                    &root,
                    &dest,
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                assert!(publish_external_file(&checked, PAYLOAD, &fixed).is_err());
                assert_eq!(tree(&temp.root), before);
            },
        );
    }
    #[test]
    fn h07_normal_fixed_temp_publishes_exact_bytes_and_disappears() {
        isolated(
            "h07_normal_fixed_temp_publishes_exact_bytes_and_disappears",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let dest = outside.join("note.txt");
                let fixed = outside.join("fixed-temp");
                fs::write(&dest, b"old destination").unwrap();
                let protected = tree(&root);
                let guard = acquire_external_export().unwrap();
                let checked = prepare_external_destination(
                    &root,
                    &dest,
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                publish_external_file(&checked, PAYLOAD, &fixed).unwrap();
                assert_eq!(fs::read(&dest).unwrap(), PAYLOAD);
                assert!(!fixed.exists());
                assert_eq!(tree(&root), protected);
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
            },
        );
    }
    #[test]
    fn h07_wrong_parent_or_protected_temp_is_rejected_before_io() {
        isolated(
            "h07_wrong_parent_or_protected_temp_is_rejected_before_io",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let dest = outside.join("note.txt");
                let guard = acquire_external_export().unwrap();
                let checked = prepare_external_destination(
                    &root,
                    &dest,
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                for fixed in [temp.root.join("wrong-parent"), root.join("new-temp")] {
                    let before = tree(&temp.root);
                    assert!(publish_external_file(&checked, PAYLOAD, &fixed).is_err());
                    assert_eq!(tree(&temp.root), before);
                }
            },
        );
    }
    #[test]
    fn h07_final_operation_requires_matching_file_or_directory_mode() {
        isolated(
            "h07_final_operation_requires_matching_file_or_directory_mode",
            || {
                let temp = Temp::new();
                let (root, outside) = paths(&temp);
                let guard = acquire_external_export().unwrap();
                let file = prepare_external_destination(
                    &root,
                    &outside.join("file"),
                    ExternalDestinationKind::File,
                    &guard,
                )
                .unwrap();
                let dir = prepare_external_destination(
                    &root,
                    &outside.join("directory"),
                    ExternalDestinationKind::Directory,
                    &guard,
                )
                .unwrap();
                let before = tree(&temp.root);
                assert!(create_checked_external_directory(&file).is_err());
                assert!(publish_external_file(&dir, PAYLOAD, &outside.join("fixed-temp")).is_err());
                assert_eq!(tree(&temp.root), before);
                let created = create_checked_external_directory(&dir).unwrap();
                assert!(created.is_absolute());
                assert!(created.is_dir());
            },
        );
    }
}

// I3-E-D / AH-AC16 independent destination and preservation tests.
// Filesystem cases use isolated processes and synthetic data.
#[cfg(all(test, windows))]
mod i3_ed_tests {
    use super::*;
    use crate::store::i2_gate_tests::Temp;
    use std::{
        collections::BTreeMap,
        ffi::c_void,
        io,
        os::windows::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
            process::CommandExt,
        },
        process::{Command, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    pub(super) const PAYLOAD: &[u8] = b"independent export bytes\x00\xff\n";
    const CHILD: &str = "WW5_I3_ED_AUTHOR_CHILD";

    pub(super) fn isolated(exact: &str, body: impl FnOnce()) {
        use std::io::Read;

        if std::env::var(CHILD).as_deref() == Ok(exact) {
            body();
            println!("I3_ED_CHILD_OK:{exact}");
            return;
        }
        let temp = Temp::new();
        fs::create_dir(temp.root.join("temp")).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([exact, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, exact)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .env("LOCALAPPDATA", temp.root.join("local"))
            .env("TEMP", temp.root.join("temp"))
            .env("TMP", temp.root.join("temp"))
            .creation_flags(0x08000000)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut stdout_pipe = child.stdout.take().unwrap();
        let mut stderr_pipe = child.stderr.take().unwrap();
        // Drain both pipes while the child is running so progress output cannot
        // block the child before it exits or the timeout monitor can reap it.
        let stdout_reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout_pipe.read_to_end(&mut bytes);
            (result, bytes)
        });
        let stderr_reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stderr_pipe.read_to_end(&mut bytes);
            (result, bytes)
        });
        let mut timed_out = false;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                timed_out = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let status = child.wait().unwrap();
        let stdout_result = stdout_reader.join();
        let stderr_result = stderr_reader.join();
        let (stdout_read, stdout_bytes) = stdout_result.expect("stdout reader panicked");
        let (stderr_read, stderr_bytes) = stderr_result.expect("stderr reader panicked");
        let stdout = String::from_utf8_lossy(&stdout_bytes);
        eprintln!("{stdout}\n{}", String::from_utf8_lossy(&stderr_bytes));
        stdout_read.expect("FIXTURE_FAILURE: child stdout read failed");
        stderr_read.expect("FIXTURE_FAILURE: child stderr read failed");
        assert!(
            !timed_out,
            "FIXTURE_FAILURE: isolated test timed out, killed/reaped"
        );
        assert!(status.success(), "child test failed: {exact}");
        assert!(stdout.contains("running 1 test") && stdout.contains("1 passed; 0 failed"));
        assert!(stdout.contains(&format!("I3_ED_CHILD_OK:{exact}")));
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Identity {
        pub(super) volume: u64,
        pub(super) id: [u8; 16],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut c_void,
            class: i32,
            buffer: *mut c_void,
            length: u32,
        ) -> i32;
    }
    // Independent FileIdInfo query: never calls the production fingerprint helper.
    pub(super) fn identity(path: &Path) -> Identity {
        let file = OpenOptions::new()
            .access_mode(0x80)
            .share_mode(7)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(path)
            .unwrap_or_else(|e| panic!("FIXTURE_FAILURE: identity open {path:?}: {e}"));
        let mut id = Identity {
            volume: 0,
            id: [0; 16],
        };
        assert_eq!(std::mem::size_of::<Identity>(), 24);
        assert_eq!(std::mem::align_of::<Identity>(), 8);
        // SAFETY: live handle and initialized 24-byte, 8-aligned FileIdInfo buffer.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                18,
                (&mut id as *mut Identity).cast(),
                24,
            )
        };
        assert_ne!(
            ok,
            0,
            "FIXTURE_FAILURE: FileIdInfo: {}",
            io::Error::last_os_error()
        );
        id
    }
    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct Entry {
        identity: Identity,
        kind: u8,
        bytes: Vec<u8>,
    }
    pub(super) type Ledger = BTreeMap<PathBuf, Entry>;
    pub(super) fn ledger(base: &Path) -> Ledger {
        fn visit(base: &Path, path: &Path, output: &mut Ledger) {
            let meta = fs::symlink_metadata(path).unwrap();
            let reparse = meta.file_attributes() & 0x400 != 0;
            let kind = if reparse {
                2
            } else if meta.is_dir() {
                1
            } else {
                0
            };
            output.insert(
                path.strip_prefix(base).unwrap().to_owned(),
                Entry {
                    identity: identity(path),
                    kind,
                    bytes: if kind == 0 {
                        fs::read(path).unwrap()
                    } else if kind == 2 {
                        fs::read_link(path)
                            .unwrap()
                            .as_os_str()
                            .encode_wide()
                            .flat_map(u16::to_le_bytes)
                            .collect()
                    } else {
                        Vec::new()
                    },
                },
            );
            if kind == 1 {
                for entry in fs::read_dir(path).unwrap() {
                    visit(base, &entry.unwrap().path(), output);
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(base, base, &mut result);
        result
    }
    pub(super) fn paths(temp: &Temp) -> (PathBuf, PathBuf, PathBuf) {
        let root = temp.root.join("host");
        let parent = temp.root.join("external");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&parent).unwrap();
        for name in [
            "progress.json",
            "custom.tsv",
            "pending-material-commit.json",
            "recording",
        ] {
            fs::write(root.join(name), format!("synthetic preserved {name}\n")).unwrap();
        }
        let dest = parent.join("backup");
        (root, parent, dest)
    }
    fn fault() -> io::Error {
        io::Error::other("I3-ED synthetic observer failure")
    }

    pub(super) fn plain_contents(path: &Path) -> BTreeMap<PathBuf, (u8, Vec<u8>)> {
        ledger(path)
            .into_iter()
            .map(|(name, entry)| (name, (entry.kind, entry.bytes)))
            .collect()
    }

    pub(super) fn copy_plain_directory(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            assert_eq!(
                meta.file_attributes() & 0x400,
                0,
                "FIXTURE_FAILURE: plain-copy input"
            );
            let dst = to.join(entry.file_name());
            if meta.is_dir() {
                copy_plain_directory(&entry.path(), &dst);
            } else {
                fs::copy(entry.path(), dst).unwrap();
            }
        }
    }

    fn make_leaf(output: &mut CreatedExternalDirectory<'_>, selected: &str) {
        if selected == "audio-history/assets" {
            output.create_child(Path::new("audio-history")).unwrap();
        }
        if !selected.is_empty() {
            output.create_child(Path::new(selected)).unwrap();
        }
    }

    fn restore_and_assert_revoked(
        output: &mut CreatedExternalDirectory<'_>,
        selected: &Path,
        parked: &Path,
        fixture: &Path,
    ) {
        let original = identity(parked);
        fs::rename(selected, selected.with_extension("replacement"))
            .expect("FIXTURE_FAILURE: move leaf replacement after operation");
        fs::rename(parked, selected).expect("FIXTURE_FAILURE: restore original leaf path");
        assert_eq!(identity(selected), original);
        let restored = ledger(fixture);
        assert!(
            output.recheck().is_err(),
            "invalid token must not revive after path restoration"
        );
        assert!(
            write_new_external_file_under_guard(output, Path::new("later-file"), PAYLOAD).is_err()
        );
        assert!(output.create_child(Path::new("later-child")).is_err());
        assert_eq!(ledger(fixture), restored);
    }

    // Replace an ordinary directory by a byte-identical ordinary directory.
    // All input is test-owned; links are forbidden here, not recursively followed.
    fn swap_directory(path: &Path) -> PathBuf {
        let parked = path.with_extension("parked");
        assert!(!parked.exists(), "FIXTURE_FAILURE: parked collision");
        let before = identity(path);
        let contents = plain_contents(path);
        fs::rename(path, &parked).expect("FIXTURE_FAILURE: swap rename");
        copy_plain_directory(&parked, path);
        assert_eq!(identity(&parked), before);
        assert_ne!(
            identity(path),
            before,
            "FIXTURE_FAILURE: replacement must be a different object"
        );
        assert_eq!(plain_contents(&parked), contents);
        assert_eq!(plain_contents(path), contents);
        eprintln!("I3_ED_R2_SWAP:target={path:?};parked={parked:?};rename_succeeded=true;parked_original_identity=true;replacement_different_identity=true;contents_equal=true");
        parked
    }

    #[test]
    fn ed01_normal_nested_export_readback_and_drop_preserve_source() {
        isolated(
            "store::i3_ed_tests::ed01_normal_nested_export_readback_and_drop_preserve_source",
            || {
                let temp = Temp::new();
                let (root, _, dest) = paths(&temp);
                let source = ledger(&root);
                let guard = acquire_external_export().unwrap();
                let planned = plan_new_external_directory(&root, &dest, &guard).unwrap();
                let _instantaneous_available = planned.available_bytes().unwrap();
                assert!(!dest.exists());
                let mut output = planned.create().unwrap();
                let root_id = identity(&dest);
                for dir in ["assets", "audio-history", "audio-history/assets"] {
                    output.create_child(Path::new(dir)).unwrap();
                }
                for leaf in [
                    "deck.json",
                    "assets/a.bin",
                    "audio-history/assets/object.bin",
                ] {
                    write_new_external_file_under_guard(&output, Path::new(leaf), PAYLOAD).unwrap();
                }
                let read = output
                    .with_checked_path(|path| {
                        assert!(path.is_absolute());
                        Ok(fs::read(path.join("audio-history/assets/object.bin")).unwrap())
                    })
                    .unwrap();
                assert_eq!(read, PAYLOAD);
                output.recheck().unwrap();
                assert_eq!(identity(&dest), root_id);
                let before_drop = ledger(&temp.root);
                drop(output);
                drop(guard);
                assert_eq!(
                    ledger(&temp.root),
                    before_drop,
                    "drop closes handles, no cleanup"
                );
                assert_eq!(ledger(&root), source);
                drop(acquire_progress_write().unwrap());
            },
        );
    }

    #[test]
    fn ed02_capacity_exact_u64_zero_and_query_error_leave_destination_absent() {
        isolated("store::i3_ed_tests::ed02_capacity_exact_u64_zero_and_query_error_leave_destination_absent", || {
            let temp = Temp::new(); let (root, parent, dest) = paths(&temp);
            let before = ledger(&temp.root);
            let guard = acquire_external_export().unwrap();
            let plan = plan_new_external_directory(&root, &dest, &guard).unwrap();
            for value in [0, 1, u32::MAX as u64 + 1, u64::MAX] {
                let mut calls = 0;
                assert_eq!(available_bytes_with(&plan, |path| {
                    calls += 1;
                    assert_eq!(identity(path), identity(&parent));
                    Ok(value)
                }).unwrap(), value);
                assert_eq!(calls, 1);
            }
            let mut calls = 0;
            assert!(available_bytes_with(&plan, |_| { calls += 1; Err(fault()) }).is_err());
            assert_eq!(calls, 1);
            assert_eq!(ledger(&temp.root), before);
        });
    }

    #[test]
    fn ed03_capacity_parent_swap_on_ok_and_error_invalidates_plan() {
        isolated(
            "store::i3_ed_tests::ed03_capacity_parent_swap_on_ok_and_error_invalidates_plan",
            || {
                let mut completed = 0;
                for fail in [false, true] {
                    eprintln!("I3_ED_R4_START:case=ed03;target=parent;stage=query;error={fail}");
                    let temp = Temp::new();
                    let (root, parent, dest) = paths(&temp);
                    let guard = acquire_external_export().unwrap();
                    let plan = plan_new_external_directory(&root, &dest, &guard).unwrap();
                    let mut injected = None;
                    let mut parked = None;
                    let mut calls = 0;
                    let result = available_bytes_with(&plan, |_| {
                        calls += 1;
                        parked = Some(swap_directory(&parent));
                        injected = Some(ledger(&temp.root));
                        if fail {
                            Err(fault())
                        } else {
                            Ok(u64::MAX)
                        }
                    });
                    assert_eq!(calls, 1);
                    assert!(result.is_err());
                    assert_eq!(ledger(&temp.root), injected.unwrap());
                    let parked = parked.unwrap();
                    let original = identity(&parked);
                    fs::rename(&parent, parent.with_extension("replacement"))
                        .expect("FIXTURE_FAILURE: move closed replacement parent");
                    fs::rename(parked, &parent)
                        .expect("FIXTURE_FAILURE: restore closed original parent");
                    assert_eq!(identity(&parent), original);
                    let restored = ledger(&temp.root);
                    assert!(plan.recheck().is_err());
                    assert!(plan.create().is_err());
                    assert_eq!(ledger(&temp.root), restored);
                    completed += 1;
                    eprintln!("I3_ED_R4_COMPLETE:case=ed03;target=parent;stage=query;error={fail};calls=1;ledger_unchanged=true;permanently_revoked=true");
                }
                assert_eq!(completed, 2);
                eprintln!("I3_ED_R4_MATRIX:case=ed03;completed={completed};expected=2");
            },
        );
    }

    #[test]
    fn ed04_protected_existing_alias_and_unobserved_parent_are_read_only_rejections() {
        isolated("store::i3_ed_tests::ed04_protected_existing_alias_and_unobserved_parent_are_read_only_rejections", || {
            let mut temp = Temp::new(); let (root, parent, dest) = paths(&temp);
            for dir in ["assets", "audio-history", "work"] { fs::create_dir(root.join(dir)).unwrap(); }
            let alias = temp.root.join("alias"); temp.junction(&alias, &root);
            let outside_alias = temp.root.join("outside-alias"); temp.junction(&outside_alias, &parent);
            fs::write(parent.join("existing-file"), b"sentinel").unwrap();
            fs::create_dir(&dest).unwrap(); fs::write(dest.join("sentinel"), b"keep").unwrap();
            let before = ledger(&temp.root); let guard = acquire_external_export().unwrap();
            for path in [root.clone(), root.join("new"), root.join("assets/new"),
                root.join("audio-history/new"), root.join("work/new"), alias.join("new"),
                outside_alias.join("new"), outside_alias.join("../safe"),
                dest.clone(), parent.join("existing-file"), parent.join("missing/new")] {
                assert!(plan_new_external_directory(&root, &path, &guard).is_err(), "{path:?}");
                assert_eq!(ledger(&temp.root), before);
            }
        });
    }

    #[test]
    fn ed05_invalid_relative_names_and_untracked_intermediates_never_write() {
        isolated("store::i3_ed_tests::ed05_invalid_relative_names_and_untracked_intermediates_never_write", || {
            let temp = Temp::new(); let (root, _, dest) = paths(&temp);
            let guard = acquire_external_export().unwrap();
            let mut output = plan_new_external_directory(&root, &dest, &guard).unwrap().create().unwrap();
            fs::create_dir(dest.join("untracked")).unwrap();
            let before = ledger(&temp.root);
            for relative in ["", ".", "..", "../escape", "C:\\escape", "\\escape", "a:stream",
                "CON", "NUL.txt", "trailing.", "trailing ", "unknown/leaf", "untracked/leaf", "x\0y"] {
                assert!(output.create_child(Path::new(relative)).is_err(), "child {relative:?}");
                assert!(write_new_external_file_under_guard(&output, Path::new(relative), PAYLOAD).is_err(), "file {relative:?}");
                assert_eq!(ledger(&temp.root), before);
            }
        });
    }

    #[test]
    fn ed06_existing_leaf_types_and_retry_never_replace_or_merge() {
        isolated(
            "store::i3_ed_tests::ed06_existing_leaf_types_and_retry_never_replace_or_merge",
            || {
                let mut temp = Temp::new();
                let (root, parent, dest) = paths(&temp);
                let target = parent.join("target");
                fs::create_dir(&target).unwrap();
                fs::write(target.join("sentinel"), b"target bytes").unwrap();
                let guard = acquire_external_export().unwrap();
                let mut output = plan_new_external_directory(&root, &dest, &guard)
                    .unwrap()
                    .create()
                    .unwrap();
                fs::write(dest.join("file"), b"existing").unwrap();
                fs::hard_link(dest.join("file"), dest.join("hardlink")).unwrap();
                output.create_child(Path::new("directory")).unwrap();
                fs::write(dest.join("directory/sentinel"), b"existing child").unwrap();
                temp.junction(&dest.join("junction"), &target);
                let before = ledger(&temp.root);
                for leaf in ["file", "hardlink", "directory", "junction"] {
                    assert!(
                        write_new_external_file_under_guard(&output, Path::new(leaf), PAYLOAD)
                            .is_err()
                    );
                    assert!(output.create_child(Path::new(leaf)).is_err());
                    assert_eq!(ledger(&temp.root), before);
                }
                drop(output);
                assert!(plan_new_external_directory(&root, &dest, &guard).is_err());
                assert_eq!(ledger(&temp.root), before);
            },
        );
    }

    #[test]
    fn ed07_root_create_invasion_before_and_swap_after_are_not_adopted() {
        isolated(
            "store::i3_ed_tests::ed07_root_create_invasion_before_and_swap_after_are_not_adopted",
            || {
                for mode in ["file", "directory", "junction", "after-swap"] {
                    let mut temp = Temp::new();
                    let (root, parent, dest) = paths(&temp);
                    let target = parent.join("target");
                    fs::create_dir(&target).unwrap();
                    fs::write(target.join("sentinel"), b"keep target").unwrap();
                    let guard = acquire_external_export().unwrap();
                    let plan = plan_new_external_directory(&root, &dest, &guard).unwrap();
                    let mut injected = None;
                    let mut seen = Vec::new();
                    let trigger = if mode == "after-swap" {
                        ExternalIoPoint::AfterDirectoryCreate
                    } else {
                        ExternalIoPoint::BeforeDirectoryCreate
                    };
                    let result = create_external_directory_with(plan, &mut |point, _| {
                        seen.push(point);
                        if point == trigger {
                            match mode {
                                "file" => fs::write(&dest, b"invader").unwrap(),
                                "directory" => {
                                    fs::create_dir(&dest).unwrap();
                                    fs::write(dest.join("sentinel"), b"invader").unwrap();
                                }
                                "junction" => temp.junction(&dest, &target),
                                "after-swap" => {
                                    swap_directory(&dest);
                                }
                                _ => unreachable!(),
                            }
                            injected = Some(ledger(&temp.root));
                        }
                        Ok(())
                    });
                    assert!(result.is_err(), "must not adopt {mode}");
                    assert_eq!(seen.iter().filter(|p| **p == trigger).count(), 1);
                    assert_eq!(ledger(&temp.root), injected.expect("fixture must execute"));
                }
            },
        );
    }

    #[test]
    fn ed08_child_create_swap_after_handle_return_is_rejected_and_preserved() {
        isolated("store::i3_ed_tests::ed08_child_create_swap_after_handle_return_is_rejected_and_preserved", || {
            let temp = Temp::new(); let (root, _, dest) = paths(&temp);
            let guard = acquire_external_export().unwrap();
            let mut output = plan_new_external_directory(&root, &dest, &guard).unwrap().create().unwrap();
            let mut injected = None; let mut calls = 0;
            assert!(create_external_child_with(&mut output, Path::new("assets"), &mut |point, _| {
                if point == ExternalIoPoint::AfterDirectoryCreate {
                    calls += 1; swap_directory(&dest.join("assets")); injected = Some(ledger(&temp.root));
                }
                Ok(())
            }).is_err());
            assert_eq!(calls, 1);
            assert!(output.create_child(Path::new("more")).is_err());
            assert!(write_new_external_file_under_guard(&output, Path::new("later"), PAYLOAD).is_err());
            assert_eq!(ledger(&temp.root), injected.unwrap());
        });
    }

    #[test]
    fn ed09_root_parent_and_each_child_swap_stop_write_sync_and_rename() {
        isolated(
            "store::i3_ed_tests::ed09_root_parent_and_each_child_swap_stop_write_sync_and_rename",
            || {
                // Parent/root physical moves are covered before descendants open (ed03/21/23).
                let mut completed = 0;
                for selected in ["assets", "audio-history", "audio-history/assets"] {
                    for trigger in [
                        ExternalIoPoint::BeforeWrite,
                        ExternalIoPoint::BeforeSync,
                        ExternalIoPoint::BeforeRename,
                    ] {
                        for fail in [false, true] {
                            eprintln!("I3_ED_R4_START:case=ed09;target={selected};stage={trigger:?};error={fail}");
                            let temp = Temp::new();
                            let (root, _, dest) = paths(&temp);
                            let guard = acquire_external_export().unwrap();
                            let mut output = plan_new_external_directory(&root, &dest, &guard)
                                .unwrap()
                                .create()
                                .unwrap();
                            make_leaf(&mut output, selected);
                            let active = if selected == "assets" {
                                output.create_child(Path::new("audio-history")).unwrap();
                                "audio-history/blob"
                            } else {
                                output.create_child(Path::new("assets")).unwrap();
                                "assets/blob"
                            };
                            let target = dest.join(selected);
                            fs::write(target.join("closed-sentinel"), PAYLOAD).unwrap();
                            let source = ledger(&root);
                            let mut parked = None;
                            let mut injected = None;
                            let mut calls = 0;
                            let result = write_new_external_file_with(
                                &output,
                                Path::new(active),
                                PAYLOAD,
                                &mut |point, _| {
                                    if point == trigger {
                                        calls += 1;
                                        parked = Some(swap_directory(&target));
                                        injected = Some(ledger(&temp.root));
                                        if fail {
                                            return Err(fault());
                                        }
                                    }
                                    Ok(())
                                },
                            );
                            assert_eq!(calls, 1);
                            assert!(result.is_err());
                            assert_eq!(ledger(&temp.root), injected.expect("swap must execute"));
                            assert_eq!(ledger(&root), source);
                            restore_and_assert_revoked(
                                &mut output,
                                &target,
                                &parked.unwrap(),
                                &temp.root,
                            );
                            completed += 1;
                            eprintln!("I3_ED_R4_COMPLETE:case=ed09;target={selected};stage={trigger:?};error={fail};calls=1;ledger_unchanged=true;permanently_revoked=true");
                        }
                    }
                }
                assert_eq!(completed, 18);
                eprintln!("I3_ED_R4_MATRIX:case=ed09;completed={completed};expected=18");
            },
        );
    }

    #[test]
    fn ed10_read_ok_and_error_both_recheck_and_permanently_revoke_swapped_token() {
        isolated("store::i3_ed_tests::ed10_read_ok_and_error_both_recheck_and_permanently_revoke_swapped_token", || {
            for fail in [false, true] {
                let temp = Temp::new(); let (root, _, dest) = paths(&temp);
                let guard = acquire_external_export().unwrap();
                let mut output = plan_new_external_directory(&root, &dest, &guard).unwrap().create().unwrap();
                fs::write(dest.join("sentinel"), PAYLOAD).unwrap();
                let mut parked = None; let mut injected = None;
                let result = output.with_checked_path(|_| {
                    parked = Some(swap_directory(&dest)); injected = Some(ledger(&temp.root));
                    if fail { Err("read sentinel error".to_owned()) } else { Ok(73) }
                });
                assert!(result.is_err()); assert_eq!(ledger(&temp.root), injected.unwrap());
                fs::rename(&dest, dest.with_extension("replacement")).unwrap();
                fs::rename(parked.unwrap(), &dest).unwrap();
                let restored = ledger(&temp.root);
                let mut called = false;
                assert!(output.with_checked_path(|_| { called = true; Ok(()) }).is_err());
                assert!(!called, "known-invalid token must reject before read");
                assert!(output.recheck().is_err());
                assert!(output.create_child(Path::new("later")).is_err());
                assert!(write_new_external_file_under_guard(&output, Path::new("later"), PAYLOAD).is_err());
                assert_eq!(ledger(&temp.root), restored);
            }
        });
    }

    #[test]
    fn ed11_temp_and_final_leaf_invasion_preserve_intruder_and_temp() {
        isolated(
            "store::i3_ed_tests::ed11_temp_and_final_leaf_invasion_preserve_intruder_and_temp",
            || {
                for trigger in [
                    ExternalIoPoint::BeforeTempCreate,
                    ExternalIoPoint::BeforeRename,
                ] {
                    let temp = Temp::new();
                    let (root, _, dest) = paths(&temp);
                    let guard = acquire_external_export().unwrap();
                    let output = plan_new_external_directory(&root, &dest, &guard)
                        .unwrap()
                        .create()
                        .unwrap();
                    let mut injected = None;
                    let mut calls = 0;
                    assert!(write_new_external_file_with(
                        &output,
                        Path::new("final"),
                        PAYLOAD,
                        &mut |point, path| {
                            if point == trigger {
                                calls += 1;
                                let intrusion = if trigger == ExternalIoPoint::BeforeRename {
                                    dest.join("final")
                                } else {
                                    path.to_owned()
                                };
                                OpenOptions::new()
                                    .write(true)
                                    .create_new(true)
                                    .open(&intrusion)
                                    .unwrap()
                                    .write_all(b"intruder")
                                    .unwrap();
                                injected = Some(ledger(&temp.root));
                            }
                            Ok(())
                        }
                    )
                    .is_err());
                    assert_eq!(calls, 1);
                    assert_eq!(ledger(&temp.root), injected.unwrap());
                }
            },
        );
    }

    #[test]
    fn ed12_temp_identity_replacement_and_added_hardlink_stop_later_io() {
        isolated(
            "store::i3_ed_tests::ed12_temp_identity_replacement_and_added_hardlink_stop_later_io",
            || {
                for hardlink in [false, true] {
                    for trigger in [
                        ExternalIoPoint::AfterTempCreate,
                        ExternalIoPoint::BeforeWrite,
                        ExternalIoPoint::BeforeSync,
                        ExternalIoPoint::BeforeRename,
                    ] {
                        let temp = Temp::new();
                        let (root, _, dest) = paths(&temp);
                        let guard = acquire_external_export().unwrap();
                        let output = plan_new_external_directory(&root, &dest, &guard)
                            .unwrap()
                            .create()
                            .unwrap();
                        let mut temporary = None;
                        let mut injected = None;
                        let mut calls = 0;
                        let result = write_new_external_file_with(
                            &output,
                            Path::new("final"),
                            PAYLOAD,
                            &mut |point, path| {
                                if point == ExternalIoPoint::AfterTempCreate {
                                    temporary = Some(path.to_owned());
                                }
                                if point == trigger {
                                    calls += 1;
                                    let file = temporary
                                        .as_ref()
                                        .expect("temp stage must precede injection");
                                    if hardlink {
                                        fs::hard_link(file, dest.join("extra-link")).unwrap();
                                    } else {
                                        fs::rename(file, dest.join("parked-temp")).unwrap();
                                        fs::write(file, b"replacement temp").unwrap();
                                    }
                                    injected = Some(ledger(&temp.root));
                                }
                                Ok(())
                            },
                        );
                        assert_eq!(calls, 1);
                        assert!(result.is_err());
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        assert!(!dest.join("final").exists());
                    }
                }
            },
        );
    }

    #[test]
    fn ed13_each_write_fault_preserves_completed_effects_without_cleanup() {
        isolated(
            "store::i3_ed_tests::ed13_each_write_fault_preserves_completed_effects_without_cleanup",
            || {
                for trigger in [
                    ExternalIoPoint::BeforeTempCreate,
                    ExternalIoPoint::AfterTempCreate,
                    ExternalIoPoint::BeforeWrite,
                    ExternalIoPoint::AfterWrite,
                    ExternalIoPoint::BeforeSync,
                    ExternalIoPoint::AfterSync,
                    ExternalIoPoint::BeforeRename,
                    ExternalIoPoint::AfterRename,
                ] {
                    let temp = Temp::new();
                    let (root, _, dest) = paths(&temp);
                    let guard = acquire_external_export().unwrap();
                    let output = plan_new_external_directory(&root, &dest, &guard)
                        .unwrap()
                        .create()
                        .unwrap();
                    let mut injected = None;
                    let mut calls = 0;
                    assert!(write_new_external_file_with(
                        &output,
                        Path::new("final"),
                        PAYLOAD,
                        &mut |point, _| {
                            if point == trigger {
                                calls += 1;
                                injected = Some(ledger(&temp.root));
                                return Err(fault());
                            }
                            Ok(())
                        }
                    )
                    .is_err());
                    assert_eq!(calls, 1);
                    assert_eq!(ledger(&temp.root), injected.unwrap());
                    if trigger == ExternalIoPoint::AfterRename {
                        assert_eq!(fs::read(dest.join("final")).unwrap(), PAYLOAD);
                    } else {
                        assert!(!dest.join("final").exists());
                    }
                    let before_drop = ledger(&temp.root);
                    drop(output);
                    assert_eq!(ledger(&temp.root), before_drop);
                    assert!(plan_new_external_directory(&root, &dest, &guard).is_err());
                }
            },
        );
    }

    #[test]
    fn ed14_root_and_child_directory_faults_keep_created_objects() {
        isolated(
            "store::i3_ed_tests::ed14_root_and_child_directory_faults_keep_created_objects",
            || {
                for child in [false, true] {
                    for trigger in [
                        ExternalIoPoint::BeforeDirectoryCreate,
                        ExternalIoPoint::AfterDirectoryCreate,
                    ] {
                        let temp = Temp::new();
                        let (root, _, dest) = paths(&temp);
                        let guard = acquire_external_export().unwrap();
                        let plan = plan_new_external_directory(&root, &dest, &guard).unwrap();
                        let mut injected = None;
                        let mut calls = 0;
                        let mut observer = |point, _: &Path| {
                            if point == trigger {
                                calls += 1;
                                injected = Some(ledger(&temp.root));
                                return Err(fault());
                            }
                            Ok(())
                        };
                        if child {
                            let mut output = plan.create().unwrap();
                            assert!(create_external_child_with(
                                &mut output,
                                Path::new("child"),
                                &mut observer
                            )
                            .is_err());
                        } else {
                            assert!(create_external_directory_with(plan, &mut observer).is_err());
                        }
                        assert_eq!(calls, 1);
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        assert_eq!(
                            if child {
                                dest.join("child").exists()
                            } else {
                                dest.exists()
                            },
                            trigger == ExternalIoPoint::AfterDirectoryCreate
                        );
                    }
                }
            },
        );
    }

    #[test]
    fn ed15_write_block_export_keeps_block_and_legacy_replacement_contract() {
        isolated("store::i3_ed_tests::ed15_write_block_export_keeps_block_and_legacy_replacement_contract", || {
            let temp = Temp::new(); let (root, parent, dest) = paths(&temp);
            let source = ledger(&root); let normal = acquire_progress_write().unwrap(); normal.block_writes(); drop(normal);
            let guard = acquire_external_export().unwrap();
            let output = plan_new_external_directory(&root, &dest, &guard).unwrap().create().unwrap();
            write_new_external_file_under_guard(&output, Path::new("new"), PAYLOAD).unwrap();
            let legacy = parent.join("legacy"); fs::write(&legacy, b"old").unwrap();
            write_external_file_under_guard(&root, &legacy, PAYLOAD, &guard).unwrap();
            assert_eq!(fs::read(legacy).unwrap(), PAYLOAD);
            assert!(matches!(acquire_progress_write(), Err(ProgressGateError::Reentrant)));
            assert!(matches!(acquire_external_export(), Err(ProgressGateError::Reentrant)));
            drop(output); drop(guard);
            assert!(matches!(acquire_progress_write(), Err(ProgressGateError::WriteBlocked)));
            assert_eq!(ledger(&root), source);
        });
    }

    #[test]
    fn ed16_export_token_lifetime_excludes_normal_writer_until_guard_drop() {
        isolated("store::i3_ed_tests::ed16_export_token_lifetime_excludes_normal_writer_until_guard_drop", || {
            let temp = Temp::new(); let (root, _, dest) = paths(&temp);
            let guard = acquire_external_export().unwrap();
            let output = plan_new_external_directory(&root, &dest, &guard).unwrap().create().unwrap();
            let (started_tx, started_rx) = mpsc::channel(); let (entered_tx, entered_rx) = mpsc::channel();
            let worker = thread::spawn(move || { started_tx.send(()).unwrap(); let _normal = acquire_progress_write().unwrap(); entered_tx.send(()).unwrap(); });
            started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(entered_rx.recv_timeout(Duration::from_millis(200)), Err(mpsc::RecvTimeoutError::Timeout));
            write_new_external_file_under_guard(&output, Path::new("new"), PAYLOAD).unwrap();
            drop(output);
            assert_eq!(entered_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
            drop(guard); entered_rx.recv_timeout(Duration::from_secs(3)).unwrap(); worker.join().unwrap();
        });
    }

    #[test]
    fn ed17_poison_refuses_export_and_normal_gate_without_source_mutation() {
        isolated("store::i3_ed_tests::ed17_poison_refuses_export_and_normal_gate_without_source_mutation", || {
            let temp = Temp::new(); let (root, _, dest) = paths(&temp); let before = ledger(&temp.root);
            assert!(std::panic::catch_unwind(|| { let _guard = acquire_external_export().unwrap(); panic!("isolated poison"); }).is_err());
            assert!(matches!(acquire_external_export(), Err(ProgressGateError::Poisoned)));
            assert!(matches!(acquire_progress_write(), Err(ProgressGateError::Poisoned)));
            assert!(create_external_directory(&root, &dest).is_err());
            assert_eq!(ledger(&temp.root), before);
        });
    }

    #[test]
    fn ed19_read_callback_rechecks_each_tracked_child_on_ok_and_error() {
        isolated(
            "store::i3_ed_tests::ed19_read_callback_rechecks_each_tracked_child_on_ok_and_error",
            || {
                let mut completed = 0;
                for selected in ["assets", "audio-history", "audio-history/assets"] {
                    for fail in [false, true] {
                        eprintln!(
                            "I3_ED_R4_START:case=ed19;target={selected};stage=read;error={fail}"
                        );
                        let temp = Temp::new();
                        let (root, _, dest) = paths(&temp);
                        let guard = acquire_external_export().unwrap();
                        let mut output = plan_new_external_directory(&root, &dest, &guard)
                            .unwrap()
                            .create()
                            .unwrap();
                        make_leaf(&mut output, selected);
                        let target = dest.join(selected);
                        fs::write(target.join("closed-sentinel"), PAYLOAD).unwrap();
                        let mut injected = None;
                        let mut parked = None;
                        let mut calls = 0;
                        let result = output.with_checked_path(|_| {
                            calls += 1;
                            parked = Some(swap_directory(&target));
                            injected = Some(ledger(&temp.root));
                            if fail {
                                Err("reader error".to_owned())
                            } else {
                                Ok(91)
                            }
                        });
                        assert_eq!(calls, 1);
                        assert!(result.is_err());
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        restore_and_assert_revoked(
                            &mut output,
                            &target,
                            &parked.unwrap(),
                            &temp.root,
                        );
                        completed += 1;
                        eprintln!("I3_ED_R4_COMPLETE:case=ed19;target={selected};stage=read;error={fail};calls=1;ledger_unchanged=true;permanently_revoked=true");
                    }
                }
                assert_eq!(completed, 6);
                eprintln!("I3_ED_R4_MATRIX:case=ed19;completed={completed};expected=6");
            },
        );
    }

    #[test]
    fn ed20_error_observer_still_rechecks_and_revokes_even_after_path_is_restored() {
        isolated("store::i3_ed_tests::ed20_error_observer_still_rechecks_and_revokes_even_after_path_is_restored", || {
            let mut completed = 0;
            for trigger in [ExternalIoPoint::BeforeTempCreate, ExternalIoPoint::AfterTempCreate,
                ExternalIoPoint::BeforeWrite, ExternalIoPoint::AfterWrite, ExternalIoPoint::BeforeSync,
                ExternalIoPoint::AfterSync, ExternalIoPoint::BeforeRename, ExternalIoPoint::AfterRename] {
                for fail in [false, true] {
                    eprintln!("I3_ED_R4_START:case=ed20;target=assets;stage={trigger:?};error={fail}");
                    let temp = Temp::new(); let (root, _, dest) = paths(&temp);
                    let guard = acquire_external_export().unwrap();
                    let mut output = plan_new_external_directory(&root, &dest, &guard).unwrap().create().unwrap();
                    output.create_child(Path::new("assets")).unwrap();
                    let target = dest.join("assets");
                    fs::write(target.join("closed-sentinel"), PAYLOAD).unwrap();
                    let mut parked = None; let mut injected = None; let mut calls = 0;
                    let result = write_new_external_file_with(&output, Path::new("final"), PAYLOAD, &mut |point, _| {
                        if point == trigger {
                            calls += 1; parked = Some(swap_directory(&target));
                            injected = Some(ledger(&temp.root));
                            if fail { return Err(fault()); }
                        }
                        Ok(())
                    });
                    assert_eq!(calls, 1); assert!(result.is_err());
                    assert_eq!(ledger(&temp.root), injected.expect("injection reached"));
                    if trigger == ExternalIoPoint::AfterRename {
                        assert_eq!(fs::read(dest.join("final")).unwrap(), PAYLOAD, "after-rename requires a real completed publish");
                    }
                    restore_and_assert_revoked(&mut output, &target, &parked.unwrap(), &temp.root);
                    completed += 1;
                    eprintln!("I3_ED_R4_COMPLETE:case=ed20;target=assets;stage={trigger:?};error={fail};calls=1;ledger_unchanged=true;permanently_revoked=true");
                }
            }
            assert_eq!(completed, 16);
            eprintln!("I3_ED_R4_MATRIX:case=ed20;completed={completed};expected=16");
        });
    }

    #[test]
    fn ed21_root_or_child_swap_before_next_child_prevents_creation() {
        isolated(
            "store::i3_ed_tests::ed21_root_or_child_swap_before_next_child_prevents_creation",
            || {
                let mut completed = 0;
                for selected in ["", "assets", "audio-history", "audio-history/assets"] {
                    for fail in [false, true] {
                        eprintln!("I3_ED_R4_START:case=ed21;target={selected:?};stage=BeforeDirectoryCreate;error={fail}");
                        let temp = Temp::new();
                        let (root, _, dest) = paths(&temp);
                        let guard = acquire_external_export().unwrap();
                        let mut output = plan_new_external_directory(&root, &dest, &guard)
                            .unwrap()
                            .create()
                            .unwrap();
                        make_leaf(&mut output, selected);
                        let target = if selected.is_empty() {
                            dest.clone()
                        } else {
                            dest.join(selected)
                        };
                        fs::write(target.join("closed-sentinel"), PAYLOAD).unwrap();
                        let mut parked = None;
                        let mut injected = None;
                        let mut calls = 0;
                        let result = create_external_child_with(
                            &mut output,
                            Path::new("later"),
                            &mut |point, _| {
                                if point == ExternalIoPoint::BeforeDirectoryCreate {
                                    calls += 1;
                                    parked = Some(swap_directory(&target));
                                    injected = Some(ledger(&temp.root));
                                    if fail {
                                        return Err(fault());
                                    }
                                }
                                Ok(())
                            },
                        );
                        assert_eq!(calls, 1);
                        assert!(result.is_err());
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        restore_and_assert_revoked(
                            &mut output,
                            &target,
                            &parked.unwrap(),
                            &temp.root,
                        );
                        completed += 1;
                        eprintln!("I3_ED_R4_COMPLETE:case=ed21;target={selected:?};stage=BeforeDirectoryCreate;error={fail};calls=1;ledger_unchanged=true;permanently_revoked=true");
                    }
                }
                assert_eq!(completed, 8);
                eprintln!("I3_ED_R4_MATRIX:case=ed21;completed={completed};expected=8");
            },
        );
    }

    #[test]
    fn ed22_source_root_swap_is_detected_by_planned_and_created_states() {
        isolated(
            "store::i3_ed_tests::ed22_source_root_swap_is_detected_by_planned_and_created_states",
            || {
                for created in [false, true] {
                    let temp = Temp::new();
                    let (root, _, dest) = paths(&temp);
                    let guard = acquire_external_export().unwrap();
                    let plan = plan_new_external_directory(&root, &dest, &guard).unwrap();
                    if created {
                        let output = plan.create().unwrap();
                        swap_directory(&root);
                        let injected = ledger(&temp.root);
                        assert!(output.recheck().is_err());
                        assert!(write_new_external_file_under_guard(
                            &output,
                            Path::new("later"),
                            PAYLOAD
                        )
                        .is_err());
                        assert_eq!(ledger(&temp.root), injected);
                    } else {
                        swap_directory(&root);
                        let injected = ledger(&temp.root);
                        let mut queried = false;
                        assert!(available_bytes_with(&plan, |_| {
                            queried = true;
                            Ok(1)
                        })
                        .is_err());
                        assert!(!queried);
                        assert!(plan.create().is_err());
                        assert_eq!(ledger(&temp.root), injected);
                    }
                }
            },
        );
    }

    #[test]
    fn ed23_root_swap_before_descendants_on_ok_and_error() {
        isolated(
            "store::i3_ed_tests::ed23_root_swap_before_descendants_on_ok_and_error",
            || {
                let mut completed = 0;
                for trigger in [
                    ExternalIoPoint::AfterDirectoryCreate,
                    ExternalIoPoint::BeforeTempCreate,
                ] {
                    for fail in [false, true] {
                        eprintln!(
                            "I3_ED_R4_START:case=ed23;target=root;stage={trigger:?};error={fail}"
                        );
                        let temp = Temp::new();
                        let (root, _, dest) = paths(&temp);
                        let guard = acquire_external_export().unwrap();
                        let plan = plan_new_external_directory(&root, &dest, &guard).unwrap();
                        let mut parked = None;
                        let mut injected = None;
                        let mut calls = 0;
                        let mut observer = |point, _: &Path| {
                            if point == trigger {
                                calls += 1;
                                parked = Some(swap_directory(&dest));
                                injected = Some(ledger(&temp.root));
                                if fail {
                                    return Err(fault());
                                }
                            }
                            Ok(())
                        };
                        if trigger == ExternalIoPoint::AfterDirectoryCreate {
                            assert!(create_external_directory_with(plan, &mut observer).is_err());
                            assert_eq!(calls, 1);
                            assert_eq!(ledger(&temp.root), injected.unwrap());
                        } else {
                            let mut output = plan.create().unwrap();
                            assert!(write_new_external_file_with(
                                &output,
                                Path::new("final"),
                                PAYLOAD,
                                &mut observer
                            )
                            .is_err());
                            assert_eq!(calls, 1);
                            assert_eq!(ledger(&temp.root), injected.unwrap());
                            restore_and_assert_revoked(
                                &mut output,
                                &dest,
                                &parked.unwrap(),
                                &temp.root,
                            );
                        }
                        completed += 1;
                        eprintln!("I3_ED_R4_COMPLETE:case=ed23;target=root;stage={trigger:?};error={fail};calls=1;ledger_unchanged=true;token_returned=false_or_revoked");
                    }
                }
                assert_eq!(completed, 4);
                eprintln!("I3_ED_R4_MATRIX:case=ed23;completed={completed};expected=4");
            },
        );
    }

    #[cfg(feature = "early-trial")]
    #[test]
    fn ed18_registered_normal_and_trial_roots_remain_protected() {
        isolated(
            "store::i3_ed_tests::ed18_registered_normal_and_trial_roots_remain_protected",
            || {
                let temp = Temp::new();
                let (root, _, _) = paths(&temp);
                let (trial, normal) = super::early_trial_paths_tests::roots(&temp);
                fs::create_dir(&normal).unwrap();
                let storage = open_early_trial(trial.clone(), normal.clone()).unwrap();
                drop(storage);
                let before = ledger(&temp.root);
                let guard = acquire_external_export().unwrap();
                for protected in [&trial, &normal] {
                    for path in [protected.clone(), protected.join("new")] {
                        assert!(plan_new_external_directory(&root, &path, &guard).is_err());
                        assert_eq!(ledger(&temp.root), before);
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_ui_legacy_palette_keys_default_without_changing_other_settings() {
        let root = std::env::temp_dir().join(format!(
            "ww-feedback-ui-legacy-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let storage = Storage::at(root.clone()).unwrap();
        let mut old = Progress::default();
        old.settings.ai_daily_limit = 37;
        old.settings.topic = "保存済みの合成設定".into();
        let mut legacy = serde_json::to_value(&old).unwrap();
        legacy["settings"]
            .as_object_mut()
            .unwrap()
            .remove("page_tint");
        legacy["settings"]
            .as_object_mut()
            .unwrap()
            .remove("input_tint");
        fs::write(
            root.join("progress.json"),
            serde_json::to_vec_pretty(&legacy).unwrap(),
        )
        .unwrap();
        let saved = fs::read(root.join("progress.json")).unwrap();
        let loaded = storage.load().unwrap();
        let settings = serde_json::to_value(&loaded.settings).unwrap();
        assert_eq!(settings["page_tint"]["rgb"], serde_json::json!([0, 0, 0]));
        assert_eq!(settings["page_tint"]["depth"], 0);
        assert_eq!(settings["input_tint"]["rgb"], serde_json::json!([0, 0, 0]));
        assert_eq!(settings["input_tint"]["depth"], 0);
        assert_eq!(loaded.settings.ai_daily_limit, 37);
        assert_eq!(loaded.settings.topic, "保存済みの合成設定");
        assert_eq!(fs::read(root.join("progress.json")).unwrap(), saved);
        drop(storage);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn feedback_ui_invalid_persisted_palette_is_rejected_without_repair() {
        let root = std::env::temp_dir().join(format!(
            "ww-feedback-ui-invalid-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let storage = Storage::at(root.clone()).unwrap();
        let path = root.join("progress.json");
        for invalid in [
            serde_json::json!({"rgb":[0,0,0], "depth":101}),
            serde_json::json!({"rgb":[0,0,0], "depth":-1}),
            serde_json::json!({"rgb":[0,0,0], "depth":1.5}),
            serde_json::json!({"rgb":[0,0,0], "depth":"40"}),
            serde_json::json!({"rgb":[256,0,0], "depth":40}),
        ] {
            let mut document = serde_json::to_value(Progress::default()).unwrap();
            document["settings"]["page_tint"] = invalid;
            let original = serde_json::to_vec_pretty(&document).unwrap();
            fs::write(&path, &original).unwrap();
            assert!(
                storage.load().is_err(),
                "invalid palette was accepted: {document}"
            );
            assert_eq!(
                fs::read(&path).unwrap(),
                original,
                "load repaired user data"
            );
        }
        drop(storage);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn invalid_chat_action_preserves_transcript_and_draft() {
        let mut p = Progress::default();
        let mut chat = crate::chat::Conversation::new();
        chat.draft = "追加して".into();
        let id = chat.id.clone();
        p.chats.push(chat);
        let before = serde_json::to_value(&p).unwrap();
        let reply = crate::chat_action::ChatReply {
            answer: "追加案を確認してください".into(),
            title: "追加".into(),
            execution: Default::default(),
            action: Some(crate::chat_action::Action {
                operation: crate::chat_action::Operation::Append,
                base: "make".into(),
                entry_id: Some("x".repeat(1001)),
            }),
        };
        assert!(p.complete_chat(&id, "追加して".into(), reply).is_err());
        assert_eq!(serde_json::to_value(&p).unwrap(), before);
    }
    #[test]
    fn completed_reply_does_not_replace_a_learner_edited_chat_title() {
        let mut p = Progress::default();
        let mut chat = crate::chat::Conversation::new();
        chat.rename("自分で付けたタイトル").unwrap();
        let id = chat.id.clone();
        p.chats.push(chat);
        p.complete_chat(
            &id,
            "question".into(),
            crate::chat_action::ChatReply {
                answer: "answer".into(),
                title: "AIが提案したタイトル".into(),
                execution: Default::default(),
                action: None,
            },
        )
        .unwrap();
        assert_eq!(p.chats[0].title, "自分で付けたタイトル");
        assert!(p.chats[0].title_manual);
    }
    #[test]
    fn progress_roundtrip_and_observed_retention() {
        let mut p = Progress::default();
        p.record(
            "x:recall".into(),
            Grade::Good,
            false,
            "keyboard",
            0,
            "a",
            5,
            false,
        );
        p.record(
            "x:recall".into(),
            Grade::Good,
            false,
            "keyboard",
            8 * 86400,
            "b",
            5,
            false,
        );
        assert_eq!(p.observed_retention(7.0), Some((1, 1)));
        let q: Progress = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(q.memories["x:recall"].reviews, 2);
        let mut old = serde_json::to_value(&p).unwrap();
        old.as_object_mut().unwrap().remove("writing_logs");
        old.as_object_mut().unwrap().remove("chats");
        old.as_object_mut().unwrap().remove("material_draft");
        old.as_object_mut().unwrap().remove("material_sources");
        old.as_object_mut().unwrap().remove("deleted_entries");
        old.as_object_mut().unwrap().remove("chat_action");
        let migrated: Progress = serde_json::from_value(old.clone()).unwrap();
        assert!(migrated.chats.is_empty());
        assert!(migrated.material_draft.is_none() && migrated.material_sources.is_empty());
        assert!(migrated.deleted_entries.is_empty() && migrated.chat_action.is_none());
        let settings = old["settings"].as_object_mut().unwrap();
        for name in [
            "codex_path",
            "codex_model",
            "examples_per_word",
            "batch_words",
            "speech_volume",
            "speech_repeat",
        ] {
            settings.remove(name);
        }
        settings.insert(
            "api_base".into(),
            serde_json::json!("https://old.example/v1"),
        );
        settings.insert("text_model".into(), serde_json::json!("old-api-model"));
        let legacy: Progress = serde_json::from_value(old).unwrap();
        assert_eq!(legacy.settings.codex_path, "codex");
        assert_eq!(legacy.settings.examples_per_word, 6);
        assert!(legacy.settings.codex_model.is_empty());
        assert_eq!(legacy.settings.speech_volume, 0.5);
        assert!(!legacy.settings.speech_repeat);
        assert!(migrated.writing_logs.is_empty());
        assert_eq!(migrated.memories["x:recall"].reviews, 2);
    }
    #[test]
    fn playback_volume_validation_rejects_non_finite_and_out_of_range_values() {
        for volume in [-0.01, 1.01, f64::NAN, f64::INFINITY] {
            let mut progress = Progress::default();
            progress.settings.speech_volume = volume;
            assert!(progress.validate().is_err(), "accepted volume {volume}");
        }
        assert_eq!(Progress::default().settings.speech_volume, 0.5);
    }
    #[test]
    fn edited_content_resets_only_that_word() {
        let mut d = crate::model::parse_deck(crate::model::BUILTIN_DECK).unwrap();
        let mut p = Progress::default();
        p.reconcile_deck(&d);
        p.memories
            .insert(Skill::Recall.key(&d[0].id), Memory::default());
        p.memories
            .insert(Skill::Recall.key(&d[1].id), Memory::default());
        d[0].usage.push_str(" 改訂");
        assert_eq!(p.reconcile_deck(&d), 1);
        assert!(!p.memories.contains_key(&Skill::Recall.key(&d[0].id)));
        assert!(p.memories.contains_key(&Skill::Recall.key(&d[1].id)));
    }
    #[test]
    fn arbitrary_json_is_not_a_valid_progress_backup() {
        assert!(serde_json::from_str::<Progress>("{}").is_err());
    }
    #[test]
    fn corrupt_progress_is_never_overwritten_by_load() {
        let dir = std::env::temp_dir().join(format!(
            "wordweave-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let s = Storage::at(dir.clone()).unwrap();
        fs::write(dir.join("progress.json"), b"BROKEN").unwrap();
        assert!(s.load().is_err());
        assert_eq!(
            fs::read_to_string(dir.join("progress.json")).unwrap(),
            "BROKEN"
        );
        drop(s);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn writes_replace_and_another_instance_cannot_lock() {
        let dir = std::env::temp_dir().join(format!(
            "wordweave-write-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let s = Storage::at(dir.clone()).unwrap();
        assert!(Storage::at(dir.clone()).is_err());
        s.save(&Progress::default()).unwrap();
        let mut p = Progress::default();
        p.settings.new_per_day = 1;
        s.save(&p).unwrap();
        assert_eq!(s.load().unwrap().settings.new_per_day, 1);
        drop(s);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn oversized_pretty_progress_is_rejected_before_backup_or_replacement() {
        let dir = std::env::temp_dir().join(format!(
            "wordweave-save-limit-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let storage = Storage::at(dir.clone()).unwrap();
        let original = Progress::default();
        storage.save(&original).unwrap();
        let original_bytes = fs::read(dir.join("progress.json")).unwrap();
        let mut next = original.clone();
        next.settings.topic = "日本語もバイト数で判定する".into();
        let expected = serde_json::to_vec_pretty(&next).unwrap();
        let exact_limit = expected.len() as u64;
        assert!(serde_json::to_vec(&next).unwrap().len() < expected.len() - 1);

        assert!(storage.save_with_limit(&next, exact_limit - 1).is_err());
        assert_eq!(fs::read(dir.join("progress.json")).unwrap(), original_bytes);
        assert!(!dir.join("backups").exists());

        storage.save_with_limit(&next, exact_limit).unwrap();
        assert_eq!(fs::read(dir.join("progress.json")).unwrap(), expected);
        assert_eq!(storage.load().unwrap().settings.topic, next.settings.topic);
        let backups: Vec<_> = fs::read_dir(dir.join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), original_bytes);
        drop(storage);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn chat_history_draft_and_reported_settings_survive_storage_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "wordweave-chat-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let s = Storage::at(dir.clone()).unwrap();
        let mut p = Progress::default();
        let mut chat = crate::chat::Conversation::new();
        chat.memo = "社外メール用".into();
        chat.draft = "最初の質問".into();
        chat.complete(
            "最初の質問".into(),
            "回答".into(),
            crate::execution::Execution {
                model: Some("test-model".into()),
                effort: None,
                at: 123,
            },
        )
        .unwrap();
        chat.exchanges[0].pinned = true;
        chat.draft = "次の質問".into();
        p.chats.push(chat);
        s.save(&p).unwrap();
        drop(s);
        let reopened = Storage::at(dir.clone()).unwrap();
        let restored = reopened.load().unwrap();
        let chat = &restored.chats[0];
        assert_eq!(chat.draft, "次の質問");
        assert_eq!(chat.memo, "社外メール用");
        assert!(chat.exchanges[0].pinned);
        assert_eq!(chat.exchanges[0].execution.effort, None);
        assert_eq!(
            chat.exchanges[0].execution.model.as_deref(),
            Some("test-model")
        );
        assert_eq!(crate::chat::prepare(chat).unwrap().included, 1);
        drop(reopened);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(test, windows))]
pub(crate) mod i2_gate_tests {
    use super::*;
    use crate::audio_history::*;
    use std::{
        cell::RefCell,
        process::{Command, Stdio},
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc,
        },
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    const CHILD: &str = "WW5_I2_GATE_LIB_CASE";
    const CHILD_ROOT: &str = "WW5_I2_GATE_LIB_ROOT";
    static NEXT: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct Temp {
        pub(crate) root: PathBuf,
        links: Vec<PathBuf>,
    }
    impl Temp {
        pub(crate) fn new() -> Self {
            let parent = std::env::var_os(CHILD_ROOT)
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = parent.join(format!(
                "ww5-i2-gate-lib-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self {
                root,
                links: vec![],
            }
        }

        pub(crate) fn junction(&mut self, link: &Path, target: &Path) {
            use std::os::windows::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
                io::AsRawHandle,
            };
            use std::{ffi::c_void, ptr};
            #[link(name = "kernel32")]
            extern "system" {
                fn DeviceIoControl(
                    device: *mut c_void,
                    code: u32,
                    input: *const c_void,
                    input_len: u32,
                    output: *mut c_void,
                    output_len: u32,
                    returned: *mut u32,
                    overlapped: *mut c_void,
                ) -> i32;
            }
            assert!(link.starts_with(&self.root) && target.starts_with(&self.root));
            assert!(!link.exists());
            self.links.push(link.to_owned());
            fs::create_dir(link).unwrap();
            let canonical = fs::canonicalize(target).unwrap();
            let canonical: Vec<u16> = canonical.as_os_str().encode_wide().collect();
            let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
            assert!(canonical.starts_with(&prefix));
            let print = &canonical[prefix.len()..];
            let substitute: Vec<u16> = r"\??\"
                .encode_utf16()
                .chain(print.iter().copied())
                .collect();
            let sub_bytes = u16::try_from(substitute.len() * 2).unwrap();
            let print_bytes = u16::try_from(print.len() * 2).unwrap();
            let mut buffer = Vec::new();
            buffer.extend_from_slice(&0xa000_0003_u32.to_le_bytes());
            buffer.extend_from_slice(&(8 + sub_bytes + 2 + print_bytes + 2).to_le_bytes());
            for field in [0_u16, 0, sub_bytes, sub_bytes + 2, print_bytes] {
                buffer.extend_from_slice(&field.to_le_bytes());
            }
            for value in substitute
                .iter()
                .copied()
                .chain([0])
                .chain(print.iter().copied())
                .chain([0])
            {
                buffer.extend_from_slice(&value.to_le_bytes());
            }
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(0x0200_0000 | 0x0020_0000)
                .open(link)
                .unwrap();
            let mut returned = 0;
            // SAFETY: owned handle, live buffer and returned pointer are valid
            // for this synchronous call. No overlapped or output buffer is used.
            let success = unsafe {
                DeviceIoControl(
                    file.as_raw_handle(),
                    0x0009_00a4,
                    buffer.as_ptr().cast(),
                    u32::try_from(buffer.len()).unwrap(),
                    ptr::null_mut(),
                    0,
                    &mut returned,
                    ptr::null_mut(),
                )
            };
            assert_ne!(
                success,
                0,
                "junction fixture setup failed, not behavior RED: {}",
                std::io::Error::last_os_error()
            );
            assert_ne!(
                fs::symlink_metadata(link).unwrap().file_attributes() & 0x400,
                0
            );
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            for link in &self.links {
                if let Err(error) = fs::remove_dir(link) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        eprintln!(
                            "preserving fixture after unlink failure: {}: {error}",
                            self.root.display()
                        );
                        return;
                    }
                }
            }
            if let Err(error) = fs::remove_dir_all(&self.root) {
                eprintln!("gate cleanup failed: {}: {error}", self.root.display());
            }
        }
    }

    pub(crate) fn tree(base: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn visit(base: &Path, dir: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
            use std::os::windows::fs::MetadataExt;
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if metadata.file_attributes() & 0x400 != 0 {
                    result.insert(relative, b"reparse entry, no traversal".to_vec());
                } else if metadata.is_dir() {
                    result.insert(relative, vec![]);
                    visit(base, &path, result);
                } else if path.file_name().unwrap() == "app.lock" {
                    result.insert(relative, metadata.len().to_le_bytes().to_vec());
                } else {
                    result.insert(relative, fs::read(path).unwrap());
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(base, base, &mut result);
        result
    }

    fn isolated(case: &str, body: impl FnOnce()) {
        if std::env::var(CHILD).as_deref() == Ok(case) {
            body();
            println!("WW5_GATE_LIB_OK:{case}");
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, case)
            .env(CHILD_ROOT, &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut timed_out = false;
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timed_out = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !timed_out,
            "child {case} exceeded 15 seconds; killed/reaped\n{stdout}\n{stderr}"
        );
        assert!(
            output.status.success(),
            "child {case}: {}\n{stdout}\n{stderr}",
            output.status
        );
        assert!(
            stdout.contains("running 1 test")
                && stdout.contains("1 passed; 0 failed")
                && stdout.contains(&format!("WW5_GATE_LIB_OK:{case}")),
            "wrong child result: {stdout}"
        );
    }

    fn request() -> FrozenHistoryRequest {
        let raw = b"gate-only synthetic original";
        let digest = |bytes: &[u8]| Sha256::parse(&crate::assets::sha256(bytes).unwrap()).unwrap();
        let mutation = HistoryMutation::CreateTrial {
            id: TrialId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
            created_at: RecordedAt {
                utc_millis: 1_700_000_000_000,
                offset_minutes: 540,
            },
            input: FrozenInput {
                audio: AudioSnapshot {
                    original: BlobRef {
                        sha256: digest(raw),
                        bytes: raw.len() as u64,
                    },
                    format: AudioFormat::Wav,
                    rate: 8_000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![],
                },
                reference: ReferenceSnapshot {
                    text: "Gate reference".into(),
                    sha256: digest(b"Gate reference"),
                    source: None,
                },
                goal: None,
                capture: CaptureProfile {
                    device: None,
                    distance: None,
                    gain: None,
                    environment: None,
                    confirmed_at: None,
                    version: digest(
                        br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                    ),
                },
            },
            claim: PracticeClaim::Reference,
            duplicate: None,
        };
        FrozenHistoryRequest::new(mutation, vec![Arc::from(raw.as_slice())]).unwrap()
    }

    #[test]
    fn acquisition_reentry_and_drop_leave_thread_ownership_consistent() {
        isolated(
            "store::i2_gate_tests::acquisition_reentry_and_drop_leave_thread_ownership_consistent",
            || {
                let guard = acquire_progress_write().expect("valid first gate acquisition");
                assert_eq!(guard.ensure_writable(), Ok(()));
                assert!(matches!(
                    acquire_progress_write(),
                    Err(ProgressGateError::Reentrant)
                ));
                drop(guard);
                let next = acquire_progress_write().expect("guard drop clears thread ownership");
                assert_eq!(next.ensure_writable(), Ok(()));
                drop(next);
                // The guard is created and dropped on this other thread, never moved.
                thread::spawn(|| {
                    let guard =
                        acquire_progress_write().expect("unrelated thread acquires normally");
                    assert_eq!(guard.ensure_writable(), Ok(()));
                })
                .join()
                .unwrap();
            },
        );
    }

    #[test]
    fn block_applies_to_existing_guard_under_guard_and_all_writer_entries() {
        isolated("store::i2_gate_tests::block_applies_to_existing_guard_under_guard_and_all_writer_entries", || {
            struct Head(RefCell<Option<RootRef>>);
            impl CommittedHistoryHead for Head {
                fn read_current(&self, _: &Storage) -> Result<Option<RootRef>, HistoryError> { Ok(self.0.borrow().clone()) }
            }
            let temp = Temp::new();
            let mut storage = Storage::at(temp.root.join("host")).unwrap();
            let host = storage.dir.clone();
            let head = Head(RefCell::new(None));
            let request = request();
            let operation = OperationId::parse("22222222-2222-4222-8222-000000000001").unwrap();
            let mut writer = HistoryWriter::new(&mut storage, &head, HistoryQuota::v1()).unwrap();
            let prepared = match writer.prepare(operation.clone(), None, &request).unwrap() { PrepareOutcome::Ready(p) => p, other => panic!("{other:?}") };
            let published = match writer.publish(&prepared).unwrap() { PublishOutcome::Published(p) => p, other => panic!("{other:?}") };
            *head.0.borrow_mut() = Some(published.next.clone());
            let committed = writer.confirm_committed(&published).unwrap();
            let before = tree(&temp.root);
            let guard = acquire_progress_write().expect("valid gate before blocking");
            assert_eq!(guard.ensure_writable(), Ok(()));
            guard.block_writes();
            assert_eq!(guard.ensure_writable(), Err(ProgressGateError::WriteBlocked));
            assert!(crate::commit::recover_under_guard(&host, &guard).is_err());
            assert_eq!(tree(&temp.root), before);
            drop(guard);
            assert!(matches!(acquire_progress_write(), Err(ProgressGateError::WriteBlocked)));
            for result in [
                writer.prepare(operation.clone(), Some(&published.next), &request).map(|_| ()),
                writer.publish(&prepared).map(|_| ()),
                writer.resume(&operation, &request).map(|_| ()),
                writer.finish(&committed),
            ] { assert!(matches!(result, Err(HistoryError { kind: HistoryErrorKind::Io })), "blocked history entry returned {result:?}"); }
            assert_eq!(writer.confirm_committed(&published).unwrap(), committed, "confirmation stays read-only while writes are blocked");
            drop(writer);
            assert!(storage.save(&Progress::default()).is_err());
            assert!(storage.load().is_err());
            assert!(crate::commit::save(&host, crate::model::BUILTIN_DECK, &Progress::default()).is_err());
            assert!(crate::commit::recover(&host).is_err());
            assert!(HistoryReader::new(&storage).verify_closure(&published.next).is_ok());
            assert_eq!(tree(&temp.root), before);
        });
    }

    #[test]
    fn poisoned_guard_is_not_cleared_and_blocks_metadata_retry() {
        isolated(
            "store::i2_gate_tests::poisoned_guard_is_not_cleared_and_blocks_metadata_retry",
            || {
                let temp = Temp::new();
                let storage = Storage::at(temp.root.join("host")).unwrap();
                let before = tree(&temp.root);
                #[cfg(not(feature = "early-trial"))]
                assert!(!storage.progress_writes_blocked());
                let guard = acquire_progress_write().expect("valid guard before deliberate poison");
                assert_eq!(guard.ensure_writable(), Ok(()));
                #[cfg(not(feature = "early-trial"))]
                assert!(!storage.progress_writes_blocked());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let _guard = guard;
                    panic!("deliberate private gate poison");
                }));
                assert!(result.is_err());
                #[cfg(not(feature = "early-trial"))]
                assert!(storage.progress_writes_blocked());
                for _ in 0..2 {
                    #[cfg(not(feature = "early-trial"))]
                    assert!(storage.progress_writes_blocked());
                    assert!(matches!(
                        acquire_progress_write(),
                        Err(ProgressGateError::Poisoned)
                    ));
                    assert!(storage.save(&Progress::default()).is_err());
                    assert!(storage.load().is_err());
                    assert!(crate::commit::recover(&storage.dir).is_err());
                }
                assert_eq!(tree(&temp.root), before);
            },
        );
    }
}

#[cfg(all(test, windows))]
pub(crate) mod i2_migration_tests {
    use super::*;
    use crate::store::i2_gate_tests::{tree, Temp};
    use std::{cell::RefCell, os::windows::fs::OpenOptionsExt};

    // Independent handwritten source, .NET SHA-256 computed before tests.
    pub(crate) const RAW_V1: &str = r#"{ "japanese_drafts" : {"lesson":"保持する下書き"}, "version" : 1, "settings":{"topic":"合成・日本語"}, "memories":{"lesson|Recall":{"due":10,"last":9,"stability":1.5,"reviews":2,"lapses":0}}, "reviews":[], "suspended":["kept-entry"], "ai_calls":{"2026-10-08":3}, "study_seconds":{"2026-10-08":45}, "chats":[{"id":"fixture-chat","title":"保存会話","memo":"保持メモ","draft":"未送信","exchanges":[]}], "material_sources":[{"entry_id":"kept-entry","conversation_id":"fixture-chat","exchange_indices":[],"at":1,"mode":"Append"}] }"#;
    pub(crate) const HASH: &str =
        "a91ceafe5bc4fc2418a3b5c8c949cd1999656dc326071198d44fc94ad25ec989";
    const LIMIT: u64 = 100_000;
    struct Fixture {
        temp: Temp,
        root: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = Temp::new();
            let root = temp.root.join("parent/host");
            fs::create_dir_all(root.join("assets")).unwrap();
            let source: Progress =
                serde_json::from_str(RAW_V1).expect("handwritten source decodes");
            source.validate().expect("handwritten source validates");
            assert_eq!(RAW_V1.len(), 550);
            fs::write(root.join("progress.json"), RAW_V1).unwrap();
            fs::write(root.join("custom.tsv"), b"unmodified deck sentinel").unwrap();
            fs::write(
                root.join("pending-material-commit.json"),
                b"unmodified pending sentinel",
            )
            .unwrap();
            fs::write(
                root.join("assets/recording.bin"),
                b"unmodified synthetic recording",
            )
            .unwrap();
            fs::write(temp.root.join("neighbor"), b"unmodified neighbor").unwrap();
            Self { temp, root }
        }
        fn backup(&self) -> PathBuf {
            self.root.join(format!("backups/progress-v1-{HASH}.json"))
        }
        fn ledger(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            tree(&self.temp.root)
        }
    }
    pub(crate) struct Faults {
        pub(crate) seen: RefCell<Vec<ProgressCheckpoint>>,
        fail: Option<ProgressCheckpoint>,
    }
    impl Faults {
        pub(crate) fn new(fail: Option<ProgressCheckpoint>) -> Self {
            Self {
                seen: RefCell::new(vec![]),
                fail,
            }
        }
    }
    impl ProgressFaults for Faults {
        fn check(&self, point: ProgressCheckpoint) -> Result<(), ProgressFaultError> {
            self.seen.borrow_mut().push(point);
            if self.fail == Some(point) {
                Err(ProgressFaultError::Io)
            } else {
                Ok(())
            }
        }
    }
    fn call(
        root: &Path,
        bytes: Option<&[u8]>,
        target: u32,
        limit: u64,
        faults: &dyn ProgressFaults,
    ) -> Result<(), MigrationError> {
        let guard = acquire_progress_write().expect("valid unpoisoned gate");
        let result = preserve_v1_before_v2_under_guard(root, bytes, target, limit, &guard, faults);
        let writable = guard.ensure_writable();
        drop(guard);
        assert_eq!(
            writable,
            Ok(()),
            "migration errors must not add a global write block"
        );
        result
    }
    fn publish<P: FnOnce(&Path, &[u8]) -> Result<(), String>>(
        root: &Path,
        bytes: Option<&[u8]>,
        target: u32,
        limit: u64,
        faults: &dyn ProgressFaults,
        publisher: P,
    ) -> Result<(), MigrationError> {
        let guard = acquire_progress_write().expect("valid unpoisoned gate");
        let result = preserve_v1_before_v2_with_publisher(
            root, bytes, target, limit, &guard, faults, publisher,
        );
        let writable = guard.ensure_writable();
        drop(guard);
        assert_eq!(writable, Ok(()));
        result
    }
    fn with_backup(mut before: BTreeMap<PathBuf, Vec<u8>>) -> BTreeMap<PathBuf, Vec<u8>> {
        before.insert(PathBuf::from("parent/host/backups"), vec![]);
        before.insert(
            PathBuf::from(format!("parent/host/backups/progress-v1-{HASH}.json")),
            RAW_V1.as_bytes().to_vec(),
        );
        before
    }

    #[test]
    fn m01_exact_raw_v1_uses_fixed_hash_even_when_daily_backup_exists() {
        let f = Fixture::new();
        fs::create_dir(f.root.join("backups")).unwrap();
        fs::write(
            f.root.join("backups/progress-2026-10-08.json"),
            b"a daily backup is not the migration source",
        )
        .unwrap();
        let before = f.ledger();
        let faults = Faults::new(None);
        let result = call(&f.root, Some(RAW_V1.as_bytes()), 2, 550, &faults);
        assert_eq!(result, Ok(()));
        assert_eq!(fs::read(f.backup()).unwrap(), RAW_V1.as_bytes());
        assert!(
            f.ledger() == with_backup(before),
            "only exact fixed-hash backup may be added"
        );
        assert_eq!(
            *faults.seen.borrow(),
            [
                ProgressCheckpoint::BeforeMigrationBackup,
                ProgressCheckpoint::AfterMigrationBackup
            ]
        );
    }
    #[test]
    fn m02_existing_exact_backup_is_verified_without_publisher_rewrite() {
        let f = Fixture::new();
        fs::create_dir(f.root.join("backups")).unwrap();
        fs::write(f.backup(), RAW_V1).unwrap();
        let before = f.ledger();
        let calls = Cell::new(0);
        let faults = Faults::new(None);
        let result = publish(
            &f.root,
            Some(RAW_V1.as_bytes()),
            2,
            LIMIT,
            &faults,
            |_, _| {
                calls.set(calls.get() + 1);
                Err("must not rewrite matching backup".into())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(calls.get(), 0);
        assert!(f.ledger() == before);
    }
    #[test]
    fn m02_existing_same_name_different_bytes_are_never_repaired() {
        for bytes in [
            b"corrupt backup".as_slice(),
            br#"{"version":99}"#.as_slice(),
        ] {
            let f = Fixture::new();
            fs::create_dir(f.root.join("backups")).unwrap();
            fs::write(f.backup(), bytes).unwrap();
            let before = f.ledger();
            let calls = Cell::new(0);
            let faults = Faults::new(None);
            let result = publish(
                &f.root,
                Some(RAW_V1.as_bytes()),
                2,
                LIMIT,
                &faults,
                |_, _| {
                    calls.set(calls.get() + 1);
                    Ok(())
                },
            );
            assert_eq!(result, Err(MigrationError::Conflict));
            assert_eq!(calls.get(), 0);
            assert!(faults.seen.borrow().is_empty());
            assert!(f.ledger() == before);
        }
    }
    #[test]
    fn m03_target_one_is_noop_before_source_limit_path_or_faults() {
        let f = Fixture::new();
        let before = f.ledger();
        let calls = Cell::new(0);
        let faults = Faults::new(Some(ProgressCheckpoint::BeforeMigrationBackup));
        let invalid = f.root.join("invalid\0root");
        let result = publish(
            &invalid,
            Some(b"not JSON and larger than zero"),
            1,
            0,
            &faults,
            |_, _| {
                calls.set(calls.get() + 1);
                Err("must not publish".into())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(calls.get(), 0);
        assert!(faults.seen.borrow().is_empty());
        assert!(f.ledger() == before);
    }
    #[test]
    fn m03_unknown_target_is_rejected_before_source_processing() {
        let f = Fixture::new();
        let before = f.ledger();
        let calls = Cell::new(0);
        let faults = Faults::new(None);
        let result = publish(&f.root, Some(b"invalid"), 99, 0, &faults, |_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert_eq!(result, Err(MigrationError::UnsupportedVersion));
        assert_eq!(calls.get(), 0);
        assert!(faults.seen.borrow().is_empty());
        assert!(f.ledger() == before);
    }
    #[test]
    fn m03_no_old_file_needs_no_backup_or_faults() {
        let f = Fixture::new();
        fs::remove_file(f.root.join("progress.json")).unwrap();
        let before = f.ledger();
        let calls = Cell::new(0);
        let faults = Faults::new(None);
        let result = publish(&f.root, None, 2, LIMIT, &faults, |_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert_eq!(result, Ok(()));
        assert_eq!(calls.get(), 0);
        assert!(faults.seen.borrow().is_empty());
        assert!(f.ledger() == before);
    }
    #[test]
    fn m03_invalid_raw_version_or_structure_is_rejected_without_artifacts() {
        let versions = [
            "",
            "\"version\":null,",
            "\"version\":\"1\",",
            "\"version\":1.0,",
            "\"version\":1,\"version\":1,",
        ];
        let mut cases: Vec<(String, MigrationError)> = versions
            .into_iter()
            .map(|replacement| {
                (
                    RAW_V1.replace("\"version\" : 1,", replacement),
                    MigrationError::InvalidDocument,
                )
            })
            .collect();
        cases.extend([
            ("{".into(), MigrationError::InvalidDocument),
            (
                RAW_V1.replace("\"stability\":1.5", "\"stability\":0"),
                MigrationError::InvalidDocument,
            ),
            (
                RAW_V1
                    .replacen("{", "{\"audio_history\":null,", 1)
                    .replace("\"version\" : 1", "\"version\" : 99"),
                MigrationError::UnsupportedVersion,
            ),
            (
                RAW_V1.replace("\"version\" : 1", "\"version\" : 2"),
                MigrationError::InvalidDocument,
            ),
        ]);
        let v2 = RAW_V1
            .replacen("{", "{\"audio_history\":null,", 1)
            .replace("\"version\" : 1", "\"version\" : 2");
        cases.extend([
            (
                v2.replace("\"audio_history\":null", "\"audio_history\":{}"),
                MigrationError::InvalidDocument,
            ),
            (
                v2.replacen("{", "{\"unknown_top\":0,", 1),
                MigrationError::InvalidDocument,
            ),
            (
                v2.replacen("{", "{\"audio_history\":null,", 1),
                MigrationError::InvalidDocument,
            ),
        ]);
        let mut observed = Vec::new();
        for (bytes, expected) in cases {
            let f = Fixture::new();
            let before = f.ledger();
            let faults = Faults::new(None);
            let result = call(&f.root, Some(bytes.as_bytes()), 2, LIMIT, &faults);
            observed.push((
                result,
                expected,
                f.ledger() == before,
                faults.seen.borrow().is_empty(),
            ));
        }
        for (result, expected, unchanged, no_faults) in observed {
            assert_eq!(result, Err(expected));
            assert!(unchanged && no_faults);
        }
    }
    #[test]
    fn m03_valid_old_v2_null_or_root_needs_no_migration() {
        for history in [
            "null",
            r#"{"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","bytes":12}"#,
        ] {
            let bytes = RAW_V1
                .replacen("{", &format!("{{\"audio_history\":{history},"), 1)
                .replace("\"version\" : 1", "\"version\" : 2");
            let f = Fixture::new();
            let before = f.ledger();
            let faults = Faults::new(None);
            let calls = Cell::new(0);
            let result = publish(
                &f.root,
                Some(bytes.as_bytes()),
                2,
                LIMIT,
                &faults,
                |_, _| {
                    calls.set(calls.get() + 1);
                    Ok(())
                },
            );
            assert_eq!(result, Ok(()));
            assert_eq!(calls.get(), 0);
            assert!(faults.seen.borrow().is_empty());
            assert!(f.ledger() == before);
        }
    }
    #[test]
    fn m03_target_two_rejects_one_byte_over_limit_without_writes() {
        let f = Fixture::new();
        let before = f.ledger();
        let faults = Faults::new(None);
        let result = call(&f.root, Some(RAW_V1.as_bytes()), 2, 549, &faults);
        assert_eq!(result, Err(MigrationError::LimitExceeded));
        assert!(f.ledger() == before);
        assert!(faults.seen.borrow().is_empty());
    }
    #[test]
    fn m03_wrong_types_and_real_junctions_are_rejected_before_backup() {
        let mut observations = Vec::new();
        for placement in 0..6 {
            let mut f = Fixture::new();
            let mut exposed = f.root.clone();
            match placement {
                0 => {
                    fs::write(f.root.join("backups"), b"not a directory").unwrap();
                }
                1 => {
                    fs::create_dir(f.root.join("backups")).unwrap();
                    fs::create_dir(f.backup()).unwrap();
                }
                2 => {
                    let link = f.temp.root.join("alias-root");
                    f.temp.junction(&link, &f.root);
                    exposed = link;
                }
                3 => {
                    let link = f.temp.root.join("alias-parent");
                    let parent = f.temp.root.join("parent");
                    f.temp.junction(&link, &parent);
                    exposed = link.join("host");
                }
                4 => {
                    let target = f.temp.root.join("backup-target");
                    fs::create_dir(&target).unwrap();
                    f.temp.junction(&f.root.join("backups"), &target);
                }
                _ => {
                    fs::create_dir(f.root.join("backups")).unwrap();
                    let target = f.temp.root.join("leaf-target");
                    fs::create_dir(&target).unwrap();
                    let leaf = f.backup();
                    f.temp.junction(&leaf, &target);
                }
            }
            assert_eq!(
                fs::read(exposed.join("progress.json")).unwrap(),
                RAW_V1.as_bytes(),
                "path fixture exposes the valid source"
            );
            let before = f.ledger();
            let faults = Faults::new(None);
            let result = call(&exposed, Some(RAW_V1.as_bytes()), 2, LIMIT, &faults);
            observations.push((
                placement,
                result,
                f.ledger() == before,
                faults.seen.borrow().is_empty(),
            ));
        }
        for (placement, result, unchanged, no_faults) in observations {
            assert_eq!(
                result,
                Err(MigrationError::UnsafePath),
                "placement={placement}"
            );
            assert!(unchanged && no_faults);
        }
    }
    #[test]
    fn m04_before_backup_fault_leaves_the_entire_ledger_unchanged() {
        let f = Fixture::new();
        let before = f.ledger();
        let faults = Faults::new(Some(ProgressCheckpoint::BeforeMigrationBackup));
        let result = call(&f.root, Some(RAW_V1.as_bytes()), 2, LIMIT, &faults);
        assert_eq!(result, Err(MigrationError::Io));
        assert_eq!(
            *faults.seen.borrow(),
            [ProgressCheckpoint::BeforeMigrationBackup]
        );
        assert!(f.ledger() == before);
    }
    #[test]
    fn m04_after_backup_fault_retains_exact_backup_and_allows_retry() {
        let f = Fixture::new();
        let before = f.ledger();
        let faults = Faults::new(Some(ProgressCheckpoint::AfterMigrationBackup));
        let result = call(&f.root, Some(RAW_V1.as_bytes()), 2, LIMIT, &faults);
        assert_eq!(result, Err(MigrationError::Io));
        assert_eq!(
            *faults.seen.borrow(),
            [
                ProgressCheckpoint::BeforeMigrationBackup,
                ProgressCheckpoint::AfterMigrationBackup
            ]
        );
        assert!(f.ledger() == with_backup(before));
        let confirmed = f.ledger();
        let calls = Cell::new(0);
        let result = publish(
            &f.root,
            Some(RAW_V1.as_bytes()),
            2,
            LIMIT,
            &NoProgressFaults,
            |_, _| {
                calls.set(calls.get() + 1);
                Err("retry must not rewrite".into())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(calls.get(), 0);
        assert!(f.ledger() == confirmed);
    }
    #[test]
    fn m04_publisher_error_without_write_is_not_backup_success() {
        let f = Fixture::new();
        let before = f.ledger();
        let calls = Cell::new(0);
        let faults = Faults::new(None);
        let result = publish(
            &f.root,
            Some(RAW_V1.as_bytes()),
            2,
            LIMIT,
            &faults,
            |_, _| {
                calls.set(calls.get() + 1);
                Err("synthetic no-write failure".into())
            },
        );
        assert_eq!(result, Err(MigrationError::Io));
        assert_eq!(calls.get(), 1);
        assert!(!f.backup().exists());
        let mut after = f.ledger();
        after.remove(&PathBuf::from("parent/host/backups"));
        assert!(
            after == before,
            "only a new empty backups directory may remain"
        );
        assert_eq!(
            *faults.seen.borrow(),
            [ProgressCheckpoint::BeforeMigrationBackup]
        );
    }
    #[test]
    fn m04_real_atomic_write_followed_by_error_is_confirmed_by_exact_readback() {
        let f = Fixture::new();
        let before = f.ledger();
        let calls = Cell::new(0);
        let sent = RefCell::new(None);
        let faults = Faults::new(None);
        let result = publish(
            &f.root,
            Some(RAW_V1.as_bytes()),
            2,
            LIMIT,
            &faults,
            |path, bytes| {
                calls.set(calls.get() + 1);
                *sent.borrow_mut() = Some((path.to_owned(), bytes.to_vec()));
                atomic_write(path, bytes)?;
                Err("synthetic post-rename failure".into())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(calls.get(), 1);
        assert_eq!(
            *sent.borrow(),
            Some((f.backup(), RAW_V1.as_bytes().to_vec()))
        );
        assert!(f.ledger() == with_backup(before));
        assert_eq!(
            *faults.seen.borrow(),
            [
                ProgressCheckpoint::BeforeMigrationBackup,
                ProgressCheckpoint::AfterMigrationBackup
            ]
        );
    }
    #[test]
    fn m04_existing_backup_read_denial_is_real_io_and_preserves_bytes() {
        let f = Fixture::new();
        fs::create_dir(f.root.join("backups")).unwrap();
        fs::write(f.backup(), RAW_V1).unwrap();
        let before = f.ledger();
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(f.backup())
            .unwrap();
        let denied = fs::read(f.backup()).expect_err("fixture must deny an actual read");
        eprintln!(
            "existing backup read denial: kind={:?}, raw={:?}",
            denied.kind(),
            denied.raw_os_error()
        );
        assert_eq!(
            denied.raw_os_error(),
            Some(32),
            "expected Windows sharing violation, not an unrelated fixture error"
        );
        let calls = Cell::new(0);
        let faults = Faults::new(None);
        let result = publish(
            &f.root,
            Some(RAW_V1.as_bytes()),
            2,
            LIMIT,
            &faults,
            |_, _| {
                calls.set(calls.get() + 1);
                Ok(())
            },
        );
        drop(held);
        assert_eq!(result, Err(MigrationError::Io));
        assert_eq!(calls.get(), 0);
        assert!(faults.seen.borrow().is_empty());
        assert!(f.ledger() == before);
    }
    #[test]
    fn m04_published_backup_with_denied_readback_does_not_report_success() {
        let f = Fixture::new();
        let before = f.ledger();
        let held = RefCell::new(None);
        let denied = RefCell::new(None);
        let calls = Cell::new(0);
        let faults = Faults::new(None);
        let result = publish(
            &f.root,
            Some(RAW_V1.as_bytes()),
            2,
            LIMIT,
            &faults,
            |path, bytes| {
                calls.set(calls.get() + 1);
                atomic_write(path, bytes)?;
                let file = OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(path)
                    .map_err(|e| e.to_string())?;
                *denied.borrow_mut() = fs::read(path).err().map(|e| (e.kind(), e.raw_os_error()));
                *held.borrow_mut() = Some(file);
                Err("synthetic post-write error with held read denial".into())
            },
        );
        drop(held.borrow_mut().take());
        assert_eq!(
            calls.get(),
            1,
            "publisher must reach the real read-denial fixture"
        );
        eprintln!("new backup read denial: {:?}", denied.borrow());
        assert_eq!(
            denied.borrow().as_ref().map(|e| e.1),
            Some(Some(32)),
            "actual read must fail with sharing violation"
        );
        assert_eq!(result, Err(MigrationError::Io));
        assert!(f.ledger() == with_backup(before));
        assert_eq!(
            *faults.seen.borrow(),
            [ProgressCheckpoint::BeforeMigrationBackup]
        );
    }
    #[test]
    fn m05_v2_save_rejects_oversized_old_source_without_changes() {
        let large = format!("{RAW_V1}{}", " ".repeat(8192));
        let temp = Temp::new();
        let storage = Storage::at(temp.root.join("host")).unwrap();
        fs::write(storage.dir.join("progress.json"), &large).unwrap();
        let candidate = Progress::default();
        let limit = serde_json::to_vec_pretty(&candidate).unwrap().len() as u64;
        let before = tree(&temp.root);
        let faults = Faults::new(None);
        assert!(storage
            .save_with_limit_and_faults(&candidate, limit, &faults)
            .is_err());
        assert!(faults.seen.borrow().is_empty());
        assert!(tree(&temp.root) == before);
        let f = Fixture::new();
        let before = f.ledger();
        let limit = serde_json::to_vec_pretty(&Progress::default())
            .unwrap()
            .len() as u64;
        assert!(large.len() as u64 > limit);
        let result = call(&f.root, Some(large.as_bytes()), 2, limit, &NoProgressFaults);
        assert_eq!(result, Err(MigrationError::LimitExceeded));
        assert!(f.ledger() == before);
    }
    #[test]
    fn m05_v2_save_rejects_malformed_old_source_without_changes() {
        let temp = Temp::new();
        let storage = Storage::at(temp.root.join("host")).unwrap();
        fs::write(storage.dir.join("progress.json"), b"broken old document").unwrap();
        let before = tree(&temp.root);
        let faults = Faults::new(None);
        assert!(storage
            .save_with_limit_and_faults(&Progress::default(), LIMIT, &faults)
            .is_err());
        assert!(faults.seen.borrow().is_empty());
        assert!(tree(&temp.root) == before);
    }
    #[test]
    fn m05_first_v2_save_migration_checkpoints_precede_metadata() {
        for fail in [
            None,
            Some(ProgressCheckpoint::BeforeMigrationBackup),
            Some(ProgressCheckpoint::AfterMigrationBackup),
        ] {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(storage.dir.join("progress.json"), RAW_V1).unwrap();
            fs::write(storage.dir.join("keep.bin"), b"synthetic preserved bytes").unwrap();
            let before = tree(&temp.root);
            let faults = Faults::new(fail);
            let candidate: Progress = serde_json::from_str(RAW_V1).unwrap();
            let result = storage.save_with_limit_and_faults(&candidate, LIMIT, &faults);
            let expected = if fail == Some(ProgressCheckpoint::BeforeMigrationBackup) {
                vec![ProgressCheckpoint::BeforeMigrationBackup]
            } else {
                vec![
                    ProgressCheckpoint::BeforeMigrationBackup,
                    ProgressCheckpoint::AfterMigrationBackup,
                ]
            };
            assert_eq!(*faults.seen.borrow(), expected);
            let backup = storage.dir.join(format!("backups/progress-v1-{HASH}.json"));
            if fail.is_some() {
                assert!(result.is_err());
                let mut expected = before;
                if fail == Some(ProgressCheckpoint::AfterMigrationBackup) {
                    expected.insert(PathBuf::from("host/backups"), vec![]);
                    expected.insert(
                        PathBuf::from(format!("host/backups/progress-v1-{HASH}.json")),
                        RAW_V1.as_bytes().to_vec(),
                    );
                }
                assert!(tree(&temp.root) == expected);
            } else {
                result.unwrap();
                assert_eq!(fs::read(backup).unwrap(), RAW_V1.as_bytes());
                let wire: serde_json::Value =
                    serde_json::from_slice(&fs::read(storage.dir.join("progress.json")).unwrap())
                        .unwrap();
                assert_eq!(wire["version"], 2);
                assert_eq!(wire.get("audio_history"), Some(&serde_json::Value::Null));
            }
        }
    }
}

#[cfg(all(test, windows))]
mod i2_backup_path_tests {
    use super::*;
    use crate::store::i2_gate_tests::{tree, Temp};
    use std::os::windows::fs::OpenOptionsExt;

    const RAW: &str = r#"{"version":1,"settings":{"topic":"未保存とは別のdisk"},"memories":{},"reviews":[],"suspended":["kept"],"ai_calls":{"2026-10-11":7},"study_seconds":{"2026-10-11":31},"japanese_drafts":{"lesson":"日本語\\引用\""},"chats":[{"id":"backup-reader","title":"会話","memo":"読取fixture","draft":"保持する下書き","exchanges":[]}]}"#;
    const ROOT: &str = r#"{"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","bytes":82}"#;
    fn v2(root: &str) -> String {
        RAW.replace(
            "\"version\":1",
            &format!("\"version\":2,\"audio_history\":{root}"),
        )
    }

    #[test]
    fn r01_wire1_wire2_none_and_some_preserve_fields_without_writes() {
        for raw in [RAW.to_owned(), v2("null"), v2(ROOT)] {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(storage.dir.join("progress.json"), &raw).unwrap();
            let before = tree(&temp.root);
            let expected: Progress = serde_json::from_str(&raw).expect("valid independent fixture");
            let result = read_progress_for_backup(&storage.dir).unwrap().unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
            assert_eq!(
                tree(&temp.root),
                before,
                "read must not lock, migrate or write"
            );
        }
    }

    #[test]
    fn r02_absent_root_is_backup_none_but_strict_reader_storage_and_head_reject() {
        let temp = Temp::new();
        let mut storage = Storage::at(temp.root.join("host")).unwrap();
        for root in [
            temp.root.join("missing"),
            temp.root.join("missing/deep/host"),
        ] {
            let before = tree(&temp.root);
            assert!(read_progress_for_backup(&root).unwrap().is_none());
            assert_eq!(
                read_progress_typed(&root, 10000).unwrap_err(),
                ProgressReadError::Io
            );
            storage.dir = root;
            assert!(storage.read_progress().is_err());
            assert_eq!(
                ProgressHistoryHead.read_current(&storage).unwrap_err().kind,
                HistoryErrorKind::Io
            );
            assert_eq!(tree(&temp.root), before);
        }
    }

    #[test]
    fn r02_missing_leaf_under_existing_root_is_none_for_both_readers() {
        let temp = Temp::new();
        let root = temp.root.join("host");
        fs::create_dir(&root).unwrap();
        let before = tree(&temp.root);
        assert!(read_progress_for_backup(&root).unwrap().is_none());
        assert!(read_progress_typed(&root, 10000).unwrap().is_none());
        assert_eq!(tree(&temp.root), before);
    }

    #[test]
    fn r03_file_and_reparse_ancestors_before_missing_leaf_are_not_absence() {
        for placement in 0..5 {
            let mut temp = Temp::new();
            let host = temp.root.join("host");
            fs::create_dir(&host).unwrap();
            let exposed = match placement {
                0 => {
                    let p = temp.root.join("file");
                    fs::write(&p, b"keep").unwrap();
                    p
                }
                1 => {
                    let p = temp.root.join("file");
                    fs::write(&p, b"keep").unwrap();
                    p.join("absent/deep")
                }
                2 => {
                    fs::create_dir(host.join("progress.json")).unwrap();
                    host.clone()
                }
                3 => {
                    let p = temp.root.join("alias");
                    temp.junction(&p, &host);
                    p.join("absent/deep")
                }
                _ => {
                    let p = host.join("progress.json");
                    let target = temp.root.join("target");
                    fs::create_dir(&target).unwrap();
                    temp.junction(&p, &target);
                    host.clone()
                }
            };
            let before = tree(&temp.root);
            assert!(
                read_progress_for_backup(&exposed).is_err(),
                "placement {placement}"
            );
            assert_eq!(
                read_progress_typed(&exposed, 10000).unwrap_err(),
                ProgressReadError::UnsafePath
            );
            assert_eq!(tree(&temp.root), before);
        }
    }

    #[test]
    fn r04_pending_file_and_directory_block_backup_but_not_pure_read() {
        for directory in [false, true] {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(storage.dir.join("progress.json"), RAW).unwrap();
            let pending = storage.dir.join("pending-material-commit.json");
            if directory {
                fs::create_dir(&pending).unwrap();
            } else {
                fs::write(&pending, b"must not recover").unwrap();
            }
            let before = tree(&temp.root);
            assert!(read_progress_for_backup(&storage.dir).is_err());
            assert_eq!(
                read_progress_typed(&storage.dir, 10000)
                    .unwrap()
                    .unwrap()
                    .wire_version,
                1
            );
            assert_eq!(
                storage.read_progress().unwrap().chats[0].draft,
                "保持する下書き"
            );
            assert_eq!(tree(&temp.root), before);
        }
    }

    #[test]
    fn r05_unknown_malformed_duplicate_and_unknown_field_refuse_without_writes() {
        for raw in [
            v2("null").replace("\"version\":2", "\"version\":99"),
            "{".into(),
            v2("null").replacen('{', "{\"version\":2,", 1),
            v2("null").replacen('{', "{\"audio_history\":null,", 1),
            v2("null").replacen('{', "{\"unknown\":true,", 1),
        ] {
            let temp = Temp::new();
            let root = temp.root.join("host");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("progress.json"), &raw).unwrap();
            assert!(
                serde_json::from_str::<Progress>(&raw).is_err(),
                "negative fixture"
            );
            let before = tree(&temp.root);
            assert!(read_progress_for_backup(&root).is_err());
            assert!(read_progress_typed(&root, 10000).is_err());
            assert_eq!(tree(&temp.root), before);
        }
    }

    #[test]
    fn r05_exact_bound_and_production_oversize_remain_strict() {
        let temp = Temp::new();
        let root = temp.root.join("host");
        fs::create_dir(&root).unwrap();
        let path = root.join("progress.json");
        fs::write(&path, RAW).unwrap();
        let before = tree(&temp.root);
        assert!(read_progress_for_backup(&root).unwrap().is_some());
        assert!(read_progress_typed(&root, RAW.len() as u64)
            .unwrap()
            .is_some());
        assert_eq!(
            read_progress_typed(&root, RAW.len() as u64 - 1).unwrap_err(),
            ProgressReadError::LimitExceeded
        );
        assert_eq!(tree(&temp.root), before);
        let file = File::create(&path).unwrap();
        file.set_len(crate::commit::PROGRESS_LIMIT + 1).unwrap();
        drop(file);
        let before = tree(&temp.root);
        assert!(read_progress_for_backup(&root).is_err());
        assert_eq!(
            read_progress_typed(&root, crate::commit::PROGRESS_LIMIT).unwrap_err(),
            ProgressReadError::LimitExceeded
        );
        assert_eq!(tree(&temp.root), before);
    }

    #[test]
    fn r05_actual_sharing_denial_is_io_and_retry_reads_identical_bytes() {
        let temp = Temp::new();
        let root = temp.root.join("host");
        fs::create_dir(&root).unwrap();
        let path = root.join("progress.json");
        fs::write(&path, RAW).unwrap();
        let before = tree(&temp.root);
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert_eq!(
            fs::read(&path).unwrap_err().raw_os_error(),
            Some(32),
            "fixture must fail real read"
        );
        let backup = read_progress_for_backup(&root);
        let strict = read_progress_typed(&root, 10000);
        drop(held);
        assert!(backup.is_err());
        assert_eq!(strict.unwrap_err(), ProgressReadError::Io);
        assert_eq!(tree(&temp.root), before);
        assert_eq!(
            read_progress_for_backup(&root).unwrap().unwrap().chats[0].draft,
            "保持する下書き"
        );
        assert_eq!(tree(&temp.root), before);
    }

    #[test]
    fn b_wb1_write_block_refuses_internal_backup_without_parent_contamination() {
        use std::{
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        const CASE: &str = "store::i2_backup_path_tests::b_wb1_write_block_refuses_internal_backup_without_parent_contamination";
        const CHILD: &str = "WW5_I2_BACKUP_WRITE_BLOCK_CHILD";
        const MARKER: &str = "WW5_BACKUP_WRITE_BLOCK_CHILD_OK";
        if std::env::var(CHILD).as_deref() == Ok(CASE) {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(storage.dir.join("progress.json"), RAW).unwrap();
            let mut current: Progress = serde_json::from_str(RAW).unwrap();
            current.chats[0].draft = "保存停止中の未保存下書き".into();
            current.validate().unwrap();
            assert!(storage.read_progress().unwrap().audio_history.is_none());
            assert!(current.audio_history.is_none());
            let caller = serde_json::to_value(&current).unwrap();
            let before = tree(&temp.root);
            let guard = acquire_progress_write().unwrap();
            guard.block_writes();
            drop(guard);

            assert!(crate::backup::preserve_current_progress(&storage, &current).is_err());
            assert_eq!(tree(&temp.root), before, "memory refusal must not write");
            assert_eq!(serde_json::to_value(&current).unwrap(), caller);
            assert_eq!(
                acquire_progress_write().unwrap_err(),
                ProgressGateError::WriteBlocked
            );
            drop(storage);
            drop(temp);
            println!("{MARKER}");
            return;
        }

        let guard = acquire_progress_write().expect("parent begins writable");
        assert_eq!(guard.ensure_writable(), Ok(()));
        drop(guard);
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([CASE, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, CASE)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut timed_out = false;
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timed_out = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!(
            "B-WB1 child status={} timeout={timed_out}\n{stdout}\n{stderr}",
            output.status
        );
        assert!(!timed_out, "child killed/reaped after 15s");
        assert!(output.status.success(), "child must complete successfully");
        assert!(
            stdout.contains("running 1 test")
                && stdout.contains("1 passed; 0 failed")
                && stdout.contains(MARKER),
            "zero-case success must not pass: {stdout}"
        );
        assert!(
            tree(&temp.root).is_empty(),
            "child-owned fixtures must be removed"
        );
        let guard = acquire_progress_write().expect("child block must not contaminate parent");
        assert_eq!(guard.ensure_writable(), Ok(()));
    }
}

#[cfg(all(test, windows))]
mod i2_progress_tests {
    use super::*;
    use crate::store::i2_gate_tests::{tree, Temp};
    use crate::store::i2_migration_tests::RAW_V1;
    use std::{
        os::windows::fs::OpenOptionsExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const MIN_V1: &str = r#"{"version":1,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{}}"#;
    const ROOT: &str = r#"{"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","bytes":12}"#;
    fn v2(history: &str) -> String {
        MIN_V1.replace(
            "\"version\":1",
            &format!("\"version\":2,\"audio_history\":{history}"),
        )
    }
    fn raw_full_v1() -> String {
        // Literal sentinels, not a Progress serializer: all legacy top-level fields.
        RAW_V1.replace(r#""settings":{"topic":"合成・日本語"}"#, r#""settings":{"codex_path":"fixture-codex","codex_model":"fixture-model","codex_effort":"high","examples_per_word":7,"batch_words":8,"minutes":9,"new_per_day":4,"skills":["Usage"],"topic":"合成・日本語","font_scale":1.25,"ai_daily_limit":11,"voice_id":"fixture-voice","slow_speech":true,"speech_rate":1.5,"speech_volume":0.75,"speech_repeat":true,"page_tint":{"rgb":[1,2,3],"depth":21},"input_tint":{"rgb":[4,5,6],"depth":22}}"#)
            .replace(r#""reviews":[]"#, r#""reviews":[{"key":"lesson|Recall","at":12,"date":"2026-10-08","grade":"Good","assisted":true,"method":"fixture-method","first":false,"elapsed_days":1.25,"seconds":13,"self_assessed":true}]"#)
            .replacen("{", concat!("{",
                r#""deleted_entries":["deleted-sentinel"],"chat_action":["fixture-chat",{"operation":"Append","base":"base-sentinel","entry_id":"kept-entry"}],"deck_versions":{"deck-key":"deck-revision"},"writing_logs":[{"key":"writing-key","at":14,"problem":{"japanese":"合成問題","situation":"situation","target":"target","reference":"reference"},"answer":"answer-sentinel","feedback":"feedback-sentinel","revision":true}],"material_draft":{"mode":"New","baseline":null,"candidate":{"id":"draft-id","base":"draft-base","meaning":"draft-meaning","level":"draft-level","business":"draft-business","elevated":"draft-elevated","register":"draft-register","usage":"draft-usage","context":"draft-context","example":"draft-example","translation":"draft-translation","answers":["draft-answer"],"question":"draft-question","explanation":"draft-explanation","tag":"draft-tag"},"source":{"entry_id":"draft-id","conversation_id":"fixture-chat","exchange_indices":[],"at":15,"mode":"New"},"notices":["draft-notice"]},"#), 1)
    }
    fn subset(expected: &serde_json::Value, actual: &serde_json::Value, path: &str) {
        match expected {
            serde_json::Value::Object(fields) => {
                for (key, value) in fields {
                    if path.is_empty() && key == "version" {
                        continue;
                    }
                    subset(
                        value,
                        actual
                            .get(key)
                            .unwrap_or_else(|| panic!("lost {path}/{key}")),
                        &format!("{path}/{key}"),
                    );
                }
            }
            serde_json::Value::Array(values) => {
                let found = actual.as_array().expect(path);
                assert_eq!(found.len(), values.len(), "{path}");
                for (i, (a, b)) in values.iter().zip(found).enumerate() {
                    subset(a, b, &format!("{path}/{i}"));
                }
            }
            _ => assert_eq!(actual, expected, "{path}"),
        }
    }
    fn kind(bytes: &[u8]) -> Result<(), ProgressReadError> {
        decode_progress(bytes).map(|_| ())
    }

    #[test]
    fn s01_all_legacy_fields_survive_public_and_typed_normalization() {
        let raw = raw_full_v1();
        let expected: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let public: Progress =
            serde_json::from_str(&raw).expect("handwritten full source must decode");
        public
            .validate()
            .expect("full source must be structurally valid");
        subset(&expected, &serde_json::to_value(&public).unwrap(), "");
        assert_eq!(public.version, 2);
        let decoded = decode_progress(raw.as_bytes()).unwrap();
        assert_eq!(decoded.wire_version, 1);
        assert_eq!(decoded.progress.version, 2);
        subset(
            &expected,
            &serde_json::to_value(&decoded.progress).unwrap(),
            "",
        );
        let normalized =
            normalize_progress(serde_json::from_str::<ProgressWire>(&raw).unwrap()).unwrap();
        assert_eq!(normalized.wire_version, 1);
        assert_eq!(normalized.progress.version, 2);
        subset(
            &expected,
            &serde_json::to_value(normalized.progress).unwrap(),
            "",
        );
    }
    #[test]
    fn s01_missing_legacy_fields_and_settings_keep_exact_defaults() {
        let p: Progress = serde_json::from_str(MIN_V1).unwrap();
        let s = &p.settings;
        assert_eq!(
            (&s.codex_path, &s.codex_model, &s.codex_effort),
            (&"codex".to_owned(), &String::new(), &String::new())
        );
        assert_eq!(
            (
                s.examples_per_word,
                s.batch_words,
                s.minutes,
                s.new_per_day,
                s.ai_daily_limit
            ),
            (6, 5, 5, 3, 10)
        );
        assert_eq!(s.skills, [Skill::Recall, Skill::Usage]);
        assert_eq!(s.topic, "すべて");
        assert_eq!(s.font_scale, 0.8);
        assert_eq!(
            (
                s.voice_id.as_str(),
                s.slow_speech,
                s.speech_rate,
                s.speech_volume,
                s.speech_repeat
            ),
            ("", false, None, 0.5, false)
        );
        assert_eq!(
            s.page_tint,
            TintChoice {
                rgb: [0, 0, 0],
                depth: 0
            }
        );
        assert_eq!(
            s.input_tint,
            TintChoice {
                rgb: [0, 0, 0],
                depth: 0
            }
        );
        assert!(
            p.deleted_entries.is_empty()
                && p.chat_action.is_none()
                && p.deck_versions.is_empty()
                && p.writing_logs.is_empty()
                && p.japanese_drafts.is_empty()
                && p.chats.is_empty()
                && p.material_draft.is_none()
                && p.material_sources.is_empty()
                && p.audio_history.is_none()
        );
        assert_eq!(p.version, 2);
        assert_eq!(decode_progress(MIN_V1.as_bytes()).unwrap().wire_version, 1);
    }
    #[test]
    fn s02_null_and_structural_root_are_accepted_without_closure_io() {
        for history in ["null", ROOT] {
            let raw = v2(history);
            let p: Progress = serde_json::from_str(&raw).unwrap();
            p.validate().unwrap();
            let expected: Option<RootRef> = serde_json::from_str(history).unwrap();
            assert_eq!(p.audio_history, expected);
            let decoded = decode_progress(raw.as_bytes()).unwrap();
            assert_eq!(decoded.wire_version, 2);
            assert_eq!(decoded.progress.audio_history, expected);
            let serialized = serde_json::to_value(&p).unwrap();
            assert_eq!(
                serialized.get("audio_history"),
                Some(&serde_json::from_str::<serde_json::Value>(history).unwrap())
            );
        }
        let v1null = MIN_V1.replacen("{", "{\"audio_history\":null,", 1);
        assert_eq!(decode_progress(v1null.as_bytes()).unwrap().wire_version, 1);
    }
    #[test]
    fn s02_strict_raw_documents_reject_duplicates_missing_types_and_invalid_structure() {
        let mut cases = vec![
            v2("null").replace(",\"audio_history\":null", ""),
            MIN_V1.replacen("{", &format!("{{\"audio_history\":{ROOT},"), 1),
            v2("null").replacen("{", "{\"version\":2,", 1),
            v2("null").replacen("{", "{\"audio_history\":null,", 1),
            v2("null").replacen("{", "{\"unrecognized\":0,", 1),
            v2("{}"),
            v2(&ROOT.replace("\"bytes\":12", "\"bytes\":0")),
            v2(&ROOT.replace("\"bytes\":12", "\"bytes\":8388609")),
            v2(&ROOT.replace("aaaaaaaa", "zzzzzzzz")),
            format!("{} false", v2("null")),
            "{".into(),
            MIN_V1.replace("\"settings\":{}", "\"settings\":{\"minutes\":0}"),
        ];
        for replacement in [
            "",
            "\"version\":null,",
            "\"version\":\"1\",",
            "\"version\":1.0,",
        ] {
            cases.push(MIN_V1.replace("\"version\":1,", replacement));
        }
        for field in [
            "settings",
            "memories",
            "reviews",
            "suspended",
            "ai_calls",
            "study_seconds",
        ] {
            let mut value: serde_json::Value = serde_json::from_str(MIN_V1).unwrap();
            value.as_object_mut().unwrap().remove(field);
            cases.push(value.to_string());
        }
        let observations: Vec<_> = cases
            .iter()
            .map(|raw| {
                (
                    kind(raw.as_bytes()),
                    serde_json::from_str::<Progress>(raw).is_err(),
                )
            })
            .collect();
        for (i, (typed, public_rejected)) in observations.into_iter().enumerate() {
            assert_eq!(typed, Err(ProgressReadError::InvalidDocument), "row {i}");
            assert!(public_rejected, "row {i}");
        }
    }
    #[test]
    fn s02_well_shaped_unknown_version_is_typed_unsupported() {
        let raw = v2("null").replace("\"version\":2", "\"version\":99");
        assert_eq!(
            kind(raw.as_bytes()),
            Err(ProgressReadError::UnsupportedVersion)
        );
        assert!(serde_json::from_str::<Progress>(&raw).is_err());
    }
    #[test]
    fn s03_typed_read_has_exact_limit_and_only_verified_missing_leaf_is_none() {
        let temp = Temp::new();
        let root = temp.root.join("host");
        fs::create_dir(&root).unwrap();
        assert!(read_progress_typed(&root, 1).unwrap().is_none());
        fs::write(root.join("progress.json"), MIN_V1).unwrap();
        let before = tree(&temp.root);
        let exact = read_progress_typed(&root, MIN_V1.len() as u64)
            .unwrap()
            .unwrap();
        assert_eq!((exact.wire_version, exact.progress.version), (1, 2));
        assert_eq!(
            read_progress_typed(&root, MIN_V1.len() as u64 - 1).unwrap_err(),
            ProgressReadError::LimitExceeded
        );
        assert!(tree(&temp.root) == before);
    }
    #[test]
    fn s03_unsafe_and_missing_paths_never_become_empty_history() {
        let mut observed = vec![];
        for placement in 0..8 {
            let mut temp = Temp::new();
            let parent = temp.root.join("parent");
            let root = parent.join("host");
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join("progress.json"), MIN_V1).unwrap();
            let mut exposed = root.clone();
            let expected = if placement < 2 {
                ProgressReadError::Io
            } else {
                ProgressReadError::UnsafePath
            };
            match placement {
                0 => exposed = temp.root.join("absent"),
                1 => exposed = temp.root.join("absent/host"),
                2 => {
                    exposed = temp.root.join("file-root");
                    fs::write(&exposed, b"file").unwrap();
                }
                3 => {
                    let file = temp.root.join("file-parent");
                    fs::write(&file, b"file").unwrap();
                    exposed = file.join("host");
                }
                4 => {
                    fs::remove_file(root.join("progress.json")).unwrap();
                    fs::create_dir(root.join("progress.json")).unwrap();
                }
                5 => {
                    let link = temp.root.join("alias");
                    temp.junction(&link, &root);
                    exposed = link;
                }
                6 => {
                    let link = temp.root.join("alias");
                    temp.junction(&link, &parent);
                    exposed = link.join("host");
                }
                _ => {
                    fs::remove_file(root.join("progress.json")).unwrap();
                    let target = temp.root.join("target");
                    fs::create_dir(&target).unwrap();
                    temp.junction(&root.join("progress.json"), &target);
                }
            }
            let before = tree(&temp.root);
            let result = read_progress_typed(&exposed, 10000).map(|_| ());
            observed.push((placement, result, expected, tree(&temp.root) == before));
        }
        for (placement, result, expected, same) in observed {
            assert_eq!(result, Err(expected), "placement {placement}");
            assert!(same);
        }
    }
    #[test]
    fn s03_real_read_denial_is_io_for_typed_read_public_read_and_head() {
        let temp = Temp::new();
        let storage = Storage::at(temp.root.join("host")).unwrap();
        let path = storage.dir.join("progress.json");
        fs::write(&path, MIN_V1).unwrap();
        let before = tree(&temp.root);
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let error = fs::read(&path).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(32));
        eprintln!(
            "S read fixture: actual read denied with {:?}",
            error.raw_os_error()
        );
        let typed = read_progress_typed(&storage.dir, 10000).map(|_| ());
        let public = storage.read_progress();
        let head = ProgressHistoryHead.read_current(&storage);
        drop(held);
        assert_eq!(typed, Err(ProgressReadError::Io));
        assert!(public.is_err());
        assert_eq!(head.unwrap_err().kind, HistoryErrorKind::Io);
        assert!(tree(&temp.root) == before);
    }
    #[test]
    fn s03_head_preserves_typed_error_categories() {
        for (raw, expected) in [
            ("{".to_owned(), HistoryErrorKind::InvalidDocument),
            (
                v2("null").replace("\"version\":2", "\"version\":99"),
                HistoryErrorKind::UnsupportedVersion,
            ),
        ] {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(storage.dir.join("progress.json"), raw).unwrap();
            let before = tree(&temp.root);
            assert_eq!(
                ProgressHistoryHead.read_current(&storage).unwrap_err().kind,
                expected
            );
            assert!(storage.read_progress().is_err());
            assert!(tree(&temp.root) == before);
        }
        let temp = Temp::new();
        let storage = Storage::at(temp.root.join("host")).unwrap();
        fs::create_dir(storage.dir.join("progress.json")).unwrap();
        let before = tree(&temp.root);
        assert_eq!(
            ProgressHistoryHead.read_current(&storage).unwrap_err().kind,
            HistoryErrorKind::UnsafePath
        );
        assert!(tree(&temp.root) == before);
    }
    #[test]
    fn s03_head_reports_limit_exceeded_without_reading_or_rewriting_large_leaf() {
        let temp = Temp::new();
        let storage = Storage::at(temp.root.join("host")).unwrap();
        let path = storage.dir.join("progress.json");
        let file = File::create(&path).unwrap();
        file.set_len(crate::commit::PROGRESS_LIMIT + 1).unwrap();
        drop(file);
        let result = ProgressHistoryHead.read_current(&storage);
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            crate::commit::PROGRESS_LIMIT + 1
        );
        assert_eq!(fs::read_dir(&storage.dir).unwrap().count(), 2);
        assert_eq!(result.unwrap_err().kind, HistoryErrorKind::LimitExceeded);
    }
    #[test]
    fn s03_write_blocked_pure_read_uses_no_gate_and_leaves_pending_untouched() {
        const CASE:&str="store::i2_progress_tests::s03_write_blocked_pure_read_uses_no_gate_and_leaves_pending_untouched";
        const CHILD: &str = "WW5_I2_PROGRESS_CHILD";
        if std::env::var(CHILD).as_deref() == Ok(CASE) {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(storage.dir.join("progress.json"), MIN_V1).unwrap();
            fs::write(
                storage.dir.join("pending-material-commit.json"),
                b"must never recover",
            )
            .unwrap();
            let before = tree(&temp.root);
            #[cfg(not(feature = "early-trial"))]
            assert!(!storage.progress_writes_blocked());
            let guard = acquire_progress_write().unwrap();
            #[cfg(not(feature = "early-trial"))]
            assert!(!storage.progress_writes_blocked());
            guard.block_writes();
            #[cfg(not(feature = "early-trial"))]
            assert!(storage.progress_writes_blocked());
            drop(guard);
            #[cfg(not(feature = "early-trial"))]
            assert!(storage.progress_writes_blocked());
            assert_eq!(storage.read_progress().unwrap().version, 2);
            assert_eq!(ProgressHistoryHead.read_current(&storage).unwrap(), None);
            assert!(storage.load().is_err());
            #[cfg(not(feature = "early-trial"))]
            assert!(storage.progress_writes_blocked());
            assert!(tree(&temp.root) == before);
            println!("WW5_PROGRESS_CHILD_OK");
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([CASE, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, CASE)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut timed_out = false;
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timed_out = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!timed_out, "child killed/reaped after 15s");
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("running 1 test")
                && stdout.contains("1 passed; 0 failed")
                && stdout.contains("WW5_PROGRESS_CHILD_OK")
        );
    }
}

#[cfg(all(test, windows))]
mod i2_normal_save_tests {
    use super::*;
    use crate::{
        audio_history::*,
        store::i2_gate_tests::{tree, Temp},
        store::i2_migration_tests::{Faults, HASH, RAW_V1},
    };
    use std::{
        cell::RefCell,
        os::windows::fs::OpenOptionsExt,
        process::{Command, Stdio},
        sync::{atomic::AtomicUsize, mpsc, Arc, Barrier},
        time::{Duration, Instant},
    };
    const LIMIT: u64 = 100_000;
    const A: &[u8] =
        br#"{"schema_version":1,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}}"#;
    const A_HASH: &str = "ad4eb5ad867a175c2c85b92de9486ce9a68e76af08b36e1a5e44433670f7f7f0";
    const MIN: &str = r#"{"version":2,"audio_history":null,"settings":{},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{}}"#;
    struct Fixture {
        storage: Storage,
        temp: Temp,
        a: RootRef,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            let a = RootRef::new(BlobRef {
                sha256: Sha256::parse(A_HASH).unwrap(),
                bytes: 82,
            });
            fs::create_dir_all(storage.dir.join("audio-history/assets")).unwrap();
            fs::write(blob_path(&storage.dir, a.as_blob()), A).unwrap();
            let raw = MIN.replace(
                "\"audio_history\":null",
                &format!(r#""audio_history":{{"sha256":"{A_HASH}","bytes":82}}"#),
            );
            fs::write(storage.dir.join("progress.json"), raw).unwrap();
            fs::write(storage.dir.join("custom.tsv"), crate::model::BUILTIN_DECK).unwrap();
            fs::write(
                storage.dir.join("keep.bin"),
                b"synthetic outside-history bytes",
            )
            .unwrap();
            let actual = HistoryReader::new(&storage)
                .verify_closure(&a)
                .expect("handwritten root fixture");
            assert_eq!(actual.objects, vec![a.as_blob().clone()]);
            assert_eq!(actual.total_bytes, 82);
            Self { storage, temp, a }
        }
        fn path(&self) -> PathBuf {
            self.storage.dir.join("progress.json")
        }
        fn ledger(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            tree(&self.temp.root)
        }
        fn candidate(&self) -> Progress {
            let mut p: Progress = serde_json::from_str(MIN).unwrap();
            p.settings.topic = "candidate topic".into();
            p
        }
        fn next(&self, p: &Progress) -> Vec<u8> {
            let mut next = p.clone();
            next.audio_history = Some(self.a.clone());
            serde_json::to_vec_pretty(&next).unwrap()
        }
        fn daily(&self) -> PathBuf {
            self.storage.dir.join("backups").join(format!(
                "progress-{}.json",
                chrono::Local::now().format("%Y-%m-%d")
            ))
        }
        fn hash(&self) -> PathBuf {
            self.storage
                .dir
                .join(format!("backups/progress-v1-{HASH}.json"))
        }
        fn with_trial(&mut self) -> (BlobRef, BlobRef) {
            let original = put(&self.storage.dir, b"independent synthetic original");
            let trial = TrialRevision {
                schema_version: 1,
                id: TrialId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                revision: 1,
                previous: None,
                created_at: RecordedAt {
                    utc_millis: 1_700_000_000_000,
                    offset_minutes: 540,
                },
                input: FrozenInput {
                    audio: AudioSnapshot {
                        original: original.clone(),
                        format: AudioFormat::Wav,
                        rate: 8000,
                        channels: 1,
                        frames: 1,
                        origin: Origin::Imported,
                        warnings: vec![],
                    },
                    reference: ReferenceSnapshot {
                        text: "Synthetic reference".into(),
                        sha256: digest(b"Synthetic reference"),
                        source: None,
                    },
                    goal: None,
                    capture: CaptureProfile {
                        device: None,
                        distance: None,
                        gain: None,
                        environment: None,
                        confirmed_at: None,
                        version: digest(
                            br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                        ),
                    },
                },
                claim: PracticeClaim::Reference,
                match_evidence: vec![],
                analysis: BTreeMap::new(),
                advice: BTreeMap::new(),
                reflections: vec![],
                trashed_at: None,
            };
            trial.validate().unwrap();
            let trial_ref = put(&self.storage.dir, &serde_json::to_vec(&trial).unwrap());
            let root = HistoryRoot {
                schema_version: 1,
                revision: 1,
                next_save_sequence: 2,
                trials: BTreeMap::from([(
                    trial.id,
                    TrialHead {
                        document: trial_ref.clone(),
                        admitted_sequence: 1,
                    },
                )]),
                receipts: BTreeMap::new(),
            };
            root.validate().unwrap();
            self.a = RootRef::new(put(&self.storage.dir, &serde_json::to_vec(&root).unwrap()));
            let mut current: Progress = serde_json::from_str(MIN).unwrap();
            current.audio_history = Some(self.a.clone());
            fs::write(self.path(), serde_json::to_vec(&current).unwrap()).unwrap();
            let mut expected = vec![
                self.a.as_blob().clone(),
                trial_ref.clone(),
                original.clone(),
            ];
            expected.sort_by(|a, b| a.sha256.cmp(&b.sha256));
            let actual = HistoryReader::new(&self.storage)
                .verify_closure(&self.a)
                .unwrap();
            assert_eq!(actual.objects, expected);
            assert_eq!(
                actual.total_bytes,
                expected.iter().map(|r| r.bytes).sum::<u64>()
            );
            (original, trial_ref)
        }
    }
    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&crate::assets::sha256(bytes).unwrap()).unwrap()
    }
    fn blob_path(root: &Path, r: &BlobRef) -> PathBuf {
        root.join("audio-history/assets")
            .join(format!("{}.bin", r.sha256.as_str()))
    }
    fn put(root: &Path, bytes: &[u8]) -> BlobRef {
        let r = BlobRef {
            sha256: digest(bytes),
            bytes: bytes.len() as u64,
        };
        fs::write(blob_path(root, &r), bytes).unwrap();
        r
    }
    fn writable() {
        let guard =
            acquire_progress_write().expect("pre-publish/known-old failure must not set block");
        let state = guard.ensure_writable();
        drop(guard);
        assert_eq!(state, Ok(()));
    }
    fn isolated(case: &str, body: impl FnOnce()) {
        const CHILD: &str = "WW5_I2_NORMAL_CHILD";
        if std::env::var(CHILD).as_deref() == Ok(case) {
            body();
            println!("WW5_NORMAL_CHILD_OK:{case}");
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, case)
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut timeout = false;
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                timeout = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&output.stdout);
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(!timeout, "child killed/reaped at 15s\n{out}\n{err}");
        assert!(output.status.success(), "{out}\n{err}");
        assert!(
            out.contains("running 1 test")
                && out.contains("1 passed; 0 failed")
                && out.contains(&format!("WW5_NORMAL_CHILD_OK:{case}"))
        );
    }

    #[test]
    fn n02_raw_reader_returns_exact_unparsed_bytes_and_verified_absence() {
        let f = Fixture::new();
        let malformed = b"{ deliberately undecodable raw bytes";
        fs::write(f.path(), malformed).unwrap();
        assert!(decode_progress(malformed).is_err());
        let before = f.ledger();
        assert_eq!(
            read_progress_bytes(&f.storage.dir, malformed.len() as u64).unwrap(),
            Some(malformed.to_vec())
        );
        assert!(f.ledger() == before);
        assert_eq!(
            read_progress_bytes(&f.storage.dir, malformed.len() as u64 - 1),
            Err(ProgressReadError::LimitExceeded)
        );
        fs::remove_file(f.path()).unwrap();
        assert_eq!(read_progress_bytes(&f.storage.dir, LIMIT).unwrap(), None);
    }
    #[test]
    fn n02_preflight_rejections_preserve_all_bytes_and_do_not_publish_or_block() {
        for case in 0..11 {
            let mut f = Fixture::new();
            let mut candidate = f.candidate();
            let mut limit = LIMIT;
            match case {
                0 => fs::write(f.path(), MIN.replace("\"version\":2", "\"version\":99")).unwrap(),
                1 => fs::write(f.path(), b"broken metadata").unwrap(),
                2 => {
                    fs::remove_file(blob_path(&f.storage.dir, f.a.as_blob())).unwrap();
                    assert!(HistoryReader::new(&f.storage).verify_closure(&f.a).is_err());
                }
                3 => {
                    let (_, trial_ref) = f.with_trial();
                    let raw = fs::read_to_string(blob_path(&f.storage.dir, &trial_ref)).unwrap();
                    let unknown = put(
                        &f.storage.dir,
                        raw.replace("\"schema_version\":1", "\"schema_version\":99")
                            .as_bytes(),
                    );
                    let mut root: HistoryRoot = serde_json::from_slice(
                        &fs::read(blob_path(&f.storage.dir, f.a.as_blob())).unwrap(),
                    )
                    .unwrap();
                    root.trials.values_mut().next().unwrap().document = unknown;
                    f.a = RootRef::new(put(&f.storage.dir, &serde_json::to_vec(&root).unwrap()));
                    let mut p: Progress = serde_json::from_str(MIN).unwrap();
                    p.audio_history = Some(f.a.clone());
                    fs::write(f.path(), serde_json::to_vec(&p).unwrap()).unwrap();
                    assert!(HistoryReader::new(&f.storage)
                        .read_snapshot(Some(&f.a))
                        .root
                        .is_some());
                    assert_eq!(
                        HistoryReader::new(&f.storage)
                            .verify_closure(&f.a)
                            .unwrap_err()
                            .kind,
                        HistoryErrorKind::UnsupportedVersion
                    );
                }
                4 | 5 => {
                    let (original, _) = f.with_trial();
                    if case == 4 {
                        fs::remove_file(blob_path(&f.storage.dir, &original)).unwrap();
                    } else {
                        fs::write(blob_path(&f.storage.dir, &original), b"damaged original")
                            .unwrap();
                    }
                    assert!(HistoryReader::new(&f.storage)
                        .read_snapshot(Some(&f.a))
                        .root
                        .is_some());
                    assert!(HistoryReader::new(&f.storage).verify_closure(&f.a).is_err());
                }
                6 => candidate.settings.minutes = 0,
                7 => fs::write(
                    f.storage.dir.join("pending-material-commit.json"),
                    b"pending must not be recovered",
                )
                .unwrap(),
                8 => fs::create_dir(f.storage.dir.join("pending-material-commit.json")).unwrap(),
                9 => {
                    fs::write(f.path(), format!("{MIN}{}", " ".repeat(8192))).unwrap();
                    limit = 4096;
                }
                _ => {
                    limit = f.next(&candidate).len() as u64 - 1;
                    assert!(fs::metadata(f.path()).unwrap().len() < limit);
                }
            }
            let before = f.ledger();
            let input = serde_json::to_vec(&candidate).unwrap();
            let calls = Cell::new(0);
            let faults = Faults::new(None);
            let result =
                f.storage
                    .save_progress_with_publisher(&candidate, limit, &faults, |_, _| {
                        calls.set(calls.get() + 1);
                        Ok(())
                    });
            assert!(result.is_err(), "preflight case {case}");
            assert_eq!(calls.get(), 0, "case {case}");
            assert!(faults.seen.borrow().is_empty());
            assert!(f.ledger() == before, "case {case}");
            assert_eq!(serde_json::to_vec(&candidate).unwrap(), input);
            writable();
        }
    }
    #[test]
    fn n02_exact_completed_candidate_limit_succeeds_with_root_inheritance() {
        let f = Fixture::new();
        let candidate = f.candidate();
        let expected = f.next(&candidate);
        let faults = Faults::new(None);
        let saved = f
            .storage
            .save_progress_with_limit_and_faults(&candidate, expected.len() as u64, &faults)
            .unwrap();
        assert_eq!(fs::read(f.path()).unwrap(), expected);
        assert_eq!(saved.audio_history, Some(f.a));
        assert!(
            faults.seen.borrow().is_empty(),
            "N must not fire pointer checkpoints or migration for old v2"
        );
    }
    #[test]
    fn n03_v1_exact_hash_daily_backup_and_migration_fault_boundaries() {
        for fail in [
            None,
            Some(ProgressCheckpoint::BeforeMigrationBackup),
            Some(ProgressCheckpoint::AfterMigrationBackup),
        ] {
            let f = Fixture::new();
            fs::write(f.path(), RAW_V1).unwrap();
            let before = f.ledger();
            let candidate: Progress = serde_json::from_str(RAW_V1).unwrap();
            let faults = Faults::new(fail);
            let saved = f
                .storage
                .save_progress_with_limit_and_faults(&candidate, LIMIT, &faults);
            let expected = if fail == Some(ProgressCheckpoint::BeforeMigrationBackup) {
                vec![ProgressCheckpoint::BeforeMigrationBackup]
            } else {
                vec![
                    ProgressCheckpoint::BeforeMigrationBackup,
                    ProgressCheckpoint::AfterMigrationBackup,
                ]
            };
            assert_eq!(*faults.seen.borrow(), expected);
            if fail.is_none() {
                let saved = saved.unwrap();
                assert_eq!(saved.version, 2);
                assert_eq!(saved.audio_history, None);
                assert_eq!(fs::read(f.hash()).unwrap(), RAW_V1.as_bytes());
                assert_eq!(fs::read(f.daily()).unwrap(), RAW_V1.as_bytes());
                assert_eq!(
                    fs::read_dir(f.storage.dir.join("backups")).unwrap().count(),
                    2
                );
                assert_eq!(
                    fs::read(f.path()).unwrap(),
                    serde_json::to_vec_pretty(&saved).unwrap()
                );
            } else {
                assert!(saved.is_err());
                let mut expected = before;
                if fail == Some(ProgressCheckpoint::AfterMigrationBackup) {
                    expected.insert(PathBuf::from("host/backups"), vec![]);
                    expected.insert(
                        PathBuf::from(format!("host/backups/progress-v1-{HASH}.json")),
                        RAW_V1.as_bytes().to_vec(),
                    );
                }
                assert!(f.ledger() == expected);
            }
            writable();
        }
    }
    #[test]
    fn n03b_daily_directory_rejection_retains_only_prior_verified_hash_backup() {
        for mode in 0..3 {
            let f = Fixture::new();
            let old = if mode == 2 { MIN } else { RAW_V1 };
            fs::write(f.path(), old).unwrap();
            fs::create_dir_all(f.daily()).unwrap();
            if mode == 1 {
                fs::write(f.hash(), RAW_V1).unwrap();
            }
            let before = f.ledger();
            let calls = Cell::new(0);
            let faults = Faults::new(None);
            let result =
                f.storage
                    .save_progress_with_publisher(&f.candidate(), LIMIT, &faults, |_, _| {
                        calls.set(calls.get() + 1);
                        Ok(())
                    });
            assert!(result.is_err());
            assert_eq!(calls.get(), 0);
            let mut expected = before;
            if mode == 0 {
                expected.insert(
                    PathBuf::from(format!("host/backups/progress-v1-{HASH}.json")),
                    RAW_V1.as_bytes().to_vec(),
                );
            }
            assert!(
                f.ledger() == expected,
                "mode {mode}: first migration hash is retained, not rolled back"
            );
            writable();
        }
    }
    #[test]
    fn n03b_daily_reparse_is_rejected_and_existing_regular_daily_is_not_replaced() {
        let mut f = Fixture::new();
        fs::create_dir(f.storage.dir.join("backups")).unwrap();
        let target = f.temp.root.join("daily-target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), b"outside daily target").unwrap();
        let daily = f.daily();
        f.temp.junction(&daily, &target);
        let before = f.ledger();
        let calls = Cell::new(0);
        assert!(f
            .storage
            .save_progress_with_publisher(&f.candidate(), LIMIT, &NoProgressFaults, |_, _| {
                calls.set(calls.get() + 1);
                Ok(())
            })
            .is_err());
        assert_eq!(calls.get(), 0);
        assert!(f.ledger() == before);
        writable();
        let f = Fixture::new();
        fs::create_dir(f.storage.dir.join("backups")).unwrap();
        fs::write(f.daily(), b"first daily backup retained").unwrap();
        let saved = f.storage.save_progress(&f.candidate()).unwrap();
        assert_eq!(saved.audio_history, Some(f.a.clone()));
        assert_eq!(fs::read(f.daily()).unwrap(), b"first daily backup retained");
    }

    #[test]
    fn n03c_actual_daily_atomic_io_failure_stops_metadata_without_new_block() {
        const SENTINEL: &[u8] = b"fixture-owned locked daily destination";
        const PROBE: &[u8] = b"fixture-owned independent rename probe";
        let f = Fixture::new();
        fs::write(f.path(), RAW_V1).unwrap();
        let before = f.ledger();
        let normal_calls = Cell::new(0);
        let daily_calls = Cell::new(0);
        let atomic_failed = Cell::new(false);
        let rename_failed = Cell::new(false);
        let rename_code = Cell::new(None);
        let read_code = Cell::new(None);
        let held = RefCell::new(None);
        let sent = RefCell::new(None);
        let faults = Faults::new(None);
        let result = f.storage.save_progress_with_publishers(
            &f.candidate(),
            LIMIT,
            &faults,
            |_, _| {
                normal_calls.set(normal_calls.get() + 1);
                Ok(())
            },
            |path, bytes| {
                daily_calls.set(daily_calls.get() + 1);
                *sent.borrow_mut() = Some((path.to_owned(), bytes.to_vec()));
                if path.parent() != Some(f.storage.dir.join("backups").as_path()) {
                    return Err("fixture refuses an out-of-scope daily path".into());
                }
                let mut file = OpenOptions::new()
                    .create_new(true)
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(path)
                    .map_err(|e| e.to_string())?;
                file.write_all(SENTINEL).map_err(|e| e.to_string())?;
                file.sync_all().map_err(|e| e.to_string())?;
                read_code.set(fs::read(path).err().and_then(|e| e.raw_os_error()));
                let probe = path.parent().unwrap().join("fixture-rename-probe.bin");
                fs::write(&probe, PROBE).map_err(|e| e.to_string())?;
                let rename = fs::rename(&probe, path);
                rename_failed.set(rename.is_err());
                rename_code.set(rename.err().and_then(|e| e.raw_os_error()));
                let actual = atomic_write(path, bytes);
                atomic_failed.set(actual.is_err());
                *held.borrow_mut() = Some(file);
                actual
            },
        );
        drop(held.borrow_mut().take());
        assert_eq!(
            daily_calls.get(),
            1,
            "daily callback/real I/O fixture must be reached"
        );
        assert_eq!(normal_calls.get(), 0);
        assert!(
            atomic_failed.get(),
            "same production atomic_write must itself return Err"
        );
        assert!(result.is_err());
        eprintln!(
            "N03c actual daily atomic Err; independent rename OS={:?}, read OS={:?}",
            rename_code.get(),
            read_code.get()
        );
        assert_eq!(read_code.get(), Some(32));
        assert!(
            rename_failed.get(),
            "independent rename must fail while the destination is held"
        );
        let (daily, bytes) = sent.borrow().clone().unwrap();
        assert_eq!(bytes, RAW_V1.as_bytes());
        assert_eq!(fs::read(&daily).unwrap(), SENTINEL);
        assert_eq!(
            *faults.seen.borrow(),
            [
                ProgressCheckpoint::BeforeMigrationBackup,
                ProgressCheckpoint::AfterMigrationBackup
            ]
        );
        let mut expected = before;
        expected.insert(PathBuf::from("host/backups"), vec![]);
        expected.insert(
            PathBuf::from(format!("host/backups/progress-v1-{HASH}.json")),
            RAW_V1.as_bytes().to_vec(),
        );
        expected.insert(
            daily.strip_prefix(&f.temp.root).unwrap().to_owned(),
            SENTINEL.to_vec(),
        );
        expected.insert(
            PathBuf::from("host/backups/fixture-rename-probe.bin"),
            PROBE.to_vec(),
        );
        assert!(f.ledger()==expected,"only verified migration backup plus explicitly fixture-owned sentinel/probe may remain; atomic temps must be zero");
        writable();

        // All product-result assertions precede these fixture-only controls.
        // Reuse the exact source/destination, changing only the held handle.
        let probe = daily.parent().unwrap().join("fixture-rename-probe.bin");
        fs::rename(&probe, &daily).expect("same rename must succeed after releasing the handle");
        assert_eq!(fs::read(&daily).unwrap(), PROBE);
        expected.remove(&PathBuf::from("host/backups/fixture-rename-probe.bin"));
        let daily_relative = daily.strip_prefix(&f.temp.root).unwrap().to_owned();
        expected.insert(daily_relative.clone(), PROBE.to_vec());
        assert_eq!(f.ledger(), expected);
        atomic_write(&daily, &bytes)
            .expect("same atomic_write must succeed after releasing the handle");
        assert_eq!(fs::read(&daily).unwrap(), RAW_V1.as_bytes());
        expected.insert(daily_relative, RAW_V1.as_bytes().to_vec());
        assert_eq!(f.ledger(), expected);
        eprintln!("N03c unlocked same-path rename and atomic_write succeeded; product ledger/nonblock assertions completed first");
    }
    #[test]
    fn n04_no_write_ok_or_err_confirms_exact_old_without_block() {
        isolated(
            "store::i2_normal_save_tests::n04_no_write_ok_or_err_confirms_exact_old_without_block",
            || {
                for state in 0..3 {
                    for publisher_ok in [true, false] {
                        let f = Fixture::new();
                        if state == 1 {
                            fs::write(f.path(), RAW_V1).unwrap();
                        }
                        if state == 2 {
                            fs::remove_file(f.path()).unwrap();
                        }
                        let old = fs::read(f.path()).ok();
                        let calls = Cell::new(0);
                        let result = f.storage.save_progress_with_publisher(
                            &f.candidate(),
                            LIMIT,
                            &NoProgressFaults,
                            |_, _| {
                                calls.set(calls.get() + 1);
                                if publisher_ok {
                                    Ok(())
                                } else {
                                    Err("same ambiguous publisher message".into())
                                }
                            },
                        );
                        assert_eq!(calls.get(), 1);
                        assert!(result.is_err());
                        assert_eq!(fs::read(f.path()).ok(), old);
                        writable();
                    }
                }
            },
        );
    }
    #[test]
    fn n04_real_atomic_next_is_success_even_when_publisher_returns_err() {
        isolated("store::i2_normal_save_tests::n04_real_atomic_next_is_success_even_when_publisher_returns_err",||{
        for publisher_ok in [true,false]{let f=Fixture::new();let input=f.candidate();let expected=f.next(&input);let calls=Cell::new(0);let sent=RefCell::new(None);let faults=Faults::new(None);let result=f.storage.save_progress_with_publisher(&input,LIMIT,&faults,|path,bytes|{calls.set(calls.get()+1);*sent.borrow_mut()=Some((path.to_owned(),bytes.to_vec()));atomic_write(path,bytes)?;if publisher_ok{Ok(())}else{Err("same ambiguous publisher message".into())}});let saved=result.unwrap();assert_eq!(calls.get(),1);assert_eq!(*sent.borrow(),Some((f.path(),expected.clone())));assert_eq!(fs::read(f.path()).unwrap(),expected);assert_eq!(saved.audio_history,Some(f.a.clone()));assert!(faults.seen.borrow().is_empty());writable();}
    });
    }
    #[test]
    fn n04_equal_old_and_next_prioritizes_success_over_old_failure() {
        isolated("store::i2_normal_save_tests::n04_equal_old_and_next_prioritizes_success_over_old_failure",||{
        let f=Fixture::new();let candidate=f.candidate();let bytes=f.next(&candidate);fs::write(f.path(),&bytes).unwrap();let calls=Cell::new(0);let result=f.storage.save_progress_with_publisher(&candidate,LIMIT,&NoProgressFaults,|_,_|{calls.set(calls.get()+1);Err("same ambiguous publisher message".into())});assert!(result.is_ok());assert_eq!(calls.get(),1);assert_eq!(fs::read(f.path()).unwrap(),bytes);writable();
    });
    }

    fn assert_common_block(f: &mut Fixture, other: &Storage) {
        let gate = acquire_progress_write().map(|guard| drop(guard));
        assert_eq!(gate, Err(ProgressGateError::WriteBlocked));
        let before = f.ledger();
        let candidate = f.candidate();
        assert!(f.storage.save_progress(&candidate).is_err());
        assert!(f.storage.save(&candidate).is_err());
        assert!(f.storage.load().is_err());
        assert!(
            crate::commit::save(&f.storage.dir, crate::model::BUILTIN_DECK, &candidate).is_err()
        );
        assert!(other.save_progress(&candidate).is_err());
        assert!(other.save(&candidate).is_err());
        let original = f.storage.dir.clone();
        f.storage.dir = original.join(".");
        assert!(f.storage.save_progress(&candidate).is_err());
        f.storage.dir = original;
        let request = FrozenHistoryRequest::new(
            HistoryMutation::SetTrash {
                target: TrialTarget {
                    id: TrialId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                    expected: f.a.as_blob().clone(),
                },
                trashed_at: None,
            },
            vec![],
        )
        .unwrap();
        let mut writer =
            HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        let result = writer.prepare(
            OperationId::parse("22222222-2222-4222-8222-000000000001").unwrap(),
            None,
            &request,
        );
        assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Io);
        drop(writer);
        assert!(
            f.ledger() == before,
            "blocked writers must not add or roll back bytes"
        );
        assert!(
            HistoryReader::new(&f.storage)
                .read_snapshot(Some(&f.a))
                .root
                .is_some(),
            "immutable history remains readable without the writer gate"
        );
    }
    fn third_state(mode: u8) {
        let mut f = Fixture::new();
        let other = Storage::at(f.temp.root.join("other")).unwrap();
        let candidate = f.candidate();
        let calls = Cell::new(0);
        let held = RefCell::new(None);
        let denied = Cell::new(None);
        if mode == 3 {
            let probe = f.temp.root.join("read-probe");
            fs::write(&probe, b"probe").unwrap();
            let lock = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&probe)
                .unwrap();
            let error = fs::read(&probe).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(32));
            eprintln!("N read-denial fixture preflight: actual sharing violation 32");
            drop(lock);
            fs::remove_file(probe).unwrap();
        }
        let third = MIN.replace(
            "\"settings\":{}",
            "\"settings\":{\"topic\":\"third-state\"}",
        );
        let result = f.storage.save_progress_with_publisher(
            &candidate,
            LIMIT,
            &NoProgressFaults,
            |path, bytes| {
                calls.set(calls.get() + 1);
                match mode {
                    0 => fs::write(path, third.as_bytes()).map_err(|e| e.to_string())?,
                    1 => fs::write(path, b"broken third state").map_err(|e| e.to_string())?,
                    2 => fs::remove_file(path).map_err(|e| e.to_string())?,
                    _ => {
                        atomic_write(path, bytes)?;
                        let file = OpenOptions::new()
                            .read(true)
                            .share_mode(0)
                            .open(path)
                            .map_err(|e| e.to_string())?;
                        denied.set(fs::read(path).err().and_then(|e| e.raw_os_error()));
                        *held.borrow_mut() = Some(file);
                    }
                }
                Err("same ambiguous publisher message".into())
            },
        );
        drop(held.borrow_mut().take());
        assert_eq!(
            calls.get(),
            1,
            "normal publisher must be reached before classifying third state"
        );
        assert!(result.is_err());
        if mode == 3 {
            assert_eq!(denied.get(), Some(32));
            eprintln!("N actual published-file readback denied: sharing violation 32");
        }
        match mode {
            0 => {
                assert_eq!(fs::read(f.path()).unwrap(), third.as_bytes());
                assert_eq!(
                    f.storage.read_progress().unwrap().settings.topic,
                    "third-state"
                );
            }
            1 => {
                assert_eq!(fs::read(f.path()).unwrap(), b"broken third state");
                assert!(f.storage.read_progress().is_err());
                assert_eq!(
                    ProgressHistoryHead
                        .read_current(&f.storage)
                        .unwrap_err()
                        .kind,
                    HistoryErrorKind::InvalidDocument
                );
            }
            2 => {
                assert!(!f.path().exists());
                assert_eq!(f.storage.read_progress().unwrap().audio_history, None);
            }
            _ => assert_eq!(
                f.storage.read_progress().unwrap().settings.topic,
                candidate.settings.topic
            ),
        }
        assert_common_block(&mut f, &other);
    }
    #[test]
    fn n05_valid_third_bytes_block_all_writers_but_allow_pure_read() {
        isolated("store::i2_normal_save_tests::n05_valid_third_bytes_block_all_writers_but_allow_pure_read",||third_state(0));
    }
    #[test]
    fn n05_corrupt_third_bytes_are_not_rolled_back_or_hidden_by_default() {
        isolated("store::i2_normal_save_tests::n05_corrupt_third_bytes_are_not_rolled_back_or_hidden_by_default",||third_state(1));
    }
    #[test]
    fn n05_disappeared_existing_file_is_unknown_not_known_old_absence() {
        isolated("store::i2_normal_save_tests::n05_disappeared_existing_file_is_unknown_not_known_old_absence",||third_state(2));
    }
    #[test]
    fn n05_real_readback_sharing_denial_sets_common_write_block() {
        isolated(
            "store::i2_normal_save_tests::n05_real_readback_sharing_denial_sets_common_write_block",
            || third_state(3),
        );
    }

    #[test]
    fn n06_callback_reentry_is_rejected_without_deadlock_or_nested_write() {
        isolated("store::i2_normal_save_tests::n06_callback_reentry_is_rejected_without_deadlock_or_nested_write",||{
        let f=Fixture::new();let candidate=f.candidate();let calls=Cell::new(0);let nested=RefCell::new(None);let gate=RefCell::new(None);let before_nested=RefCell::new(None);let after_nested=RefCell::new(None);
        let result=f.storage.save_progress_with_publisher(&candidate,LIMIT,&NoProgressFaults,|path,bytes|{
            calls.set(calls.get()+1);*before_nested.borrow_mut()=Some(f.ledger());*nested.borrow_mut()=Some(f.storage.save_progress(&candidate).map(|_|()));*gate.borrow_mut()=Some(acquire_progress_write().map(|guard|drop(guard)));*after_nested.borrow_mut()=Some(f.ledger());atomic_write(path,bytes)
        });result.unwrap();assert_eq!(calls.get(),1);assert!(nested.borrow().as_ref().unwrap().is_err());assert_eq!(*gate.borrow(),Some(Err(ProgressGateError::Reentrant)));assert_eq!(*before_nested.borrow(),*after_nested.borrow());assert_eq!(fs::read(f.path()).unwrap(),f.next(&candidate));writable();
    });
    }
    #[test]
    fn n06_competing_same_and_distinct_roots_never_overlap_publish_intervals() {
        isolated("store::i2_normal_save_tests::n06_competing_same_and_distinct_roots_never_overlap_publish_intervals",||{
        for same_root in [true,false]{
            let first=Fixture::new();let second=Fixture::new();let expected_root=first.a.clone();let a=Arc::new(first.storage);let b=if same_root{a.clone()}else{Arc::new(second.storage)};let stores=[a.clone(),b.clone()];
            let barrier=Arc::new(Barrier::new(3));let active=Arc::new(AtomicUsize::new(0));let overlap=Arc::new(AtomicBool::new(false));let (events_tx,events_rx)=mpsc::channel();let mut releases=vec![];let mut handles=vec![];
            for (i,storage) in stores.into_iter().enumerate(){let (release_tx,release_rx)=mpsc::channel();releases.push(release_tx);let barrier=barrier.clone();let active=active.clone();let overlap=overlap.clone();let tx=events_tx.clone();
                handles.push(std::thread::spawn(move||{let mut candidate:Progress=serde_json::from_str(MIN).unwrap();candidate.settings.topic=format!("worker-{i}");barrier.wait();let result=storage.save_progress_with_publisher(&candidate,LIMIT,&NoProgressFaults,|path,bytes|{
                    if active.fetch_add(1,Ordering::SeqCst)!=0{overlap.store(true,Ordering::SeqCst);}let _=tx.send(i);let release=release_rx.recv_timeout(Duration::from_secs(3));let result=if release.is_ok(){atomic_write(path,bytes)}else{Err("bounded controller release missing".into())};active.fetch_sub(1,Ordering::SeqCst);result
                });(i,result)}));
            }
            drop(events_tx);barrier.wait();let mut order=vec![];for _ in 0..2 {match events_rx.recv_timeout(Duration::from_secs(4)){Ok(i)=>{order.push(i);let _=releases[i].send(());},Err(_)=>break,}}drop(releases);let results:Vec<_>=handles.into_iter().map(|h|h.join().unwrap()).collect();
            assert_eq!(order.len(),2,"both real publish intervals must be observed, not silence");assert!(!overlap.load(Ordering::SeqCst));assert_eq!(active.load(Ordering::SeqCst),0);
            for (i,result) in results{let saved=result.unwrap();assert_eq!(saved.settings.topic,format!("worker-{i}"));assert_eq!(saved.audio_history,Some(expected_root.clone()));}
            if same_root{assert_eq!(a.read_progress().unwrap().settings.topic,format!("worker-{}",order[1]));}else{assert_eq!(a.read_progress().unwrap().settings.topic,"worker-0");assert_eq!(b.read_progress().unwrap().settings.topic,"worker-1");}assert_eq!(a.read_progress().unwrap().audio_history,Some(expected_root.clone()));assert_eq!(b.read_progress().unwrap().audio_history,Some(expected_root));writable();
        }
    });
    }
}

#[cfg(all(test, windows))]
mod i2_pointer_commit_tests {
    use super::*;
    use crate::store::i2_gate_tests::{tree, Temp};
    use crate::{assets, audio_history::*, commit, model};
    use acoustic_analysis::AnalysisProfile;
    use serde_json::{json, Value};
    use std::{
        cell::RefCell,
        os::windows::fs::OpenOptionsExt,
        process::{Command, Stdio},
        sync::{atomic::AtomicUsize, mpsc, Arc, Barrier},
        time::{Duration, Instant},
    };
    const LIMIT: u64 = 100_000;
    fn crate_model_deck() -> &'static str {
        model::BUILTIN_DECK
    }

    const RAW_V1: &str = r#"{ "japanese_drafts" : {"lesson":"保持する下書き"}, "version" : 1, "settings":{"topic":"合成・日本語"}, "memories":{"lesson|Recall":{"due":10,"last":9,"stability":1.5,"reviews":2,"lapses":0}}, "reviews":[], "suspended":["kept-entry"], "ai_calls":{"2026-10-08":3}, "study_seconds":{"2026-10-08":45}, "chats":[{"id":"fixture-chat","title":"保存会話","memo":"保持メモ","draft":"未送信","exchanges":[]}], "material_sources":[{"entry_id":"kept-entry","conversation_id":"fixture-chat","exchange_indices":[],"at":1,"mode":"Append"}] }"#;
    const V1_SHA: &str = "a91ceafe5bc4fc2418a3b5c8c949cd1999656dc326071198d44fc94ad25ec989";
    type Ledger = BTreeMap<PathBuf, Vec<u8>>;
    struct Fixture {
        storage: Storage,
        temp: Temp,
        plan: Plan,
        old: Option<Vec<u8>>,
    }
    impl Fixture {
        fn new(wire: u8, with_base: bool) -> Self {
            assert!(wire == 2 || !with_base);
            let temp = Temp::new();
            let storage = Storage::at(temp.root.join("host")).unwrap();
            fs::write(temp.root.join("neighbor"), b"synthetic neighbor").unwrap();
            fs::write(storage.dir.join("keep.wav"), b"synthetic host original").unwrap();
            fs::write(storage.dir.join("custom.tsv"), crate_model_deck()).unwrap();
            fs::create_dir_all(storage.dir.join("audio-history/assets")).unwrap();
            let mut base = empty_root();
            let base_ref = if with_base {
                let old = Plan::create(trial(1), op(90));
                for bytes in &old.objects {
                    put_at(&storage, bytes);
                }
                base = old.root.clone();
                Some(old.root_ref())
            } else {
                None
            };
            let plan = Plan::create_on(trial(2), op(1), &base, base_ref, None);
            for bytes in &plan.objects {
                put_at(&storage, bytes);
            }
            let intent = serde_json::to_vec(&plan.intent()).unwrap();
            let recovery = storage.dir.join("audio-history/recovery");
            fs::create_dir_all(&recovery).unwrap();
            fs::write(
                recovery.join(format!("{}.json", plan.operation.as_str())),
                intent,
            )
            .unwrap();
            let old = match wire {
                0 => None,
                1 => {
                    assert_eq!(RAW_V1.len(), 550);
                    assert_eq!(assets::sha256(RAW_V1.as_bytes()).unwrap(), V1_SHA);
                    Some(RAW_V1.as_bytes().to_vec())
                }
                2 => {
                    let mut value: Value = serde_json::from_str(&raw_full_v1()).unwrap();
                    value["version"] = json!(2);
                    value["audio_history"] = serde_json::to_value(&plan.base).unwrap();
                    Some(serde_json::to_vec(&value).unwrap())
                }
                _ => unreachable!(),
            };
            if let Some(raw) = &old {
                let p: Progress = serde_json::from_slice(raw).unwrap();
                p.validate().unwrap();
                fs::write(storage.dir.join("progress.json"), raw).unwrap();
            }
            let f = Self {
                storage,
                temp,
                plan,
                old,
            };
            f.healthy(&f.plan.root_ref());
            if let Some(base) = &f.plan.base {
                f.healthy(base);
            }
            f
        }
        fn path(&self) -> PathBuf {
            self.storage.dir.join("progress.json")
        }
        fn history(&self) -> PathBuf {
            self.storage.dir.join("audio-history")
        }
        fn intent_path(&self) -> PathBuf {
            self.history()
                .join(format!("recovery/{}.json", self.plan.operation.as_str()))
        }
        fn asset(&self, r: &BlobRef) -> PathBuf {
            self.history()
                .join(format!("assets/{}.bin", r.sha256.as_str()))
        }
        fn healthy(&self, root: &RootRef) {
            HistoryReader::new(&self.storage)
                .verify_closure(root)
                .expect("hand-built closure");
        }
        fn ledger(&self) -> Ledger {
            tree(&self.temp.root)
        }
        fn snapshot(&self) -> Progress {
            self.old
                .as_ref()
                .map(|raw| serde_json::from_slice(raw).unwrap())
                .unwrap_or_default()
        }
        fn next(&self) -> Vec<u8> {
            let mut expected = self.snapshot();
            expected.audio_history = Some(self.plan.root_ref());
            expected.validate().unwrap();
            serde_json::to_vec_pretty(&expected).unwrap()
        }
        fn expected(&self, current: RootRef) -> HistoryCommitOutcome {
            HistoryCommitOutcome::Committed(CommittedHistory {
                current,
                operation: self.plan.operation.clone(),
                receipt: self.plan.root.receipts[&self.plan.operation].clone(),
            })
        }
        fn set_head(&self, root: &RootRef) {
            let mut p = self.snapshot();
            p.audio_history = Some(root.clone());
            p.validate().unwrap();
            fs::write(self.path(), serde_json::to_vec_pretty(&p).unwrap()).unwrap();
        }
        fn committed_ledger(&self, mut before: Ledger) -> Ledger {
            before.insert(PathBuf::from("host/progress.json"), self.next());
            before
        }
        fn later(&self) -> Plan {
            let later = Plan::create_on(
                trial(3),
                op(3),
                &self.plan.root,
                Some(self.plan.root_ref()),
                None,
            );
            for raw in &later.objects {
                put_at(&self.storage, raw);
            }
            self.healthy(&later.root_ref());
            later
        }
        fn public_control(&mut self) -> Result<CommittedHistory, HistoryError> {
            HistoryWriter::new(&mut self.storage, &ProgressHistoryHead, HistoryQuota::v1())
                .unwrap()
                .confirm_committed(&self.plan.publication())
        }
    }
    fn put_at(storage: &Storage, raw: &[u8]) -> BlobRef {
        let r = blob(raw);
        fs::write(
            storage
                .dir
                .join(format!("audio-history/assets/{}.bin", r.sha256.as_str())),
            raw,
        )
        .unwrap();
        r
    }
    fn raw_full_v1() -> String {
        // Literal sentinels, not a Progress serializer: all legacy top-level fields.
        RAW_V1.replace(r#""settings":{"topic":"合成・日本語"}"#, r#""settings":{"codex_path":"fixture-codex","codex_model":"fixture-model","codex_effort":"high","examples_per_word":7,"batch_words":8,"minutes":9,"new_per_day":4,"skills":["Usage"],"topic":"合成・日本語","font_scale":1.25,"ai_daily_limit":11,"voice_id":"fixture-voice","slow_speech":true,"speech_rate":1.5,"speech_volume":0.75,"speech_repeat":true,"page_tint":{"rgb":[1,2,3],"depth":21},"input_tint":{"rgb":[4,5,6],"depth":22}}"#)
            .replace(r#""reviews":[]"#, r#""reviews":[{"key":"lesson|Recall","at":12,"date":"2026-10-08","grade":"Good","assisted":true,"method":"fixture-method","first":false,"elapsed_days":1.25,"seconds":13,"self_assessed":true}]"#)
            .replacen("{", concat!("{",
                r#""deleted_entries":["deleted-sentinel"],"chat_action":["fixture-chat",{"operation":"Append","base":"base-sentinel","entry_id":"kept-entry"}],"deck_versions":{"deck-key":"deck-revision"},"writing_logs":[{"key":"writing-key","at":14,"problem":{"japanese":"合成問題","situation":"situation","target":"target","reference":"reference"},"answer":"answer-sentinel","feedback":"feedback-sentinel","revision":true}],"material_draft":{"mode":"New","baseline":null,"candidate":{"id":"draft-id","base":"draft-base","meaning":"draft-meaning","level":"draft-level","business":"draft-business","elevated":"draft-elevated","register":"draft-register","usage":"draft-usage","context":"draft-context","example":"draft-example","translation":"draft-translation","answers":["draft-answer"],"question":"draft-question","explanation":"draft-explanation","tag":"draft-tag"},"source":{"entry_id":"draft-id","conversation_id":"fixture-chat","exchange_indices":[],"at":15,"mode":"New"},"notices":["draft-notice"]},"#), 1)
    }
    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
    }
    fn blob(bytes: &[u8]) -> BlobRef {
        BlobRef {
            sha256: digest(bytes),
            bytes: bytes.len() as u64,
        }
    }
    fn op(n: u64) -> OperationId {
        OperationId::parse(&format!("33333333-3333-4333-8333-{n:012x}")).unwrap()
    }
    fn tid(n: u64) -> TrialId {
        TrialId::parse(&format!("44444444-4444-4444-8444-{n:012x}")).unwrap()
    }
    fn at() -> RecordedAt {
        RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        }
    }
    fn wav(sample: u8) -> Vec<u8> {
        let mut b = b"RIFF".to_vec();
        b.extend(38u32.to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8000u32.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(2u32.to_le_bytes());
        b.extend(i16::from(sample).to_le_bytes());
        b
    }
    fn trial(n: u64) -> TrialRevision {
        let id = tid(n);
        TrialRevision {
            schema_version: 1,
            id: id.clone(),
            revision: 1,
            previous: None,
            created_at: at(),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original: blob(&wav(id.as_str().as_bytes()[35])),
                    format: AudioFormat::Wav,
                    rate: 8000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![],
                },
                reference: ReferenceSnapshot {
                    text: "Keep this sentence.\n復元".into(),
                    sha256: digest("Keep this sentence.\n復元".as_bytes()),
                    source: None,
                },
                goal: None,
                capture: CaptureProfile {
                    device: None,
                    distance: None,
                    gain: None,
                    environment: None,
                    confirmed_at: None,
                    version: digest(
                        br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                    ),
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
    fn create(t: &TrialRevision) -> HistoryMutation {
        HistoryMutation::CreateTrial {
            id: t.id.clone(),
            created_at: t.created_at,
            input: t.input.clone(),
            claim: t.claim.clone(),
            duplicate: None,
        }
    }
    fn target(t: &TrialRevision) -> TrialTarget {
        TrialTarget {
            id: t.id.clone(),
            expected: blob(&serde_json::to_vec(t).unwrap()),
        }
    }
    fn empty_root() -> HistoryRoot {
        HistoryRoot {
            schema_version: 1,
            revision: 0,
            next_save_sequence: 1,
            trials: BTreeMap::new(),
            receipts: BTreeMap::new(),
        }
    }

    // This is an independent schema oracle, not a call to writer planning.
    struct Plan {
        operation: OperationId,
        base: Option<RootRef>,
        mutation_json: String,
        trial: TrialRevision,
        root: HistoryRoot,
        objects: Vec<Vec<u8>>,
    }
    impl Plan {
        fn create(t: TrialRevision, operation: OperationId) -> Self {
            Self::create_on(t, operation, &empty_root(), None, None)
        }
        fn create_on(
            t: TrialRevision,
            operation: OperationId,
            base_root: &HistoryRoot,
            base: Option<RootRef>,
            exact: Option<String>,
        ) -> Self {
            let mutation_json =
                exact.unwrap_or_else(|| serde_json::to_string(&create(&t)).unwrap());
            let mut root = base_root.clone();
            root.revision += 1;
            root.trials.insert(
                t.id.clone(),
                TrialHead {
                    document: blob(&serde_json::to_vec(&t).unwrap()),
                    admitted_sequence: root.next_save_sequence,
                },
            );
            root.next_save_sequence += 1;
            root.receipts.insert(
                operation.clone(),
                OperationReceipt {
                    request: digest(mutation_json.as_bytes()),
                    committed_revision: root.revision,
                    affected: vec![t.id.clone()],
                },
            );
            let objects = vec![
                wav(t.id.as_str().as_bytes()[35]),
                serde_json::to_vec(&t).unwrap(),
                serde_json::to_vec(&root).unwrap(),
            ];
            Self {
                operation,
                base,
                mutation_json,
                trial: t,
                root,
                objects,
            }
        }
        fn update(
            t: TrialRevision,
            root: &HistoryRoot,
            base: RootRef,
            operation: OperationId,
            mutation: HistoryMutation,
            mut leaves: Vec<Vec<u8>>,
        ) -> Self {
            let mutation_json = serde_json::to_string(&mutation).unwrap();
            let mut root = root.clone();
            root.revision += 1;
            root.trials.get_mut(&t.id).unwrap().document = blob(&serde_json::to_vec(&t).unwrap());
            root.receipts.insert(
                operation.clone(),
                OperationReceipt {
                    request: digest(mutation_json.as_bytes()),
                    committed_revision: root.revision,
                    affected: vec![t.id.clone()],
                },
            );
            leaves.push(serde_json::to_vec(&t).unwrap());
            leaves.push(serde_json::to_vec(&root).unwrap());
            Self {
                operation,
                base: Some(base),
                mutation_json,
                trial: t,
                root,
                objects: leaves,
            }
        }
        fn root_ref(&self) -> RootRef {
            RootRef::new(blob(&serde_json::to_vec(&self.root).unwrap()))
        }
        fn refs(&self) -> Vec<BlobRef> {
            self.objects.iter().map(|b| blob(b)).collect()
        }
        fn intent(&self) -> Value {
            json!({"schema_version":1,"operation":self.operation,"request":digest(self.mutation_json.as_bytes()),
            "mutation_json":self.mutation_json,"base":self.base,"planned_root":self.root_ref(),"planned_objects":self.refs()})
        }
        fn publication(&self) -> PublishedHistory {
            PublishedHistory {
                base: self.base.clone(),
                next: self.root_ref(),
                operation: self.operation.clone(),
                request: digest(self.mutation_json.as_bytes()),
            }
        }
    }

    struct Probe<F> {
        seen: RefCell<Vec<ProgressCheckpoint>>,
        action: F,
    }
    impl<F: Fn(ProgressCheckpoint) -> Result<(), ProgressFaultError>> Probe<F> {
        fn new(action: F) -> Self {
            Self {
                seen: RefCell::new(vec![]),
                action,
            }
        }
    }
    impl<F: Fn(ProgressCheckpoint) -> Result<(), ProgressFaultError>> ProgressFaults for Probe<F> {
        fn check(&self, p: ProgressCheckpoint) -> Result<(), ProgressFaultError> {
            self.seen.borrow_mut().push(p);
            (self.action)(p)
        }
    }
    fn pointer_seen() -> Vec<ProgressCheckpoint> {
        vec![
            ProgressCheckpoint::BeforePointer,
            ProgressCheckpoint::AfterPointer,
        ]
    }
    fn ready(f: &Fixture) {
        let guard = acquire_progress_write().unwrap();
        HistoryWriter::verify_publication_under_guard(&f.storage, &f.plan.publication(), &guard)
            .expect("independent fixture accepted by completed V");
        drop(guard);
        assert_eq!(
            HistoryWriter::confirm_publication(&f.storage, &f.plan.publication())
                .unwrap_err()
                .kind,
            HistoryErrorKind::Busy
        );
    }
    fn writable() {
        let g = acquire_progress_write().expect("known outcome must not block");
        assert_eq!(g.ensure_writable(), Ok(()));
    }
    fn call<P: FnOnce(&Path, &[u8]) -> Result<(), String>>(
        f: &Fixture,
        cancel: Option<&AtomicBool>,
        faults: &dyn ProgressFaults,
        publish: P,
    ) -> Result<HistoryCommitOutcome, HistoryError> {
        f.storage.commit_history_with_publisher(
            &f.plan.publication(),
            cancel,
            LIMIT,
            faults,
            publish,
        )
    }
    fn backup_ledger(f: &Fixture, mut before: Ledger) -> Ledger {
        before.insert(PathBuf::from("host/backups"), vec![]);
        before.insert(
            PathBuf::from(format!("host/backups/progress-v1-{V1_SHA}.json")),
            RAW_V1.as_bytes().to_vec(),
        );
        assert!(
            !f.storage
                .dir
                .join("backups")
                .join(format!(
                    "progress-{}.json",
                    chrono::Local::now().format("%Y-%m-%d")
                ))
                .exists(),
            "pointer has no daily backup"
        );
        before
    }
    fn install_plan(f: &mut Fixture, p: Plan) {
        for b in &p.objects {
            put_at(&f.storage, b);
        }
        fs::write(
            f.history()
                .join(format!("recovery/{}.json", p.operation.as_str())),
            serde_json::to_vec(&p.intent()).unwrap(),
        )
        .unwrap();
        f.plan = p;
        f.healthy(&f.plan.root_ref());
    }
    #[test]
    fn p01_private_limits_entry_preserves_nonhistory_and_creates_only_pointer() {
        for absent in [false, true] {
            let f = Fixture::new(if absent { 0 } else { 2 }, !absent);
            ready(&f);
            let before = f.ledger();
            let probe = Probe::new(|_| Ok(()));
            assert_eq!(
                f.storage
                    .commit_history_with_limit_and_faults(
                        &f.plan.publication(),
                        None,
                        LIMIT,
                        &probe
                    )
                    .unwrap(),
                f.expected(f.plan.root_ref())
            );
            assert_eq!(*probe.seen.borrow(), pointer_seen());
            assert_eq!(f.ledger(), f.committed_ledger(before));
            writable();
        }
    }
    #[test]
    fn p02_invalid_authority_and_missing_files_never_reach_pointer_or_faults() {
        for mode in 0..7 {
            let f = Fixture::new(2, true);
            ready(&f);
            let mut token = f.plan.publication();
            let kind = match mode {
                0 => {
                    let mut root = f.plan.root.clone();
                    root.trials.remove(&tid(1));
                    root.receipts.remove(&op(90));
                    token.next =
                        RootRef::new(put_at(&f.storage, &serde_json::to_vec(&root).unwrap()));
                    f.healthy(&token.next);
                    HistoryErrorKind::Conflict
                }
                1 => {
                    fs::remove_file(f.intent_path()).unwrap();
                    HistoryErrorKind::MissingObject
                }
                2 => {
                    token.request = digest(b"different exact request");
                    HistoryErrorKind::Conflict
                }
                3 => {
                    token.base = None;
                    HistoryErrorKind::Conflict
                }
                4 => {
                    fs::remove_file(f.asset(&f.plan.refs()[1])).unwrap();
                    HistoryErrorKind::MissingObject
                }
                5 => {
                    let mut intent = f.plan.intent();
                    intent["schema_version"] = json!(99);
                    fs::write(f.intent_path(), serde_json::to_vec(&intent).unwrap()).unwrap();
                    HistoryErrorKind::UnsupportedVersion
                }
                _ => {
                    fs::write(
                        f.storage.dir.join("pending-material-commit.json"),
                        b"synthetic pending",
                    )
                    .unwrap();
                    HistoryErrorKind::PendingMaterial
                }
            };
            let before = f.ledger();
            let count = Cell::new(0);
            let probe = Probe::new(|_| Ok(()));
            let err = f
                .storage
                .commit_history_with_publisher(&token, None, LIMIT, &probe, |_, _| {
                    count.set(count.get() + 1);
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(err.kind, kind, "mode {mode}");
            assert_eq!(count.get(), 0);
            assert!(probe.seen.borrow().is_empty());
            assert_eq!(f.ledger(), before);
            writable();
        }
    }
    #[test]
    fn p02_busy_running_or_sending_trash_plan_is_not_commit_authority() {
        for sending in [false, true] {
            let mut f = Fixture::new(2, true);
            let mut t = trial(1);
            let id = RunId::parse("55555555-5555-4555-8555-000000000001").unwrap();
            if sending {
                let run = AdviceRun {
                    schema_version: 1,
                    id: id.clone(),
                    trial: t.id.clone(),
                    audio: t.input.audio.original.sha256.clone(),
                    reference: t.input.reference.sha256.clone(),
                    confirmed_at: at(),
                    confirmation: digest(b"synthetic visible consent"),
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
                t.advice
                    .insert(id, put_at(&f.storage, &serde_json::to_vec(&run).unwrap()));
            } else {
                let run = AnalysisRun {
                    schema_version: 1,
                    id: id.clone(),
                    trial: t.id.clone(),
                    audio: t.input.audio.original.sha256.clone(),
                    pcm: digest(b"synthetic PCM"),
                    decoder: DecoderIdentity {
                        name: "fixture".into(),
                        version: "1".into(),
                        binary_sha256: None,
                    },
                    profile: AnalysisProfile::v1(),
                    state: AnalysisRunState::Running,
                    started_at: at(),
                    ended_at: None,
                    result: None,
                    failure: None,
                };
                t.analysis
                    .insert(id, put_at(&f.storage, &serde_json::to_vec(&run).unwrap()));
            }
            let mut base = empty_root();
            base.revision = 1;
            base.next_save_sequence = 2;
            base.trials.insert(
                t.id.clone(),
                TrialHead {
                    document: put_at(&f.storage, &serde_json::to_vec(&t).unwrap()),
                    admitted_sequence: 1,
                },
            );
            let base_ref = RootRef::new(put_at(&f.storage, &serde_json::to_vec(&base).unwrap()));
            f.healthy(&base_ref);
            let mutation = HistoryMutation::SetTrash {
                target: target(&t),
                trashed_at: Some(at()),
            };
            let mut next = t.clone();
            next.revision = 2;
            next.previous = Some(target(&t).expected);
            next.trashed_at = Some(at());
            let plan = Plan::update(next, &base, base_ref.clone(), op(1), mutation, vec![]);
            install_plan(&mut f, plan);
            f.set_head(&base_ref);
            f.old = Some(fs::read(f.path()).unwrap());
            let before = f.ledger();
            assert_eq!(
                HistoryWriter::confirm_publication(&f.storage, &f.plan.publication())
                    .unwrap_err()
                    .kind,
                HistoryErrorKind::Busy
            );
            let g = acquire_progress_write().unwrap();
            assert_eq!(
                HistoryWriter::verify_publication_under_guard(
                    &f.storage,
                    &f.plan.publication(),
                    &g
                )
                .unwrap_err()
                .kind,
                HistoryErrorKind::Busy
            );
            drop(g);
            let count = Cell::new(0);
            let probe = Probe::new(|_| Ok(()));
            assert_eq!(
                call(&f, None, &probe, |_, _| {
                    count.set(1);
                    Ok(())
                })
                .unwrap_err()
                .kind,
                HistoryErrorKind::Busy
            );
            assert_eq!(count.get(), 0);
            assert!(probe.seen.borrow().is_empty());
            assert_eq!(f.ledger(), before);
            writable();
        }
    }
    #[test]
    fn p03_existing_next_later_and_cleanup_ignore_cancel_without_fault_or_publish() {
        for later in [false, true] {
            for cleanup in [false, true] {
                for cancel in [false, true] {
                    let mut f = Fixture::new(2, true);
                    let current = if later {
                        f.later().root_ref()
                    } else {
                        f.plan.root_ref()
                    };
                    f.set_head(&current);
                    if cleanup {
                        fs::remove_file(f.intent_path()).unwrap();
                    }
                    let control = f.public_control().unwrap();
                    assert_eq!(control.current, current);
                    let before = f.ledger();
                    let flag = AtomicBool::new(cancel);
                    let count = Cell::new(0);
                    let probe = Probe::new(|_| Err(ProgressFaultError::Io));
                    assert_eq!(
                        call(&f, Some(&flag), &probe, |_, _| {
                            count.set(1);
                            Err("must not run".into())
                        })
                        .unwrap(),
                        f.expected(current)
                    );
                    assert_eq!(count.get(), 0);
                    assert!(probe.seen.borrow().is_empty());
                    assert_eq!(f.ledger(), before);
                }
            }
        }
    }
    #[test]
    fn p03_receipt_and_remaining_intent_mismatch_never_take_idempotent_success() {
        for mode in 0..4 {
            let f = Fixture::new(2, true);
            let mut root = f.plan.root.clone();
            let kind = match mode {
                0 => {
                    root.receipts.get_mut(&op(1)).unwrap().request = digest(b"other request");
                    HistoryErrorKind::Conflict
                }
                1 => {
                    root.receipts.get_mut(&op(1)).unwrap().affected = vec![tid(1)];
                    HistoryErrorKind::Conflict
                }
                2 => {
                    root.receipts.get_mut(&op(1)).unwrap().committed_revision = 1;
                    HistoryErrorKind::Conflict
                }
                _ => {
                    let mut i = f.plan.intent();
                    i["schema_version"] = json!(99);
                    fs::write(f.intent_path(), serde_json::to_vec(&i).unwrap()).unwrap();
                    HistoryErrorKind::UnsupportedVersion
                }
            };
            let current = RootRef::new(put_at(&f.storage, &serde_json::to_vec(&root).unwrap()));
            f.healthy(&current);
            f.set_head(&current);
            let before = f.ledger();
            let count = Cell::new(0);
            let probe = Probe::new(|_| Ok(()));
            assert_eq!(
                HistoryWriter::confirm_publication(&f.storage, &f.plan.publication())
                    .unwrap_err()
                    .kind,
                kind
            );
            assert_eq!(
                call(&f, None, &probe, |_, _| {
                    count.set(1);
                    Ok(())
                })
                .unwrap_err()
                .kind,
                kind
            );
            assert_eq!(count.get(), 0);
            assert!(probe.seen.borrow().is_empty());
            assert_eq!(f.ledger(), before);
            writable();
        }
    }
    #[test]
    fn p04_publisher_ok_or_err_is_classified_by_exact_disk_not_message() {
        for write in [false, true] {
            for publish_err in [false, true] {
                for after_err in [false, true] {
                    let f = Fixture::new(2, true);
                    ready(&f);
                    let before = f.ledger();
                    let count = Cell::new(0);
                    let probe = Probe::new(|p| {
                        if after_err && p == ProgressCheckpoint::AfterPointer {
                            Err(ProgressFaultError::Io)
                        } else {
                            Ok(())
                        }
                    });
                    let expected = f.next();
                    let result = call(&f, None, &probe, |path, bytes| {
                        count.set(count.get() + 1);
                        assert_eq!(path, f.path());
                        assert_eq!(bytes, expected);
                        assert_eq!(
                            acquire_progress_write().unwrap_err(),
                            ProgressGateError::Reentrant
                        );
                        if write {
                            atomic_write(path, bytes)?;
                        }
                        if publish_err {
                            Err("identical synthetic ambiguous message".into())
                        } else {
                            Ok(())
                        }
                    });
                    assert_eq!(count.get(), 1);
                    assert_eq!(*probe.seen.borrow(), pointer_seen());
                    if write {
                        assert_eq!(result.unwrap(), f.expected(f.plan.root_ref()));
                        assert_eq!(f.ledger(), f.committed_ledger(before));
                    } else {
                        assert_eq!(
                            result.unwrap_err().kind,
                            if publish_err || after_err {
                                HistoryErrorKind::Io
                            } else {
                                HistoryErrorKind::Busy
                            }
                        );
                        assert_eq!(f.ledger(), before);
                    }
                    writable();
                }
            }
        }
    }
    #[test]
    fn p04_before_fault_still_rechecks_exact_old_or_new_without_publisher() {
        for write in [false, true] {
            let f = Fixture::new(2, true);
            ready(&f);
            let before = f.ledger();
            let count = Cell::new(0);
            let probe = Probe::new(|p| {
                assert_eq!(p, ProgressCheckpoint::BeforePointer);
                if write {
                    atomic_write(&f.path(), &f.next()).unwrap();
                }
                Err(ProgressFaultError::Io)
            });
            let result = call(&f, None, &probe, |_, _| {
                count.set(1);
                Ok(())
            });
            assert_eq!(count.get(), 0);
            assert_eq!(
                *probe.seen.borrow(),
                vec![ProgressCheckpoint::BeforePointer]
            );
            if write {
                assert_eq!(result.unwrap(), f.expected(f.plan.root_ref()));
                assert_eq!(f.ledger(), f.committed_ledger(before));
            } else {
                assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Io);
                assert_eq!(f.ledger(), before);
            }
            writable();
        }
    }
    #[test]
    fn p04_before_ok_snapshot_conflict_refuses_without_new_block() {
        let f = Fixture::new(2, true);
        ready(&f);
        let before = f.ledger();
        let mut third = f.snapshot();
        third.settings.topic = "external update before pointer".into();
        let third = serde_json::to_vec_pretty(&third).unwrap();
        let count = Cell::new(0);
        let probe = Probe::new(|point| {
            assert_eq!(point, ProgressCheckpoint::BeforePointer);
            fs::write(f.path(), &third).unwrap();
            Ok(())
        });
        let result = call(&f, None, &probe, |_, _| {
            count.set(1);
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Conflict);
        assert_eq!(count.get(), 0);
        assert_eq!(
            *probe.seen.borrow(),
            vec![ProgressCheckpoint::BeforePointer]
        );
        let mut expected = before;
        expected.insert(PathBuf::from("host/progress.json"), third);
        assert_eq!(f.ledger(), expected);
        writable();
    }
    #[test]
    fn p04_real_atomic_failure_keeps_exact_old_and_unlocked_control_succeeds() {
        let f = Fixture::new(2, true);
        ready(&f);
        let before = f.ledger();
        let count = Cell::new(0);
        let probe = Probe::new(|_| Ok(()));
        let result = call(&f, None, &probe, |path, bytes| {
            count.set(count.get() + 1);
            let lock = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            assert_eq!(fs::read(path).unwrap_err().raw_os_error(), Some(32));
            let actual = atomic_write(path, bytes);
            assert!(actual.is_err(), "real locked atomic replace must fail");
            eprintln!("P real atomic failure observed: {actual:?}");
            drop(lock);
            assert_eq!(fs::read(path).unwrap(), f.old.as_ref().unwrap().as_slice());
            actual
        });
        assert_eq!(count.get(), 1);
        assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Io);
        assert_eq!(*probe.seen.borrow(), pointer_seen());
        assert_eq!(
            f.ledger(),
            before,
            "atomic temp removed; exact old; no block"
        );
        writable();
        // Fixture-only causal control, after every production outcome/ledger assertion.
        atomic_write(&f.path(), &f.next()).expect("same path/bytes succeed after unlock");
        assert_eq!(f.ledger(), f.committed_ledger(before));
    }
    #[test]
    fn p06_cancel_three_boundaries_preserve_exact_outcome_and_originals() {
        for mode in 0..3 {
            let f = Fixture::new(2, true);
            ready(&f);
            let before = f.ledger();
            let cancel = AtomicBool::new(mode == 0);
            let count = Cell::new(0);
            let probe = Probe::new(|p| {
                if p == ProgressCheckpoint::BeforePointer && mode == 1 {
                    cancel.store(true, Ordering::Release);
                }
                Ok(())
            });
            let result = call(&f, Some(&cancel), &probe, |path, bytes| {
                count.set(count.get() + 1);
                cancel.store(true, Ordering::Release);
                atomic_write(path, bytes)
            });
            if mode < 2 {
                assert_eq!(result.unwrap(), HistoryCommitOutcome::CancelledBeforeCommit);
                assert_eq!(count.get(), 0);
                assert_eq!(
                    *probe.seen.borrow(),
                    vec![ProgressCheckpoint::BeforePointer]
                );
                assert_eq!(f.ledger(), before);
            } else {
                assert_eq!(result.unwrap(), f.expected(f.plan.root_ref()));
                assert_eq!(count.get(), 1);
                assert_eq!(*probe.seen.borrow(), pointer_seen());
                assert_eq!(f.ledger(), f.committed_ledger(before));
            }
            writable();
        }
    }
    #[test]
    fn p07_wire1_exact_backup_and_fault_prefixes_preserve_original_bytes() {
        for mode in 0..5 {
            let f = Fixture::new(1, false);
            ready(&f);
            let before = f.ledger();
            let cancel = AtomicBool::new(mode == 3);
            let count = Cell::new(0);
            let stop = match mode {
                1 => Some(ProgressCheckpoint::BeforeMigrationBackup),
                2 => Some(ProgressCheckpoint::AfterMigrationBackup),
                4 => Some(ProgressCheckpoint::BeforePointer),
                _ => None,
            };
            let probe = Probe::new(|p| {
                if Some(p) == stop {
                    Err(ProgressFaultError::Io)
                } else {
                    Ok(())
                }
            });
            let result = call(&f, Some(&cancel), &probe, |path, bytes| {
                count.set(count.get() + 1);
                atomic_write(path, bytes)
            });
            let mut seen = vec![ProgressCheckpoint::BeforeMigrationBackup];
            if mode != 1 {
                seen.push(ProgressCheckpoint::AfterMigrationBackup);
            }
            if !matches!(mode, 1 | 2) {
                seen.push(ProgressCheckpoint::BeforePointer);
            }
            if mode == 0 {
                seen.push(ProgressCheckpoint::AfterPointer);
            }
            assert_eq!(*probe.seen.borrow(), seen);
            if mode == 0 {
                assert_eq!(result.unwrap(), f.expected(f.plan.root_ref()));
                assert_eq!(count.get(), 1);
                assert_eq!(f.ledger(), f.committed_ledger(backup_ledger(&f, before)));
            } else {
                if mode == 3 {
                    assert_eq!(result.unwrap(), HistoryCommitOutcome::CancelledBeforeCommit);
                } else {
                    assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Io);
                }
                assert_eq!(count.get(), 0);
                assert_eq!(fs::read(f.path()).unwrap(), RAW_V1.as_bytes());
                assert_eq!(
                    f.ledger(),
                    if mode == 1 {
                        before
                    } else {
                        backup_ledger(&f, before)
                    }
                );
            }
            writable();
        }
    }
    #[test]
    fn p07_old_absence_exact_size_and_typed_preflight_are_distinct() {
        for extra in [0, 1] {
            let f = Fixture::new(0, false);
            ready(&f);
            let before = f.ledger();
            let limit = f.next().len() as u64 - extra;
            let count = Cell::new(0);
            let probe = Probe::new(|_| Ok(()));
            let result = f.storage.commit_history_with_publisher(
                &f.plan.publication(),
                None,
                limit,
                &probe,
                |p, b| {
                    count.set(1);
                    atomic_write(p, b)
                },
            );
            if extra == 0 {
                assert_eq!(result.unwrap(), f.expected(f.plan.root_ref()));
                assert_eq!(count.get(), 1);
                assert_eq!(*probe.seen.borrow(), pointer_seen());
                assert_eq!(f.ledger(), f.committed_ledger(before));
            } else {
                assert_eq!(result.unwrap_err().kind, HistoryErrorKind::LimitExceeded);
                assert_eq!(count.get(), 0);
                assert!(probe.seen.borrow().is_empty());
                assert_eq!(f.ledger(), before);
            }
            writable();
        }
        for err in [false, true] {
            let f = Fixture::new(0, false);
            ready(&f);
            let before = f.ledger();
            let probe = Probe::new(|_| Ok(()));
            let count = Cell::new(0);
            let result = call(&f, None, &probe, |_, _| {
                count.set(1);
                if err {
                    Err("same synthetic message".into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(count.get(), 1);
            assert_eq!(
                result.unwrap_err().kind,
                if err {
                    HistoryErrorKind::Io
                } else {
                    HistoryErrorKind::Busy
                }
            );
            assert_eq!(*probe.seen.borrow(), pointer_seen());
            assert_eq!(f.ledger(), before);
            writable();
        }
    }
    #[test]
    fn p07_invalid_disk_and_migration_backup_refuse_before_pointer_without_mutation() {
        for mode in 0..5 {
            let f = Fixture::new(if mode == 4 { 1 } else { 2 }, mode != 4);
            ready(&f);
            let kind = match mode {
                0 => {
                    let mut v: Value = serde_json::from_slice(f.old.as_ref().unwrap()).unwrap();
                    v["version"] = json!(99);
                    fs::write(f.path(), serde_json::to_vec(&v).unwrap()).unwrap();
                    HistoryErrorKind::UnsupportedVersion
                }
                1 => {
                    fs::write(f.path(), b"{").unwrap();
                    HistoryErrorKind::InvalidDocument
                }
                2 => {
                    let mut raw = f.old.clone().unwrap();
                    raw.resize(LIMIT as usize + 1, b' ');
                    fs::write(f.path(), raw).unwrap();
                    HistoryErrorKind::LimitExceeded
                }
                3 => {
                    fs::remove_file(f.path()).unwrap();
                    fs::create_dir(f.path()).unwrap();
                    HistoryErrorKind::UnsafePath
                }
                _ => {
                    fs::create_dir_all(f.storage.dir.join("backups")).unwrap();
                    fs::write(
                        f.storage
                            .dir
                            .join(format!("backups/progress-v1-{V1_SHA}.json")),
                        b"different bytes",
                    )
                    .unwrap();
                    HistoryErrorKind::Conflict
                }
            };
            let before = f.ledger();
            let probe = Probe::new(|_| Ok(()));
            let count = Cell::new(0);
            assert_eq!(
                call(&f, None, &probe, |_, _| {
                    count.set(1);
                    Ok(())
                })
                .unwrap_err()
                .kind,
                kind
            );
            assert_eq!(count.get(), 0);
            assert!(!probe
                .seen
                .borrow()
                .contains(&ProgressCheckpoint::BeforePointer));
            assert_eq!(f.ledger(), before);
            writable();
        }
    }

    fn isolated(case: &str, mode: u8, body: impl FnOnce()) {
        const ENV: &str = "WW5_I2_P_CHILD";
        const MODE: &str = "WW5_I2_P_MODE";
        if std::env::var(ENV).as_deref() == Ok(case) {
            if std::env::var(MODE).unwrap() == mode.to_string() {
                body();
                println!("WW5_P_CHILD_OK:{mode}");
            }
            return;
        }
        let temp = Temp::new();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case, "--exact", "--nocapture", "--test-threads=1"])
            .env(ENV, case)
            .env(MODE, mode.to_string())
            .env("WW5_I2_GATE_LIB_ROOT", &temp.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if start.elapsed() > Duration::from_secs(15) {
                child.kill().unwrap();
                let output = child.wait_with_output().unwrap();
                panic!(
                    "child timeout mode={mode}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "child mode={mode}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("WW5_P_CHILD_OK:{mode}")),
            "exact child marker"
        );
        if !output.stderr.is_empty() {
            eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        }
        assert!(tree(&temp.root).is_empty(), "child-owned fixture cleanup");
    }
    fn common_block(f: &mut Fixture, other: &Storage) {
        assert_eq!(
            acquire_progress_write().unwrap_err(),
            ProgressGateError::WriteBlocked
        );
        let before = f.ledger();
        let candidate = f.snapshot();
        let token = f.plan.publication();
        assert_eq!(
            f.storage.commit_history(&token, None).unwrap_err().kind,
            HistoryErrorKind::Io
        );
        assert!(f.storage.save_progress(&candidate).is_err());
        assert!(other.save_progress(&candidate).is_err());
        assert!(commit::save_progress(&f.storage.dir, model::BUILTIN_DECK, &candidate).is_err());
        let t = trial(9);
        let request = FrozenHistoryRequest::new(
            create(&t),
            vec![Arc::from(wav(t.id.as_str().as_bytes()[35]))],
        )
        .unwrap();
        let mut writer =
            HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        assert_eq!(
            writer.prepare(op(99), None, &request).unwrap_err().kind,
            HistoryErrorKind::Io
        );
        drop(writer);
        assert_eq!(
            f.ledger(),
            before,
            "blocked normal/material/history/pointer have no writes"
        );
        assert!(
            HistoryReader::new(&f.storage)
                .read_snapshot(f.plan.base.as_ref())
                .root
                .is_some(),
            "pure immutable view does not acquire G"
        );
    }
    #[test]
    fn p05_unknown_actual_disk_states_block_all_writers_without_rollback() {
        const CASE:&str="store::i2_pointer_commit_tests::p05_unknown_actual_disk_states_block_all_writers_without_rollback";
        for mode in 0..8 {
            isolated(CASE, mode, || {
                let mut f = Fixture::new(2, true);
                ready(&f);
                let other = Storage::at(f.temp.root.join("other")).unwrap();
                let later = f.later();
                let mut third = f.snapshot();
                third.audio_history = Some(if mode == 0 {
                    later.root_ref()
                } else {
                    f.plan.root_ref()
                });
                third.settings.topic = "external third state".into();
                let third = serde_json::to_vec_pretty(&third).unwrap();
                if mode == 4 {
                    let probe = f.temp.root.join("read-probe");
                    fs::write(&probe, b"synthetic read probe").unwrap();
                    let held = OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(&probe)
                        .unwrap();
                    assert_eq!(fs::read(&probe).unwrap_err().raw_os_error(), Some(32));
                    drop(held);
                    assert_eq!(fs::read(&probe).unwrap(), b"synthetic read probe");
                    fs::remove_file(probe).unwrap();
                }
                let before = f.ledger();
                let count = Cell::new(0);
                let held = RefCell::new(None);
                let mut expected = f.committed_ledger(before.clone());
                match mode {
                    0 | 1 | 7 => {
                        expected.insert(PathBuf::from("host/progress.json"), third.clone());
                    }
                    2 => {
                        expected.remove(&PathBuf::from("host/progress.json"));
                    }
                    3 => {
                        expected.insert(PathBuf::from("host/progress.json"), vec![]);
                    }
                    5 => {
                        expected.remove(&PathBuf::from(format!(
                            "host/audio-history/assets/{}.bin",
                            f.plan.refs()[1].sha256.as_str()
                        )));
                    }
                    6 => {
                        expected.insert(
                            PathBuf::from("host/pending-material-commit.json"),
                            b"appeared pending".to_vec(),
                        );
                    }
                    _ => {}
                }
                let fault = Probe::new(|p| {
                    if mode == 7 && p == ProgressCheckpoint::BeforePointer {
                        fs::write(f.path(), &third).unwrap();
                        Err(ProgressFaultError::Io)
                    } else {
                        Ok(())
                    }
                });
                let result = call(&f, None, &fault, |path, bytes| {
                    count.set(count.get() + 1);
                    assert_eq!(bytes, f.next());
                    atomic_write(path, bytes)?;
                    match mode {
                        0 | 1 => fs::write(path, &third).unwrap(),
                        2 => fs::remove_file(path).unwrap(),
                        3 => {
                            fs::remove_file(path).unwrap();
                            fs::create_dir(path).unwrap();
                        }
                        4 => {
                            *held.borrow_mut() = Some(
                                OpenOptions::new()
                                    .read(true)
                                    .share_mode(0)
                                    .open(path)
                                    .unwrap(),
                            );
                            assert_eq!(fs::read(path).unwrap_err().raw_os_error(), Some(32));
                        }
                        5 => fs::remove_file(f.asset(&f.plan.refs()[1])).unwrap(),
                        6 => fs::write(
                            f.storage.dir.join("pending-material-commit.json"),
                            b"appeared pending",
                        )
                        .unwrap(),
                        _ => unreachable!(),
                    }
                    Err("same ambiguous return for all actual outcomes".into())
                });
                drop(held.borrow_mut().take());
                assert_eq!(
                    count.get(),
                    if mode == 7 { 0 } else { 1 },
                    "real boundary must run"
                );
                assert_eq!(result.unwrap_err().kind, HistoryErrorKind::Io);
                assert_eq!(
                    *fault.seen.borrow(),
                    if mode == 7 {
                        vec![ProgressCheckpoint::BeforePointer]
                    } else {
                        pointer_seen()
                    }
                );
                drop(fault);
                if mode == 4 {
                    assert_eq!(fs::read(f.path()).unwrap(), f.next());
                    eprintln!("P actual read32 and unlocked exact read succeeded");
                }
                assert_eq!(
                    f.ledger(),
                    expected,
                    "fixture modifications only; no rollback/extra backup"
                );
                if mode == 3 {
                    assert!(f.storage.read_progress().is_err());
                } else {
                    assert!(
                        f.storage.read_progress().is_ok(),
                        "pure read is not blocked"
                    );
                }
                common_block(&mut f, &other);
            });
        }
    }
    #[test]
    fn p08_callback_reentry_is_busy_and_all_nested_writers_preserve_bytes() {
        const CASE:&str="store::i2_pointer_commit_tests::p08_callback_reentry_is_busy_and_all_nested_writers_preserve_bytes";
        isolated(CASE, 0, || {
            let f = Fixture::new(2, true);
            ready(&f);
            let count = Cell::new(0);
            let probe = Probe::new(|_| Ok(()));
            let before = f.ledger();
            let result = call(&f, None, &probe, |path, bytes| {
                count.set(1);
                let inside = f.ledger();
                assert_eq!(
                    acquire_progress_write().unwrap_err(),
                    ProgressGateError::Reentrant
                );
                assert_eq!(
                    f.storage
                        .commit_history(&f.plan.publication(), None)
                        .unwrap_err()
                        .kind,
                    HistoryErrorKind::Busy
                );
                assert!(f.storage.save_progress(&f.snapshot()).is_err());
                assert!(
                    commit::save_progress(&f.storage.dir, model::BUILTIN_DECK, &f.snapshot())
                        .is_err()
                );
                assert_eq!(f.ledger(), inside);
                atomic_write(path, bytes)
            });
            assert_eq!(count.get(), 1);
            assert_eq!(result.unwrap(), f.expected(f.plan.root_ref()));
            assert_eq!(*probe.seen.borrow(), pointer_seen());
            assert_eq!(f.ledger(), f.committed_ledger(before));
            writable();
        });
    }
    #[test]
    fn p08_waiting_pointer_uses_nonhistory_updated_under_normal_save_guard() {
        const CASE:&str="store::i2_pointer_commit_tests::p08_waiting_pointer_uses_nonhistory_updated_under_normal_save_guard";
        isolated(CASE, 0, || {
            let f = Fixture::new(2, true);
            ready(&f);
            let original = f.snapshot();
            let expected_root = f.plan.root_ref();
            let token = f.plan.publication();
            let mut fresh = original.clone();
            fresh.settings.topic = "latest queued normal save".into();
            fresh
                .japanese_drafts
                .insert("late".into(), "must survive pointer".into());
            let mut expected = fresh.clone();
            expected.audio_history = Some(expected_root.clone());
            let expected = serde_json::to_vec_pretty(&expected).unwrap();
            let storage = Arc::new(f.storage);
            let n = storage.clone();
            let p = storage.clone();
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let (started_tx, started_rx) = mpsc::channel();
            let normal = std::thread::spawn(move || {
                n.save_progress_with_publisher(&fresh, LIMIT, &NoProgressFaults, |path, bytes| {
                    assert_eq!(
                        acquire_progress_write().unwrap_err(),
                        ProgressGateError::Reentrant
                    );
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                    atomic_write(path, bytes)
                })
            });
            if let Err(error) = entered_rx.recv_timeout(Duration::from_secs(4)) {
                drop(release_tx);
                let normal_result = normal.join();
                panic!("normal save did not enter publisher: {error:?}; result={normal_result:?}");
            }
            let pointer = std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                p.commit_history(&token, None)
            });
            started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            release_tx.send(()).unwrap();
            normal.join().unwrap().unwrap();
            match pointer.join().unwrap().unwrap() {
                HistoryCommitOutcome::Committed(c) => assert_eq!(c.current, expected_root),
                _ => panic!("not cancelled"),
            }
            assert_eq!(
                fs::read(storage.dir.join("progress.json")).unwrap(),
                expected
            );
            assert_eq!(
                storage.read_progress().unwrap().settings.topic,
                "latest queued normal save"
            );
            drop(storage);
            writable();
        });
    }
    #[test]
    fn p08_pointer_normal_intervals_are_exclusive_across_same_and_distinct_roots() {
        const CASE:&str="store::i2_pointer_commit_tests::p08_pointer_normal_intervals_are_exclusive_across_same_and_distinct_roots";
        for alias in [false, true] {
            isolated(CASE, u8::from(alias), || {
                let f = Fixture::new(2, true);
                ready(&f);
                let other = Fixture::new(2, true);
                ready(&other);
                let token = f.plan.publication();
                let expected_root = token.next.clone();
                let mut candidate = f.snapshot();
                candidate.settings.topic = "normal interval".into();
                let pstorage = Arc::new(f.storage);
                let nstorage = if alias {
                    pstorage.clone()
                } else {
                    Arc::new(other.storage)
                };
                let active = Arc::new(AtomicUsize::new(0));
                let overlap = Arc::new(AtomicBool::new(false));
                let barrier = Arc::new(Barrier::new(3));
                let (events_tx, events_rx) = mpsc::channel();
                let (pr, px) = mpsc::channel();
                let (nr, nx) = mpsc::channel();
                let pa = active.clone();
                let po = overlap.clone();
                let pb = barrier.clone();
                let pt = events_tx.clone();
                let pointer = std::thread::spawn(move || {
                    pb.wait();
                    let result = pstorage.commit_history_with_publisher(
                        &token,
                        None,
                        LIMIT,
                        &NoProgressFaults,
                        |path, bytes| {
                            if pa.fetch_add(1, Ordering::SeqCst) != 0 {
                                po.store(true, Ordering::SeqCst);
                            }
                            assert_eq!(
                                acquire_progress_write().unwrap_err(),
                                ProgressGateError::Reentrant
                            );
                            pt.send(0).unwrap();
                            px.recv_timeout(Duration::from_secs(3)).unwrap();
                            let r = atomic_write(path, bytes);
                            pa.fetch_sub(1, Ordering::SeqCst);
                            r
                        },
                    );
                    (pstorage, result)
                });
                let na = active.clone();
                let no = overlap.clone();
                let nb = barrier.clone();
                let nt = events_tx.clone();
                let normal = std::thread::spawn(move || {
                    nb.wait();
                    let result = nstorage.save_progress_with_publisher(
                        &candidate,
                        LIMIT,
                        &NoProgressFaults,
                        |path, bytes| {
                            if na.fetch_add(1, Ordering::SeqCst) != 0 {
                                no.store(true, Ordering::SeqCst);
                            }
                            assert_eq!(
                                acquire_progress_write().unwrap_err(),
                                ProgressGateError::Reentrant
                            );
                            nt.send(1).unwrap();
                            nx.recv_timeout(Duration::from_secs(3)).unwrap();
                            let r = atomic_write(path, bytes);
                            na.fetch_sub(1, Ordering::SeqCst);
                            r
                        },
                    );
                    (nstorage, result)
                });
                drop(events_tx);
                barrier.wait();
                let mut seen = vec![];
                for _ in 0..2 {
                    let Ok(id) = events_rx.recv_timeout(Duration::from_secs(4)) else {
                        break;
                    };
                    seen.push(id);
                    if id == 0 {
                        let _ = pr.send(());
                    } else {
                        let _ = nr.send(());
                    }
                }
                drop(pr);
                drop(nr);
                let (ps, pr) = pointer.join().unwrap();
                let (ns, nr) = normal.join().unwrap();
                pr.unwrap();
                nr.unwrap();
                assert_eq!(seen.len(), 2);
                assert!(!overlap.load(Ordering::SeqCst));
                assert_eq!(active.load(Ordering::SeqCst), 0);
                assert_eq!(
                    ps.read_progress().unwrap().audio_history,
                    Some(expected_root.clone())
                );
                assert_eq!(
                    ns.read_progress().unwrap().settings.topic,
                    "normal interval"
                );
                if alias {
                    assert_eq!(
                        ns.read_progress().unwrap().audio_history,
                        Some(expected_root)
                    );
                } else {
                    assert_ne!(
                        ns.read_progress().unwrap().audio_history,
                        Some(expected_root)
                    );
                    assert_eq!(ps.read_progress().unwrap().settings.topic, "合成・日本語");
                }
                drop(ps);
                drop(ns);
                writable();
            });
        }
    }

    #[test]
    fn p08_public_material_alias_and_history_share_pointer_guard_under_competition() {
        const CASE:&str="store::i2_pointer_commit_tests::p08_public_material_alias_and_history_share_pointer_guard_under_competition";
        isolated(CASE, 0, || {
            struct HistoryInterval {
                active: Arc<AtomicUsize>,
                overlap: Arc<AtomicBool>,
                events: mpsc::Sender<u8>,
                release: mpsc::Receiver<()>,
            }
            impl HistoryFaults for HistoryInterval {
                fn check(&self, p: HistoryCheckpoint) -> Result<(), HistoryError> {
                    if p == HistoryCheckpoint::BeforeIntent {
                        if self.active.fetch_add(1, Ordering::SeqCst) != 0 {
                            self.overlap.store(true, Ordering::SeqCst);
                        }
                        assert_eq!(
                            acquire_progress_write().unwrap_err(),
                            ProgressGateError::Reentrant
                        );
                        self.events.send(1).unwrap();
                        self.release.recv_timeout(Duration::from_secs(3)).unwrap();
                    }
                    if p == HistoryCheckpoint::AfterIntent {
                        self.active.fetch_sub(1, Ordering::SeqCst);
                    }
                    Ok(())
                }
            }
            let f = Fixture::new(2, true);
            ready(&f);
            let h = Fixture::new(2, true);
            ready(&h);
            let mut candidate = f.snapshot();
            candidate.settings.topic = "material-latest".into();
            let token = f.plan.publication();
            let expected = token.next.clone();
            let storage = Arc::new(f.storage);
            let pstore = storage.clone();
            let material_path = storage.dir.join(".");
            let active = Arc::new(AtomicUsize::new(0));
            let overlap = Arc::new(AtomicBool::new(false));
            let barrier = Arc::new(Barrier::new(4));
            let (events_tx, events_rx) = mpsc::channel();
            let (prelease, prx) = mpsc::channel();
            let (hrelease, hrx) = mpsc::channel();
            let pa = active.clone();
            let po = overlap.clone();
            let pb = barrier.clone();
            let pt = events_tx.clone();
            let pointer = std::thread::spawn(move || {
                pb.wait();
                pstore.commit_history_with_publisher(
                    &token,
                    None,
                    LIMIT,
                    &NoProgressFaults,
                    |path, bytes| {
                        if pa.fetch_add(1, Ordering::SeqCst) != 0 {
                            po.store(true, Ordering::SeqCst);
                        }
                        assert_eq!(
                            acquire_progress_write().unwrap_err(),
                            ProgressGateError::Reentrant
                        );
                        pt.send(0).unwrap();
                        prx.recv_timeout(Duration::from_secs(3)).unwrap();
                        let r = atomic_write(path, bytes);
                        pa.fetch_sub(1, Ordering::SeqCst);
                        r
                    },
                )
            });
            let mb = barrier.clone();
            let material = std::thread::spawn(move || {
                mb.wait();
                commit::save_progress(&material_path, model::BUILTIN_DECK, &candidate)
            });
            let hb = barrier.clone();
            let hs = HistoryInterval {
                active: active.clone(),
                overlap: overlap.clone(),
                events: events_tx.clone(),
                release: hrx,
            };
            let history = std::thread::spawn(move || {
                let mut storage = h.storage;
                let t = trial(7);
                let request = FrozenHistoryRequest::new(
                    create(&t),
                    vec![Arc::from(wav(t.id.as_str().as_bytes()[35]))],
                )
                .unwrap();
                let mut writer = HistoryWriter::with_faults(
                    &mut storage,
                    &ProgressHistoryHead,
                    HistoryQuota::v1(),
                    &hs,
                )
                .unwrap();
                hb.wait();
                writer.prepare(op(7), h.plan.base.as_ref(), &request)
            });
            drop(events_tx);
            barrier.wait();
            let mut seen = vec![];
            for _ in 0..2 {
                let Ok(id) = events_rx.recv_timeout(Duration::from_secs(4)) else {
                    break;
                };
                seen.push(id);
                if id == 0 {
                    let _ = prelease.send(());
                } else {
                    let _ = hrelease.send(());
                }
            }
            drop(prelease);
            drop(hrelease);
            let pointer_result = pointer.join().unwrap();
            let material_result = material.join().unwrap();
            let history_result = history.join().unwrap();
            pointer_result.unwrap();
            material_result.unwrap();
            history_result.unwrap();
            assert_eq!(seen.len(), 2);
            assert!(!overlap.load(Ordering::SeqCst));
            assert_eq!(active.load(Ordering::SeqCst), 0);
            let disk = storage.read_progress().unwrap();
            assert_eq!(disk.audio_history, Some(expected));
            assert_eq!(disk.settings.topic, "material-latest");
            assert!(!commit::pending(&storage.dir));
            drop(storage);
            writable();
        });
    }
}

// Independent P-I3 / AH-AC14–16 tests. Only synthetic data; no production ownership.
#[cfg(all(test, windows, not(feature = "early-trial")))]
mod i3_pi3_tests {
    use super::*;
    use crate::assets::{AssetKind, AssetRef};
    use crate::store::i2_gate_tests::Temp;
    use crate::store::i3_ed_tests::{copy_plain_directory, identity, isolated, plain_contents};
    use crate::store::i3_pi2_fixtures::ledger;
    use crate::store::i3_pi2_tests::fixture;
    use practice_history::{BlobRef, Sha256};
    use std::{io, os::windows::fs::OpenOptionsExt};

    pub(super) const BYTES: &[u8] = b"abc";
    pub(super) const HASH: &str =
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    pub(super) const STAMP: i64 = 123456789;
    pub(super) fn media() -> AssetRef {
        AssetRef {
            id: HASH.into(),
            kind: AssetKind::FileBlob,
            bytes: 3,
        }
    }
    pub(super) fn history() -> BlobRef {
        BlobRef {
            sha256: Sha256::parse(HASH).unwrap(),
            bytes: 3,
        }
    }
    pub(super) fn fault() -> io::Error {
        io::Error::other("P-I3 independent observer fault")
    }
    pub(super) fn run(name: &str, body: impl FnOnce()) {
        isolated(&format!("store::i3_pi3_tests::{name}"), body);
    }
    pub(super) fn point(point: RestoreIoPoint) -> usize {
        match point {
            RestoreIoPoint::BeforeDirectoryCreate => 0,
            RestoreIoPoint::AfterDirectoryCreate => 1,
            RestoreIoPoint::BeforeTempCreate => 2,
            RestoreIoPoint::AfterTempCreate => 3,
            RestoreIoPoint::BeforeWrite => 4,
            RestoreIoPoint::AfterWrite => 5,
            RestoreIoPoint::BeforeSync => 6,
            RestoreIoPoint::AfterSync => 7,
            RestoreIoPoint::BeforeRename => 8,
            RestoreIoPoint::AfterRename => 9,
            RestoreIoPoint::BeforeRead => 10,
            RestoreIoPoint::AfterRead => 11,
        }
    }
    pub(super) fn memory_name(stamp: i64) -> String {
        format!(
            "progress-memory-before-restore-{}-{stamp}.json",
            std::process::id()
        )
    }
    pub(super) fn temp_name(stamp: i64) -> String {
        format!(".tmp-restore-{}-{stamp}", std::process::id())
    }
    pub(super) fn rejected_without_more_writes(target: &mut RestoreTarget<'_, '_>, root: &Path) {
        let before = ledger(root);
        assert!(
            target.recheck().is_err(),
            "permanent token revocation required"
        );
        assert!(target.publish_media(&media(), BYTES).is_err());
        assert!(target.publish_history(&history(), BYTES).is_err());
        assert!(target.preserve_memory(BYTES).is_err());
        assert!(target.recheck_memory(BYTES).is_err());
        assert!(target.check_media(&media(), BYTES).is_err());
        let mut events = 0;
        assert!(publish_restore_leaf_with(
            target,
            RestoreLeaf::Media(&media()),
            BYTES,
            Some(STAMP + 1),
            &mut |_, _| {
                events += 1;
                Ok(())
            }
        )
        .is_err());
        assert_eq!(
            events, 0,
            "invalid token must refuse before any observer/action"
        );
        assert_eq!(ledger(root), before, "invalid token wrote or cleaned up");
    }
    pub(super) fn swap(path: &Path) -> PathBuf {
        let parked = path.with_extension("pi3-parked");
        let prior = identity(path);
        let bytes = plain_contents(path);
        fs::rename(path, &parked)
            .expect("FIXTURE_FAILURE: real directory rename; no retry or privilege workaround");
        copy_plain_directory(&parked, path);
        assert_eq!(identity(&parked), prior);
        assert_ne!(identity(path), prior);
        assert_eq!(plain_contents(path), bytes);
        parked
    }
    pub(super) fn repair(path: &Path, parked: &Path) {
        fs::rename(path, path.with_extension("pi3-replacement"))
            .expect("FIXTURE_FAILURE: park replacement");
        fs::rename(parked, path).expect("FIXTURE_FAILURE: restore original directory");
    }
    fn publish(
        target: &mut RestoreTarget<'_, '_>,
        kind: usize,
        stamp: Option<i64>,
        observer: &mut impl FnMut(RestoreIoPoint, &Path) -> io::Result<()>,
    ) -> Result<(), String> {
        match kind {
            0 => publish_restore_leaf_with(
                target,
                RestoreLeaf::Media(&media()),
                BYTES,
                stamp,
                observer,
            ),
            1 => publish_restore_leaf_with(
                target,
                RestoreLeaf::History(&history()),
                BYTES,
                stamp,
                observer,
            ),
            2 => publish_restore_leaf_with(target, RestoreLeaf::Memory, BYTES, stamp, observer),
            _ => unreachable!(),
        }
    }
    fn destination(root: &Path, kind: usize) -> PathBuf {
        match kind {
            0 => root.join("assets").join(format!("{HASH}.bin")),
            1 => root
                .join("audio-history/assets")
                .join(format!("{HASH}.bin")),
            2 => root.join("backups").join(memory_name(STAMP)),
            _ => unreachable!(),
        }
    }

    #[test]
    fn pi3_01_new_media_history_memory_publish_exact_paths_and_all_events() {
        run(
            "pi3_01_new_media_history_memory_publish_exact_paths_and_all_events",
            || {
                for kind in 0..3 {
                    for mask in [0, 15] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, mask);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let before = ledger(&temp.root);
                        let mut events = Vec::new();
                        publish(&mut target, kind, Some(STAMP), &mut |p, path| {
                            events.push((point(p), path.to_owned()));
                            Ok(())
                        })
                        .expect("P-I3: native create/write/sync/rename/read success");
                        let dest = destination(&storage.dir, kind);
                        assert_eq!(fs::read(&dest).unwrap(), BYTES);
                        let mut expected = Vec::new();
                        if mask == 0 {
                            for _ in 0..if kind == 1 { 2 } else { 1 } {
                                expected.extend([0, 1]);
                            }
                        }
                        expected.extend(2..12);
                        assert_eq!(events.iter().map(|v| v.0).collect::<Vec<_>>(), expected);
                        for (p, path) in &events {
                            assert!(path.is_absolute());
                            if *p < 2 {
                                assert!(path.ends_with(if kind == 2 {
                                    Path::new("backups")
                                } else if kind == 0 {
                                    Path::new("assets")
                                } else if path.file_name().unwrap() == "audio-history" {
                                    Path::new("audio-history")
                                } else {
                                    Path::new("audio-history/assets")
                                }));
                            } else if *p < 8 {
                                assert_eq!(
                                    path.file_name().unwrap(),
                                    std::ffi::OsStr::new(&temp_name(STAMP))
                                );
                                assert_eq!(
                                    identity(path.parent().unwrap()),
                                    identity(dest.parent().unwrap())
                                );
                            } else {
                                assert_eq!(path.file_name(), dest.file_name());
                                assert_eq!(
                                    identity(path.parent().unwrap()),
                                    identity(dest.parent().unwrap())
                                );
                            }
                        }
                        let after = ledger(&temp.root);
                        for (name, entry) in &before {
                            assert_eq!(
                                after.get(name),
                                Some(entry),
                                "original entry modified: {name:?}"
                            );
                        }
                        let added: Vec<_> = after
                            .keys()
                            .filter(|name| !before.contains_key(*name))
                            .map(|p| p.strip_prefix("host").unwrap().to_owned())
                            .collect();
                        let mut expected_added =
                            vec![dest.strip_prefix(&storage.dir).unwrap().to_owned()];
                        if mask == 0 {
                            expected_added.push(
                                dest.parent()
                                    .unwrap()
                                    .strip_prefix(&storage.dir)
                                    .unwrap()
                                    .to_owned(),
                            );
                            if kind == 1 {
                                expected_added.push(PathBuf::from("audio-history"));
                            }
                        }
                        expected_added.sort();
                        assert_eq!(
                            added, expected_added,
                            "only fixed directory/leaf may be added"
                        );
                        target.recheck().unwrap();
                        if kind == 2 {
                            target.recheck_memory(BYTES).unwrap();
                        }
                        assert_eq!(guard.ensure_writable(), Ok(()));
                        eprintln!("P-I3 normal kind={kind} mask={mask} events={expected:?}");
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_02_public_entrypoints_and_chunk_boundary_payloads() {
        run(
            "pi3_02_public_entrypoints_and_chunk_boundary_payloads",
            || {
                let temp = Temp::new();
                let storage = fixture(&temp, 0);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                for size in [1, 65535, 65536, 65537, crate::assets::MAX_ASSET_BYTES] {
                    let bytes: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
                    let reference = AssetRef {
                        id: crate::assets::sha256(&bytes).unwrap(),
                        kind: AssetKind::FileBlob,
                        bytes: size as u64,
                    };
                    target.publish_media(&reference, &bytes).unwrap();
                    assert!(target.check_media(&reference, &bytes).unwrap());
                    assert_eq!(
                        fs::read(storage.dir.join("assets").join(reference.filename())).unwrap(),
                        bytes
                    );
                }
                target.publish_history(&history(), BYTES).unwrap();
                target.preserve_memory(BYTES).unwrap();
                target.recheck_memory(BYTES).unwrap();
                assert_eq!(
                    fs::read(
                        storage
                            .dir
                            .join("audio-history/assets")
                            .join(format!("{HASH}.bin"))
                    )
                    .unwrap(),
                    BYTES
                );
            },
        );
    }

    #[test]
    fn pi3_03_existing_exact_reuse_is_read_only_for_publish_and_check() {
        run(
            "pi3_03_existing_exact_reuse_is_read_only_for_publish_and_check",
            || {
                for kind in 0..2 {
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    fs::write(destination(&storage.dir, kind), BYTES).unwrap();
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let before = ledger(&temp.root);
                    let mut events = Vec::new();
                    publish(&mut target, kind, Some(STAMP), &mut |p, _| {
                        events.push(point(p));
                        Ok(())
                    })
                    .unwrap();
                    assert_eq!(
                        events,
                        [10, 11],
                        "existing leaf must not create/write/sync/rename"
                    );
                    if kind == 0 {
                        events.clear();
                        assert!(check_media_with(&target, &media(), BYTES, &mut |p, _| {
                            events.push(point(p));
                            Ok(())
                        })
                        .unwrap());
                        assert_eq!(events, [10, 11]);
                    }
                    assert_eq!(ledger(&temp.root), before);
                    target.recheck().unwrap();
                }
            },
        );
    }

    #[test]
    fn pi3_04_check_missing_directory_and_leaf_do_not_create_or_authorize_future_write() {
        run(
            "pi3_04_check_missing_directory_and_leaf_do_not_create_or_authorize_future_write",
            || {
                for mask in [0, 15] {
                    let temp = Temp::new();
                    let storage = fixture(&temp, mask);
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let before = ledger(&temp.root);
                    let mut calls = 0;
                    assert!(!check_media_with(&target, &media(), BYTES, &mut |_, _| {
                        calls += 1;
                        Ok(())
                    })
                    .unwrap());
                    assert!(!target.check_media(&media(), BYTES).unwrap());
                    assert_eq!(calls, 0);
                    assert_eq!(ledger(&temp.root), before);
                    if mask == 15 {
                        fs::write(destination(&storage.dir, 0), b"xyz").unwrap();
                        let invaded = ledger(&temp.root);
                        assert!(target.publish_media(&media(), BYTES).is_err());
                        assert_eq!(ledger(&temp.root), invaded);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_05_invalid_input_never_creates_directories_or_calls_observer() {
        run(
            "pi3_05_invalid_input_never_creates_directories_or_calls_observer",
            || {
                let temp = Temp::new();
                let storage = fixture(&temp, 0);
                let guard = acquire_progress_write().unwrap();
                let before = ledger(&temp.root);
                let mut invalid = Vec::new();
                for id in ["../escape".to_owned(), "A".repeat(64), "0".repeat(64)] {
                    let mut r = media();
                    r.id = id;
                    invalid.push(r);
                }
                for size in [0, 2, 4, crate::assets::MAX_ASSET_BYTES as u64 + 1] {
                    let mut r = media();
                    r.bytes = size;
                    invalid.push(r);
                }
                for kind in [
                    AssetKind::AudioWav,
                    AssetKind::ImagePng,
                    AssetKind::ImageBmp,
                    AssetKind::ImageGif,
                    AssetKind::ImageJpeg,
                    AssetKind::InkJson,
                ] {
                    let mut r = media();
                    r.kind = kind;
                    invalid.push(r);
                }
                let mut calls = 0;
                for reference in invalid {
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    assert!(target.publish_media(&reference, BYTES).is_err());
                    let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    assert!(check_media_with(&target, &reference, BYTES, &mut |_, _| {
                        calls += 1;
                        Ok(())
                    })
                    .is_err());
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    assert!(publish_restore_leaf_with(
                        &mut target,
                        RestoreLeaf::Media(&reference),
                        BYTES,
                        Some(STAMP),
                        &mut |_, _| {
                            calls += 1;
                            Ok(())
                        }
                    )
                    .is_err());
                }
                // Serde is deliberately used to construct an invalid wire reference; parse would reject the fixture before the SUT.
                let malformed: Sha256 =
                    serde_json::from_value(serde_json::Value::String("../escape".into())).unwrap();
                for reference in [
                    BlobRef {
                        sha256: malformed,
                        bytes: 3,
                    },
                    BlobRef {
                        sha256: Sha256::parse(HASH).unwrap(),
                        bytes: 0,
                    },
                    BlobRef {
                        sha256: Sha256::parse(&"0".repeat(64)).unwrap(),
                        bytes: 3,
                    },
                    BlobRef {
                        sha256: Sha256::parse(HASH).unwrap(),
                        bytes: 2,
                    },
                ] {
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    assert!(target.publish_history(&reference, BYTES).is_err());
                }
                assert_eq!(calls, 0);
                assert_eq!(ledger(&temp.root), before);
            },
        );
    }

    #[test]
    fn pi3_06_existing_corruption_length_type_and_hardlink_are_preserved() {
        run(
            "pi3_06_existing_corruption_length_type_and_hardlink_are_preserved",
            || {
                for operation in 0..3 {
                    for bad in 0..7 {
                        let mut temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let dest = destination(&storage.dir, usize::from(operation == 1));
                        match bad {
                            0 => fs::write(&dest, b"xyz").unwrap(),
                            1 => fs::write(&dest, b"ab").unwrap(),
                            2 => fs::write(&dest, b"abcd").unwrap(),
                            3 => {
                                fs::create_dir(&dest).unwrap();
                                fs::write(dest.join("sentinel"), BYTES).unwrap();
                            }
                            4 => {
                                let original = temp.root.join("hardlink");
                                fs::write(&original, BYTES).unwrap();
                                fs::hard_link(&original, &dest).expect("FIXTURE_FAILURE: hardlink");
                                assert_eq!(identity(&original), identity(&dest));
                            }
                            5 => fs::write(&dest, b"").unwrap(),
                            6 => {
                                let source = temp.root.join("junction-original");
                                fs::create_dir(&source).unwrap();
                                fs::write(source.join("sentinel"), BYTES).unwrap();
                                temp.junction(&dest, &source);
                            }
                            _ => unreachable!(),
                        }
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let before = ledger(&temp.root);
                        let result = if operation == 2 {
                            target.check_media(&media(), BYTES).map(|_| ())
                        } else {
                            publish(&mut target, operation, Some(STAMP), &mut |_, _| Ok(()))
                        };
                        assert!(result.is_err(), "operation={operation} bad={bad}");
                        assert_eq!(ledger(&temp.root), before);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_07_share_denied_read_refuses_without_repair_and_normal_control_reads() {
        run(
            "pi3_07_share_denied_read_refuses_without_repair_and_normal_control_reads",
            || {
                for operation in 0..3 {
                    eprintln!("PI3_SHARE operation={operation} begin");
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let dest = destination(&storage.dir, usize::from(operation == 1));
                    fs::write(&dest, BYTES).unwrap();
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    if operation == 2 {
                        assert!(target
                            .check_media(&media(), BYTES)
                            .expect("normal check_media control"));
                    } else {
                        publish(&mut target, operation, Some(STAMP), &mut |_, _| Ok(()))
                            .expect("normal read control must reach native readonly before denial");
                    }
                    assert_eq!(fs::read(&dest).unwrap(), BYTES);
                    let before = ledger(&temp.root);
                    eprintln!("PI3_SHARE operation={operation} normal_sut=ok normal_content=abc");

                    // Observe the former attributes-only fixture independently of the SUT.
                    // Such a holder is not assumed to participate in data-read sharing checks.
                    let old_holder = OpenOptions::new()
                        .access_mode(0x80)
                        .share_mode(0)
                        .open(&dest)
                        .expect("FIXTURE_FAILURE: old attributes-only control holder");
                    let old_open = OpenOptions::new().read(true).share_mode(7).open(&dest);
                    eprintln!("PI3_SHARE operation={operation} old_holder_access=0x80 share=0 content_open_ok={} win32={:?}", old_open.is_ok(), old_open.as_ref().err().and_then(io::Error::raw_os_error));
                    if let Ok(mut content) = old_open {
                        let mut bytes = Vec::new();
                        std::io::Read::read_to_end(&mut content, &mut bytes).expect(
                            "FIXTURE_FAILURE: old-holder content read after successful open",
                        );
                        assert_eq!(bytes, BYTES);
                        eprintln!("PI3_SHARE operation={operation} old_holder_content_read=abc");
                    }
                    drop(old_holder);
                    assert_eq!(fs::read(&dest).unwrap(), BYTES);

                    // A real read-access holder with no sharing must deny another data read.
                    // Prove Win32 sharing violation and attributes-only accessibility before the SUT.
                    let mut deny = OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(&dest)
                        .expect("FIXTURE_FAILURE: ordinary read holder without sharing");
                    let mut held_bytes = Vec::new();
                    std::io::Read::read_to_end(&mut deny, &mut held_bytes).unwrap();
                    assert_eq!(held_bytes, BYTES);
                    let denied_open = OpenOptions::new().read(true).share_mode(7).open(&dest);
                    let denied_code = denied_open.as_ref().err().and_then(io::Error::raw_os_error);
                    eprintln!("PI3_SHARE operation={operation} read_holder_content_open_ok={} win32={denied_code:?}", denied_open.is_ok());
                    assert_eq!(denied_code, Some(32), "FIXTURE_FAILURE: operation={operation}: content open must independently fail with ERROR_SHARING_VIOLATION");
                    drop(denied_open);
                    let attributes = OpenOptions::new().access_mode(0x80).share_mode(7).open(&dest)
                    .expect("FIXTURE_FAILURE: attributes-only open must still succeed under read denial");
                    assert_eq!(attributes.metadata().unwrap().len(), BYTES.len() as u64);
                    drop(attributes);
                    eprintln!("PI3_SHARE operation={operation} attributes_open=ok holder_content=abc fixture_ready");

                    let result = if operation == 2 {
                        target.check_media(&media(), BYTES).map(|_| ())
                    } else {
                        publish(&mut target, operation, Some(STAMP), &mut |_, _| Ok(()))
                    };
                    eprintln!("PI3_SHARE operation={operation} sut_result={result:?}");
                    drop(deny);
                    assert_eq!(
                        fs::read(&dest).unwrap(),
                        BYTES,
                        "operation={operation}: released holder must restore normal content read"
                    );
                    eprintln!("PI3_SHARE operation={operation} released_content_read=abc");
                    assert!(
                        result.is_err(),
                        "operation={operation}: proven data-read denial must be rejected"
                    );
                    assert_eq!(ledger(&temp.root), before);
                    rejected_without_more_writes(&mut target, &temp.root);
                    let mut fresh = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    if operation == 2 {
                        assert!(fresh
                            .check_media(&media(), BYTES)
                            .expect("released sharing: fresh check_media control"));
                    } else {
                        publish(&mut fresh, operation, Some(STAMP), &mut |_, _| Ok(()))
                            .expect("released sharing: fresh publish/reuse control");
                    }
                    assert_eq!(ledger(&temp.root), before);
                    eprintln!("PI3_SHARE operation={operation} revoked_old_token=confirmed fresh_sut=ok ledger=unchanged complete");
                }
            },
        );
    }

    fn after_read_change(operation: usize, observer_error: bool, bytes: &[u8]) {
        let temp = Temp::new();
        let storage = fixture(&temp, 15);
        let dest = destination(&storage.dir, usize::from(operation == 1));
        fs::write(&dest, BYTES).unwrap();
        let guard = acquire_progress_write().unwrap();
        let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        let id = identity(&dest);
        let mut reached = Vec::new();
        let mut injected = None;
        let mut observer = |p, path: &Path| {
            let p = point(p);
            reached.push(p);
            if p == 11 {
                assert_eq!(
                    fs::read(path).unwrap(),
                    BYTES,
                    "first exact read reached valid fixture"
                );
                fs::write(path, bytes).expect("FIXTURE_FAILURE: same-identity mutation");
                assert_eq!(identity(path), id);
                injected = Some(ledger(&temp.root));
                if observer_error {
                    return Err(fault());
                }
            }
            Ok(())
        };
        let result = if operation == 2 {
            check_media_with(&target, &media(), BYTES, &mut observer).map(|_| ())
        } else {
            publish(&mut target, operation, Some(STAMP), &mut observer)
        };
        assert_eq!(reached, [10, 11]);
        assert!(result.is_err());
        assert_eq!(ledger(&temp.root), injected.unwrap());
        rejected_without_more_writes(&mut target, &temp.root);
        fs::write(&dest, BYTES).unwrap();
        rejected_without_more_writes(&mut target, &temp.root);
        assert_eq!(guard.ensure_writable(), Ok(()));
    }
    #[test]
    fn pi3_08_after_read_same_identity_changed_bytes_ok_is_rejected() {
        run(
            "pi3_08_after_read_same_identity_changed_bytes_ok_is_rejected",
            || {
                for op in 0..3 {
                    for bytes in [b"xyz".as_slice(), b"ab", b"abcd"] {
                        after_read_change(op, false, bytes);
                    }
                }
            },
        );
    }
    #[test]
    fn pi3_09_after_read_same_identity_changed_bytes_err_still_rechecks() {
        run(
            "pi3_09_after_read_same_identity_changed_bytes_err_still_rechecks",
            || {
                for op in 0..3 {
                    after_read_change(op, true, b"xyz");
                }
            },
        );
    }

    #[test]
    fn pi3_10_existing_read_observer_errors_preserve_bytes_and_allow_fresh_attempt() {
        run(
            "pi3_10_existing_read_observer_errors_preserve_bytes_and_allow_fresh_attempt",
            || {
                for op in 0..3 {
                    for stop in [10, 11] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        fs::write(destination(&storage.dir, usize::from(op == 1)), BYTES).unwrap();
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let before = ledger(&temp.root);
                        let mut events = Vec::new();
                        let mut observer = |p, _: &Path| {
                            let p = point(p);
                            events.push(p);
                            if p == stop {
                                Err(fault())
                            } else {
                                Ok(())
                            }
                        };
                        let result = if op == 2 {
                            check_media_with(&target, &media(), BYTES, &mut observer).map(|_| ())
                        } else {
                            publish(&mut target, op, Some(STAMP), &mut observer)
                        };
                        assert!(result.is_err());
                        assert_eq!(events, if stop == 10 { vec![10] } else { vec![10, 11] });
                        assert_eq!(ledger(&temp.root), before);
                        target.recheck().unwrap();
                        assert_eq!(guard.ensure_writable(), Ok(()));
                        publish(
                            &mut target,
                            usize::from(op == 1),
                            Some(STAMP + 1),
                            &mut |_, _| Ok(()),
                        )
                        .unwrap();
                        assert_eq!(ledger(&temp.root), before);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_11_each_new_publish_observer_error_preserves_completed_effects() {
        run(
            "pi3_11_each_new_publish_observer_error_preserves_completed_effects",
            || {
                for stop in 0..12 {
                    let temp = Temp::new();
                    let storage = fixture(&temp, if stop < 2 { 0 } else { 15 });
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let mut events = Vec::new();
                    let mut injected = None;
                    assert!(publish(&mut target, 0, Some(STAMP), &mut |p, _| {
                        let p = point(p);
                        events.push(p);
                        if p == stop {
                            injected = Some(ledger(&temp.root));
                            Err(fault())
                        } else {
                            Ok(())
                        }
                    })
                    .is_err());
                    assert_eq!(
                        events.last(),
                        Some(&stop),
                        "callback must be reached: {stop}"
                    );
                    assert_eq!(
                        events,
                        if stop < 2 {
                            (0..=stop).collect::<Vec<_>>()
                        } else {
                            (2..=stop).collect::<Vec<_>>()
                        }
                    );
                    assert_eq!(
                        ledger(&temp.root),
                        injected.unwrap(),
                        "must not clean up after observer Err: {stop}"
                    );
                    let dest = destination(&storage.dir, 0);
                    let tmp = storage.dir.join("assets").join(temp_name(STAMP));
                    if stop < 3 {
                        assert!(!tmp.exists());
                        assert!(!dest.exists());
                    } else if stop < 9 {
                        assert_eq!(
                            fs::read(&tmp).unwrap(),
                            if stop < 5 { b"".as_slice() } else { BYTES }
                        );
                        assert!(!dest.exists());
                    } else {
                        assert!(!tmp.exists());
                        assert_eq!(fs::read(&dest).unwrap(), BYTES);
                    }
                    target.recheck().unwrap();
                    assert_eq!(guard.ensure_writable(), Ok(()));
                    eprintln!("P-I3 observer fault point={stop} events={events:?}");
                }
            },
        );
    }

    #[test]
    fn pi3_12_create_and_rename_invasions_never_adopt_or_remove_intruders() {
        run(
            "pi3_12_create_and_rename_invasions_never_adopt_or_remove_intruders",
            || {
                for stop in [0, 2, 8] {
                    for observer_error in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, if stop == 0 { 0 } else { 15 });
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let mut events = Vec::new();
                        let mut injected = None;
                        assert!(publish(&mut target, 0, Some(STAMP), &mut |p, path| {
                            let p = point(p);
                            events.push(p);
                            if p == stop {
                                if stop == 0 {
                                    fs::create_dir(path).unwrap();
                                } else {
                                    fs::write(path, BYTES).unwrap();
                                }
                                injected = Some(ledger(&temp.root));
                                if observer_error {
                                    return Err(fault());
                                }
                            }
                            Ok(())
                        })
                        .is_err());
                        assert_eq!(events.last(), Some(&stop));
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_13_created_directory_replacement_is_not_adopted_on_ok_or_err() {
        run(
            "pi3_13_created_directory_replacement_is_not_adopted_on_ok_or_err",
            || {
                for kind in 0..3 {
                    for error in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 0);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let mut parked = None;
                        let mut selected = None;
                        let mut injected = None;
                        let mut events = Vec::new();
                        assert!(publish(&mut target, kind, Some(STAMP), &mut |p, path| {
                            let p = point(p);
                            events.push(p);
                            if p == 1 {
                                parked = Some(swap(path));
                                selected = Some(path.to_owned());
                                injected = Some(ledger(&temp.root));
                                if error {
                                    return Err(fault());
                                }
                            }
                            Ok(())
                        })
                        .is_err());
                        assert_eq!(events, [0, 1]);
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                        repair(&selected.unwrap(), &parked.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_14_active_temp_replacement_and_hardlink_revoke_on_ok_and_err() {
        run(
            "pi3_14_active_temp_replacement_and_hardlink_revoke_on_ok_and_err",
            || {
                for stop in [3, 5, 7] {
                    for hardlink in [false, true] {
                        for error in [false, true] {
                            let temp = Temp::new();
                            let storage = fixture(&temp, 15);
                            let guard = acquire_progress_write().unwrap();
                            let mut target =
                                observe_restore_target_under_guard(&storage, &guard).unwrap();
                            let mut injected = None;
                            let mut reached = Vec::new();
                            assert!(publish(&mut target, 0, Some(STAMP), &mut |p, path| {
                                let p = point(p);
                                reached.push(p);
                                if p == stop {
                                    if hardlink {
                                        fs::hard_link(path, temp.root.join("active-hardlink"))
                                            .expect("FIXTURE_FAILURE: active hardlink");
                                    } else {
                                        let id = identity(path);
                                        fs::rename(path, temp.root.join("parked-temp"))
                                            .expect("FIXTURE_FAILURE: active temp rename");
                                        fs::write(path, b"intruder").unwrap();
                                        assert_ne!(identity(path), id);
                                    }
                                    injected = Some(ledger(&temp.root));
                                    if error {
                                        return Err(fault());
                                    }
                                }
                                Ok(())
                            })
                            .is_err());
                            assert_eq!(reached.last(), Some(&stop));
                            assert_eq!(ledger(&temp.root), injected.unwrap());
                            rejected_without_more_writes(&mut target, &temp.root);
                        }
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_15_unrelated_bound_directory_swap_at_every_event_rechecks_ok_and_err() {
        run(
            "pi3_15_unrelated_bound_directory_swap_at_every_event_rechecks_ok_and_err",
            || {
                for stop in 0..12 {
                    for error in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, if stop < 2 { 14 } else { 15 });
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let backups = storage.dir.join("backups");
                        let mut parked = None;
                        let mut injected = None;
                        let mut reached = Vec::new();
                        assert!(publish(&mut target, 0, Some(STAMP), &mut |p, _| {
                            let p = point(p);
                            reached.push(p);
                            if p == stop {
                                parked = Some(swap(&backups));
                                injected = Some(ledger(&temp.root));
                                if error {
                                    return Err(fault());
                                }
                            }
                            Ok(())
                        })
                        .is_err());
                        assert_eq!(reached.last(), Some(&stop));
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                        repair(&backups, &parked.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_16_pending_injection_after_write_rechecks_ok_and_err_and_never_recovers() {
        run(
            "pi3_16_pending_injection_after_write_rechecks_ok_and_err_and_never_recovers",
            || {
                for error in [false, true] {
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let pending = storage.dir.join("pending-material-commit.json");
                    let mut injected = None;
                    let mut hits = 0;
                    assert!(publish(&mut target, 0, Some(STAMP), &mut |p, _| {
                        if point(p) == 5 {
                            hits += 1;
                            fs::write(&pending, b"synthetic pending marker").unwrap();
                            injected = Some(ledger(&temp.root));
                            if error {
                                return Err(fault());
                            }
                        }
                        Ok(())
                    })
                    .is_err());
                    assert_eq!(hits, 1);
                    assert_eq!(ledger(&temp.root), injected.unwrap());
                    rejected_without_more_writes(&mut target, &temp.root);
                    fs::remove_file(&pending).unwrap();
                    rejected_without_more_writes(&mut target, &temp.root);
                    assert_eq!(guard.ensure_writable(), Ok(()));
                }
            },
        );
    }
    fn block(error: bool) {
        let temp = Temp::new();
        let storage = fixture(&temp, 15);
        let guard = acquire_progress_write().unwrap();
        let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        let mut hits = 0;
        let mut injected = None;
        assert!(publish(&mut target, 0, Some(STAMP), &mut |p, _| {
            if point(p) == 5 {
                hits += 1;
                guard.block_writes();
                injected = Some(ledger(&temp.root));
                if error {
                    return Err(fault());
                }
            }
            Ok(())
        })
        .is_err());
        assert_eq!(hits, 1);
        assert_eq!(ledger(&temp.root), injected.unwrap());
        rejected_without_more_writes(&mut target, &temp.root);
        assert!(guard.ensure_writable().is_err());
    }
    #[test]
    fn pi3_17_guard_block_after_write_ok_is_not_cleared() {
        run("pi3_17_guard_block_after_write_ok_is_not_cleared", || {
            block(false)
        });
    }
    #[test]
    fn pi3_18_guard_block_after_write_err_still_rechecks() {
        run("pi3_18_guard_block_after_write_err_still_rechecks", || {
            block(true)
        });
    }

    #[test]
    fn pi3_19_clock_none_and_preexisting_temp_or_memory_name_never_replace() {
        run(
            "pi3_19_clock_none_and_preexisting_temp_or_memory_name_never_replace",
            || {
                for kind in 0..3 {
                    for collision in 0..3 {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        if collision == 1 {
                            let dest = destination(&storage.dir, kind);
                            fs::write(
                                dest.parent().unwrap().join(temp_name(STAMP)),
                                b"original temp bytes",
                            )
                            .unwrap();
                        }
                        if collision == 2 {
                            if kind != 2 {
                                continue;
                            }
                            fs::write(destination(&storage.dir, kind), BYTES).unwrap();
                        }
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let before = ledger(&temp.root);
                        assert!(publish(
                            &mut target,
                            kind,
                            if collision == 0 { None } else { Some(STAMP) },
                            &mut |_, _| Ok(())
                        )
                        .is_err());
                        assert_eq!(
                            ledger(&temp.root),
                            before,
                            "clock/collision kind={kind} case={collision}"
                        );
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_20_memory_exact_bounds_once_and_no_seal_rejection() {
        run(
            "pi3_20_memory_exact_bounds_once_and_no_seal_rejection",
            || {
                for size in [
                    0,
                    1,
                    crate::commit::PROGRESS_LIMIT as usize,
                    crate::commit::PROGRESS_LIMIT as usize + 1,
                ] {
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    let before = ledger(&temp.root);
                    let bytes = vec![b'x'; size];
                    let result = publish_restore_leaf_with(
                        &mut target,
                        RestoreLeaf::Memory,
                        &bytes,
                        Some(STAMP),
                        &mut |_, _| Ok(()),
                    );
                    if size == 0 || size > crate::commit::PROGRESS_LIMIT as usize {
                        assert!(result.is_err());
                        assert_eq!(ledger(&temp.root), before);
                    } else {
                        result.unwrap();
                        assert_eq!(fs::read(destination(&storage.dir, 2)).unwrap(), bytes);
                        target.recheck_memory(&bytes).unwrap();
                        let sealed = ledger(&temp.root);
                        assert!(
                            target.preserve_memory(&bytes).is_err(),
                            "one memory publication per token"
                        );
                        assert_eq!(ledger(&temp.root), sealed);
                    }
                }
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                assert!(target.recheck_memory(BYTES).is_err());
                rejected_without_more_writes(&mut target, &temp.root);
            },
        );
    }

    #[test]
    fn pi3_21_memory_recheck_rejects_wrong_expected_corruption_missing_and_read_denial() {
        run(
            "pi3_21_memory_recheck_rejects_wrong_expected_corruption_missing_and_read_denial",
            || {
                for bad in 0..6 {
                    eprintln!("PI3_MEMORY bad={bad} begin");
                    let temp = Temp::new();
                    let storage = fixture(&temp, 15);
                    let guard = acquire_progress_write().unwrap();
                    let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                    publish(&mut target, 2, Some(STAMP), &mut |_, _| Ok(())).unwrap();
                    target
                        .recheck_memory(BYTES)
                        .expect("normal exact memory recheck before mutation/denial");
                    let dest = destination(&storage.dir, 2);
                    assert_eq!(fs::read(&dest).unwrap(), BYTES);
                    eprintln!("PI3_MEMORY bad={bad} normal_sut=ok normal_content=abc");
                    let mut deny = None;
                    let before_denial = ledger(&temp.root);
                    match bad {
                        0 => {}
                        1 => fs::write(&dest, b"xyz").unwrap(),
                        2 => fs::write(&dest, b"ab").unwrap(),
                        3 => fs::write(&dest, b"abcd").unwrap(),
                        4 => fs::remove_file(&dest).unwrap(),
                        5 => {
                            let old_holder = OpenOptions::new()
                                .access_mode(0x80)
                                .share_mode(0)
                                .open(&dest)
                                .expect(
                                    "FIXTURE_FAILURE: old attributes-only memory control holder",
                                );
                            let old_open = OpenOptions::new().read(true).share_mode(7).open(&dest);
                            eprintln!("PI3_MEMORY bad={bad} old_holder_access=0x80 share=0 content_open_ok={} win32={:?}", old_open.is_ok(), old_open.as_ref().err().and_then(io::Error::raw_os_error));
                            if let Ok(mut content) = old_open {
                                let mut bytes = Vec::new();
                                std::io::Read::read_to_end(&mut content, &mut bytes)
                                .expect("FIXTURE_FAILURE: old-holder memory content read after successful open");
                                assert_eq!(bytes, BYTES);
                                eprintln!("PI3_MEMORY bad={bad} old_holder_content_read=abc");
                            }
                            drop(old_holder);
                            assert_eq!(fs::read(&dest).unwrap(), BYTES);
                            target
                                .recheck_memory(BYTES)
                                .expect("memory remains exact after old-holder control");

                            let mut holder = OpenOptions::new().read(true).share_mode(0).open(&dest)
                            .expect("FIXTURE_FAILURE: ordinary memory read holder without sharing after file handles close");
                            let mut held_bytes = Vec::new();
                            std::io::Read::read_to_end(&mut holder, &mut held_bytes).unwrap();
                            assert_eq!(held_bytes, BYTES);
                            let denied_open =
                                OpenOptions::new().read(true).share_mode(7).open(&dest);
                            let denied_code =
                                denied_open.as_ref().err().and_then(io::Error::raw_os_error);
                            eprintln!("PI3_MEMORY bad={bad} read_holder_content_open_ok={} win32={denied_code:?}", denied_open.is_ok());
                            assert_eq!(denied_code, Some(32), "FIXTURE_FAILURE: memory content open must independently fail with ERROR_SHARING_VIOLATION");
                            drop(denied_open);
                            let attributes = OpenOptions::new().access_mode(0x80).share_mode(7).open(&dest)
                            .expect("FIXTURE_FAILURE: memory attributes-only open must succeed under data-read denial");
                            assert_eq!(attributes.metadata().unwrap().len(), BYTES.len() as u64);
                            drop(attributes);
                            eprintln!("PI3_MEMORY bad={bad} attributes_open=ok holder_content=abc fixture_ready");
                            deny = Some(holder);
                        }
                        _ => unreachable!(),
                    }
                    let injected = if deny.is_some() {
                        before_denial
                    } else {
                        ledger(&temp.root)
                    };
                    let result = target.recheck_memory(if bad == 0 { b"xyz" } else { BYTES });
                    eprintln!("PI3_MEMORY bad={bad} sut_result={result:?}");
                    drop(deny);
                    if bad == 5 {
                        assert_eq!(
                            fs::read(&dest).unwrap(),
                            BYTES,
                            "memory read must succeed after holder release"
                        );
                        eprintln!("PI3_MEMORY bad={bad} released_content_read=abc");
                    }
                    assert!(
                        result.is_err(),
                        "bad={bad}: memory violation must be rejected"
                    );
                    assert_eq!(ledger(&temp.root), injected);
                    let after = ledger(&temp.root);
                    rejected_without_more_writes(&mut target, &temp.root);
                    assert_eq!(ledger(&temp.root), after);
                    eprintln!(
                        "PI3_MEMORY bad={bad} revoked_old_token=confirmed ledger=unchanged complete"
                    );
                }
            },
        );
    }

    fn memory_end(error: bool, replace: bool) {
        let temp = Temp::new();
        let storage = fixture(&temp, 15);
        let guard = acquire_progress_write().unwrap();
        let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
        publish(&mut target, 2, Some(STAMP), &mut |_, _| Ok(())).unwrap();
        target.recheck_memory(BYTES).unwrap();
        let backups = storage.dir.join("backups");
        let old = identity(&backups);
        // Actual rename requires the child file handles to have closed. No ACL/lock workaround.
        let parked = if replace { Some(swap(&backups)) } else { None };
        let injected = ledger(&temp.root);
        let observed: io::Result<()> = if error { Err(fault()) } else { Ok(()) };
        let checked = target.recheck().and_then(|()| target.recheck_memory(BYTES));
        if replace {
            assert!(checked.is_err());
            assert_eq!(ledger(&temp.root), injected);
            rejected_without_more_writes(&mut target, &temp.root);
            repair(&backups, &parked.unwrap());
            assert_eq!(identity(&backups), old);
            rejected_without_more_writes(&mut target, &temp.root);
        } else {
            checked.unwrap();
            assert_eq!(ledger(&temp.root), injected);
            assert_eq!(observed.is_err(), error);
            target.recheck_memory(BYTES).unwrap();
        }
        assert_eq!(guard.ensure_writable(), Ok(()));
    }
    #[test]
    fn pi3_22_memory_handles_closed_same_contents_new_backups_ok_revokes() {
        run(
            "pi3_22_memory_handles_closed_same_contents_new_backups_ok_revokes",
            || memory_end(false, true),
        );
    }
    #[test]
    fn pi3_23_memory_handles_closed_same_contents_new_backups_err_revokes() {
        run(
            "pi3_23_memory_handles_closed_same_contents_new_backups_err_revokes",
            || memory_end(true, true),
        );
    }
    #[test]
    fn pi3_24_memory_unchanged_ok_can_recheck() {
        run("pi3_24_memory_unchanged_ok_can_recheck", || {
            memory_end(false, false)
        });
    }
    #[test]
    fn pi3_25_memory_unchanged_err_keeps_seal_and_does_not_block_guard() {
        run(
            "pi3_25_memory_unchanged_err_keeps_seal_and_does_not_block_guard",
            || memory_end(true, false),
        );
    }

    #[test]
    fn pi3_26_memory_same_bytes_new_file_satisfies_content_seal() {
        run(
            "pi3_26_memory_same_bytes_new_file_satisfies_content_seal",
            || {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                publish(&mut target, 2, Some(STAMP), &mut |_, _| Ok(())).unwrap();
                let dest = destination(&storage.dir, 2);
                let old = identity(&dest);
                fs::rename(&dest, storage.dir.join("backups/original-memory"))
                    .expect("FIXTURE_FAILURE: memory file rename");
                fs::write(&dest, BYTES).unwrap();
                assert_ne!(identity(&dest), old);
                let before = ledger(&temp.root);
                target.recheck_memory(BYTES).unwrap();
                assert_eq!(ledger(&temp.root), before);
            },
        );
    }

    #[test]
    fn pi3_27_new_publish_after_rename_err_still_rechecks_content() {
        run(
            "pi3_27_new_publish_after_rename_err_still_rechecks_content",
            || {
                for kind in 0..3 {
                    for corrupt in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let mut events = Vec::new();
                        let mut injected = None;
                        assert!(publish(&mut target, kind, Some(STAMP), &mut |p, path| {
                            let p = point(p);
                            events.push(p);
                            if p == 9 {
                                assert_eq!(fs::read(path).unwrap(), BYTES);
                                if corrupt {
                                    fs::write(path, b"xyz").unwrap();
                                }
                                injected = Some(ledger(&temp.root));
                                return Err(fault());
                            }
                            Ok(())
                        })
                        .is_err());
                        assert_eq!(
                            events,
                            (2..10).collect::<Vec<_>>(),
                            "error-triggered final exact read must have no observer recursion"
                        );
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        if corrupt {
                            rejected_without_more_writes(&mut target, &temp.root);
                        } else {
                            target.recheck().unwrap();
                        }
                        if kind == 2 {
                            assert!(
                                target.recheck_memory(BYTES).is_err(),
                                "observer Err cannot complete memory seal"
                            );
                        }
                        assert_eq!(guard.ensure_writable(), Ok(()));
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_28_memory_read_corruption_and_read_observer_error_never_create_seal() {
        run(
            "pi3_28_memory_read_corruption_and_read_observer_error_never_create_seal",
            || {
                for corrupt in [false, true] {
                    for error in [false, true] {
                        if !corrupt && !error {
                            continue;
                        }
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let mut hits = 0;
                        let mut injected = None;
                        assert!(publish(&mut target, 2, Some(STAMP), &mut |p, path| {
                            if point(p) == 11 {
                                hits += 1;
                                if corrupt {
                                    let id = identity(path);
                                    fs::write(path, b"xyz").unwrap();
                                    assert_eq!(identity(path), id);
                                }
                                injected = Some(ledger(&temp.root));
                                if error {
                                    return Err(fault());
                                }
                            }
                            Ok(())
                        })
                        .is_err());
                        assert_eq!(hits, 1);
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        assert!(target.recheck_memory(BYTES).is_err());
                        rejected_without_more_writes(&mut target, &temp.root);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_29_check_media_directory_swap_ok_and_err_is_read_only_permanent_failure() {
        run(
            "pi3_29_check_media_directory_swap_ok_and_err_is_read_only_permanent_failure",
            || {
                for stop in [10, 11] {
                    for error in [false, true] {
                        let temp = Temp::new();
                        let storage = fixture(&temp, 15);
                        fs::write(destination(&storage.dir, 0), BYTES).unwrap();
                        let guard = acquire_progress_write().unwrap();
                        let mut target =
                            observe_restore_target_under_guard(&storage, &guard).unwrap();
                        let backups = storage.dir.join("backups");
                        let mut parked = None;
                        let mut injected = None;
                        let mut events = Vec::new();
                        assert!(check_media_with(&target, &media(), BYTES, &mut |p, _| {
                            let p = point(p);
                            events.push(p);
                            if p == stop {
                                parked = Some(swap(&backups));
                                injected = Some(ledger(&temp.root));
                                if error {
                                    return Err(fault());
                                }
                            }
                            Ok(())
                        })
                        .is_err());
                        assert_eq!(events, if stop == 10 { vec![10] } else { vec![10, 11] });
                        assert_eq!(ledger(&temp.root), injected.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                        repair(&backups, &parked.unwrap());
                        rejected_without_more_writes(&mut target, &temp.root);
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_30_observed_existing_leaf_disappearance_never_switches_to_create() {
        run(
            "pi3_30_observed_existing_leaf_disappearance_never_switches_to_create",
            || {
                for op in 0..3 {
                    for stop in [10, 11] {
                        for error in [false, true] {
                            let temp = Temp::new();
                            let storage = fixture(&temp, 15);
                            let dest = destination(&storage.dir, usize::from(op == 1));
                            fs::write(&dest, BYTES).unwrap();
                            let guard = acquire_progress_write().unwrap();
                            let mut target =
                                observe_restore_target_under_guard(&storage, &guard).unwrap();
                            let mut injected = None;
                            let mut events = Vec::new();
                            let mut observer = |p, path: &Path| {
                                let p = point(p);
                                events.push(p);
                                if p == stop {
                                    fs::rename(path, temp.root.join("observed-leaf-parked"))
                                        .expect("FIXTURE_FAILURE: actual observed leaf rename");
                                    injected = Some(ledger(&temp.root));
                                    if error {
                                        return Err(fault());
                                    }
                                }
                                Ok(())
                            };
                            let result = if op == 2 {
                                check_media_with(&target, &media(), BYTES, &mut observer)
                                    .map(|_| ())
                            } else {
                                publish(&mut target, op, Some(STAMP), &mut observer)
                            };
                            assert!(result.is_err());
                            assert_eq!(events.last(), Some(&stop));
                            assert!(!dest.exists());
                            assert_eq!(ledger(&temp.root), injected.unwrap());
                            rejected_without_more_writes(&mut target, &temp.root);
                        }
                    }
                }
            },
        );
    }

    #[test]
    fn pi3_31_target_drop_cancels_without_writes_and_guard_excludes_normal_writer() {
        run(
            "pi3_31_target_drop_cancels_without_writes_and_guard_excludes_normal_writer",
            || {
                use std::{sync::mpsc, thread, time::Duration};
                let temp = Temp::new();
                let storage = fixture(&temp, 0);
                let guard = acquire_progress_write().unwrap();
                let target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                let before = ledger(&temp.root);
                let (started_tx, started_rx) = mpsc::channel();
                let (entered_tx, entered_rx) = mpsc::channel();
                let worker = thread::spawn(move || {
                    started_tx.send(()).unwrap();
                    let _writer = acquire_progress_write().unwrap();
                    entered_tx.send(()).unwrap();
                });
                started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                assert_eq!(
                    entered_rx.recv_timeout(Duration::from_millis(200)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                drop(target);
                assert_eq!(ledger(&temp.root), before);
                assert_eq!(entered_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
                drop(guard);
                entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                worker.join().unwrap();
                assert_eq!(ledger(&temp.root), before);
            },
        );
    }

    #[test]
    fn pi3_32_all_seven_media_kinds_use_fixed_filename_and_reuse_without_writes() {
        run(
            "pi3_32_all_seven_media_kinds_use_fixed_filename_and_reuse_without_writes",
            || {
                let temp = Temp::new();
                let storage = fixture(&temp, 15);
                let guard = acquire_progress_write().unwrap();
                let mut target = observe_restore_target_under_guard(&storage, &guard).unwrap();
                for (kind, suffix, bytes) in [
                    (AssetKind::FileBlob, "bin", BYTES),
                    (
                        AssetKind::AudioWav,
                        "wav",
                        b"RIFF\x00\x00\x00\x00WAVE".as_slice(),
                    ),
                    (AssetKind::ImagePng, "png", b"\x89PNG\r\n\x1a\n".as_slice()),
                    (AssetKind::ImageBmp, "bmp", b"BM".as_slice()),
                    (AssetKind::ImageGif, "gif", b"GIF89a".as_slice()),
                    (AssetKind::ImageJpeg, "jpg", b"\xff\xd8\xff".as_slice()),
                    (AssetKind::InkJson, "json", b"{}".as_slice()),
                ] {
                    let reference = AssetRef {
                        id: crate::assets::sha256(bytes).unwrap(),
                        kind,
                        bytes: bytes.len() as u64,
                    };
                    target.publish_media(&reference, bytes).unwrap();
                    let dest = storage
                        .dir
                        .join("assets")
                        .join(format!("{}.{suffix}", reference.id));
                    assert_eq!(fs::read(&dest).unwrap(), bytes);
                    let before = ledger(&temp.root);
                    target.publish_media(&reference, bytes).unwrap();
                    assert!(target.check_media(&reference, bytes).unwrap());
                    assert_eq!(ledger(&temp.root), before);
                }
            },
        );
    }
}
