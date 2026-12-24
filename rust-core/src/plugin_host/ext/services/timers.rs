//! `swimble.timers` — One-shot/repeating timers delivered on plugin-main.
//!
//! # Contract
//! * No capability needed. Interval ≥ 10 ms (else `SWIMBLE_INVALID_ARG`),
//!   at most 64 live timers per plugin (`SWIMBLE_BUSY`). `out_timer` must be
//!   non-NULL. Timer ids are process-unique and never reused.
//! * A single timer thread (`swimble-plugin-timers`) posts
//!   `SWIMBLE_EV_TIMER` jobs to plugin-main (connection -1, id = timer,
//!   value = fire count starting at 1, JSON `{}`). A repeating timer that
//!   fires while its previous event is still queued is coalesced (the fire
//!   count still advances, so gaps show skipped ticks); a repeating timer
//!   that falls behind is rescheduled from "now" rather than bursting.
//! * `cancel` guarantees no TIMER event for that id is delivered afterwards
//!   (the plugin-main job re-checks a cancelled flag right before
//!   delivering). Cancelling an unknown, finished or foreign timer is
//!   `SWIMBLE_NOT_FOUND`. A one-shot timer counts as live until its event
//!   has been delivered.
//! * [`cancel_all`] runs on detach. A timer that slips in after it (a
//!   `start` racing with detach) is removed on its first tick, when the
//!   delivery job finds the plugin no longer attached.

use super::core::post_event_or;
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status, HostInstance, OwnedEvent};
use crate::plugin_host::ids::PluginId;
use parking_lot::{Condvar, Mutex};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_TIMERS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_TIMERS_VERSION;
/// Minimum interval.
pub const MIN_INTERVAL_MS: u32 = 10;
/// Live timers per plugin.
pub const MAX_TIMERS: usize = 64;

static VTABLE: SwimbleTimersV1 = SwimbleTimersV1 {
    struct_size: struct_size_of::<SwimbleTimersV1>(),
    start: Some(timer_start),
    cancel: Some(timer_cancel),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleTimersV1> {
    Some(&VTABLE)
}

struct Timer {
    plugin: PluginId,
    interval: Duration,
    repeat: bool,
    deadline: Instant,
    fires: u64,
    /// Set by cancel; checked on plugin-main before delivery.
    cancelled: Arc<AtomicBool>,
    /// An event for this timer is queued on plugin-main.
    pending: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    timers: HashMap<u64, Timer>,
    /// `(deadline, id)`; stale entries (cancelled or rescheduled) are skipped.
    heap: BinaryHeap<Reverse<(Instant, u64)>>,
}

struct Wheel {
    state: Mutex<State>,
    cv: Condvar,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn wheel() -> &'static Wheel {
    static W: OnceLock<&'static Wheel> = OnceLock::new();
    W.get_or_init(|| {
        let w: &'static Wheel = Box::leak(Box::new(Wheel {
            state: Mutex::new(State::default()),
            cv: Condvar::new(),
        }));
        let _ = std::thread::Builder::new()
            .name("swimble-plugin-timers".into())
            .spawn(move || run(w));
        w
    })
}

/// Fired timers to deliver (collected under the lock, posted after).
struct Fire {
    id: u64,
    plugin: PluginId,
    fires: u64,
    repeat: bool,
    cancelled: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
}

fn run(w: &'static Wheel) {
    loop {
        let mut due = Vec::new();
        {
            let mut st = w.state.lock();
            let now = Instant::now();
            while let Some(&Reverse((deadline, id))) = st.heap.peek() {
                if deadline > now {
                    break;
                }
                st.heap.pop();
                let Some(t) = st.timers.get_mut(&id) else {
                    continue;
                };
                if t.deadline != deadline {
                    continue; // stale heap entry
                }
                t.fires += 1;
                let coalesce = t.pending.swap(true, Ordering::AcqRel);
                if !coalesce {
                    due.push(Fire {
                        id,
                        plugin: t.plugin,
                        fires: t.fires,
                        repeat: t.repeat,
                        cancelled: Arc::clone(&t.cancelled),
                        pending: Arc::clone(&t.pending),
                    });
                }
                if t.repeat {
                    let mut next = deadline + t.interval;
                    if next <= now {
                        next = now + t.interval;
                    }
                    t.deadline = next;
                    st.heap.push(Reverse((next, id)));
                } else if coalesce {
                    // Cannot happen for one-shots (fire once), kept for safety.
                    st.timers.remove(&id);
                }
            }
            if due.is_empty() {
                match st.heap.peek().map(|r| r.0 .0) {
                    Some(next) => {
                        let _ = w.cv.wait_until(&mut st, next);
                    }
                    None => w.cv.wait(&mut st),
                }
                continue;
            }
        }
        for f in due {
            let Fire {
                id,
                plugin,
                fires,
                repeat,
                cancelled,
                pending,
            } = f;
            let (cancelled2, pending2) = (Arc::clone(&cancelled), Arc::clone(&pending));
            let posted = post_event_or(
                plugin,
                move || {
                    // Report the latest count (coalesced ticks included), read
                    // before `pending` is cleared so counts stay strictly
                    // increasing.
                    let count = {
                        let mut st = w.state.lock();
                        let count = st.timers.get(&id).map_or(fires, |t| t.fires.max(fires));
                        if !repeat {
                            st.timers.remove(&id);
                        }
                        pending.store(false, Ordering::Release);
                        count
                    };
                    if cancelled.load(Ordering::Acquire) {
                        return None;
                    }
                    Some(OwnedEvent::new(
                        SWIMBLE_EV_TIMER,
                        -1,
                        id,
                        count as i64,
                        "{}",
                    ))
                },
                move || {
                    // The plugin is gone (e.g. a timer started racing with
                    // detach after `cancel_all`): the orphan dies on its
                    // first tick instead of rescheduling forever.
                    let mut st = w.state.lock();
                    st.timers.remove(&id);
                    cancelled2.store(true, Ordering::Release);
                    pending2.store(false, Ordering::Release);
                },
            );
            if posted.is_err() {
                w.state.lock().timers.remove(&id);
            }
        }
    }
}

