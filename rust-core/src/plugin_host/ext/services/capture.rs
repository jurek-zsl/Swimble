//! `swimble.capture` — Host-driven screen/camera/system-audio capture.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_CAPTURE_SCREEN` (kinds `screen`, `window`),
//!   `_CAMERA` (`camera`) or `_AUDIO` (`system_audio`, and additionally for
//!   any request with `"audio":true`); otherwise `SWIMBLE_DENIED`.
//! * `start` validates the request, copies the sink (fields beyond its
//!   `struct_size` are treated as NULL), registers a process-unique stream id
//!   (never 0, never reused), writes it to `*out_stream` and then asks Swift
//!   (`PluginUiDelegate::capture_request`). Without a delegate it returns
//!   `SWIMBLE_UNSUPPORTED`; more than [`MAX_STREAMS_PER_PLUGIN`] live streams
//!   give `SWIMBLE_BUSY`.
//! * Swift's capture services feed frames through the C bridge
//!   (`include/swimble_bridge.h`: `swimble_capture_deliver_video`,
//!   `swimble_capture_deliver_audio`, `swimble_capture_end` →
//!   [`deliver_video`]/[`deliver_audio`]/[`end_stream`]) into the sink on
//!   their capture threads. Stream lookup is lock-free (`ArcSwap`); each
//!   delivery holds a reference on the stream while its callback runs.
//!   Ending a stream never waits for (or spins on) running callbacks:
//!   whichever of the ending call and the last running callback drops the
//!   final reference calls `on_ended`, so `on_ended` is always the final sink
//!   callback, runs exactly once and never overlaps another callback of the
//!   stream (it may therefore run on a capture thread).
//! * Swift reports [`capture_started`] → `SWIMBLE_EV_CAPTURE_STARTED`
//!   (-1 / stream / 0 / Swift's `{"kind","label","width","height","rate"}`)
//!   and [`capture_ended`] (or `swimble_capture_end`) → `on_ended(status)` +
//!   `SWIMBLE_EV_CAPTURE_ENDED` (-1 / stream / status / `{"reason"}`). The
//!   two end paths are idempotent: whichever comes first ends the stream and
//!   sends the event; the other is a no-op. A refused request is reported
//!   the same way (status `SWIMBLE_DENIED`, reason `"denied"`).
//! * `stop` asks Swift (`capture_stop`); `on_ended` follows asynchronously.
//!   Without a delegate the host ends the stream itself on plugin-main.
//! * `list_devices` returns the device list Swift last pushed with
//!   `PluginManagerFfi::set_capture_devices` → [`set_devices`] (`[]` until
//!   then; needs any capture capability).
//! * `declare_capture_active` only toggles the sharing chip
//!   (`PluginUiDelegate::set_capture_chip`). `json` needs a non-empty `"id"`
//!   and a `"kind"` of `screen|camera|audio` (capability per kind). Swift's
//!   [Stop] on such a chip is reported as `capture_ended(key, 0, status)`,
//!   which sends `SWIMBLE_EV_CAPTURE_ENDED` with id 0 and
//!   `{"reason","id"}` for every declared activity of the plugin.
//! * [`stop_all`] runs on detach: it closes the plugin's media gate (a
//!   racing `start` then gets `SWIMBLE_DETACHED`), asks Swift to stop every
//!   stream, ends them with `SWIMBLE_DETACHED`, blocks (condvar, no spin)
//!   until each stream's `on_ended` has returned, and hides declared chips.

use super::video::post_to_plugin;
use crate::plugin_host::dispatcher::plugin_main;
use crate::plugin_host::ext::abi::{
    swimble_status_t, HostPtr, SwimbleBuf, SwimbleCaptureSinkV1, SwimbleCaptureV1, SwimbleStr,
    SWIMBLE_BUSY, SWIMBLE_CAP_CAPTURE_AUDIO, SWIMBLE_CAP_CAPTURE_CAMERA,
    SWIMBLE_CAP_CAPTURE_SCREEN, SWIMBLE_DENIED, SWIMBLE_DETACHED, SWIMBLE_EV_CAPTURE_ENDED,
    SWIMBLE_EV_CAPTURE_STARTED, SWIMBLE_INVALID_ARG, SWIMBLE_NOT_FOUND, SWIMBLE_OK,
    SWIMBLE_SERVICE_CAPTURE, SWIMBLE_SERVICE_CAPTURE_VERSION, SWIMBLE_TIMEOUT, SWIMBLE_TOO_LARGE,
    SWIMBLE_UNSUPPORTED,
};
use crate::plugin_host::ext::{
    ffi_status, ffi_status_buf, struct_size_of, write_buf, HostInstance, OwnedEvent,
};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, HostError};
use arc_swap::ArcSwap;
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_CAPTURE;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_CAPTURE_VERSION;

/// Live streams per plugin before `start` reports `SWIMBLE_BUSY`.
pub const MAX_STREAMS_PER_PLUGIN: usize = 8;
/// Longest accepted request/declaration JSON.
const MAX_JSON: usize = 16 * 1024;
/// How often detach logs while it waits for a slow sink callback.
const END_WAIT: Duration = Duration::from_secs(2);

const ANY_CAPTURE: u64 =
    SWIMBLE_CAP_CAPTURE_SCREEN | SWIMBLE_CAP_CAPTURE_CAMERA | SWIMBLE_CAP_CAPTURE_AUDIO;

static VTABLE: SwimbleCaptureV1 = SwimbleCaptureV1 {
    struct_size: struct_size_of::<SwimbleCaptureV1>(),
    start: Some(start),
    stop: Some(stop),
    list_devices: Some(list_devices),
    declare_capture_active: Some(declare_capture_active),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleCaptureV1> {
    Some(&VTABLE)
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct Stream {
    id: u64,
    plugin_id: PluginId,
    plugin_key: String,
    sink: SwimbleCaptureSinkV1,
    /// One reference for "not yet ended" (dropped by [`finish`]) plus one per
    /// running sink callback. Never incremented from 0; reaching 0 calls
    /// [`Stream::complete`].
    refs: AtomicU32,
    ended: AtomicBool,
    /// The end status, written before the "not yet ended" reference drops.
    status: AtomicI32,
    /// Set once `on_ended` returned (detach waits for it).
    done: Mutex<bool>,
    done_cv: Condvar,
}

impl Stream {
    /// Take a callback reference unless the stream already completed.
    fn acquire(&self) -> bool {
        let mut cur = self.refs.load(Ordering::Acquire);
        loop {
            if cur == 0 {
                return false;
            }
            match self
                .refs
                .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return true,
                Err(now) => cur = now,
            }
        }
    }

    /// Drop a reference; the last one completes the stream.
    fn release(&self) {
        if self.refs.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.complete();
        }
    }

    /// Final step, run exactly once with no sink callback in flight:
    /// `on_ended(status)`, `SWIMBLE_EV_CAPTURE_ENDED`, wake detach.
    fn complete(&self) {
        let status = self.status.load(Ordering::Acquire);
        if let Some(cb) = self.sink.on_ended {
            // SAFETY: plugin sink callback; `user_data` stays valid until
            // here and no other callback of this stream is running.
            unsafe { cb(self.sink.user_data, status) };
        }
        let ev = OwnedEvent::new(
            SWIMBLE_EV_CAPTURE_ENDED,
            -1,
            self.id,
            i64::from(status),
            json!({ "reason": reason_for(status) }).to_string(),
        );
        let _ = post_to_plugin(self.plugin_id, ev);
        ending().lock().remove(&self.id);
        *self.done.lock() = true;
        self.done_cv.notify_all();
    }

    /// Block until `on_ended` returned (logging while a callback hangs).
    fn wait_done(&self) {
        let mut done = self.done.lock();
        while !*done {
            if self.done_cv.wait_for(&mut done, END_WAIT).timed_out() && !*done {
                crate::log!(
                    "[plugin {}] capture stream {}: still waiting for a sink callback to return",
                    self.plugin_key,
                    self.id
                );
            }
        }
    }
}

