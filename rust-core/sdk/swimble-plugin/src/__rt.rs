//! Runtime behind [`crate::export_swimble_plugin!`]. Not a public API.
//!
//! One plugin per `cdylib`, so the non-generic state below (API table,
//! plugin id, attached host) is per plugin. Only the plugin instance is
//! generic and lives in a static the macro emits in the plugin crate.

use crate::events::{self, FilterVerdict, Parsed};
use crate::host::Host;
use crate::mumble::TalkingState;
use crate::plugin::{Context, SwimblePlugin};
use crate::sys::{self, MumbleStringWrapper, MumbleVersion};
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Plugin API version every SDK plugin requests (`mumble_getAPIVersion`).
pub const API_VERSION: MumbleVersion = MumbleVersion::new(1, 2, 0);
/// `mumble_getPluginFunctionsVersion` (MumblePlugin.h's default: 1.1.0).
pub const PLUGIN_FUNCTIONS_VERSION: MumbleVersion = MumbleVersion::new(1, 1, 0);

/// A copy of the API table the host registered.
#[derive(Clone, Copy)]
#[allow(dead_code)] // V10 is only built for API-1.0 hosts.
pub(crate) enum ApiTable {
    V10(sys::MumbleAPI_v_1_0_x),
    V12(sys::MumbleAPI_v_1_2_x),
}

static API: Mutex<Option<ApiTable>> = Mutex::new(None);
static PLUGIN_ID: AtomicU32 = AtomicU32::new(u32::MAX);
static HOST: AtomicPtr<sys::SwimbleHostV1> = AtomicPtr::new(std::ptr::null_mut());
static MUMBLE_INFO: Mutex<Option<(MumbleVersion, MumbleVersion, MumbleVersion)>> = Mutex::new(None);
static NAME: Mutex<&'static str> = Mutex::new("swimble-plugin");
static CTX: Context = Context::new();

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn api_table() -> Option<ApiTable> {
    *lock(&API)
}

pub(crate) fn plugin_id() -> u32 {
    PLUGIN_ID.load(Ordering::Acquire)
}

pub(crate) fn host() -> Option<Host> {
    let p = HOST.load(Ordering::Acquire);
    // SAFETY: only ever set to the table passed to swimble_plugin_attach.
    (!p.is_null()).then(|| unsafe { Host::from_raw(p) })
}

pub(crate) fn mumble_info() -> Option<(MumbleVersion, MumbleVersion, MumbleVersion)> {
    *lock(&MUMBLE_INFO)
}

pub(crate) fn plugin_name() -> &'static str {
    *lock(&NAME)
}

/// Run `f`, turning a panic into `fallback` (never unwinds into the host).
pub fn guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        eprintln!("[{}] panic in a plugin callback (ignored)", plugin_name());
        fallback
    })
}

type Job<P> = Box<dyn FnOnce(&mut P, &Context) + Send>;

