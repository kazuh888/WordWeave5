use crate::{audio::check_cancel, error::err, read_audio, AudioInput, ErrorCode, SafeError};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc, Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
};
use tokio_util::sync::CancellationToken;

// Identity retains the allocation even after registry collection, preventing ABA.
#[derive(Clone)]
pub struct AudioLoadIdentity {
    allocation: Arc<()>,
}
impl PartialEq for AudioLoadIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.allocation, &other.allocation)
    }
}
impl Eq for AudioLoadIdentity {}
impl std::hash::Hash for AudioLoadIdentity {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&Arc::as_ptr(&self.allocation), state);
    }
}
#[derive(Clone)]
pub struct AudioLoadWitness {
    evidence: Arc<AudioLoadEvidence>,
}
struct AudioLoadEvidence {
    handle: Mutex<HandleState>,
    identity: AudioLoadIdentity,
    receiver: AtomicU8,
    cancel: CancellationToken,
    lost: AtomicBool,
}
enum HandleState {
    Held(JoinHandle<()>),
    Joining { already_finished: bool },
    Joined,
}
#[derive(Clone)]
pub struct AudioLoadSnapshot {
    thread: AudioLoadThreadState,
    receiver: AudioLoadReceiverState,
    cancelled: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioLoadThreadState {
    Running,
    Finished,
    Unknown,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioLoadReceiverState {
    Open,
    Consumed,
    Dropped,
}
impl AudioLoadWitness {
    pub fn identity(&self) -> AudioLoadIdentity {
        self.evidence.identity.clone()
    }
    pub fn snapshot(&self) -> AudioLoadSnapshot {
        let e = &self.evidence;
        let thread = match e.handle.try_lock() {
            Ok(handle) if !e.lost.load(Ordering::Acquire) => match &*handle {
                HandleState::Held(h) if !h.is_finished() => AudioLoadThreadState::Running,
                HandleState::Joining {
                    already_finished: false,
                } => AudioLoadThreadState::Running,
                _ => AudioLoadThreadState::Finished,
            },
            _ => AudioLoadThreadState::Unknown,
        };
        AudioLoadSnapshot {
            thread,
            receiver: match e.receiver.load(Ordering::Acquire) {
                0 => AudioLoadReceiverState::Open,
                1 => AudioLoadReceiverState::Consumed,
                _ => AudioLoadReceiverState::Dropped,
            },
            cancelled: e.cancel.is_cancelled(),
        }
    }
}
impl AudioLoadSnapshot {
    pub fn thread_state(&self) -> AudioLoadThreadState {
        self.thread
    }
    pub fn receiver_state(&self) -> AudioLoadReceiverState {
        self.receiver
    }
    pub fn cancel_requested(&self) -> bool {
        self.cancelled
    }
}

struct TrackedWorker(Arc<AudioLoadEvidence>);
impl TrackedWorker {
    fn is_finished(&self) -> bool {
        let handle = self.0.handle.lock().unwrap_or_else(|p| {
            self.0.lost.store(true, Ordering::Release);
            p.into_inner()
        });
        matches!(&*handle, HandleState::Held(h) if h.is_finished())
    }
    fn join(self) -> thread::Result<()> {
        let mut guard = self.0.handle.lock().unwrap_or_else(|p| {
            self.0.lost.store(true, Ordering::Release);
            p.into_inner()
        });
        let finished = matches!(&*guard, HandleState::Held(h) if h.is_finished());
        let old = std::mem::replace(
            &mut *guard,
            HandleState::Joining {
                already_finished: finished,
            },
        );
        drop(guard);
        let result = match old {
            HandleState::Held(h) => h.join(),
            _ => {
                self.0.lost.store(true, Ordering::Release);
                return Err(Box::new("audio load handle custody lost"));
            }
        };
        let mut guard = self.0.handle.lock().unwrap_or_else(|p| {
            self.0.lost.store(true, Ordering::Release);
            p.into_inner()
        });
        *guard = HandleState::Joined;
        result
    }
}
#[derive(Default)]
struct Registry {
    closed: bool,
    workers: Vec<(CancellationToken, TrackedWorker)>,
}
fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

/// A one-shot, nonblocking input load. Drop only requests cancellation; shutdown reaps workers.
pub struct AudioLoadJob {
    cancel: CancellationToken,
    receiver: Option<Receiver<Result<AudioInput, SafeError>>>,
    evidence: Arc<AudioLoadEvidence>,
}
impl AudioLoadJob {
    pub fn runtime_witness(&self) -> AudioLoadWitness {
        AudioLoadWitness {
            evidence: self.evidence.clone(),
        }
    }
    // Normal Err exits are closed-registry rejection or spawn failure; neither creates a worker.
    pub fn start(path: PathBuf) -> Result<Self, SafeError> {
        Self::start_with(registry(), move |cancel| read_audio(&path, cancel))
    }
    fn start_with(
        registry: &Mutex<Registry>,
        load: impl FnOnce(&CancellationToken) -> Result<AudioInput, SafeError> + Send + 'static,
    ) -> Result<Self, SafeError> {
        Self::start_inner(
            registry,
            load,
            #[cfg(test)]
            || {},
        )
    }
    #[cfg(test)]
    fn start_with_after_send(
        registry: &Mutex<Registry>,
        load: impl FnOnce(&CancellationToken) -> Result<AudioInput, SafeError> + Send + 'static,
        after_send: impl FnOnce() + Send + 'static,
    ) -> Result<Self, SafeError> {
        Self::start_inner(registry, load, after_send)
    }
    fn start_inner(
        registry: &Mutex<Registry>,
        load: impl FnOnce(&CancellationToken) -> Result<AudioInput, SafeError> + Send + 'static,
        #[cfg(test)] after_send: impl FnOnce() + Send + 'static,
    ) -> Result<Self, SafeError> {
        let mut registry = registry.lock().unwrap_or_else(|p| p.into_inner());
        if registry.closed {
            return Err(err(ErrorCode::InvalidState));
        }
        let mut i = 0;
        while i < registry.workers.len() {
            if registry.workers[i].1.is_finished() {
                let (_, worker) = registry.workers.swap_remove(i);
                let _ = worker.join();
            } else {
                i += 1;
            }
        }
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("audio-load".into())
            .spawn(move || {
                let result = check_cancel(&worker_cancel).and_then(|_| load(&worker_cancel));
                // Invalidate raced success. Local thread completion does not certify decoder cleanup.
                let result = check_cancel(&worker_cancel).and(result);
                let _ = sender.send(result);
                #[cfg(test)]
                after_send();
            })
            .map_err(|_| err(ErrorCode::AudioIo))?;
        let evidence = Arc::new(AudioLoadEvidence {
            handle: Mutex::new(HandleState::Held(worker)),
            identity: AudioLoadIdentity {
                allocation: Arc::new(()),
            },
            receiver: AtomicU8::new(0),
            cancel: cancel.clone(),
            lost: AtomicBool::new(false),
        });
        registry
            .workers
            .push((cancel.clone(), TrackedWorker(evidence.clone())));
        Ok(Self {
            cancel,
            receiver: Some(receiver),
            evidence,
        })
    }
    pub fn try_take(&mut self) -> Option<Result<AudioInput, SafeError>> {
        let receiver = self.receiver.as_ref()?;
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(err(ErrorCode::AudioDecodeFailed)),
        };
        self.receiver = None;
        self.evidence.receiver.store(1, Ordering::Release);
        Some(check_cancel(&self.cancel).and(result))
    }
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}
impl Drop for AudioLoadJob {
    fn drop(&mut self) {
        if let Some(receiver) = self.receiver.take() {
            drop(receiver);
            self.evidence.receiver.store(2, Ordering::Release);
        }
        self.cancel();
    }
}

/// Process exit only: prevents new loads, cancels all workers and joins outside the lock.
pub fn shutdown_audio_jobs() {
    shutdown(registry());
}
fn shutdown(registry: &Mutex<Registry>) {
    let workers = {
        let mut registry = registry.lock().unwrap_or_else(|p| p.into_inner());
        registry.closed = true;
        for (cancel, _) in &registry.workers {
            cancel.cancel();
        }
        std::mem::take(&mut registry.workers)
    };
    for (_, worker) in workers {
        let _ = worker.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_discards_ready_result_and_shutdown_closes_registry() {
        let registry = Mutex::new(Registry::default());
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let mut job = AudioLoadJob::start_with(&registry, move |_| {
            entered.send(()).unwrap();
            wait.recv().unwrap();
            AudioInput::parse(include_bytes!("../tests/fixtures/formats/tone.wav").to_vec())
        })
        .unwrap();
        ready.recv().unwrap();
        assert!(job.try_take().is_none());
        job.cancel();
        release.send(()).unwrap();
        shutdown(&registry);
        assert_eq!(
            job.try_take().unwrap().unwrap_err().code(),
            ErrorCode::Cancelled
        );
        assert!(job.try_take().is_none());
        assert!(AudioLoadJob::start_with(&registry, |_| unreachable!()).is_err());
        shutdown(&registry);
    }
    #[test]
    fn panic_is_terminal_instead_of_pending() {
        let registry = Mutex::new(Registry::default());
        let mut job =
            AudioLoadJob::start_with(&registry, |_| panic!("synthetic worker panic")).unwrap();
        // Join without cancellation to observe the disconnected channel.
        let (_, handle) = registry.lock().unwrap().workers.pop().unwrap();
        assert!(handle.join().is_err());
        assert_eq!(
            job.try_take().unwrap().unwrap_err().code(),
            ErrorCode::AudioDecodeFailed
        );
    }
    #[test]
    fn ready_success_is_discarded_after_cancel() {
        let registry = Mutex::new(Registry::default());
        let mut job = AudioLoadJob::start_with(&registry, |_| {
            AudioInput::parse(include_bytes!("../tests/fixtures/formats/tone.wav").to_vec())
        })
        .unwrap();
        let (_, handle) = registry.lock().unwrap().workers.pop().unwrap();
        handle.join().unwrap();
        job.cancel();
        assert_eq!(
            job.try_take().unwrap().unwrap_err().code(),
            ErrorCode::Cancelled
        );
        assert!(job.try_take().is_none());
    }
}

// I3-C0-D: independent author-owned tests; no production behavior here.
#[cfg(test)]
mod c0_audio_load_tests {
    use super::*;
    use std::time::Duration;

    // Drop releases a blocked real worker before shutdown, even on assertion panic.
    #[derive(Default)]
    struct Fixture {
        registry: Mutex<Registry>,
        release: Option<mpsc::Sender<()>>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Some(release) = self.release.take() {
                let _ = release.send(());
            }
            shutdown(&self.registry);
        }
    }
    fn audio() -> Result<AudioInput, SafeError> {
        AudioInput::parse(include_bytes!("../tests/fixtures/formats/tone.wav").to_vec())
    }
    fn join_one(f: &Fixture) {
        let (_, handle) = f.registry.lock().unwrap().workers.pop().unwrap();
        handle.join().unwrap();
    }
    fn assert_state(
        w: &AudioLoadWitness,
        thread: AudioLoadThreadState,
        receiver: AudioLoadReceiverState,
    ) {
        assert!(w.snapshot().thread_state() == thread);
        assert!(w.snapshot().receiver_state() == receiver);
    }

    #[test]
    fn d01_cancel_and_drop_do_not_acknowledge_latched_worker() {
        let mut f = Fixture::default();
        let (release, wait) = mpsc::channel();
        f.release = Some(release);
        let (entered, ready) = mpsc::channel();
        let job = AudioLoadJob::start_with(&f.registry, move |_| {
            entered.send(()).unwrap();
            wait.recv().unwrap();
            audio()
        })
        .unwrap();
        ready
            .recv_timeout(Duration::from_secs(5))
            .expect("fixture: worker entered");
        let w = job.runtime_witness();
        job.cancel();
        assert_state(
            &w,
            AudioLoadThreadState::Running,
            AudioLoadReceiverState::Open,
        );
        assert!(w.snapshot().cancel_requested());
        drop(job);
        assert_state(
            &w,
            AudioLoadThreadState::Running,
            AudioLoadReceiverState::Dropped,
        );
        assert!(!f.registry.lock().unwrap().workers[0].1.is_finished());
        f.release.take().unwrap().send(()).unwrap();
        join_one(&f);
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Dropped,
        );
    }