// SAFETY: the sink's `user_data` and callbacks are documented by the header
// to be callable from host capture threads.
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

fn streams() -> &'static ArcSwap<HashMap<u64, Arc<Stream>>> {
    static MAP: OnceLock<ArcSwap<HashMap<u64, Arc<Stream>>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

/// Streams that are ended but whose `on_ended` has not returned yet (a sink
/// callback is still running). Detach waits for these too.
fn ending() -> &'static Mutex<HashMap<u64, Arc<Stream>>> {
    static MAP: OnceLock<Mutex<HashMap<u64, Arc<Stream>>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

fn devices() -> &'static ArcSwap<String> {
    static DEV: OnceLock<ArcSwap<String>> = OnceLock::new();
    DEV.get_or_init(|| ArcSwap::from_pointee("[]".to_string()))
}

/// Declared (self-captured) activities: plugin → id → (key, json).
type Declared = HashMap<PluginId, (String, HashMap<String, String>)>;

fn declared() -> &'static Mutex<Declared> {
    static D: OnceLock<Mutex<Declared>> = OnceLock::new();
    D.get_or_init(Default::default)
}

static NEXT_STREAM: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The stream whose sink callback is running on this thread (0 = none).
    static IN_SINK: Cell<u64> = const { Cell::new(0) };
}

fn lookup(stream: u64) -> Option<Arc<Stream>> {
    streams().load().get(&stream).cloned()
}

fn reason_for(status: swimble_status_t) -> &'static str {
    match status {
        SWIMBLE_OK => "stopped",
        SWIMBLE_DENIED => "denied",
        SWIMBLE_DETACHED => "detached",
        SWIMBLE_UNSUPPORTED => "unsupported",
        SWIMBLE_TIMEOUT => "timeout",
        _ => "error",
    }
}

/// End `stream` exactly once: forget it and drop its "not yet ended"
/// reference. `on_ended(status)` and `SWIMBLE_EV_CAPTURE_ENDED` follow from
/// whichever thread drops the last reference (here, or the last running sink
/// callback); this never waits. Returns the stream if this call ended it.
fn end_once(stream: u64, status: swimble_status_t) -> Option<Arc<Stream>> {
    let mut removed = None;
    streams().rcu(|map| {
        let mut next = HashMap::clone(map);
        removed = next.remove(&stream);
        Arc::new(next)
    });
    let s = removed?;
    if s.ended.swap(true, Ordering::SeqCst) {
        return None;
    }
    s.status.store(status, Ordering::Release);
    ending().lock().insert(stream, Arc::clone(&s));
    s.release();
    Some(s)
}

fn finish(stream: u64, status: swimble_status_t) -> bool {
    end_once(stream, status).is_some()
}

/// Run `f` with the sink of a live stream, holding a callback reference.
fn with_sink(stream: u64, f: impl FnOnce(&SwimbleCaptureSinkV1)) -> swimble_status_t {
    let Some(s) = lookup(stream) else {
        return SWIMBLE_NOT_FOUND;
    };
    if !s.acquire() {
        return SWIMBLE_NOT_FOUND;
    }
    if s.ended.load(Ordering::SeqCst) {
        s.release();
        return SWIMBLE_NOT_FOUND;
    }
    let prev = IN_SINK.with(|c| c.replace(stream));
    f(&s.sink);
    IN_SINK.with(|c| c.set(prev));
    s.release();
    SWIMBLE_OK
}

fn parse_object(json: SwimbleStr) -> Result<Map<String, Value>, swimble_status_t> {
    // SAFETY: SwimbleStr contract (borrowed for the call).
    let text = unsafe { json.as_str() }.ok_or(SWIMBLE_INVALID_ARG)?;
    if text.len() > MAX_JSON {
        return Err(SWIMBLE_TOO_LARGE);
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(SWIMBLE_INVALID_ARG),
    }
}

/// Validate a start request; returns the capabilities it needs.
fn request_caps(req: &Map<String, Value>) -> Result<u64, swimble_status_t> {
    let mut caps = match req.get("kind").and_then(Value::as_str) {
        Some("screen" | "window") => SWIMBLE_CAP_CAPTURE_SCREEN,
        Some("camera") => SWIMBLE_CAP_CAPTURE_CAMERA,
        Some("system_audio") => SWIMBLE_CAP_CAPTURE_AUDIO,
        _ => return Err(SWIMBLE_INVALID_ARG),
    };
    for flag in ["picker", "audio"] {
        if req.get(flag).is_some_and(|v| !v.is_boolean()) {
            return Err(SWIMBLE_INVALID_ARG);
        }
    }
    if req.get("device").is_some_and(|v| !v.is_string()) {
        return Err(SWIMBLE_INVALID_ARG);
    }
    for dim in ["width", "height", "fps"] {
        if let Some(v) = req.get(dim) {
            if !v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0) {
                return Err(SWIMBLE_INVALID_ARG);
            }
        }
    }
    if req.get("audio").and_then(Value::as_bool) == Some(true) {
        caps |= SWIMBLE_CAP_CAPTURE_AUDIO;
    }
    Ok(caps)
}

