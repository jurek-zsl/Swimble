//! The dedicated `swimble-plugin-main` thread.
//!
//! Everything that calls *into* plugins (Mumble callbacks, extension events,
//! enable/disable sequences) runs on this one thread, which plays the role of
//! Mumble's Qt main thread:
//!
//! * [`Dispatcher::post`] queues a job without blocking (unbounded channel).
//! * [`Dispatcher::call_api`] runs a closure on plugin-main and returns its
//!   result. Called *on* plugin-main it runs inline, so plugins can call API
//!   functions re-entrantly from callbacks. Called from any other thread it
//!   queues the job and waits up to [`API_TIMEOUT`] (800 ms); a job that has not
//!   *started* by then is cancelled and the caller gets [`CallError::Timeout`]
//!   (mapped to `MUMBLE_EC_API_REQUEST_TIMEOUT`). A job that already started is
//!   waited for to completion, so side effects are never half-reported.
//! * A panicking job yields [`CallError::Panicked`] (mapped to
//!   `MUMBLE_EC_INTERNAL_ERROR`) on both paths: inline and queued.
//!
//! Job state machine (one `AtomicU8` per call):
//! `Pending → Running → Done` on plugin-main, or `Pending → Cancelled` by the
//! waiting caller on timeout. Both transitions out of `Pending` are CAS, so
//! exactly one side wins.

use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

/// Default wait for [`Dispatcher::call_api`] from foreign threads.
pub const API_TIMEOUT: Duration = Duration::from_millis(800);

/// Name of the global plugin-main thread.
pub const PLUGIN_MAIN_THREAD_NAME: &str = "swimble-plugin-main";

type Job = Box<dyn FnOnce() + Send + 'static>;

thread_local! {
    static IS_PLUGIN_MAIN: Cell<bool> = const { Cell::new(false) };
}

/// True when the current thread is *a* dispatcher thread (the global
/// plugin-main or a test dispatcher).
pub fn is_plugin_main() -> bool {
    IS_PLUGIN_MAIN.with(Cell::get)
}

/// Why [`Dispatcher::call_api`] produced no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    /// The job had not started before the deadline and was cancelled, or the
    /// dispatcher no longer accepts jobs.
    Timeout,
    /// The job panicked (the panic was caught; plugin-main keeps running).
    Panicked,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Timeout => f.write_str("plugin API request timed out"),
            CallError::Panicked => f.write_str("plugin API request panicked"),
        }
    }
}

impl std::error::Error for CallError {}

/// The dispatcher thread has stopped and no longer accepts jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

const PENDING: u8 = 0;
const RUNNING: u8 = 1;
const DONE: u8 = 2;
const CANCELLED: u8 = 3;

struct CallSlot<R> {
    state: AtomicU8,
    result: Mutex<Option<std::thread::Result<R>>>,
    done: Condvar,
}

/// A single-threaded job executor. The process-wide instance is
/// [`plugin_main`]; tests create private ones with [`Dispatcher::spawn`].
pub struct Dispatcher {
    tx: Sender<Job>,
    thread_id: ThreadId,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Dispatcher {
    /// Start a dispatcher thread named `name`.
    pub fn spawn(name: &str) -> std::io::Result<Self> {
        let (tx, rx): (Sender<Job>, Receiver<Job>) = unbounded();
        let handle = thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                IS_PLUGIN_MAIN.with(|c| c.set(true));
                for job in rx {
                    // A panicking job must not kill plugin-main.
                    if catch_unwind(AssertUnwindSafe(job)).is_err() {
                        crate::log!("[plugins] a job panicked on plugin-main");
                    }
                }
            })?;
        Ok(Self {
            tx,
            thread_id: handle.thread().id(),
            handle: Mutex::new(Some(handle)),
        })
    }

    /// True when called on this dispatcher's own thread.
    pub fn is_current(&self) -> bool {
        thread::current().id() == self.thread_id
    }

    /// Queue `job`; never blocks. Fails only after [`Dispatcher::shutdown`].
    pub fn post(&self, job: impl FnOnce() + Send + 'static) -> Result<(), Stopped> {
        self.tx.send(Box::new(job)).map_err(|_| Stopped)
    }

    /// Run `f` on this dispatcher and return its result, waiting at most
    /// [`API_TIMEOUT`]. Runs inline (still panic-guarded) when already on
    /// this dispatcher.
    pub fn call_api<R: Send + 'static>(
        &self,
        f: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, CallError> {
        self.call_api_timeout(API_TIMEOUT, f)
    }

    /// [`Dispatcher::call_api`] with an explicit timeout.
    pub fn call_api_timeout<R: Send + 'static>(
        &self,
        timeout: Duration,
        f: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, CallError> {
        if self.is_current() {
            return catch_unwind(AssertUnwindSafe(f)).map_err(|_| CallError::Panicked);
        }
        let slot = Arc::new(CallSlot {
            state: AtomicU8::new(PENDING),
            result: Mutex::new(None),
            done: Condvar::new(),
        });
        let job_slot = Arc::clone(&slot);
        let posted = self.post(move || {
            if job_slot
                .state
                .compare_exchange(PENDING, RUNNING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return; // Cancelled by the caller.
            }
            let result = catch_unwind(AssertUnwindSafe(f));
            let mut guard = job_slot.result.lock();
            *guard = Some(result);
            job_slot.state.store(DONE, Ordering::Release);
            job_slot.done.notify_all();
        });
        if posted.is_err() {
            return Err(CallError::Timeout);
        }

        let deadline = Instant::now() + timeout;
        let mut guard = slot.result.lock();
        loop {
            if let Some(result) = guard.take() {
                // Panics never propagate towards FFI callers.
                return result.map_err(|_| CallError::Panicked);
            }
            let now = Instant::now();
            if now >= deadline {
                if slot
                    .state
                    .compare_exchange(PENDING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Err(CallError::Timeout);
                }
                // Running: wait for completion without a deadline.
                while guard.is_none() {
                    slot.done.wait(&mut guard);
                }
                continue;
            }
            slot.done.wait_for(&mut guard, deadline - now);
        }
    }

    /// Stop accepting jobs and join the thread after queued jobs ran. Called
    /// from the dispatcher thread itself it only detaches.
    pub fn shutdown(self) {
        let Dispatcher { tx, handle, .. } = self;
        drop(tx);
        if let Some(h) = handle.into_inner() {
            if h.thread().id() != thread::current().id() {
                let _ = h.join();
            }
        }
    }
}