/// Start a timer for `instance`; returns its id.
pub fn start(instance: &HostInstance, interval_ms: u32, repeat: bool) -> Result<u64, i32> {
    if interval_ms < MIN_INTERVAL_MS {
        return Err(SWIMBLE_INVALID_ARG);
    }
    let w = wheel();
    let mut st = w.state.lock();
    // Re-checked under the wheel lock: `cancel_all` (detach) also takes it.
    if instance.is_detached() {
        return Err(SWIMBLE_DETACHED);
    }
    let live = st
        .timers
        .values()
        .filter(|t| t.plugin == instance.plugin_id && !t.cancelled.load(Ordering::Relaxed))
        .count();
    if live >= MAX_TIMERS {
        return Err(SWIMBLE_BUSY);
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let interval = Duration::from_millis(u64::from(interval_ms));
    let deadline = Instant::now() + interval;
    st.timers.insert(
        id,
        Timer {
            plugin: instance.plugin_id,
            interval,
            repeat,
            deadline,
            fires: 0,
            cancelled: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(AtomicBool::new(false)),
        },
    );
    st.heap.push(Reverse((deadline, id)));
    drop(st);
    w.cv.notify_one();
    Ok(id)
}

/// Cancel timer `id` of `instance`.
pub fn cancel(instance: &HostInstance, id: u64) -> Result<(), i32> {
    let w = wheel();
    let mut st = w.state.lock();
    match st.timers.get(&id) {
        Some(t) if t.plugin == instance.plugin_id => {
            t.cancelled.store(true, Ordering::Release);
            st.timers.remove(&id);
            Ok(())
        }
        _ => Err(SWIMBLE_NOT_FOUND),
    }
}

/// Number of live timers of `instance` (diagnostics/tests).
pub fn live_count(instance: &HostInstance) -> usize {
    wheel()
        .state
        .lock()
        .timers
        .values()
        .filter(|t| t.plugin == instance.plugin_id)
        .count()
}

/// Cancel every timer of a plugin (detach).
pub fn cancel_all(instance: &HostInstance) {
    let w = wheel();
    let mut st = w.state.lock();
    st.timers.retain(|_, t| {
        if t.plugin == instance.plugin_id {
            t.cancelled.store(true, Ordering::Release);
            false
        } else {
            true
        }
    });
}

unsafe extern "C" fn timer_start(
    host: HostPtr,
    interval_ms: u32,
    repeat: bool,
    out_timer: *mut u64,
) -> swimble_status_t {
    ffi_status(host, |inst| {
        if out_timer.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        match start(inst, interval_ms, repeat) {
            Ok(id) => {
                out_timer.write(id);
                SWIMBLE_OK
            }
            Err(e) => e,
        }
    })
}

unsafe extern "C" fn timer_cancel(host: HostPtr, timer: u64) -> swimble_status_t {
    ffi_status(host, |inst| match cancel(inst, timer) {
        Ok(()) => SWIMBLE_OK,
        Err(e) => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::manager;
    use crate::plugin_host::testing;

    fn timer_events(log: &[String], id: u64) -> Vec<i64> {
        let prefix = format!("ev:{SWIMBLE_EV_TIMER}:-1:{id}:");
        log.iter()
            .filter_map(|l| l.strip_prefix(&prefix))
            .map(|rest| rest.split(':').next().unwrap().parse().unwrap())
            .collect()
    }

    #[test]
    fn argument_errors_and_limits() {
        let inst = new_instance(PluginId(9600), "timer-args", 0);
        let h = inst.as_host_ptr();
        let vt = vtable().unwrap();
        let (st, ca) = (vt.start.unwrap(), vt.cancel.unwrap());
        let mut id = 0;
        assert_eq!(unsafe { st(h, 9, false, &mut id) }, SWIMBLE_INVALID_ARG);
        assert_eq!(
            unsafe { st(h, 100, false, std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        let mut ids = Vec::new();
        for _ in 0..MAX_TIMERS {
            assert_eq!(unsafe { st(h, 60_000, true, &mut id) }, SWIMBLE_OK);
            ids.push(id);
        }
        assert_eq!(unsafe { st(h, 60_000, true, &mut id) }, SWIMBLE_BUSY);
        let other = new_instance(PluginId(9601), "timer-args2", 0);
        assert_eq!(
            unsafe { ca(other.as_host_ptr(), ids[0]) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(unsafe { ca(h, ids[0]) }, SWIMBLE_OK);
        assert_eq!(unsafe { ca(h, ids[0]) }, SWIMBLE_NOT_FOUND);
        assert_eq!(unsafe { st(h, 60_000, true, &mut id) }, SWIMBLE_OK);
        assert!(!ids.contains(&id));
        cancel_all(inst);
        assert_eq!(live_count(inst), 0);
        assert_eq!(unsafe { ca(h, id) }, SWIMBLE_NOT_FOUND);
    }

    #[test]
    fn delivery_on_plugin_main() {
        let _g = testing::fake_lock();
        let m = manager();
        let plugin = m
            .activate(testing::fake_extension_activation("timer-ev", 0))
            .unwrap();
        let inst = plugin.attachment().unwrap().instance;
        testing::fake_log_take();
        let one = start(inst, 10, false).unwrap();
        let rep = start(inst, 20, true).unwrap();
        let gone = start(inst, 100, false).unwrap();
        cancel(inst, gone).unwrap();
        // Long enough for the cancelled timer to have fired, then until the
        // others did: a busy machine delays and coalesces ticks.
        std::thread::sleep(Duration::from_millis(150));
        let mut log = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            plugin_main().call_api(|| ()).unwrap();
            log.extend(testing::fake_log_take());
            if timer_events(&log, rep).len() >= 2 && !timer_events(&log, one).is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "{log:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        cancel(inst, rep).unwrap();
        plugin_main().call_api(|| ()).unwrap();
        log.extend(testing::fake_log_take());
        assert_eq!(timer_events(&log, one), vec![1], "{log:?}");
        let reps = timer_events(&log, rep);
        assert!(reps.len() >= 2, "{log:?}");
        assert!(reps.windows(2).all(|w| w[0] < w[1]), "{reps:?}");
        assert!(timer_events(&log, gone).is_empty());
        // One-shot is finished, repeating cancelled.
        assert_eq!(cancel(inst, one), Err(SWIMBLE_NOT_FOUND));
        std::thread::sleep(Duration::from_millis(60));
        plugin_main().call_api(|| ()).unwrap();
        assert!(timer_events(&testing::fake_log_take(), rep).is_empty());

        // Timers die with the plugin.
        let rep2 = start(inst, 10, true).unwrap();
        m.deactivate(plugin.id).unwrap();
        assert_eq!(live_count(inst), 0);
        std::thread::sleep(Duration::from_millis(40));
        plugin_main().call_api(|| ()).unwrap();
        assert!(timer_events(&testing::fake_log_take(), rep2).is_empty());
        // Starting on a detached instance is refused.
        assert_eq!(start(inst, 10, true), Err(SWIMBLE_DETACHED));
        assert_eq!(live_count(inst), 0);
    }

    #[test]
    fn orphaned_timer_dies_on_first_tick() {
        // An instance whose plugin is not attached (as after a start that
        // raced past `cancel_all` on detach): the first delivery job finds
        // no attachment and removes the timer instead of rescheduling.
        let inst = new_instance(PluginId(9602), "timer-orphan", 0);
        let rep = start(inst, 10, true).unwrap();
        let one = start(inst, 10, false).unwrap();
        assert_eq!(live_count(inst), 2);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while live_count(inst) > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            plugin_main().call_api(|| ()).unwrap();
        }
        assert_eq!(live_count(inst), 0);
        assert_eq!(cancel(inst, rep), Err(SWIMBLE_NOT_FOUND));
        assert_eq!(cancel(inst, one), Err(SWIMBLE_NOT_FOUND));
    }

    #[test]
    fn cancel_on_plugin_main_suppresses_queued_event() {
        let _g = testing::fake_lock();
        let m = manager();
        let plugin = m
            .activate(testing::fake_extension_activation("timer-cancel", 0))
            .unwrap();
        let inst = plugin.attachment().unwrap().instance;
        testing::fake_log_take();
        // Block plugin-main past the deadline, then cancel from plugin-main
        // before the queued event job runs.
        let id = start(inst, 10, false).unwrap();
        plugin_main()
            .call_api_timeout(Duration::from_secs(5), move || {
                std::thread::sleep(Duration::from_millis(60));
                cancel(inst, id)
            })
            .unwrap()
            .unwrap();
        plugin_main().call_api(|| ()).unwrap();
        assert!(timer_events(&testing::fake_log_take(), id).is_empty());
        m.deactivate(plugin.id).unwrap();
        testing::fake_log_take();
    }
}