/// Copy a plugin sink, honouring its `struct_size`. Fields are read through
/// raw pointers only after checking that they lie inside `struct_size`, so a
/// shorter (older) sink is never referenced as a whole `SwimbleCaptureSinkV1`.
///
/// # Safety
/// `sink` must point to at least `struct_size` readable bytes.
unsafe fn copy_sink(sink: *const SwimbleCaptureSinkV1) -> Option<SwimbleCaptureSinkV1> {
    use std::ptr::addr_of;
    let size = addr_of!((*sink).struct_size).read_unaligned() as usize;
    let ptr = std::mem::size_of::<usize>();
    let has = |off: usize| size >= off + ptr;
    if !has(offset_of!(SwimbleCaptureSinkV1, user_data)) {
        return None;
    }
    Some(SwimbleCaptureSinkV1 {
        struct_size: struct_size_of::<SwimbleCaptureSinkV1>(),
        user_data: addr_of!((*sink).user_data).read_unaligned(),
        on_video_frame: if has(offset_of!(SwimbleCaptureSinkV1, on_video_frame)) {
            addr_of!((*sink).on_video_frame).read_unaligned()
        } else {
            None
        },
        on_audio: if has(offset_of!(SwimbleCaptureSinkV1, on_audio)) {
            addr_of!((*sink).on_audio).read_unaligned()
        } else {
            None
        },
        on_ended: if has(offset_of!(SwimbleCaptureSinkV1, on_ended)) {
            addr_of!((*sink).on_ended).read_unaligned()
        } else {
            None
        },
    })
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

unsafe extern "C" fn start(
    host: HostPtr,
    json_request: SwimbleStr,
    sink: *const SwimbleCaptureSinkV1,
    out_stream: *mut u64,
) -> swimble_status_t {
    ffi_status(host, |inst| {
        if sink.is_null() || out_stream.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        let req = match parse_object(json_request) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let caps = match request_caps(&req) {
            Ok(c) => c,
            Err(e) => return e,
        };
        if inst.granted_caps() & caps != caps {
            return SWIMBLE_DENIED;
        }
        let Some(sink) = copy_sink(sink) else {
            return SWIMBLE_INVALID_ARG;
        };
        let Some(delegate) = manager().delegate() else {
            return SWIMBLE_UNSUPPORTED;
        };
        let live = streams()
            .load()
            .values()
            .filter(|s| s.plugin_id == inst.plugin_id)
            .count();
        if live >= MAX_STREAMS_PER_PLUGIN {
            return SWIMBLE_BUSY;
        }
        let id = NEXT_STREAM.fetch_add(1, Ordering::Relaxed);
        let stream = Arc::new(Stream {
            id,
            plugin_id: inst.plugin_id,
            plugin_key: inst.plugin_key.clone(),
            sink,
            refs: AtomicU32::new(1),
            ended: AtomicBool::new(false),
            status: AtomicI32::new(SWIMBLE_OK),
            done: Mutex::new(false),
            done_cv: Condvar::new(),
        });
        // Registration re-checks that the plugin is not being disabled: a
        // stream registered after `stop_all`'s snapshot would keep calling
        // into an unloaded library.
        let registered = super::video::register_unless_closing(inst, || {
            streams().rcu(|map| {
                let mut next = HashMap::clone(map);
                next.insert(id, Arc::clone(&stream));
                Arc::new(next)
            });
        });
        if !registered {
            return SWIMBLE_DETACHED;
        }
        out_stream.write(id);
        delegate.capture_request(inst.plugin_key.clone(), id, Value::Object(req).to_string());
        // `stop_all` may have ended it between registration and the request;
        // make sure Swift's last word for this stream is "stop".
        if stream.ended.load(Ordering::SeqCst) {
            delegate.capture_stop(inst.plugin_key.clone(), id);
        }
        SWIMBLE_OK
    })
}

unsafe extern "C" fn stop(host: HostPtr, stream: u64) -> swimble_status_t {
    ffi_status(host, |inst| {
        let Some(s) = lookup(stream).filter(|s| s.plugin_id == inst.plugin_id) else {
            return SWIMBLE_NOT_FOUND;
        };
        if let Some(d) = manager().delegate() {
            d.capture_stop(s.plugin_key.clone(), s.id);
        } else {
            // Nobody captures for us: end it asynchronously ourselves.
            let id = s.id;
            if plugin_main()
                .post(move || {
                    finish(id, SWIMBLE_OK);
                })
                .is_err()
            {
                return SWIMBLE_UNSUPPORTED;
            }
        }
        SWIMBLE_OK
    })
}

unsafe extern "C" fn list_devices(host: HostPtr, out_json: *mut SwimbleBuf) -> swimble_status_t {
    ffi_status_buf(host, 0, out_json, |inst, out| {
        if inst.granted_caps() & ANY_CAPTURE == 0 {
            return SWIMBLE_DENIED;
        }
        let d = devices().load_full();
        write_buf(out, d.as_bytes())
    })
}

unsafe extern "C" fn declare_capture_active(
    host: HostPtr,
    json: SwimbleStr,
    active: bool,
) -> swimble_status_t {
    ffi_status(host, |inst| {
        let obj = match parse_object(json) {
            Ok(o) => o,
            Err(e) => return e,
        };
        let cap = match obj.get("kind").and_then(Value::as_str) {
            Some("screen") => SWIMBLE_CAP_CAPTURE_SCREEN,
            Some("camera") => SWIMBLE_CAP_CAPTURE_CAMERA,
            Some("audio") => SWIMBLE_CAP_CAPTURE_AUDIO,
            _ => return SWIMBLE_INVALID_ARG,
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return SWIMBLE_INVALID_ARG;
        };
        if obj.get("label").is_some_and(|l| !l.is_string()) {
            return SWIMBLE_INVALID_ARG;
        }
        if inst.granted_caps() & cap != cap {
            return SWIMBLE_DENIED;
        }
        let id = id.to_string();
        let text = Value::Object(obj).to_string();
        {
            let mut d = declared().lock();
            let entry = d
                .entry(inst.plugin_id)
                .or_insert_with(|| (inst.plugin_key.clone(), HashMap::new()));
            if active {
                entry.1.insert(id, text.clone());
            } else {
                entry.1.remove(&id);
            }
        }
        if let Some(d) = manager().delegate() {
            d.set_capture_chip(inst.plugin_key.clone(), text, active);
        }
        SWIMBLE_OK
    })
}

// ---------------------------------------------------------------------------
// Host-side hooks
// ---------------------------------------------------------------------------

/// Swift started a capture stream → `SWIMBLE_EV_CAPTURE_STARTED`.
pub fn capture_started(plugin_key: &str, stream: u64, json: &str) -> Result<(), HostError> {
    let s = lookup(stream)
        .filter(|s| s.plugin_key == plugin_key && !s.ended.load(Ordering::SeqCst))
        .ok_or_else(|| HostError::NotFound(format!("capture stream {stream}")))?;
    let payload = if json.trim().is_empty() {
        "{}".to_string()
    } else {
        match serde_json::from_str::<Value>(json) {
            Ok(v @ Value::Object(_)) => v.to_string(),
            _ => return Err(HostError::InvalidArgument("capture_started json".into())),
        }
    };
    post_to_plugin(
        s.plugin_id,
        OwnedEvent::new(SWIMBLE_EV_CAPTURE_STARTED, -1, stream, 0, payload),
    )
}

/// Swift ended a capture stream (`status` is a `swimble_status_t`).
/// Idempotent with [`end_stream`]. `stream == 0` reports the [Stop] button
/// of chips declared with `declare_capture_active`.
pub fn capture_ended(plugin_key: &str, stream: u64, status: i32) -> Result<(), HostError> {
    if stream == 0 {
        let taken = {
            let mut d = declared().lock();
            let mut found = None;
            for (pid, (key, ids)) in d.iter_mut() {
                if key == plugin_key {
                    found = Some((*pid, std::mem::take(ids)));
                    break;
                }
            }
            found
        };
        let Some((pid, ids)) = taken else {
            return Err(HostError::NotFound(format!(
                "declared capture of {plugin_key}"
            )));
        };
        let mut ids: Vec<String> = ids.into_keys().collect();
        ids.sort();
        for id in ids {
            let ev = OwnedEvent::new(
                SWIMBLE_EV_CAPTURE_ENDED,
                -1,
                0,
                i64::from(status),
                json!({ "reason": reason_for(status), "id": id }).to_string(),
            );
            post_to_plugin(pid, ev)?;
        }
        return Ok(());
    }
    match lookup(stream) {
        Some(s) if s.plugin_key != plugin_key => {
            Err(HostError::NotFound(format!("capture stream {stream}")))
        }
        Some(_) => {
            finish(stream, status);
            Ok(())
        }
        // Already ended through `swimble_capture_end`.
        None => Ok(()),
    }
}

/// Swift's current capture devices, JSON `[{"id","kind","name"}]`.
pub fn set_devices(json: &str) -> Result<(), HostError> {
    let v: Value = serde_json::from_str(json)
        .map_err(|e| HostError::InvalidArgument(format!("capture devices: {e}")))?;
    let Value::Array(items) = &v else {
        return Err(HostError::InvalidArgument(
            "capture devices: not an array".into(),
        ));
    };
    for item in items {
        let ok = item.as_object().is_some_and(|o| {
            ["id", "kind", "name"]
                .iter()
                .all(|k| o.get(*k).is_some_and(Value::is_string))
        });
        if !ok {
            return Err(HostError::InvalidArgument(
                "capture devices: entries need string id/kind/name".into(),
            ));
        }
    }
    devices().store(Arc::new(v.to_string()));
    Ok(())
}

/// A video frame of `stream` from Swift (capture thread) → the plugin's sink.
/// `cvpixelbuffer` is borrowed for the call. `SWIMBLE_NOT_FOUND` for unknown
/// or ended streams.
// The pointer is passed through to the plugin opaquely, never dereferenced.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn deliver_video(
    stream: u64,
    cvpixelbuffer: *mut c_void,
    pts_us: i64,
    flags: u32,
) -> swimble_status_t {
    with_sink(stream, |sink| {
        if let Some(cb) = sink.on_video_frame {
            // SAFETY: plugin sink callback; the buffer is borrowed for the call.
            unsafe { cb(sink.user_data, cvpixelbuffer, pts_us, flags) };
        }
    })
}

