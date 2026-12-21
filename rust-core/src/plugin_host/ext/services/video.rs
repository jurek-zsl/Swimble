//! `swimble.video` — Host-rendered video surfaces.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_VIDEO`. Surface ids are process-unique `u64`s, never
//!   reused (they start at 1). `create_surface` tells Swift
//!   (`PluginUiDelegate::surface_created`), `update_surface` re-announces the
//!   surface with `surface_created` (same id, new metadata: Swift treats it
//!   as an upsert), `end_surface` → `surface_ended`.
//! * `conn` of `create_surface` is `-1` (not tied to a connection) or a
//!   connection visible to the plugin (else `SWIMBLE_NOT_FOUND`). It is the
//!   `connection` of the surface's `SWIMBLE_EV_SURFACE_VISIBILITY` events.
//! * Frames go through a per-surface **latest-frame-wins slot**: a push
//!   swaps its frame into the slot (dropping an older undisplayed frame) and
//!   then tries to become the surface's presenter with one CAS. The presenter
//!   hands frames to Swift until the slot is empty; a push that loses the CAS
//!   returns at once (the current presenter picks its frame up). Pushers
//!   therefore never wait for each other, and at most one thread calls the
//!   bridge per surface at a time.
//! * `push_pixel_buffer` (macOS only, else `SWIMBLE_UNSUPPORTED`) `CFRetain`s
//!   the CVPixelBuffer into the slot and hands it to Swift through the video
//!   bridge table (`include/swimble_bridge.h`,
//!   [`crate::plugin_host::bridge::video_bridge`]): `present_pixel_buffer`.
//! * `push_i420` copies the planes (tightly packed) into a pooled buffer
//!   before it returns and presents them with `present_i420`, which converts
//!   them into a pooled IOSurface-backed NV12 buffer on the Swift side.
//! * Without an installed bridge (or without the needed bridge function)
//!   both pushes return `SWIMBLE_UNSUPPORTED` on macOS. On other platforms
//!   (tests, no Swift) `push_i420` without a bridge keeps the latest frame in
//!   memory instead ([`latest_i420`]) and returns `SWIMBLE_OK`.
//! * Visibility from Swift → [`surface_visibility`] →
//!   `SWIMBLE_EV_SURFACE_VISIBILITY` (conn / surface / 1 visible /
//!   `{"visible","width","height","scale"}`). [`end_all`] runs on detach.
//!
//! Status codes: `SWIMBLE_INVALID_ARG` (NULL out/plane pointers, bad JSON,
//! zero size, bad rotation, short strides), `SWIMBLE_TOO_LARGE` (dimension
//! above [`MAX_DIMENSION`]), `SWIMBLE_NOT_FOUND` (unknown, ended or foreign
//! surface), `SWIMBLE_DENIED` (no `SWIMBLE_CAP_VIDEO`), `SWIMBLE_UNSUPPORTED`.

use crate::plugin_host::bridge::video_bridge;
use crate::plugin_host::dispatcher::plugin_main;
use crate::plugin_host::ext::abi::{
    swimble_status_t, HostPtr, SwimbleStr, SwimbleVideoV1, SWIMBLE_CAP_VIDEO, SWIMBLE_DETACHED,
    SWIMBLE_EV_SURFACE_VISIBILITY, SWIMBLE_INVALID_ARG, SWIMBLE_NOT_FOUND, SWIMBLE_OK,
    SWIMBLE_SERVICE_VIDEO, SWIMBLE_SERVICE_VIDEO_VERSION, SWIMBLE_TOO_LARGE, SWIMBLE_UNSUPPORTED,
};
use crate::plugin_host::ext::{ffi_status_cap, struct_size_of, HostInstance, OwnedEvent};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, HostError};
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_VIDEO;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_VIDEO_VERSION;

/// Largest accepted frame width/height (8K).
pub const MAX_DIMENSION: u32 = 8192;
/// Largest accepted surface JSON.
const MAX_JSON: usize = 16 * 1024;
/// Pooled I420 buffers per surface.
const POOL_SIZE: usize = 3;

static VTABLE: SwimbleVideoV1 = SwimbleVideoV1 {
    struct_size: struct_size_of::<SwimbleVideoV1>(),
    create_surface: Some(create_surface),
    push_pixel_buffer: Some(push_pixel_buffer),
    push_i420: Some(push_i420),
    update_surface: Some(update_surface),
    end_surface: Some(end_surface),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleVideoV1> {
    Some(&VTABLE)
}

// ---------------------------------------------------------------------------
// CoreFoundation retain/release (macOS only)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod cf {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRetain(cf: *const c_void) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }
    /// # Safety
    /// `p` must be a valid CF object.
    pub unsafe fn retain(p: *mut c_void) {
        CFRetain(p);
    }
    /// # Safety
    /// `p` must be a CF object retained by [`retain`].
    pub unsafe fn release(p: *mut c_void) {
        CFRelease(p);
    }
}

// ---------------------------------------------------------------------------
// Frames and the latest-frame slot
// ---------------------------------------------------------------------------

/// A tightly packed I420 frame (Y `width*height`, then U and V
/// `ceil(w/2)*ceil(h/2)` each).
#[derive(Clone, Debug, PartialEq)]
pub struct I420Frame {
    pub width: u32,
    pub height: u32,
    pub rotation: u32,
    pub pts_us: i64,
    pub data: Vec<u8>,
}

impl I420Frame {
    fn chroma(&self) -> (usize, usize) {
        (
            (self.width as usize).div_ceil(2),
            (self.height as usize).div_ceil(2),
        )
    }
    /// The Y plane.
    pub fn y(&self) -> &[u8] {
        &self.data[..self.width as usize * self.height as usize]
    }
    /// The U plane.
    pub fn u(&self) -> &[u8] {
        let y = self.width as usize * self.height as usize;
        let (cw, ch) = self.chroma();
        &self.data[y..y + cw * ch]
    }
    /// The V plane.
    pub fn v(&self) -> &[u8] {
        let y = self.width as usize * self.height as usize;
        let (cw, ch) = self.chroma();
        &self.data[y + cw * ch..y + 2 * cw * ch]
    }
}