    #[test]
    fn d02_sent_and_consumed_result_is_not_thread_completion() {
        let mut f = Fixture::default();
        let (release, wait) = mpsc::channel();
        f.release = Some(release);
        let (sent, ready) = mpsc::channel();
        let mut job = AudioLoadJob::start_with_after_send(
            &f.registry,
            |_| audio(),
            move || {
                sent.send(()).unwrap();
                wait.recv().unwrap();
            },
        )
        .unwrap();
        ready
            .recv_timeout(Duration::from_secs(5))
            .expect("fixture: real send reached");
        let w = job.runtime_witness();
        for _ in 0..3 {
            assert_state(
                &w,
                AudioLoadThreadState::Running,
                AudioLoadReceiverState::Open,
            );
            assert!(!w.snapshot().cancel_requested());
        }
        assert!(
            job.try_take().unwrap().is_ok(),
            "observing must not consume result"
        );
        assert_state(
            &w,
            AudioLoadThreadState::Running,
            AudioLoadReceiverState::Consumed,
        );
        assert!(!f.registry.lock().unwrap().workers[0].1.is_finished());
        drop(job);
        assert_state(
            &w,
            AudioLoadThreadState::Running,
            AudioLoadReceiverState::Consumed,
        );
        f.release.take().unwrap().send(()).unwrap();
        join_one(&f);
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Consumed,
        );
    }

    #[test]
    fn d01_finished_unreceived_is_open_and_identity_survives_next_start_reap() {
        let f = Fixture::default();
        let mut first = AudioLoadJob::start_with(&f.registry, |_| audio()).unwrap();
        let w = first.runtime_witness();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !f.registry.lock().unwrap().workers[0].1.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "fixture: real handle did not finish"
            );
            std::thread::yield_now();
        }
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Open,
        );
        let second = AudioLoadJob::start_with(&f.registry, |_| audio()).unwrap();
        assert!(w.identity() == first.runtime_witness().identity());
        assert!(w.identity() != second.runtime_witness().identity());
        assert_eq!(f.registry.lock().unwrap().workers.len(), 1);
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Open,
        );
        assert!(first.try_take().unwrap().is_ok());
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Consumed,
        );
        shutdown(&f.registry);
        assert!(
            second.runtime_witness().snapshot().thread_state() == AudioLoadThreadState::Finished
        );
        assert!(AudioLoadJob::start_with(&f.registry, |_| panic!(
            "closed must reject before spawn"
        ))
        .is_err());
    }

    #[test]
    fn d01_panic_join_proves_finished_but_receiver_stays_open_until_consumed() {
        let f = Fixture::default();
        let mut job =
            AudioLoadJob::start_with(&f.registry, |_| panic!("synthetic D panic")).unwrap();
        let w = job.runtime_witness();
        let (_, worker) = f.registry.lock().unwrap().workers.pop().unwrap();
        assert!(worker.join().is_err());
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Open,
        );
        assert_eq!(
            job.try_take().unwrap().unwrap_err().code(),
            ErrorCode::AudioDecodeFailed
        );
        assert_state(
            &w,
            AudioLoadThreadState::Finished,
            AudioLoadReceiverState::Consumed,
        );
    }

    #[test]
    fn d02_handle_lock_contention_retries_but_poison_stays_unknown() {
        let f = Fixture::default();
        let job = AudioLoadJob::start_with(&f.registry, |_| audio()).unwrap();
        let w = job.runtime_witness();
        // This single private-layout seam is adapted by the author after minimal API.
        let guard = w.evidence.handle.lock().unwrap();
        assert!(w.snapshot().thread_state() == AudioLoadThreadState::Unknown);
        drop(guard);
        assert!(
            w.snapshot().thread_state() != AudioLoadThreadState::Unknown,
            "temporary contention must recover before poisoning"
        );
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = w.evidence.handle.lock().unwrap();
            panic!("synthetic evidence poison");
        }));
        assert!(w.snapshot().thread_state() == AudioLoadThreadState::Unknown);
        // Still Held: cleanup must recover the real handle even through poison.
        let (_, worker) = f.registry.lock().unwrap().workers.pop().unwrap();
        assert!(worker.join().is_ok());
        assert!(w.snapshot().thread_state() == AudioLoadThreadState::Unknown);
        shutdown(&f.registry);
        assert!(w.snapshot().thread_state() == AudioLoadThreadState::Unknown);
    }
}