/// Interleaved float PCM of `stream` from Swift → the plugin's sink.
pub fn deliver_audio(
    stream: u64,
    pcm: &[f32],
    channels: u32,
    sample_rate: u32,
    pts_us: i64,
) -> swimble_status_t {
    if channels == 0 || sample_rate == 0 || !pcm.len().is_multiple_of(channels as usize) {
        return SWIMBLE_INVALID_ARG;
    }
    let frames = pcm.len() / channels as usize;
    with_sink(stream, |sink| {
        if let Some(cb) = sink.on_audio {
            // SAFETY: plugin sink callback; `pcm` is borrowed for the call.
            unsafe {
                cb(
                    sink.user_data,
                    pcm.as_ptr(),
                    frames,
                    channels,
                    sample_rate,
                    pts_us,
                )
            };
        }
    })
}

/// Swift finished `stream`: call the sink's `on_ended(status)` (exactly once),
/// send `SWIMBLE_EV_CAPTURE_ENDED` and forget the stream.
pub fn end_stream(stream: u64, status: swimble_status_t) -> swimble_status_t {
    if finish(stream, status) {
        SWIMBLE_OK
    } else {
        SWIMBLE_NOT_FOUND
    }
}

/// Stop every stream of a plugin and hide its declared chips (detach).
/// Closes the plugin's media gate first, so no stream can be started behind
/// the snapshot below. Returns after every stream's `on_ended` returned
/// (blocking while a sink callback is still running).
pub fn stop_all(instance: &HostInstance) {
    super::video::close_media(instance);
    let mine: Vec<Arc<Stream>> = streams()
        .load()
        .values()
        .filter(|s| s.plugin_id == instance.plugin_id)
        .cloned()
        .collect();
    let delegate = manager().delegate();
    for s in mine {
        if let Some(d) = &delegate {
            d.capture_stop(s.plugin_key.clone(), s.id);
        }
        end_once(s.id, SWIMBLE_DETACHED);
        // Every stream of the plugin must be done before its library may be
        // unloaded, whoever ended it. A sink callback of this very stream
        // that triggered the detach must not wait for itself.
        if IN_SINK.with(Cell::get) != s.id {
            s.wait_done();
        }
    }
    // Streams Swift ended just before the snapshot may still be inside a
    // sink callback.
    let pending: Vec<Arc<Stream>> = ending()
        .lock()
        .values()
        .filter(|s| s.plugin_id == instance.plugin_id)
        .cloned()
        .collect();
    for s in pending {
        if IN_SINK.with(Cell::get) != s.id {
            s.wait_done();
        }
    }
    let chips = declared().lock().remove(&instance.plugin_id);
    if let (Some(d), Some((key, ids))) = (&delegate, chips) {
        for (_, json) in ids {
            d.set_capture_chip(key.clone(), json, false);
        }
    }
}