/// The process-wide `swimble-plugin-main` dispatcher (started lazily).
///
/// # Panics
/// Panics only if the OS refuses to create the thread at all, in which case
/// no plugin can ever run.
pub fn plugin_main() -> &'static Dispatcher {
    static MAIN: OnceLock<Dispatcher> = OnceLock::new();
    MAIN.get_or_init(|| {
        Dispatcher::spawn(PLUGIN_MAIN_THREAD_NAME)
            .expect("failed to start swimble-plugin-main thread")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn new() -> Arc<Dispatcher> {
        Arc::new(Dispatcher::spawn("test-plugin-main").unwrap())
    }

    #[test]
    fn post_runs_in_order_on_dispatcher_thread() {
        let d = new();
        let (tx, rx) = crossbeam_channel::unbounded();
        for i in 0..10 {
            let tx = tx.clone();
            d.post(move || tx.send((i, is_plugin_main())).unwrap())
                .unwrap();
        }
        let got: Vec<_> = (0..10).map(|_| rx.recv().unwrap()).collect();
        assert_eq!(got, (0..10).map(|i| (i, true)).collect::<Vec<_>>());
        assert!(!is_plugin_main());
    }

    #[test]
    fn call_api_returns_value() {
        let d = new();
        assert_eq!(d.call_api(|| 40 + 2), Ok(42));
    }

    #[test]
    fn reentrant_call_runs_inline() {
        let d = new();
        let d2 = Arc::clone(&d);
        let r = d.call_api(move || {
            // Inside plugin-main: a nested call (as from a plugin callback
            // calling the API) must not deadlock.
            d2.call_api(|| 7).unwrap() * 2
        });
        assert_eq!(r, Ok(14));
    }

    #[test]
    fn timeout_cancels_pending_job() {
        let d = new();
        let ran = Arc::new(AtomicUsize::new(0));
        let (block_tx, block_rx) = crossbeam_channel::bounded::<()>(0);
        d.post(move || {
            let _ = block_rx.recv();
        })
        .unwrap();
        let ran2 = Arc::clone(&ran);
        let start = Instant::now();
        let r = d.call_api_timeout(Duration::from_millis(50), move || {
            ran2.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(r, Err(CallError::Timeout));
        assert!(start.elapsed() >= Duration::from_millis(50));
        block_tx.send(()).unwrap();
        // The cancelled job must never run.
        d.call_api(|| ()).unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn default_timeout_is_800ms() {
        let d = new();
        let (block_tx, block_rx) = crossbeam_channel::bounded::<()>(0);
        d.post(move || {
            let _ = block_rx.recv();
        })
        .unwrap();
        let start = Instant::now();
        assert_eq!(d.call_api(|| 1), Err(CallError::Timeout));
        let waited = start.elapsed();
        assert!(
            waited >= API_TIMEOUT && waited < API_TIMEOUT * 3,
            "{waited:?}"
        );
        block_tx.send(()).unwrap();
    }

    #[test]
    fn running_job_is_awaited_past_deadline() {
        let d = new();
        let r = d.call_api_timeout(Duration::from_millis(10), || {
            thread::sleep(Duration::from_millis(60));
            5
        });
        assert_eq!(r, Ok(5));
    }

    #[test]
    fn panicking_job_does_not_kill_thread() {
        let d = new();
        assert_eq!(
            d.call_api(|| -> i32 { panic!("boom") }),
            Err(CallError::Panicked)
        );
        assert_eq!(d.call_api(|| 3), Ok(3));
        // Inline (re-entrant) panics are reported the same way.
        let d2 = Arc::clone(&d);
        let r = d.call_api(move || d2.call_api(|| -> i32 { panic!("inner") }));
        assert_eq!(r, Ok(Err(CallError::Panicked)));
    }

    #[test]
    fn concurrent_callers() {
        let d = new();
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let d = Arc::clone(&d);
                thread::spawn(move || d.call_api(move || i * i).unwrap())
            })
            .collect();
        let sum: i32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(sum, (0..16).map(|i| i * i).sum::<i32>());
    }

    #[test]
    fn shutdown_drains_queue() {
        let d = Dispatcher::spawn("test-shutdown").unwrap();
        let n = Arc::new(AtomicUsize::new(0));
        for _ in 0..5 {
            let n = Arc::clone(&n);
            d.post(move || {
                n.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        }
        d.shutdown();
        assert_eq!(n.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn global_plugin_main_has_name() {
        let name = plugin_main()
            .call_api(|| thread::current().name().map(str::to_string))
            .unwrap();
        assert_eq!(name.as_deref(), Some(PLUGIN_MAIN_THREAD_NAME));
    }
}