enum Frame {
    /// A CVPixelBufferRef retained by the host (macOS only).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Pixel {
        pb: *mut c_void,
        pts_us: i64,
        flags: u32,
    },
    I420(I420Frame),
}

impl Drop for Frame {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Frame::Pixel { pb, .. } = *self {
            // SAFETY: retained in push_pixel_buffer.
            unsafe { cf::release(pb) };
        }
    }
}

/// Per-surface state shared between pushers.
struct Surface {
    id: u64,
    plugin_id: PluginId,
    plugin_key: String,
    conn: i32,
    json: Mutex<String>,
    ended: AtomicBool,
    pending: AtomicPtr<Frame>,
    presenting: AtomicBool,
    presented: AtomicU64,
    dropped: AtomicU64,
    /// Recycled I420 buffers (bounded, lock-free).
    pool_tx: crossbeam_channel::Sender<Vec<u8>>,
    pool_rx: crossbeam_channel::Receiver<Vec<u8>>,
    /// In-memory presentation target without a bridge (non-macOS).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    latest: Mutex<Option<I420Frame>>,
}

// SAFETY: `pending` owns `Box<Frame>`s whose raw pixel-buffer pointers are
// CF objects usable from any thread; all other fields are Sync.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}

impl Drop for Surface {
    fn drop(&mut self) {
        let p = self.pending.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !p.is_null() {
            // SAFETY: produced by Box::into_raw in `push`.
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

impl Surface {
    /// An empty pooled buffer with room for `len` bytes (not zero-filled:
    /// the caller appends every byte).
    fn take_buffer(&self, len: usize) -> Vec<u8> {
        let mut v = self.pool_rx.try_recv().unwrap_or_default();
        v.clear();
        v.reserve(len);
        v
    }

    fn recycle(&self, mut frame: Frame) {
        if let Frame::I420(f) = &mut frame {
            let _ = self.pool_tx.try_send(std::mem::take(&mut f.data));
        }
    }

    /// Put `frame` into the slot (latest wins) and present if nobody else is.
    fn push(&self, frame: Frame) {
        let new = Box::into_raw(Box::new(frame));
        let old = self.pending.swap(new, Ordering::AcqRel);
        if !old.is_null() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            // SAFETY: produced by Box::into_raw in `push`.
            self.recycle(*unsafe { Box::from_raw(old) });
        }
        self.drain();
    }

    fn drain(&self) {
        loop {
            if self
                .presenting
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return; // The current presenter will take our frame.
            }
            loop {
                let p = self.pending.swap(std::ptr::null_mut(), Ordering::AcqRel);
                if p.is_null() {
                    break;
                }
                // SAFETY: produced by Box::into_raw in `push`.
                let frame = *unsafe { Box::from_raw(p) };
                if !self.ended.load(Ordering::Acquire) {
                    self.present(&frame);
                }
                self.recycle_after_present(frame);
            }
            self.presenting.store(false, Ordering::Release);
            if self.pending.load(Ordering::Acquire).is_null() {
                return;
            }
        }
    }

    fn present(&self, frame: &Frame) {
        let bridge = video_bridge();
        match frame {
            Frame::Pixel { pb, pts_us, flags } => {
                if let Some(f) = bridge.as_ref().and_then(|b| b.present_pixel_buffer) {
                    let ctx = bridge.as_ref().map_or(std::ptr::null_mut(), |b| b.ctx);
                    // SAFETY: Swift's presentation callback; `pb` is retained
                    // for the duration of the call.
                    unsafe { f(ctx, self.id, *pb, *pts_us, *flags) };
                    self.presented.fetch_add(1, Ordering::Relaxed);
                }
            }
            Frame::I420(f) => {
                if let Some(present) = bridge.as_ref().and_then(|b| b.present_i420) {
                    let ctx = bridge.as_ref().map_or(std::ptr::null_mut(), |b| b.ctx);
                    let (cw, _) = f.chroma();
                    // SAFETY: Swift copies the borrowed planes before returning.
                    unsafe {
                        present(
                            ctx,
                            self.id,
                            f.y().as_ptr(),
                            f.u().as_ptr(),
                            f.v().as_ptr(),
                            f.width as i32,
                            cw as i32,
                            cw as i32,
                            f.width,
                            f.height,
                            f.rotation,
                            f.pts_us,
                        )
                    };
                    self.presented.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn recycle_after_present(&self, frame: Frame) {
        let has_bridge = video_bridge().is_some_and(|b| b.present_i420.is_some());
        if let (false, Frame::I420(f)) = (has_bridge, &frame) {
            // In-memory path: keep the latest frame, recycle the previous one.
            let previous = self.latest.lock().replace(f.clone());
            self.presented.fetch_add(1, Ordering::Relaxed);
            if let Some(mut p) = previous {
                let _ = self.pool_tx.try_send(std::mem::take(&mut p.data));
            }
        }
        self.recycle(frame);
    }

    #[cfg(target_os = "macos")]
    fn recycle_after_present(&self, frame: Frame) {
        self.recycle(frame);
    }
}

fn surfaces() -> &'static ArcSwap<HashMap<u64, Arc<Surface>>> {
    static MAP: OnceLock<ArcSwap<HashMap<u64, Arc<Surface>>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

static NEXT_SURFACE: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Detach gate (shared by video, capture and audio)
// ---------------------------------------------------------------------------

/// Instances whose media cleanup has begun (addresses of leaked, never-freed
/// `HostInstance`s, so they are never reused).
fn closing_set() -> &'static Mutex<HashSet<usize>> {
    static SET: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// Mark `inst` as closing: from now on [`register_unless_closing`] refuses
/// it. Called first by `video::end_all`, `capture::stop_all` and
/// `audio::destroy_all`, *before* they snapshot the plugin's entries, so a
/// plugin thread racing the disable sequence (whose service calls still pass
/// `ffi_status` until `ext::detach`) cannot register a surface, stream or
/// source that the cleanup never sees.
pub(crate) fn close_media(inst: &HostInstance) {
    closing_set()
        .lock()
        .insert(inst as *const HostInstance as usize);
}

/// Run `register` (which must only publish host state: no plugin or
/// delegate calls) unless `inst` is closing. The check and the registration
/// happen under the gate's lock, so a concurrent cleanup either sees the new
/// entry in its snapshot or this returns `false` without registering.
pub(crate) fn register_unless_closing(inst: &HostInstance, register: impl FnOnce()) -> bool {
    let set = closing_set().lock();
    if inst.is_detached() || set.contains(&(inst as *const HostInstance as usize)) {
        return false;
    }
    register();
    true
}

/// Lock-free lookup of a live surface owned by `inst`.
fn owned_surface(inst: &HostInstance, id: u64) -> Option<Arc<Surface>> {
    surfaces()
        .load()
        .get(&id)
        .filter(|s| s.plugin_id == inst.plugin_id && !s.ended.load(Ordering::Acquire))
        .cloned()
}

fn remove_surface(id: u64) -> Option<Arc<Surface>> {
    let mut removed = None;
    surfaces().rcu(|map| {
        let mut next = HashMap::clone(map);
        removed = next.remove(&id);
        Arc::new(next)
    });
    removed
}

/// Validate surface JSON: an object with optional `label` (string), `user`
/// (u32), `kind` (camera|screen|other) and `aspect` (positive number).
fn validate_surface_json(json: &str) -> Result<String, swimble_status_t> {
    if json.len() > MAX_JSON {
        return Err(SWIMBLE_TOO_LARGE);
    }
    let v: Value = serde_json::from_str(json).map_err(|_| SWIMBLE_INVALID_ARG)?;
    let obj = v.as_object().ok_or(SWIMBLE_INVALID_ARG)?;
    if obj.get("label").is_some_and(|l| !l.is_string()) {
        return Err(SWIMBLE_INVALID_ARG);
    }
    if obj
        .get("user")
        .is_some_and(|u| u.as_u64().is_none_or(|u| u > u64::from(u32::MAX)))
    {
        return Err(SWIMBLE_INVALID_ARG);
    }
    if let Some(k) = obj.get("kind") {
        if !matches!(k.as_str(), Some("camera" | "screen" | "other")) {
            return Err(SWIMBLE_INVALID_ARG);
        }
    }
    if let Some(a) = obj.get("aspect") {
        if !a.as_f64().is_some_and(|a| a.is_finite() && a > 0.0) {
            return Err(SWIMBLE_INVALID_ARG);
        }
    }
    Ok(v.to_string())
}

fn notify_created(key: String, id: u64, conn: i32, json: String) {
    if let Some(d) = manager().delegate() {
        d.surface_created(key, id, conn, json);
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

unsafe extern "C" fn create_surface(
    host: HostPtr,
    conn: i32,
    json: SwimbleStr,
    out_surface: *mut u64,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_VIDEO, |inst| {
        if out_surface.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(text) = json.as_str() else {
            return SWIMBLE_INVALID_ARG;
        };
        let json = match validate_surface_json(text) {
            Ok(j) => j,
            Err(e) => return e,
        };
        if conn != -1 {
            let Some(plugin) = manager().plugin(inst.plugin_id) else {
                return SWIMBLE_NOT_FOUND;
            };
            if let Err(e) = manager().resolve_connection(&plugin, conn) {
                return e.to_swimble();
            }
        }
        let id = NEXT_SURFACE.fetch_add(1, Ordering::Relaxed);
        let (pool_tx, pool_rx) = crossbeam_channel::bounded(POOL_SIZE);
        let surface = Arc::new(Surface {
            id,
            plugin_id: inst.plugin_id,
            plugin_key: inst.plugin_key.clone(),
            conn,
            json: Mutex::new(json.clone()),
            ended: AtomicBool::new(false),
            pending: AtomicPtr::new(std::ptr::null_mut()),
            presenting: AtomicBool::new(false),
            presented: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            pool_tx,
            pool_rx,
            latest: Mutex::new(None),
        });
        let registered = register_unless_closing(inst, || {
            surfaces().rcu(|map| {
                let mut next = HashMap::clone(map);
                next.insert(id, Arc::clone(&surface));
                Arc::new(next)
            });
        });
        if !registered {
            return SWIMBLE_DETACHED;
        }
        out_surface.write(id);
        notify_created(inst.plugin_key.clone(), id, conn, json);
        // `end_all` may have ended it between registration and the
        // notification above; make sure Swift's last word is "ended".
        if surface.ended.load(Ordering::Acquire) {
            if let Some(d) = manager().delegate() {
                d.surface_ended(inst.plugin_key.clone(), id);
            }
        }
        SWIMBLE_OK
    })
}

unsafe extern "C" fn push_pixel_buffer(
    host: HostPtr,
    surface: u64,
    cvpixelbuffer: *mut c_void,
    pts_us: i64,
    flags: u32,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_VIDEO, |inst| {
        if cvpixelbuffer.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(s) = owned_surface(inst, surface) else {
            return SWIMBLE_NOT_FOUND;
        };
        push_pixel_buffer_impl(&s, cvpixelbuffer, pts_us, flags)
    })
}

#[cfg(target_os = "macos")]
fn push_pixel_buffer_impl(
    s: &Surface,
    pb: *mut c_void,
    pts_us: i64,
    flags: u32,
) -> swimble_status_t {
    if !video_bridge().is_some_and(|b| b.present_pixel_buffer.is_some()) {
        return SWIMBLE_UNSUPPORTED;
    }
    // SAFETY: the caller passes a valid CVPixelBufferRef; released by
    // `Frame::drop`.
    unsafe { cf::retain(pb) };
    s.push(Frame::Pixel { pb, pts_us, flags });
    SWIMBLE_OK
}

#[cfg(not(target_os = "macos"))]
fn push_pixel_buffer_impl(
    _s: &Surface,
    _pb: *mut c_void,
    _pts_us: i64,
    _flags: u32,
) -> swimble_status_t {
    SWIMBLE_UNSUPPORTED
}

/// Append `rows` rows of `width` bytes from a plane with `stride`.
///
/// # Safety
/// `src` must cover `(rows - 1) * stride + width` readable bytes.
unsafe fn copy_plane(dst: &mut Vec<u8>, src: *const u8, stride: usize, width: usize, rows: usize) {
    for r in 0..rows {
        dst.extend_from_slice(std::slice::from_raw_parts(src.add(r * stride), width));
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn push_i420(
    host: HostPtr,
    surface: u64,
    y: *const u8,
    u: *const u8,
    v: *const u8,
    stride_y: i32,
    stride_u: i32,
    stride_v: i32,
    width: u32,
    height: u32,
    rotation: u32,
    pts_us: i64,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_VIDEO, |inst| {
        if y.is_null() || u.is_null() || v.is_null() || width == 0 || height == 0 {
            return SWIMBLE_INVALID_ARG;
        }
        if !matches!(rotation, 0 | 90 | 180 | 270) {
            return SWIMBLE_INVALID_ARG;
        }
        if width > MAX_DIMENSION || height > MAX_DIMENSION {
            return SWIMBLE_TOO_LARGE;
        }
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        if stride_y < 0 || stride_u < 0 || stride_v < 0 {
            return SWIMBLE_INVALID_ARG;
        }
        let (sy, su, sv) = (stride_y as usize, stride_u as usize, stride_v as usize);
        if sy < w || su < cw || sv < cw {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(s) = owned_surface(inst, surface) else {
            return SWIMBLE_NOT_FOUND;
        };
        #[cfg(target_os = "macos")]
        if !video_bridge().is_some_and(|b| b.present_i420.is_some()) {
            return SWIMBLE_UNSUPPORTED;
        }
        let mut data = s.take_buffer(w * h + 2 * cw * ch);
        copy_plane(&mut data, y, sy, w, h);
        copy_plane(&mut data, u, su, cw, ch);
        copy_plane(&mut data, v, sv, cw, ch);
        s.push(Frame::I420(I420Frame {
            width,
            height,
            rotation,
            pts_us,
            data,
        }));
        SWIMBLE_OK
    })
}

unsafe extern "C" fn update_surface(
    host: HostPtr,
    surface: u64,
    json: SwimbleStr,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_VIDEO, |inst| {
        let Some(text) = json.as_str() else {
            return SWIMBLE_INVALID_ARG;
        };
        let json = match validate_surface_json(text) {
            Ok(j) => j,
            Err(e) => return e,
        };
        let Some(s) = owned_surface(inst, surface) else {
            return SWIMBLE_NOT_FOUND;
        };
        *s.json.lock() = json.clone();
        notify_created(s.plugin_key.clone(), s.id, s.conn, json);
        SWIMBLE_OK
    })
}

unsafe extern "C" fn end_surface(host: HostPtr, surface: u64) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_VIDEO, |inst| {
        if owned_surface(inst, surface).is_none() {
            return SWIMBLE_NOT_FOUND;
        }
        if end(surface) {
            SWIMBLE_OK
        } else {
            SWIMBLE_NOT_FOUND
        }
    })
}

/// End `id` (exactly once): mark it, forget it, tell Swift.
fn end(id: u64) -> bool {
    let Some(s) = remove_surface(id) else {
        return false;
    };
    if s.ended.swap(true, Ordering::AcqRel) {
        return false;
    }
    if let Some(d) = manager().delegate() {
        d.surface_ended(s.plugin_key.clone(), id);
    }
    true
}

// ---------------------------------------------------------------------------
// Host-side hooks
// ---------------------------------------------------------------------------

/// Swift reports a surface's visibility/size → `SWIMBLE_EV_SURFACE_VISIBILITY`
/// for the owning plugin (delivered on plugin-main).
pub fn surface_visibility(
    plugin_key: &str,
    surface: u64,
    visible: bool,
    width: u32,
    height: u32,
    scale: f64,
) -> Result<(), HostError> {
    let s = surfaces()
        .load()
        .get(&surface)
        .filter(|s| s.plugin_key == plugin_key && !s.ended.load(Ordering::Acquire))
        .cloned()
        .ok_or_else(|| HostError::NotFound(format!("surface {surface}")))?;
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let ev = OwnedEvent::new(
        SWIMBLE_EV_SURFACE_VISIBILITY,
        s.conn,
        surface,
        i64::from(visible),
        serde_json::json!({
            "visible": visible,
            "width": width,
            "height": height,
            "scale": scale,
        })
        .to_string(),
    );
    post_to_plugin(s.plugin_id, ev)
}

/// Deliver `ev` to plugin `id` on plugin-main (dropped if it is gone or no
/// longer attached by then).
pub(crate) fn post_to_plugin(id: PluginId, ev: OwnedEvent) -> Result<(), HostError> {
    plugin_main()
        .post(move || {
            if let Some(att) = manager().plugin(id).and_then(|p| p.attachment()) {
                att.deliver(&ev.as_abi());
            }
        })
        .map_err(|_| HostError::Internal("plugin-main stopped".into()))
}

/// End every surface of a plugin (detach).
pub fn end_all(instance: &HostInstance) {
    close_media(instance);
    let ids: Vec<u64> = surfaces()
        .load()
        .values()
        .filter(|s| s.plugin_id == instance.plugin_id)
        .map(|s| s.id)
        .collect();
    for id in ids {
        end(id);
    }
}

/// Live surface ids of a plugin (diagnostics/tests).
pub fn surfaces_of(plugin_key: &str) -> Vec<u64> {
    let mut v: Vec<u64> = surfaces()
        .load()
        .values()
        .filter(|s| s.plugin_key == plugin_key)
        .map(|s| s.id)
        .collect();
    v.sort_unstable();
    v
}

/// `(presented, dropped)` frame counters of a surface.
pub fn frame_stats(surface: u64) -> Option<(u64, u64)> {
    surfaces().load().get(&surface).map(|s| {
        (
            s.presented.load(Ordering::Relaxed),
            s.dropped.load(Ordering::Relaxed),
        )
    })
}

/// The latest I420 frame kept by the in-memory path (no bridge installed,
/// non-macOS only).
#[cfg(not(target_os = "macos"))]
pub fn latest_i420(surface: u64) -> Option<I420Frame> {
    surfaces()
        .load()
        .get(&surface)
        .and_then(|s| s.latest.lock().clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::bridge::{swimble_bridge_install, SwimbleVideoBridgeV1};
    use crate::plugin_host::connections::HostConnection;
    use crate::plugin_host::ext::abi::*;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::testing::{self, fake_lock, FakeConnection, RecordingDelegate};

    fn vt() -> &'static SwimbleVideoV1 {
        vtable().unwrap()
    }

    fn create(host: HostPtr, conn: i32, json: &str) -> (i32, u64) {
        let mut id = 0;
        let s =
            unsafe { (vt().create_surface.unwrap())(host, conn, SwimbleStr::new(json), &mut id) };
        (s, id)
    }

    struct Planes {
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
        sy: i32,
        sc: i32,
    }

    /// A `w`×`h` frame with padded strides; pixel values encode position.
    fn planes(w: usize, h: usize, pad: usize, seed: u8) -> Planes {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let (sy, sc) = (w + pad, cw + pad);
        let mut y = vec![0xEE; sy * h];
        let mut u = vec![0xEE; sc * ch];
        let mut v = vec![0xEE; sc * ch];
        for r in 0..h {
            for c in 0..w {
                y[r * sy + c] = seed.wrapping_add((r * w + c) as u8);
            }
        }
        for r in 0..ch {
            for c in 0..cw {
                u[r * sc + c] = seed.wrapping_add((100 + r * cw + c) as u8);
                v[r * sc + c] = seed.wrapping_add((200 + r * cw + c) as u8);
            }
        }
        Planes {
            y,
            u,
            v,
            sy: sy as i32,
            sc: sc as i32,
        }
    }

    fn push(host: HostPtr, id: u64, p: &Planes, w: u32, h: u32, rot: u32, pts: i64) -> i32 {
        unsafe {
            (vt().push_i420.unwrap())(
                host,
                id,
                p.y.as_ptr(),
                p.u.as_ptr(),
                p.v.as_ptr(),
                p.sy,
                p.sc,
                p.sc,
                w,
                h,
                rot,
                pts,
            )
        }
    }

    #[test]
    fn vtable_is_offered() {
        let (_, ver) = super::super::lookup(NAME, 1).expect("offered");
        assert_eq!(ver, 1);
        assert_eq!(
            vt().struct_size as usize,
            std::mem::size_of::<SwimbleVideoV1>()
        );
    }

    #[test]
    fn json_validation() {
        assert!(
            validate_surface_json(r#"{"label":"Cam","kind":"camera","aspect":1.5,"user":3}"#)
                .is_ok()
        );
        assert!(validate_surface_json("{}").is_ok());
        for bad in [
            "",
            "[]",
            "nope",
            r#"{"label":3}"#,
            r#"{"kind":"tv"}"#,
            r#"{"aspect":0}"#,
            r#"{"aspect":-1}"#,
            r#"{"user":-1}"#,
            r#"{"user":"x"}"#,
            r#"{"user":99999999999}"#,
        ] {
            assert_eq!(
                validate_surface_json(bad),
                Err(SWIMBLE_INVALID_ARG),
                "{bad}"
            );
        }
        let big = format!(r#"{{"label":"{}"}}"#, "x".repeat(MAX_JSON));
        assert_eq!(validate_surface_json(&big), Err(SWIMBLE_TOO_LARGE));
    }

    #[test]
    fn capability_and_argument_errors() {
        let _g = fake_lock();
        let inst = new_instance(PluginId(9100), "video-nocap", SWIMBLE_CAP_UI);
        let host = inst.as_host_ptr();
        assert_eq!(create(host, -1, "{}").0, SWIMBLE_DENIED);
        assert_eq!(create(std::ptr::null(), -1, "{}").0, SWIMBLE_INVALID_ARG);

        let inst = new_instance(PluginId(9101), "video-args", SWIMBLE_CAP_VIDEO);
        let host = inst.as_host_ptr();
        let status = unsafe {
            (vt().create_surface.unwrap())(host, -1, SwimbleStr::new("{}"), std::ptr::null_mut())
        };
        assert_eq!(status, SWIMBLE_INVALID_ARG);
        assert_eq!(create(host, -1, "not json").0, SWIMBLE_INVALID_ARG);
        let bad_str = SwimbleStr {
            ptr: std::ptr::null(),
            len: 4,
        };
        let mut id = 0;
        assert_eq!(
            unsafe { (vt().create_surface.unwrap())(host, -1, bad_str, &mut id) },
            SWIMBLE_INVALID_ARG
        );
        // Connection ids must be visible to the plugin (it is not even loaded).
        assert_eq!(create(host, 12345, "{}").0, SWIMBLE_NOT_FOUND);

        let (s, id) = create(host, -1, r#"{"label":"x"}"#);
        assert_eq!(s, SWIMBLE_OK);
        let p = planes(4, 4, 0, 0);
        assert_eq!(push(host, id, &p, 4, 4, 45, 0), SWIMBLE_INVALID_ARG);
        assert_eq!(push(host, id, &p, 0, 4, 0, 0), SWIMBLE_INVALID_ARG);
        assert_eq!(
            push(host, id, &p, MAX_DIMENSION + 1, 4, 0, 0),
            SWIMBLE_TOO_LARGE
        );
        // Strides shorter than the width.
        assert_eq!(push(host, id, &p, 8, 2, 0, 0), SWIMBLE_INVALID_ARG);
        let null = unsafe {
            (vt().push_i420.unwrap())(
                host,
                id,
                std::ptr::null(),
                p.u.as_ptr(),
                p.v.as_ptr(),
                4,
                2,
                2,
                4,
                4,
                0,
                0,
            )
        };
        assert_eq!(null, SWIMBLE_INVALID_ARG);
        let neg = unsafe {
            (vt().push_i420.unwrap())(
                host,
                id,
                p.y.as_ptr(),
                p.u.as_ptr(),
                p.v.as_ptr(),
                -4,
                2,
                2,
                4,
                4,
                0,
                0,
            )
        };
        assert_eq!(neg, SWIMBLE_INVALID_ARG);
        assert_eq!(push(host, id + 100_000, &p, 4, 4, 0, 0), SWIMBLE_NOT_FOUND);
        let pb = unsafe { (vt().push_pixel_buffer.unwrap())(host, id, std::ptr::null_mut(), 0, 0) };
        assert_eq!(pb, SWIMBLE_INVALID_ARG);
        #[cfg(not(target_os = "macos"))]
        {
            let mut dummy = 0u8;
            let pb = unsafe {
                (vt().push_pixel_buffer.unwrap())(host, id, (&mut dummy as *mut u8).cast(), 0, 0)
            };
            assert_eq!(pb, SWIMBLE_UNSUPPORTED);
        }
        // Other plugins cannot touch the surface.
        let other = new_instance(PluginId(9102), "video-other", SWIMBLE_CAP_VIDEO);
        assert_eq!(
            push(other.as_host_ptr(), id, &p, 4, 4, 0, 0),
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt().end_surface.unwrap())(other.as_host_ptr(), id) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt().update_surface.unwrap())(host, id, SwimbleStr::new(r#"{"kind":"x"}"#)) },
            SWIMBLE_INVALID_ARG
        );
        end_all(inst);
        assert!(surfaces_of("video-args").is_empty());
    }

    #[test]
    fn lifecycle_notifies_swift_and_ids_are_never_reused() {
        let _g = fake_lock();
        let d = RecordingDelegate::new();
        manager().set_delegate(Some(d.clone()));
        let inst = new_instance(PluginId(9110), "video-life", SWIMBLE_CAP_VIDEO);
        let host = inst.as_host_ptr();
        let (s, a) = create(host, -1, r#"{"label":"Cam","kind":"camera"}"#);
        assert_eq!(s, SWIMBLE_OK);
        let (_, b) = create(host, -1, "{}");
        assert!(b > a && a > 0);
        assert_eq!(surfaces_of("video-life"), vec![a, b]);
        assert_eq!(
            unsafe {
                (vt().update_surface.unwrap())(
                    host,
                    a,
                    SwimbleStr::new(r#"{"label":"Screen","kind":"screen"}"#),
                )
            },
            SWIMBLE_OK
        );
        assert_eq!(unsafe { (vt().end_surface.unwrap())(host, a) }, SWIMBLE_OK);
        assert_eq!(
            unsafe { (vt().end_surface.unwrap())(host, a) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt().update_surface.unwrap())(host, a, SwimbleStr::new("{}")) },
            SWIMBLE_NOT_FOUND
        );
        end_all(inst);
        // Once cleanup began the instance cannot create surfaces any more
        // (a plugin thread racing the disable sequence).
        assert_eq!(create(host, -1, "{}").0, SWIMBLE_DETACHED);
        // The re-enabled plugin gets a fresh instance and fresh ids.
        let again = new_instance(PluginId(9111), "video-life", SWIMBLE_CAP_VIDEO);
        let (_, c) = create(again.as_host_ptr(), -1, "{}");
        assert!(c > b);
        end_all(again);
        let calls: Vec<String> = d
            .take()
            .into_iter()
            .filter(|c| c.contains(":video-life:"))
            .collect();
        assert_eq!(
            calls,
            vec![
                format!(r#"surface_created:video-life:{a}:-1:{{"kind":"camera","label":"Cam"}}"#),
                format!("surface_created:video-life:{b}:-1:{{}}"),
                format!(
                    r#"surface_created:video-life:{a}:-1:{{"kind":"screen","label":"Screen"}}"#
                ),
                format!("surface_ended:video-life:{a}"),
                format!("surface_ended:video-life:{b}"),
                format!("surface_created:video-life:{c}:-1:{{}}"),
                format!("surface_ended:video-life:{c}"),
            ]
        );
        // Detached plugins get SWIMBLE_DETACHED.
        let att_inst = new_instance(PluginId(9111), "video-det", SWIMBLE_CAP_VIDEO);
        let (_, id) = create(att_inst.as_host_ptr(), -1, "{}");
        end_all(att_inst);
        assert_eq!(
            push(att_inst.as_host_ptr(), id, &planes(2, 2, 0, 0), 2, 2, 0, 0),
            SWIMBLE_NOT_FOUND
        );
        manager().set_delegate(None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn i420_in_memory_path_copies_planes_tightly() {
        let _g = fake_lock();
        assert_eq!(
            unsafe { swimble_bridge_install(std::ptr::null()) },
            SWIMBLE_OK
        );
        let inst = new_instance(PluginId(9120), "video-mem", SWIMBLE_CAP_VIDEO);
        let host = inst.as_host_ptr();
        let (_, id) = create(host, -1, "{}");
        // Odd size and padded strides.
        let p = planes(5, 3, 7, 1);
        assert_eq!(push(host, id, &p, 5, 3, 90, 1234), SWIMBLE_OK);
        let f = latest_i420(id).expect("frame kept");
        assert_eq!((f.width, f.height, f.rotation, f.pts_us), (5, 3, 90, 1234));
        assert_eq!(f.data.len(), 15 + 2 * 3 * 2);
        for r in 0..3 {
            for c in 0..5 {
                assert_eq!(f.y()[r * 5 + c], p.y[r * p.sy as usize + c]);
            }
        }
        for r in 0..2 {
            for c in 0..3 {
                assert_eq!(f.u()[r * 3 + c], p.u[r * p.sc as usize + c]);
                assert_eq!(f.v()[r * 3 + c], p.v[r * p.sc as usize + c]);
            }
        }
        // Planes are copied before return: mutating the source changes nothing.
        let mut p2 = planes(5, 3, 7, 50);
        assert_eq!(push(host, id, &p2, 5, 3, 0, 2), SWIMBLE_OK);
        p2.y.fill(0);
        let f2 = latest_i420(id).unwrap();
        assert_eq!(f2.pts_us, 2);
        assert_eq!(f2.y()[0], 50);
        assert_eq!(frame_stats(id), Some((2, 0)));
        end_all(inst);
        assert!(latest_i420(id).is_none());
    }

    type Frames = Vec<(u64, u32, u32, u32, i64, Vec<u8>)>;
    static BRIDGE_FRAMES: Mutex<Frames> = Mutex::new(Vec::new());

    unsafe extern "C" fn fake_present_i420(
        ctx: *mut c_void,
        surface: u64,
        y: *const u8,
        u: *const u8,
        v: *const u8,
        sy: i32,
        su: i32,
        sv: i32,
        w: u32,
        h: u32,
        rot: u32,
        pts: i64,
    ) {
        assert_eq!(ctx as usize, 0xC7C7);
        let (cw, ch) = ((w as usize).div_ceil(2), (h as usize).div_ceil(2));
        assert_eq!(
            (sy as usize, su as usize, sv as usize),
            (w as usize, cw, cw)
        );
        let mut all = std::slice::from_raw_parts(y, w as usize * h as usize).to_vec();
        all.extend_from_slice(std::slice::from_raw_parts(u, cw * ch));
        all.extend_from_slice(std::slice::from_raw_parts(v, cw * ch));
        BRIDGE_FRAMES.lock().push((surface, w, h, rot, pts, all));
    }

    #[test]
    fn i420_goes_through_the_installed_bridge() {
        let _g = fake_lock();
        let table = SwimbleVideoBridgeV1 {
            struct_size: struct_size_of::<SwimbleVideoBridgeV1>(),
            ctx: 0xC7C7 as *mut c_void,
            present_pixel_buffer: None,
            present_i420: Some(fake_present_i420),
        };
        assert_eq!(unsafe { swimble_bridge_install(&table) }, SWIMBLE_OK);
        BRIDGE_FRAMES.lock().clear();
        let inst = new_instance(PluginId(9130), "video-bridge", SWIMBLE_CAP_VIDEO);
        let host = inst.as_host_ptr();
        let (_, id) = create(host, -1, "{}");
        let p = planes(4, 2, 3, 9);
        assert_eq!(push(host, id, &p, 4, 2, 180, 77), SWIMBLE_OK);
        assert_eq!(push(host, id, &p, 4, 2, 0, 78), SWIMBLE_OK);
        {
            let frames = BRIDGE_FRAMES.lock();
            assert_eq!(frames.len(), 2);
            let (s, w, h, rot, pts, data) = &frames[0];
            assert_eq!((*s, *w, *h, *rot, *pts), (id, 4, 2, 180, 77));
            assert_eq!(&data[..4], &p.y[..4]);
            assert_eq!(&data[4..8], &p.y[7..11]);
            assert_eq!(&data[8..10], &p.u[..2]);
            assert_eq!(&data[10..12], &p.v[..2]);
        }
        // Without a pixel-buffer function the push is unsupported.
        let mut dummy = 0u8;
        let pb = unsafe {
            (vt().push_pixel_buffer.unwrap())(host, id, (&mut dummy as *mut u8).cast(), 0, 0)
        };
        assert_eq!(pb, SWIMBLE_UNSUPPORTED);
        // Ended surfaces are never presented again.
        end_all(inst);
        assert_eq!(push(host, id, &p, 4, 2, 0, 79), SWIMBLE_NOT_FOUND);
        assert_eq!(BRIDGE_FRAMES.lock().len(), 2);
        assert_eq!(
            unsafe { swimble_bridge_install(std::ptr::null()) },
            SWIMBLE_OK
        );
        #[cfg(target_os = "macos")]
        {
            // `end_all` closed the first instance: it cannot create surfaces.
            let inst = new_instance(PluginId(9131), "video-no-bridge", SWIMBLE_CAP_VIDEO);
            let host = inst.as_host_ptr();
            let (_, id) = create(host, -1, "{}");
            assert_eq!(push(host, id, &p, 4, 2, 0, 1), SWIMBLE_UNSUPPORTED);
            end_all(inst);
        }
    }

    #[test]
    fn slot_keeps_only_the_latest_frame_while_presenting() {
        let _g = fake_lock();
        // Simulate a presenter in progress: frames pushed meanwhile replace
        // each other and only the newest is presented afterwards.
        let inst = new_instance(PluginId(9140), "video-slot", SWIMBLE_CAP_VIDEO);
        let host = inst.as_host_ptr();
        let (_, id) = create(host, -1, "{}");
        let s = owned_surface(inst, id).unwrap();
        s.presenting.store(true, Ordering::Release);
        let frame = |pts| {
            Frame::I420(I420Frame {
                width: 2,
                height: 2,
                rotation: 0,
                pts_us: pts,
                data: vec![0; 6],
            })
        };
        s.push(frame(1));
        s.push(frame(2));
        s.push(frame(3));
        assert_eq!(s.dropped.load(Ordering::Relaxed), 2);
        let p = s.pending.load(Ordering::Acquire);
        assert!(!p.is_null());
        match unsafe { &*p } {
            Frame::I420(f) => assert_eq!(f.pts_us, 3),
            Frame::Pixel { .. } => unreachable!(),
        }
        // The "presenter" finishes and drains what is pending.
        s.presenting.store(false, Ordering::Release);
        s.drain();
        assert!(s.pending.load(Ordering::Acquire).is_null());
        assert!(!s.presenting.load(Ordering::Acquire));
        // Recycled buffers end up in the bounded pool.
        assert!(s.pool_rx.len() <= POOL_SIZE && !s.pool_rx.is_empty());
        drop(s);
        end_all(inst);
    }

    #[test]
    fn concurrent_pushers_never_block_and_all_frames_are_accounted() {
        let _g = fake_lock();
        static CALLS: AtomicU64 = AtomicU64::new(0);
        static BUSY: AtomicBool = AtomicBool::new(false);
        unsafe extern "C" fn counting(
            _: *mut c_void,
            _: u64,
            _: *const u8,
            _: *const u8,
            _: *const u8,
            _: i32,
            _: i32,
            _: i32,
            _: u32,
            _: u32,
            _: u32,
            _: i64,
        ) {
            // At most one presenter per surface at a time.
            assert!(!BUSY.swap(true, Ordering::SeqCst));
            CALLS.fetch_add(1, Ordering::SeqCst);
            std::thread::yield_now();
            BUSY.store(false, Ordering::SeqCst);
        }
        let table = SwimbleVideoBridgeV1 {
            struct_size: struct_size_of::<SwimbleVideoBridgeV1>(),
            ctx: std::ptr::null_mut(),
            present_pixel_buffer: None,
            present_i420: Some(counting),
        };
        assert_eq!(unsafe { swimble_bridge_install(&table) }, SWIMBLE_OK);
        let inst = new_instance(PluginId(9150), "video-conc", SWIMBLE_CAP_VIDEO);
        let host = inst.as_host_ptr() as usize;
        let (_, id) = create(host as HostPtr, -1, "{}");
        let threads: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    let p = planes(16, 16, 0, t as u8);
                    for i in 0..200 {
                        assert_eq!(push(host as HostPtr, id, &p, 16, 16, 0, i), SWIMBLE_OK);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let s = owned_surface(inst, id).unwrap();
        assert!(s.pending.load(Ordering::Acquire).is_null());
        let (presented, dropped) = frame_stats(id).unwrap();
        // Every frame was either handed on or replaced by a newer one.
        assert_eq!(presented + dropped, 800);
        assert_eq!(presented, CALLS.load(Ordering::SeqCst));
        drop(s);
        end_all(inst);
        assert_eq!(
            unsafe { swimble_bridge_install(std::ptr::null()) },
            SWIMBLE_OK
        );
    }

    #[test]
    fn visibility_reaches_the_plugin() {
        let _g = fake_lock();
        let m = manager();
        let fc = FakeConnection::new();
        fc.update(|s| s.synchronized = true);
        let dynconn: Arc<dyn HostConnection> = fc.clone();
        let cid = m.connections.register(&dynconn, 1);
        let key = "video-vis";
        let plugin = m
            .activate(testing::fake_extension_activation(key, SWIMBLE_CAP_VIDEO))
            .unwrap();
        if plugin.binding().bound() != Some(cid) {
            m.bind_to_connection(key, cid).unwrap();
        }
        plugin_main().call_api(|| ()).unwrap();
        let inst = plugin.attachment().unwrap().instance;
        let host = inst.as_host_ptr();
        let (s, id) = create(host, cid.raw(), r#"{"kind":"screen"}"#);
        assert_eq!(s, SWIMBLE_OK);
        assert_eq!(create(host, cid.raw() + 777, "{}").0, SWIMBLE_NOT_FOUND);
        testing::fake_log_take();
        surface_visibility(key, id, true, 640, 360, 2.0).unwrap();
        surface_visibility(key, id, false, 0, 0, f64::NAN).unwrap();
        assert!(surface_visibility("someone-else", id, true, 1, 1, 1.0).is_err());
        assert!(surface_visibility(key, id + 99_999, true, 1, 1, 1.0).is_err());
        plugin_main().call_api(|| ()).unwrap();
        let prefix = format!("ev:{SWIMBLE_EV_SURFACE_VISIBILITY}:");
        let evs: Vec<String> = testing::fake_log_take()
            .into_iter()
            .filter(|e| e.starts_with(&prefix))
            .collect();
        assert_eq!(
            evs,
            vec![
                format!(
                    r#"{prefix}{}:{id}:1:{{"height":360,"scale":2.0,"visible":true,"width":640}}"#,
                    cid.raw()
                ),
                format!(
                    r#"{prefix}{}:{id}:0:{{"height":0,"scale":1.0,"visible":false,"width":0}}"#,
                    cid.raw()
                ),
            ]
        );
        m.deactivate(plugin.id).unwrap();
        assert!(surfaces_of(key).is_empty());
        assert!(surface_visibility(key, id, true, 1, 1, 1.0).is_err());
        m.connections.retire(cid);
    }
}