/// Live stream ids of a plugin (diagnostics/tests).
pub fn streams_of(plugin_key: &str) -> Vec<u64> {
    let mut v: Vec<u64> = streams()
        .load()
        .values()
        .filter(|s| s.plugin_key == plugin_key)
        .map(|s| s.id)
        .collect();
    v.sort_unstable();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::ext::abi::*;
    use crate::plugin_host::ext::{new_instance, release_buf};
    use crate::plugin_host::testing::{self, fake_lock, RecordingDelegate};
    use std::sync::atomic::AtomicUsize;

    fn vt() -> &'static SwimbleCaptureV1 {
        vtable().unwrap()
    }

    /// Records sink callbacks into the `Log` pointed to by `user_data`.
    #[derive(Default)]
    struct Log {
        lines: Mutex<Vec<String>>,
        video: AtomicUsize,
        slow_ms: AtomicU64,
    }

    unsafe extern "C" fn on_video(ud: *mut c_void, pb: *mut c_void, pts: i64, flags: u32) {
        let log = &*(ud as *const Log);
        log.video.fetch_add(1, Ordering::SeqCst);
        let slow = log.slow_ms.load(Ordering::SeqCst);
        if slow > 0 {
            std::thread::sleep(Duration::from_millis(slow));
        }
        log.lines
            .lock()
            .push(format!("video {} {pts} {flags}", pb as usize));
    }
    unsafe extern "C" fn on_audio(
        ud: *mut c_void,
        pcm: *const f32,
        frames: usize,
        ch: u32,
        rate: u32,
        pts: i64,
    ) {
        let log = &*(ud as *const Log);
        let s = std::slice::from_raw_parts(pcm, frames * ch as usize);
        log.lines
            .lock()
            .push(format!("audio {frames} {ch} {rate} {pts} {}", s[0]));
    }
    unsafe extern "C" fn on_ended(ud: *mut c_void, status: i32) {
        let log = &*(ud as *const Log);
        log.lines.lock().push(format!("ended {status}"));
    }

    fn sink(log: &Log) -> SwimbleCaptureSinkV1 {
        SwimbleCaptureSinkV1 {
            struct_size: struct_size_of::<SwimbleCaptureSinkV1>(),
            user_data: log as *const Log as *mut c_void,
            on_video_frame: Some(on_video),
            on_audio: Some(on_audio),
            on_ended: Some(on_ended),
        }
    }

    fn start_req(host: HostPtr, json: &str, sink: &SwimbleCaptureSinkV1) -> (i32, u64) {
        let mut id = 0;
        let s = unsafe { (vt().start.unwrap())(host, SwimbleStr::new(json), sink, &mut id) };
        (s, id)
    }

    fn with_delegate() -> Arc<RecordingDelegate> {
        let d = RecordingDelegate::new();
        manager().set_delegate(Some(d.clone()));
        d
    }

    fn mine(d: &RecordingDelegate, key: &str) -> Vec<String> {
        let needle = format!(":{key}:");
        d.take()
            .into_iter()
            .filter(|c| c.contains(&needle))
            .collect()
    }

    #[test]
    fn vtable_is_offered() {
        assert!(super::super::lookup(NAME, 1).is_some());
    }

    #[test]
    fn request_validation_and_capabilities() {
        let ok = |j: &str| request_caps(&serde_json::from_str(j).unwrap());
        assert_eq!(
            ok(r#"{"kind":"screen","picker":true}"#),
            Ok(SWIMBLE_CAP_CAPTURE_SCREEN)
        );
        assert_eq!(ok(r#"{"kind":"window"}"#), Ok(SWIMBLE_CAP_CAPTURE_SCREEN));
        assert_eq!(
            ok(r#"{"kind":"camera","device":"x","width":1280,"height":720,"fps":30}"#),
            Ok(SWIMBLE_CAP_CAPTURE_CAMERA)
        );
        assert_eq!(
            ok(r#"{"kind":"system_audio"}"#),
            Ok(SWIMBLE_CAP_CAPTURE_AUDIO)
        );
        assert_eq!(
            ok(r#"{"kind":"screen","audio":true}"#),
            Ok(SWIMBLE_CAP_CAPTURE_SCREEN | SWIMBLE_CAP_CAPTURE_AUDIO)
        );
        for bad in [
            r#"{}"#,
            r#"{"kind":"mic"}"#,
            r#"{"kind":"screen","picker":1}"#,
            r#"{"kind":"camera","device":3}"#,
            r#"{"kind":"camera","fps":0}"#,
            r#"{"kind":"camera","width":"big"}"#,
        ] {
            assert_eq!(ok(bad), Err(SWIMBLE_INVALID_ARG), "{bad}");
        }
    }

    #[test]
    fn start_errors() {
        let _g = fake_lock();
        let d = with_delegate();
        let log = Log::default();
        let sk = sink(&log);
        let inst = new_instance(PluginId(9200), "cap-err", SWIMBLE_CAP_CAPTURE_CAMERA);
        let host = inst.as_host_ptr();
        assert_eq!(
            start_req(host, r#"{"kind":"screen"}"#, &sk).0,
            SWIMBLE_DENIED
        );
        assert_eq!(
            start_req(host, r#"{"kind":"camera","audio":true}"#, &sk).0,
            SWIMBLE_DENIED
        );
        assert_eq!(start_req(host, "nope", &sk).0, SWIMBLE_INVALID_ARG);
        assert_eq!(start_req(host, "[]", &sk).0, SWIMBLE_INVALID_ARG);
        let mut id = 0;
        let s = unsafe {
            (vt().start.unwrap())(
                host,
                SwimbleStr::new(r#"{"kind":"camera"}"#),
                std::ptr::null(),
                &mut id,
            )
        };
        assert_eq!(s, SWIMBLE_INVALID_ARG);
        let s = unsafe {
            (vt().start.unwrap())(
                host,
                SwimbleStr::new(r#"{"kind":"camera"}"#),
                &sk,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(s, SWIMBLE_INVALID_ARG);
        let tiny = SwimbleCaptureSinkV1 {
            struct_size: 4,
            ..sk
        };
        assert_eq!(
            start_req(host, r#"{"kind":"camera"}"#, &tiny).0,
            SWIMBLE_INVALID_ARG
        );
        manager().set_delegate(None);
        assert_eq!(
            start_req(host, r#"{"kind":"camera"}"#, &sk).0,
            SWIMBLE_UNSUPPORTED
        );
        manager().set_delegate(Some(d.clone()));
        let mut ids = vec![];
        for _ in 0..MAX_STREAMS_PER_PLUGIN {
            let (s, id) = start_req(host, r#"{"kind":"camera"}"#, &sk);
            assert_eq!(s, SWIMBLE_OK);
            ids.push(id);
        }
        assert_eq!(start_req(host, r#"{"kind":"camera"}"#, &sk).0, SWIMBLE_BUSY);
        assert!(ids.windows(2).all(|w| w[1] > w[0]) && ids[0] > 0);
        assert_eq!(unsafe { (vt().stop.unwrap())(host, 0) }, SWIMBLE_NOT_FOUND);
        let other = new_instance(PluginId(9201), "cap-err2", SWIMBLE_CAP_ALL_V1);
        assert_eq!(
            unsafe { (vt().stop.unwrap())(other.as_host_ptr(), ids[0]) },
            SWIMBLE_NOT_FOUND
        );
        stop_all(inst);
        assert!(streams_of("cap-err").is_empty());
        let lines = log.lines.lock().clone();
        assert_eq!(
            lines,
            vec![format!("ended {SWIMBLE_DETACHED}"); MAX_STREAMS_PER_PLUGIN]
        );
        manager().set_delegate(None);
    }

    #[test]
    fn frames_flow_to_the_sink_and_end_once() {
        let _g = fake_lock();
        let d = with_delegate();
        let log = Log::default();
        let sk = sink(&log);
        let key = "cap-flow";
        let inst = new_instance(
            PluginId(9210),
            key,
            SWIMBLE_CAP_CAPTURE_SCREEN | SWIMBLE_CAP_CAPTURE_AUDIO,
        );
        let host = inst.as_host_ptr();
        let (s, id) = start_req(host, r#"{"kind":"screen","picker":true,"audio":true}"#, &sk);
        assert_eq!(s, SWIMBLE_OK);
        assert_eq!(
            mine(&d, key),
            vec![format!(
                r#"capture_request:{key}:{id}:{{"audio":true,"kind":"screen","picker":true}}"#
            )]
        );
        assert_eq!(
            deliver_video(id, 0x1000 as *mut c_void, 5, SWIMBLE_FRAME_KEY),
            SWIMBLE_OK
        );
        assert_eq!(
            deliver_audio(id, &[0.25, 0.5, 0.75, 1.0], 2, 48_000, 6),
            SWIMBLE_OK
        );
        assert_eq!(
            deliver_audio(id, &[0.25, 0.5, 0.75], 2, 48_000, 6),
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(deliver_audio(id, &[], 0, 48_000, 6), SWIMBLE_INVALID_ARG);
        assert_eq!(
            deliver_video(id + 1000, 0x1000 as *mut c_void, 5, 0),
            SWIMBLE_NOT_FOUND
        );
        // Through the C bridge as Swift calls it.
        let pcm = [0.5f32; 4];
        assert_eq!(
            unsafe {
                crate::plugin_host::bridge::swimble_capture_deliver_audio(
                    id,
                    pcm.as_ptr(),
                    4,
                    1,
                    44_100,
                    7,
                )
            },
            SWIMBLE_OK
        );
        assert_eq!(unsafe { (vt().stop.unwrap())(host, id) }, SWIMBLE_OK);
        assert_eq!(mine(&d, key), vec![format!("capture_stop:{key}:{id}")]);
        assert_eq!(
            crate::plugin_host::bridge::swimble_capture_end(id, SWIMBLE_OK),
            SWIMBLE_OK
        );
        assert_eq!(end_stream(id, SWIMBLE_OK), SWIMBLE_NOT_FOUND);
        capture_ended(key, id, SWIMBLE_OK).unwrap(); // idempotent
        assert_eq!(
            deliver_video(id, 0x1000 as *mut c_void, 8, 0),
            SWIMBLE_NOT_FOUND
        );
        assert!(capture_started(key, id, "{}").is_err());
        assert_eq!(
            log.lines.lock().clone(),
            vec![
                format!("video 4096 5 {SWIMBLE_FRAME_KEY}"),
                "audio 2 2 48000 6 0.25".to_string(),
                "audio 4 1 44100 7 0.5".to_string(),
                "ended 0".to_string(),
            ]
        );
        manager().set_delegate(None);
    }

    #[test]
    fn ending_waits_for_running_callbacks() {
        let _g = fake_lock();
        let _d = with_delegate();
        let log = Arc::new(Log::default());
        log.slow_ms.store(150, Ordering::SeqCst);
        let sk = sink(&log);
        let inst = new_instance(PluginId(9220), "cap-wait", SWIMBLE_CAP_CAPTURE_CAMERA);
        let (_, id) = start_req(inst.as_host_ptr(), r#"{"kind":"camera"}"#, &sk);
        let deliverer = std::thread::spawn(move || deliver_video(id, 0x10 as *mut c_void, 1, 0));
        while log.video.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        assert_eq!(end_stream(id, SWIMBLE_OK), SWIMBLE_OK);
        assert_eq!(deliverer.join().unwrap(), SWIMBLE_OK);
        // on_ended came strictly after the frame callback finished.
        assert_eq!(
            log.lines.lock().clone(),
            vec!["video 16 1 0".to_string(), "ended 0".to_string()]
        );
        manager().set_delegate(None);
    }

    #[test]
    fn ending_hands_on_ended_to_the_last_callback() {
        let _g = fake_lock();
        let _d = with_delegate();
        let log = Arc::new(Log::default());
        log.slow_ms.store(300, Ordering::SeqCst);
        let sk = sink(&log);
        let inst = new_instance(PluginId(9221), "cap-handoff", SWIMBLE_CAP_CAPTURE_CAMERA);
        let (_, id) = start_req(inst.as_host_ptr(), r#"{"kind":"camera"}"#, &sk);
        let deliverer = std::thread::spawn(move || deliver_video(id, 0x10 as *mut c_void, 1, 0));
        while log.video.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        // Ending does not wait for the running callback...
        let t = std::time::Instant::now();
        assert_eq!(end_stream(id, SWIMBLE_TIMEOUT), SWIMBLE_OK);
        assert!(t.elapsed() < Duration::from_millis(250));
        assert!(log.lines.lock().is_empty());
        // ...is idempotent, and new deliveries are refused right away.
        assert_eq!(end_stream(id, SWIMBLE_OK), SWIMBLE_NOT_FOUND);
        assert_eq!(
            deliver_video(id, 0x20 as *mut c_void, 2, 0),
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(deliverer.join().unwrap(), SWIMBLE_OK);
        // The callback's exit ran on_ended with the stored status, once.
        assert_eq!(
            log.lines.lock().clone(),
            vec![
                "video 16 1 0".to_string(),
                format!("ended {SWIMBLE_TIMEOUT}")
            ]
        );
        manager().set_delegate(None);
    }

    #[test]
    fn detach_blocks_until_on_ended_returned() {
        let _g = fake_lock();
        let _d = with_delegate();
        let log = Arc::new(Log::default());
        log.slow_ms.store(200, Ordering::SeqCst);
        let sk = sink(&log);
        let inst = new_instance(
            PluginId(9222),
            "cap-detach-wait",
            SWIMBLE_CAP_CAPTURE_CAMERA,
        );
        let (_, a) = start_req(inst.as_host_ptr(), r#"{"kind":"camera"}"#, &sk);
        let (_, b) = start_req(inst.as_host_ptr(), r#"{"kind":"camera"}"#, &sk);
        let da = std::thread::spawn(move || deliver_video(a, 0x10 as *mut c_void, 1, 0));
        while log.video.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        // Swift ended `b` while a callback of it runs: it left the live map
        // but detach must still wait for it.
        let db = std::thread::spawn(move || deliver_video(b, 0x30 as *mut c_void, 3, 0));
        while log.video.load(Ordering::SeqCst) < 2 {
            std::thread::yield_now();
        }
        assert_eq!(end_stream(b, SWIMBLE_OK), SWIMBLE_OK);
        stop_all(inst);
        // Both callbacks finished and both on_ended ran before stop_all
        // returned.
        let lines = log.lines.lock().clone();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines.contains(&format!("ended {SWIMBLE_DETACHED}")));
        assert!(lines.contains(&"ended 0".to_string()));
        let pos = |p: &str| lines.iter().position(|l| l.starts_with(p)).unwrap();
        assert!(pos("video 16") < pos(&format!("ended {SWIMBLE_DETACHED}")));
        assert!(pos("video 48") < pos("ended 0"));
        assert_eq!(da.join().unwrap(), SWIMBLE_OK);
        assert_eq!(db.join().unwrap(), SWIMBLE_OK);
        assert!(ending()
            .lock()
            .values()
            .all(|s| s.plugin_id != inst.plugin_id));
        manager().set_delegate(None);
    }

    #[test]
    fn no_streams_start_once_cleanup_began() {
        let _g = fake_lock();
        let d = with_delegate();
        let log = Log::default();
        let sk = sink(&log);
        let key = "cap-closing";
        let inst = new_instance(PluginId(9223), key, SWIMBLE_CAP_CAPTURE_CAMERA);
        let (s, _) = start_req(inst.as_host_ptr(), r#"{"kind":"camera"}"#, &sk);
        assert_eq!(s, SWIMBLE_OK);
        // The disable sequence ran stop_all; ext::detach has not yet marked
        // the instance detached. A racing start must not register a stream.
        stop_all(inst);
        assert!(!inst.is_detached());
        let _ = mine(&d, key);
        let mut id = 99;
        let s = unsafe {
            (vt().start.unwrap())(
                inst.as_host_ptr(),
                SwimbleStr::new(r#"{"kind":"camera"}"#),
                &sk,
                &mut id,
            )
        };
        assert_eq!(s, SWIMBLE_DETACHED);
        assert_eq!(id, 99);
        assert!(streams_of(key).is_empty());
        assert!(mine(&d, key)
            .iter()
            .all(|c| !c.starts_with("capture_request")));
        // Video and audio refuse too (one gate for all media services).
        let mut surf = 5;
        let vt_video = super::super::video::vtable().unwrap();
        let vinst = new_instance(PluginId(9224), "cap-closing-v", SWIMBLE_CAP_VIDEO);
        super::super::video::end_all(vinst);
        let s = unsafe {
            (vt_video.create_surface.unwrap())(
                vinst.as_host_ptr(),
                -1,
                SwimbleStr::new("{}"),
                &mut surf,
            )
        };
        assert_eq!(s, SWIMBLE_DETACHED);
        assert_eq!(surf, 5);
        manager().set_delegate(None);
    }

    #[test]
    fn copy_sink_reads_only_inside_struct_size() {
        // A sink allocation that ends right after `on_video_frame`: nothing
        // past it may be read (Miri/ASan would flag a whole-struct reference).
        let log = Log::default();
        let full = sink(&log);
        let short_len = offset_of!(SwimbleCaptureSinkV1, on_audio);
        let words = short_len.div_ceil(std::mem::size_of::<usize>());
        let mut buf: Vec<usize> = vec![0; words];
        unsafe {
            std::ptr::copy_nonoverlapping(
                &full as *const SwimbleCaptureSinkV1 as *const u8,
                buf.as_mut_ptr() as *mut u8,
                short_len,
            );
            let p = buf.as_mut_ptr() as *mut SwimbleCaptureSinkV1;
            std::ptr::addr_of_mut!((*p).struct_size).write(short_len as u32);
            let c = copy_sink(p).unwrap();
            assert_eq!(c.user_data, full.user_data);
            assert!(c.on_video_frame.is_some());
            assert!(c.on_audio.is_none() && c.on_ended.is_none());
            assert_eq!(c.struct_size, struct_size_of::<SwimbleCaptureSinkV1>());
        }
    }

    static REENTRANT_ID: AtomicU64 = AtomicU64::new(0);
    unsafe extern "C" fn ending_video(ud: *mut c_void, _pb: *mut c_void, _pts: i64, _f: u32) {
        let log = &*(ud as *const Log);
        let id = REENTRANT_ID.load(Ordering::SeqCst);
        let status = end_stream(id, SWIMBLE_OK);
        log.lines.lock().push(format!("self-end {status}"));
    }

    #[test]
    fn a_sink_ending_its_own_stream_does_not_deadlock() {
        let _g = fake_lock();
        let _d = with_delegate();
        let log = Log::default();
        let sk = SwimbleCaptureSinkV1 {
            on_video_frame: Some(ending_video),
            ..sink(&log)
        };
        let inst = new_instance(PluginId(9230), "cap-self", SWIMBLE_CAP_CAPTURE_CAMERA);
        let (_, id) = start_req(inst.as_host_ptr(), r#"{"kind":"camera"}"#, &sk);
        REENTRANT_ID.store(id, Ordering::SeqCst);
        assert_eq!(deliver_video(id, 0x10 as *mut c_void, 1, 0), SWIMBLE_OK);
        // on_ended is handed off to the end of the running callback.
        assert_eq!(
            log.lines.lock().clone(),
            vec!["self-end 0".to_string(), "ended 0".to_string()]
        );
        manager().set_delegate(None);
    }

    #[test]
    fn short_sinks_and_null_callbacks() {
        let _g = fake_lock();
        let _d = with_delegate();
        let log = Log::default();
        // Only user_data + on_video_frame are inside struct_size.
        let sk = SwimbleCaptureSinkV1 {
            struct_size: offset_of!(SwimbleCaptureSinkV1, on_audio) as u32,
            ..sink(&log)
        };
        let inst = new_instance(PluginId(9240), "cap-short", SWIMBLE_CAP_CAPTURE_AUDIO);
        let (s, id) = start_req(inst.as_host_ptr(), r#"{"kind":"system_audio"}"#, &sk);
        assert_eq!(s, SWIMBLE_OK);
        assert_eq!(deliver_audio(id, &[1.0], 1, 48_000, 0), SWIMBLE_OK);
        assert_eq!(end_stream(id, SWIMBLE_OK), SWIMBLE_OK);
        assert!(log.lines.lock().is_empty());
        manager().set_delegate(None);
    }

    #[test]
    fn devices_and_declared_chips() {
        let _g = fake_lock();
        let d = with_delegate();
        let key = "cap-dev";
        let inst = new_instance(PluginId(9250), key, SWIMBLE_CAP_CAPTURE_SCREEN);
        let host = inst.as_host_ptr();
        assert!(set_devices("{}").is_err());
        assert!(set_devices(r#"[{"id":1}]"#).is_err());
        assert!(set_devices("garbage").is_err());
        set_devices(r#"[{"id":"cam1","kind":"camera","name":"FaceTime HD"}]"#).unwrap();
        let mut b = SwimbleBuf::ZERO;
        assert_eq!(
            unsafe { (vt().list_devices.unwrap())(host, &mut b) },
            SWIMBLE_OK
        );
        let text =
            unsafe { std::str::from_utf8(std::slice::from_raw_parts(b.ptr, b.len)).unwrap() };
        assert_eq!(
            text,
            r#"[{"id":"cam1","kind":"camera","name":"FaceTime HD"}]"#
        );
        unsafe { release_buf(&mut b) };
        let nocap = new_instance(PluginId(9251), "cap-dev-nocap", SWIMBLE_CAP_UI);
        let mut b = SwimbleBuf::ZERO;
        assert_eq!(
            unsafe { (vt().list_devices.unwrap())(nocap.as_host_ptr(), &mut b) },
            SWIMBLE_DENIED
        );
        assert!(b.ptr.is_null());
        set_devices("[]").unwrap();

        let declare = |json: &str, active: bool| unsafe {
            (vt().declare_capture_active.unwrap())(host, SwimbleStr::new(json), active)
        };
        assert_eq!(
            declare(r#"{"id":"cam","kind":"camera"}"#, true),
            SWIMBLE_DENIED
        );
        assert_eq!(declare(r#"{"kind":"screen"}"#, true), SWIMBLE_INVALID_ARG);
        assert_eq!(
            declare(r#"{"id":"","kind":"screen"}"#, true),
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            declare(r#"{"id":"s","kind":"tv"}"#, true),
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            declare(r#"{"id":"s","kind":"screen","label":5}"#, true),
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            declare(r#"{"id":"screen","kind":"screen","label":"Desk"}"#, true),
            SWIMBLE_OK
        );
        assert_eq!(
            declare(r#"{"id":"screen2","kind":"screen"}"#, true),
            SWIMBLE_OK
        );
        assert_eq!(
            declare(r#"{"id":"screen2","kind":"screen"}"#, false),
            SWIMBLE_OK
        );
        assert_eq!(
            mine(&d, key),
            vec![
                format!(
                    r#"set_capture_chip:{key}:{{"id":"screen","kind":"screen","label":"Desk"}}:true"#
                ),
                format!(r#"set_capture_chip:{key}:{{"id":"screen2","kind":"screen"}}:true"#),
                format!(r#"set_capture_chip:{key}:{{"id":"screen2","kind":"screen"}}:false"#),
            ]
        );
        // [Stop] on the chip: Swift reports stream 0.
        capture_ended(key, 0, SWIMBLE_OK).unwrap();
        assert!(capture_ended("nobody", 0, SWIMBLE_OK).is_err());
        assert_eq!(
            declare(r#"{"id":"again","kind":"screen"}"#, true),
            SWIMBLE_OK
        );
        stop_all(inst);
        assert_eq!(
            mine(&d, key),
            vec![
                format!(r#"set_capture_chip:{key}:{{"id":"again","kind":"screen"}}:true"#),
                format!(r#"set_capture_chip:{key}:{{"id":"again","kind":"screen"}}:false"#),
            ]
        );
        manager().set_delegate(None);
    }

    #[test]
    fn events_reach_the_plugin() {
        let _g = fake_lock();
        let m = manager();
        let d = with_delegate();
        let key = "cap-events";
        let plugin = m
            .activate(testing::fake_extension_activation(
                key,
                SWIMBLE_CAP_CAPTURE_CAMERA | SWIMBLE_CAP_CAPTURE_SCREEN,
            ))
            .unwrap();
        let inst = plugin.attachment().unwrap().instance;
        let host = inst.as_host_ptr();
        let log = Log::default();
        let sk = sink(&log);
        let (_, a) = start_req(host, r#"{"kind":"camera"}"#, &sk);
        let (_, b) = start_req(host, r#"{"kind":"screen"}"#, &sk);
        let (_, c) = start_req(host, r#"{"kind":"screen"}"#, &sk);
        assert!(capture_started("other", a, "{}").is_err());
        assert!(capture_started(key, a, "[1]").is_err());
        assert!(capture_ended("other", a, SWIMBLE_OK).is_err());
        capture_started(
            key,
            a,
            r#"{"kind":"camera","label":"FaceTime","width":1280,"height":720,"rate":30}"#,
        )
        .unwrap();
        capture_ended(key, b, SWIMBLE_DENIED).unwrap();
        let declare = unsafe {
            (vt().declare_capture_active.unwrap())(
                host,
                SwimbleStr::new(r#"{"id":"own","kind":"screen"}"#),
                true,
            )
        };
        assert_eq!(declare, SWIMBLE_OK);
        capture_ended(key, 0, SWIMBLE_OK).unwrap();
        plugin_main().call_api(|| ()).unwrap();
        let p = |k: u32| format!("ev:{k}:");
        let evs: Vec<String> = testing::fake_log_take()
            .into_iter()
            .filter(|e| {
                e.starts_with(&p(SWIMBLE_EV_CAPTURE_STARTED))
                    || e.starts_with(&p(SWIMBLE_EV_CAPTURE_ENDED))
            })
            .collect();
        let (st, en) = (SWIMBLE_EV_CAPTURE_STARTED, SWIMBLE_EV_CAPTURE_ENDED);
        assert_eq!(
            evs,
            vec![
                format!(
                    r#"ev:{st}:-1:{a}:0:{{"height":720,"kind":"camera","label":"FaceTime","rate":30,"width":1280}}"#
                ),
                format!(r#"ev:{en}:-1:{b}:{SWIMBLE_DENIED}:{{"reason":"denied"}}"#),
                format!(r#"ev:{en}:-1:0:0:{{"id":"own","reason":"stopped"}}"#),
            ]
        );
        // Detach stops the rest (Swift is told) and on_ended runs for each.
        d.take();
        m.deactivate(plugin.id).unwrap();
        let calls = mine(&d, key);
        assert!(
            calls.contains(&format!("capture_stop:{key}:{a}")),
            "{calls:?}"
        );
        assert!(
            calls.contains(&format!("capture_stop:{key}:{c}")),
            "{calls:?}"
        );
        assert!(streams_of(key).is_empty());
        assert_eq!(
            log.lines.lock().clone(),
            vec![
                format!("ended {SWIMBLE_DENIED}"),
                format!("ended {SWIMBLE_DETACHED}"),
                format!("ended {SWIMBLE_DETACHED}"),
            ]
        );
        assert_eq!(
            deliver_video(a, 0x10 as *mut c_void, 0, 0),
            SWIMBLE_NOT_FOUND
        );
        manager().set_delegate(None);
    }
}