thread_local! {
    /// > 0 while this thread runs a plugin method.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct DepthGuard;

impl DepthGuard {
    fn enter() -> DepthGuard {
        DEPTH.with(|d| d.set(d.get() + 1));
        DepthGuard
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

fn reentrant() -> bool {
    DEPTH.with(|d| d.get() > 0)
}

/// The plugin instance plus events that arrived re-entrantly.
pub struct Runtime<P> {
    cell: Mutex<Option<P>>,
    deferred: Mutex<Vec<Job<P>>>,
}

impl<P: SwimblePlugin> Runtime<P> {
    /// An empty runtime (no instance until `mumble_init`).
    pub const fn new() -> Self {
        Runtime {
            cell: Mutex::new(None),
            deferred: Mutex::new(Vec::new()),
        }
    }

    /// Run `f` on the instance (`fallback` when there is none). A call that
    /// arrives while this thread is already inside a plugin method (the host
    /// called back re-entrantly) cannot borrow the instance and returns
    /// `fallback`; events use [`Runtime::post`] instead, which defers them.
    /// A panic in `f` (or in a deferred job) is caught per call and turns into
    /// `fallback`, so the queue still drains and the caller returns normally.
    fn with<R>(&self, fallback: R, f: impl FnOnce(&mut P, &Context) -> R) -> R {
        if reentrant() {
            return fallback;
        }
        let _depth = DepthGuard::enter();
        let mut cell = lock(&self.cell);
        let r = match cell.as_mut() {
            Some(p) => guard(fallback, || f(p, &CTX)),
            None => fallback,
        };
        self.drain(&mut cell);
        r
    }

    fn drain(&self, cell: &mut Option<P>) {
        loop {
            let jobs = std::mem::take(&mut *lock(&self.deferred));
            if jobs.is_empty() {
                return;
            }
            for job in jobs {
                if let Some(p) = cell.as_mut() {
                    guard((), || job(p, &CTX));
                }
            }
        }
    }

    /// Run a job now, or after the current plugin method if re-entrant.
    fn post(&self, job: Job<P>) {
        if reentrant() {
            lock(&self.deferred).push(job);
        } else {
            self.with((), job);
        }
    }
}

impl<P: SwimblePlugin> Default for Runtime<P> {
    fn default() -> Self {
        Self::new()
    }
}

fn wrap(s: &'static str) -> MumbleStringWrapper {
    MumbleStringWrapper {
        data: s.as_ptr().cast(),
        size: s.len(),
        needsReleasing: false,
    }
}

fn opt_channel(c: sys::mumble_channelid_t) -> Option<sys::mumble_channelid_t> {
    (c >= 0).then_some(c)
}

// ---------------------------------------------------------------------------
// Exports (called from the functions export_swimble_plugin! emits)
// ---------------------------------------------------------------------------

#[allow(missing_docs)]
pub mod exports {
    use super::*;

    pub fn init<P: SwimblePlugin>(rt: &Runtime<P>, id: sys::mumble_plugin_id_t) -> i32 {
        guard(sys::ErrorCode::GENERIC_ERROR, || {
            *lock(&NAME) = P::name();
            PLUGIN_ID.store(id, Ordering::Release);
            if reentrant() {
                return sys::ErrorCode::GENERIC_ERROR;
            }
            let _depth = DepthGuard::enter();
            let mut cell = lock(&rt.cell);
            if let Some(mut old) = cell.take() {
                // Defensive: a host that skipped mumble_shutdown.
                old.on_shutdown(&CTX);
            }
            match P::on_init(&CTX) {
                Ok(p) => {
                    *cell = Some(p);
                    rt.drain(&mut cell);
                    sys::ErrorCode::OK
                }
                Err(e) if e.0 == sys::ErrorCode::OK => sys::ErrorCode::GENERIC_ERROR,
                Err(e) => e.0,
            }
        })
    }

    pub fn shutdown<P: SwimblePlugin>(rt: &Runtime<P>) {
        guard((), || {
            if reentrant() {
                return;
            }
            let _depth = DepthGuard::enter();
            let mut cell = lock(&rt.cell);
            if let Some(mut p) = cell.take() {
                p.on_shutdown(&CTX);
            }
            lock(&rt.deferred).clear();
        })
    }

    pub fn get_name<P: SwimblePlugin>() -> MumbleStringWrapper {
        guard(wrap(""), || wrap(P::name()))
    }

    pub fn get_author<P: SwimblePlugin>() -> MumbleStringWrapper {
        guard(wrap(""), || wrap(P::author()))
    }

    pub fn get_description<P: SwimblePlugin>() -> MumbleStringWrapper {
        guard(wrap(""), || wrap(P::description()))
    }

    pub fn get_version<P: SwimblePlugin>() -> MumbleVersion {
        guard(MumbleVersion::new(0, 0, 0), P::version)
    }

    pub fn get_features<P: SwimblePlugin>() -> u32 {
        guard(sys::Feature::NONE, P::features)
    }

    pub fn deactivate_features<P: SwimblePlugin>(rt: &Runtime<P>, features: u32) -> u32 {
        guard(features, || {
            let fallback = features & P::features();
            rt.with(fallback, |p, ctx| p.deactivate_features(ctx, features))
        })
    }

    pub fn get_api_version() -> MumbleVersion {
        API_VERSION
    }

    pub fn get_plugin_functions_version() -> MumbleVersion {
        PLUGIN_FUNCTIONS_VERSION
    }

    /// # Safety
    /// `api` must point to the API table for [`API_VERSION`].
    pub unsafe fn register_api_functions(api: *mut c_void) {
        guard((), || {
            if api.is_null() {
                return;
            }
            // SAFETY: the host passes the table of the version we requested;
            // it is only valid during this call, so it is copied.
            let table = if API_VERSION.minor >= 2 {
                ApiTable::V12(unsafe { *api.cast::<sys::MumbleAPI_v_1_2_x>() })
            } else {
                ApiTable::V10(unsafe { *api.cast::<sys::MumbleAPI_v_1_0_x>() })
            };
            *lock(&API) = Some(table);
        })
    }

    pub fn release_resource(_ptr: *const c_void) {
        // Every string this SDK hands out is static (needsReleasing = false).
    }

    pub fn set_mumble_info(mumble: MumbleVersion, api: MumbleVersion, min: MumbleVersion) {
        guard((), || *lock(&MUMBLE_INFO) = Some((mumble, api, min)))
    }

    pub fn on_server_connected<P: SwimblePlugin>(rt: &Runtime<P>, c: i32) {
        guard((), || rt.with((), |p, ctx| p.on_server_connected(ctx, c)))
    }

    pub fn on_server_disconnected<P: SwimblePlugin>(rt: &Runtime<P>, c: i32) {
        guard((), || {
            rt.with((), |p, ctx| p.on_server_disconnected(ctx, c))
        })
    }

    pub fn on_server_synchronized<P: SwimblePlugin>(rt: &Runtime<P>, c: i32) {
        guard((), || {
            rt.with((), |p, ctx| p.on_server_synchronized(ctx, c))
        })
    }

    pub fn on_channel_entered<P: SwimblePlugin>(
        rt: &Runtime<P>,
        c: i32,
        u: u32,
        prev: i32,
        new: i32,
    ) {
        guard((), || {
            rt.with((), |p, ctx| {
                p.on_channel_entered(ctx, c, u, opt_channel(prev), new)
            })
        })
    }

    pub fn on_channel_exited<P: SwimblePlugin>(rt: &Runtime<P>, c: i32, u: u32, ch: i32) {
        guard((), || {
            rt.with((), |p, ctx| p.on_channel_exited(ctx, c, u, ch))
        })
    }

    pub fn on_user_talking_state_changed<P: SwimblePlugin>(
        rt: &Runtime<P>,
        c: i32,
        u: u32,
        s: i32,
    ) {
        guard((), || {
            rt.with((), |p, ctx| {
                p.on_user_talking_state_changed(ctx, c, u, TalkingState::from_raw(s))
            })
        })
    }

    /// # Safety
    /// Pointers as documented for `mumble_onReceiveData`.
    pub unsafe fn on_receive_data<P: SwimblePlugin>(
        rt: &Runtime<P>,
        c: i32,
        sender: u32,
        data: *const u8,
        len: usize,
        id: *const c_char,
    ) -> bool {
        guard(false, || {
            let bytes: &[u8] = if data.is_null() || len == 0 {
                &[]
            } else {
                // SAFETY: `len` bytes owned by the host for this call.
                unsafe { std::slice::from_raw_parts(data, len) }
            };
            let id = if id.is_null() {
                std::borrow::Cow::Borrowed("")
            } else {
                // SAFETY: NUL-terminated data id owned by the host.
                unsafe { CStr::from_ptr(id) }.to_string_lossy()
            };
            rt.with(false, |p, ctx| {
                p.on_receive_data(ctx, c, sender, bytes, &id)
            })
        })
    }

    pub fn on_user_added<P: SwimblePlugin>(rt: &Runtime<P>, c: i32, u: u32) {
        guard((), || rt.with((), |p, ctx| p.on_user_added(ctx, c, u)))
    }

    pub fn on_user_removed<P: SwimblePlugin>(rt: &Runtime<P>, c: i32, u: u32) {
        guard((), || rt.with((), |p, ctx| p.on_user_removed(ctx, c, u)))
    }

    pub fn on_channel_added<P: SwimblePlugin>(rt: &Runtime<P>, c: i32, ch: i32) {
        guard((), || rt.with((), |p, ctx| p.on_channel_added(ctx, c, ch)))
    }

    pub fn on_channel_removed<P: SwimblePlugin>(rt: &Runtime<P>, c: i32, ch: i32) {
        guard((), || {
            rt.with((), |p, ctx| p.on_channel_removed(ctx, c, ch))
        })
    }

    pub fn on_channel_renamed<P: SwimblePlugin>(rt: &Runtime<P>, c: i32, ch: i32) {
        guard((), || {
            rt.with((), |p, ctx| p.on_channel_renamed(ctx, c, ch))
        })
    }

    pub fn on_key_event<P: SwimblePlugin>(rt: &Runtime<P>, key: u32, pressed: bool) {
        guard((), || {
            rt.with((), |p, ctx| p.on_key_event(ctx, key, pressed))
        })
    }

    pub fn abi_version() -> u32 {
        sys::SWIMBLE_EXT_ABI_VERSION
    }

    /// # Safety
    /// Arguments as documented for `swimble_plugin_attach`.
    pub unsafe fn attach<P: SwimblePlugin>(
        host: *const sys::SwimbleHostV1,
        out: *mut sys::SwimblePluginV1,
        on_host_event: unsafe extern "C" fn(*mut c_void, *const sys::SwimbleEvent),
        on_detach: unsafe extern "C" fn(*mut c_void),
    ) -> i32 {
        guard(sys::SWIMBLE_INTERNAL, || {
            if host.is_null() || out.is_null() {
                return sys::SWIMBLE_INVALID_ARG;
            }
            // SAFETY: non-NULL tables provided by the host.
            let (h, cap) = unsafe { (&*host, (*out).struct_size as usize) };
            let need_host =
                std::mem::offset_of!(sys::SwimbleHostV1, log) + std::mem::size_of::<usize>();
            if (h.struct_size as usize) < need_host
                || sys::abi_major_of(h.abi) != sys::SWIMBLE_EXT_ABI_MAJOR
            {
                return sys::SWIMBLE_UNSUPPORTED;
            }
            let ours = std::mem::size_of::<sys::SwimblePluginV1>();
            let need_plugin = std::mem::offset_of!(sys::SwimblePluginV1, on_host_event)
                + std::mem::size_of::<usize>();
            if cap < need_plugin {
                return sys::SWIMBLE_UNSUPPORTED;
            }
            let size = cap.min(ours);
            let table = sys::SwimblePluginV1 {
                struct_size: size as u32,
                abi: sys::SWIMBLE_EXT_ABI_VERSION,
                requested_caps: P::requested_caps().0,
                user_data: std::ptr::null_mut(),
                on_host_event: Some(on_host_event),
                on_detach: Some(on_detach),
            };
            // SAFETY: write at most `size` bytes, which the host made room
            // for (min of its size and ours).
            unsafe {
                std::ptr::copy_nonoverlapping(
                    (&table as *const sys::SwimblePluginV1).cast::<u8>(),
                    out.cast::<u8>(),
                    size,
                );
            }
            *lock(&NAME) = P::name();
            HOST.store(host.cast_mut(), Ordering::Release);
            sys::SWIMBLE_OK
        })
    }

    /// # Safety
    /// `ev` must be a valid event for the duration of the call.
    pub unsafe fn on_host_event<P: SwimblePlugin>(
        rt: &'static Runtime<P>,
        ev: *const sys::SwimbleEvent,
    ) {
        guard((), || {
            if ev.is_null() {
                return;
            }
            // SAFETY: valid until we return; everything is copied out.
            let ev = unsafe { &*ev };
            if (ev.struct_size as usize) < std::mem::offset_of!(sys::SwimbleEvent, data) {
                return;
            }
            // SAFETY: the JSON is valid for the duration of the call.
            let json = unsafe { ev.json.as_str() }.unwrap_or("{}");
            match events::parse(ev.kind, ev.connection, ev.id, ev.value, json) {
                Parsed::Event(e) => rt.post(Box::new(move |p, ctx| p.on_event(ctx, &e))),
                Parsed::Filter(f) => {
                    let answered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let flag = answered.clone();
                    let req = f.request;
                    rt.post(Box::new(move |p, ctx| {
                        // Always answer, even if the filter panics (the job
                        // may run deferred, after the fast-pass check below).
                        let verdict =
                            guard(FilterVerdict::Pass, || p.on_chat_filter(ctx, &f.message));
                        resolve(req, &verdict);
                        flag.store(true, Ordering::Release);
                    }));
                    // No instance: pass right away instead of making the host
                    // wait for its 50 ms budget. (A panicking filter already
                    // resolved Pass inside the job.)
                    if !reentrant() && !answered.load(Ordering::Acquire) {
                        resolve(req, &FilterVerdict::Pass);
                    }
                }
            }
        })
    }

    fn resolve(request: u64, verdict: &FilterVerdict) {
        if let Some(chat) = host().and_then(|h| h.chat()) {
            let _ = chat.resolve_filter(request, verdict);
        }
    }

    pub fn on_detach() {
        guard((), || HOST.store(std::ptr::null_mut(), Ordering::Release))
    }
}

/// Emit every Mumble plugin export and the two Swimble extension exports for
/// a type implementing [`crate::SwimblePlugin`]. Use it exactly once, in a
/// crate built as `crate-type = ["cdylib"]`.
///
/// Exported: `mumble_init`, `mumble_shutdown`, `mumble_getName`,
/// `mumble_getAPIVersion`, `mumble_registerAPIFunctions`,
/// `mumble_releaseResource` (mandatory), `mumble_setMumbleInfo`,
/// `mumble_getVersion`, `mumble_getAuthor`, `mumble_getDescription`,
/// `mumble_getFeatures`, `mumble_deactivateFeatures`,
/// `mumble_getPluginFunctionsVersion`, the connection/user/channel/talking/
/// data/key callbacks, `swimble_plugin_abi_version` and
/// `swimble_plugin_attach`. Positional-audio and audio-hook exports are not
/// emitted. Every export catches panics.
#[macro_export]
macro_rules! export_swimble_plugin {
    ($ty:ty) => {
        const _: () = {
            use ::std::ffi::{c_char, c_void};
            use $crate::__rt::exports as __x;
            use $crate::sys as __s;

            static __SWIMBLE_RT: $crate::__rt::Runtime<$ty> = $crate::__rt::Runtime::new();

            #[no_mangle]
            pub extern "C" fn mumble_init(id: __s::mumble_plugin_id_t) -> __s::mumble_error_t {
                __x::init(&__SWIMBLE_RT, id)
            }
            #[no_mangle]
            pub extern "C" fn mumble_shutdown() {
                __x::shutdown(&__SWIMBLE_RT)
            }
            #[no_mangle]
            pub extern "C" fn mumble_getName() -> __s::MumbleStringWrapper {
                __x::get_name::<$ty>()
            }
            #[no_mangle]
            pub extern "C" fn mumble_getAPIVersion() -> __s::MumbleVersion {
                __x::get_api_version()
            }
            #[no_mangle]
            pub unsafe extern "C" fn mumble_registerAPIFunctions(api: *mut c_void) {
                __x::register_api_functions(api)
            }
            #[no_mangle]
            pub extern "C" fn mumble_releaseResource(ptr: *const c_void) {
                __x::release_resource(ptr)
            }
            #[no_mangle]
            pub extern "C" fn mumble_setMumbleInfo(
                mumble: __s::MumbleVersion,
                api: __s::MumbleVersion,
                min: __s::MumbleVersion,
            ) {
                __x::set_mumble_info(mumble, api, min)
            }
            #[no_mangle]
            pub extern "C" fn mumble_getVersion() -> __s::MumbleVersion {
                __x::get_version::<$ty>()
            }
            #[no_mangle]
            pub extern "C" fn mumble_getAuthor() -> __s::MumbleStringWrapper {
                __x::get_author::<$ty>()
            }
            #[no_mangle]
            pub extern "C" fn mumble_getDescription() -> __s::MumbleStringWrapper {
                __x::get_description::<$ty>()
            }
            #[no_mangle]
            pub extern "C" fn mumble_getFeatures() -> u32 {
                __x::get_features::<$ty>()
            }
            #[no_mangle]
            pub extern "C" fn mumble_deactivateFeatures(features: u32) -> u32 {
                __x::deactivate_features(&__SWIMBLE_RT, features)
            }
            #[no_mangle]
            pub extern "C" fn mumble_getPluginFunctionsVersion() -> __s::MumbleVersion {
                __x::get_plugin_functions_version()
            }
            #[no_mangle]
            pub extern "C" fn mumble_onServerConnected(c: __s::mumble_connection_t) {
                __x::on_server_connected(&__SWIMBLE_RT, c)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onServerDisconnected(c: __s::mumble_connection_t) {
                __x::on_server_disconnected(&__SWIMBLE_RT, c)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onServerSynchronized(c: __s::mumble_connection_t) {
                __x::on_server_synchronized(&__SWIMBLE_RT, c)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onChannelEntered(
                c: __s::mumble_connection_t,
                u: __s::mumble_userid_t,
                prev: __s::mumble_channelid_t,
                new: __s::mumble_channelid_t,
            ) {
                __x::on_channel_entered(&__SWIMBLE_RT, c, u, prev, new)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onChannelExited(
                c: __s::mumble_connection_t,
                u: __s::mumble_userid_t,
                ch: __s::mumble_channelid_t,
            ) {
                __x::on_channel_exited(&__SWIMBLE_RT, c, u, ch)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onUserTalkingStateChanged(
                c: __s::mumble_connection_t,
                u: __s::mumble_userid_t,
                s: __s::mumble_talking_state_t,
            ) {
                __x::on_user_talking_state_changed(&__SWIMBLE_RT, c, u, s)
            }
            #[no_mangle]
            pub unsafe extern "C" fn mumble_onReceiveData(
                c: __s::mumble_connection_t,
                sender: __s::mumble_userid_t,
                data: *const u8,
                len: usize,
                id: *const c_char,
            ) -> bool {
                __x::on_receive_data(&__SWIMBLE_RT, c, sender, data, len, id)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onUserAdded(
                c: __s::mumble_connection_t,
                u: __s::mumble_userid_t,
            ) {
                __x::on_user_added(&__SWIMBLE_RT, c, u)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onUserRemoved(
                c: __s::mumble_connection_t,
                u: __s::mumble_userid_t,
            ) {
                __x::on_user_removed(&__SWIMBLE_RT, c, u)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onChannelAdded(
                c: __s::mumble_connection_t,
                ch: __s::mumble_channelid_t,
            ) {
                __x::on_channel_added(&__SWIMBLE_RT, c, ch)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onChannelRemoved(
                c: __s::mumble_connection_t,
                ch: __s::mumble_channelid_t,
            ) {
                __x::on_channel_removed(&__SWIMBLE_RT, c, ch)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onChannelRenamed(
                c: __s::mumble_connection_t,
                ch: __s::mumble_channelid_t,
            ) {
                __x::on_channel_renamed(&__SWIMBLE_RT, c, ch)
            }
            #[no_mangle]
            pub extern "C" fn mumble_onKeyEvent(key: u32, pressed: bool) {
                __x::on_key_event(&__SWIMBLE_RT, key, pressed)
            }

            #[no_mangle]
            pub extern "C" fn swimble_plugin_abi_version() -> u32 {
                __x::abi_version()
            }
            unsafe extern "C" fn __swimble_on_host_event(
                _ud: *mut c_void,
                ev: *const __s::SwimbleEvent,
            ) {
                __x::on_host_event(&__SWIMBLE_RT, ev)
            }
            unsafe extern "C" fn __swimble_on_detach(_ud: *mut c_void) {
                __x::on_detach()
            }
            #[no_mangle]
            pub unsafe extern "C" fn swimble_plugin_attach(
                host: *const __s::SwimbleHostV1,
                out: *mut __s::SwimblePluginV1,
            ) -> __s::swimble_status_t {
                __x::attach::<$ty>(host, out, __swimble_on_host_event, __swimble_on_detach)
            }
        };
    };
}
