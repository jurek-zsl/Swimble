//! Positional-audio polling for modern and legacy plugins
//! (owner: positional/audio engineer).
//!
//! # Contract
//!
//! * [`start`] is called after a plugin with `MUMBLE_FEATURE_POSITIONAL`
//!   (and positional enabled in its record) becomes active. The poller calls
//!   `initPositionalData(programNames, pids, count)` every 1 s until it returns
//!   `MUMBLE_PDEC_OK` (`ERROR_PERM` stops retrying for this plugin), then
//!   `fetchPositionalData` on a 20 ms timer while linked; a `false` return
//!   unlinks and calls `shutdownPositionalData`.
//! * Every call into a plugin happens on plugin-main: a small ticker thread
//!   (`swimble-positional`) posts one tick job whenever [`Poller::next_due`]
//!   says one is due (every [`FETCH_INTERVAL`] while linked, every
//!   [`INIT_INTERVAL`] while searching; never more than one in flight) and
//!   otherwise stays parked. It is unparked when sources are added or
//!   removed and when a source links or unlinks.
//! * Frames are published with [`publish`] (lock-free `ArcSwap`); each audio
//!   mixer reads [`current`] without taking any lock, replacing the polling
//!   under the mixer mutex (`audio_mixer.rs`). A frame with non-finite values
//!   is not published (the slot is cleared) but the plugin stays linked.
//! * `UserState.plugin_context`/`plugin_identity` are sent only on change
//!   (context = `getPositionalDataContextPrefix()` (fallback: the plugin
//!   name) + `'\0'` + returned context; an empty context gets no prefix, as in
//!   Mumble) via `HostConnection::set_plugin_context` on the plugin's
//!   `LoadedPlugin::audio_connection()`; unlinking sends an empty context, as
//!   does a change of that connection (to the old one).
//! * [`stop`] runs in the disable sequence *before* `mumble_shutdown` and calls
//!   `shutdownPositionalData` if linked.
//! * Only one plugin is linked at a time (Mumble semantics): while unlinked,
//!   sources are tried in registration (enable) order, the first `OK` wins.
//! * Legacy (`getMumblePlugin`) plugins are registered with [`start_legacy`]
//!   and behave the same; their context goes to the focused connection.

use super::connections::{ConnId, HostConnection};
use super::dispatcher::{is_plugin_main, plugin_main};
use super::ids::PluginId;
use super::legacy::LegacyPlugin;
use super::mumble_ffi::PositionalDataErrorCode as Pdec;
use super::LoadedPlugin;
use arc_swap::ArcSwapOption;
use parking_lot::Mutex;
use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Retry period of `initPositionalData` while nothing is linked.
pub const INIT_INTERVAL: Duration = Duration::from_secs(1);
/// Fetch period while linked.
pub const FETCH_INTERVAL: Duration = Duration::from_millis(20);
/// Longest context/identity string read from a plugin.
pub const MAX_STRING: usize = 8192;

/// One positional sample in Mumble's left-handed coordinate system (metres).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PositionalFrame {
    /// Plugin that produced it.
    pub plugin: Option<PluginId>,
    pub avatar_pos: [f32; 3],
    pub avatar_dir: [f32; 3],
    pub avatar_axis: [f32; 3],
    pub camera_pos: [f32; 3],
    pub camera_dir: [f32; 3],
    pub camera_axis: [f32; 3],
    /// Context prefix + context bytes (as sent in `UserState.plugin_context`).
    pub context: Vec<u8>,
    pub identity: String,
}

impl PositionalFrame {
    /// All vectors are finite.
    pub fn is_finite(&self) -> bool {
        [
            self.avatar_pos,
            self.avatar_dir,
            self.avatar_axis,
            self.camera_pos,
            self.camera_dir,
            self.camera_axis,
        ]
        .iter()
        .flatten()
        .all(|x| x.is_finite())
    }
}

/// Mumble's context rule: `prefix + '\0' + context`, nothing for an empty
/// context.
pub fn prefixed_context(prefix: &[u8], context: &[u8]) -> Vec<u8> {
    if context.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(prefix.len() + 1 + context.len());
    out.extend_from_slice(prefix);
    out.push(0);
    out.extend_from_slice(context);
    out
}

/// Publish the latest frame (`None` = unlinked). Wait-free for readers.
pub fn publish(frame: Option<PositionalFrame>) {
    poller().slot.store(frame.map(Arc::new));
}

/// Latest frame, if a plugin is linked. Lock-free; safe on audio threads.
pub fn current() -> Option<Arc<PositionalFrame>> {
    poller().slot.load_full()
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

/// Identity of a registered source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKey {
    Plugin(PluginId),
    Legacy(u64),
}

/// Names and pids of running processes (argument of `initPositionalData`).
#[derive(Default)]
pub struct ProcessList {
    pub names: Vec<CString>,
    pub pids: Vec<u64>,
}

impl ProcessList {
    /// Snapshot of the running processes (executable base names).
    pub fn running() -> Self {
        let mut list = ProcessList::default();
        for (pid, name) in list_processes() {
            if let Ok(c) = CString::new(name) {
                list.names.push(c);
                list.pids.push(pid);
            }
        }
        list
    }
}

#[cfg(target_os = "macos")]
fn list_processes() -> Vec<(u64, String)> {
    let mut out = Vec::new();
    // SAFETY: libproc calls with correctly sized buffers.
    unsafe {
        let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
        if n <= 0 {
            return out;
        }
        let mut pids = vec![0 as libc::c_int; n as usize + 64];
        let n = libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int,
        );
        if n <= 0 {
            return out;
        }
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        for &pid in pids.iter().take(n as usize) {
            let len = libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32);
            if len > 0 {
                let full = String::from_utf8_lossy(&path[..len as usize]).into_owned();
                let base = full.rsplit('/').next().unwrap_or(&full).to_string();
                out.push((pid as u64, base));
            }
        }
    }
    out
}

#[cfg(not(target_os = "macos"))]
fn list_processes() -> Vec<(u64, String)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) {
            out.push((pid, comm.trim_end().to_string()));
        }
    }
    out
}

/// Something that produces positional data. All methods are called on
/// plugin-main by the poller, never concurrently.
pub trait Source: Send + Sync {
    fn key(&self) -> SourceKey;
    /// Human-readable name for diagnostics.
    fn name(&self) -> String;
    /// `initPositionalData`; returns a `MUMBLE_PDEC_*` code.
    fn try_link(&self, procs: &ProcessList) -> u8;
    /// `fetchPositionalData`; `None` = the plugin reported failure.
    fn fetch(&self) -> Option<PositionalFrame>;
    /// `shutdownPositionalData` (only called while linked).
    fn unlink(&self);
    /// Connection that receives `UserState.plugin_context`.
    fn context_connection(&self) -> Option<ConnId>;
}

/// Read a NUL-terminated plugin string, at most [`MAX_STRING`] bytes.
///
/// # Safety
/// `p` is NULL or points to readable memory up to its NUL or `MAX_STRING`.
unsafe fn bounded_bytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    let len = libc::strnlen(p, MAX_STRING);
    std::slice::from_raw_parts(p.cast::<u8>(), len).to_vec()
}

/// A modern plugin with the three positional exports.
pub struct ModernSource {
    plugin: Arc<LoadedPlugin>,
    prefix: Mutex<Option<Vec<u8>>>,
}

impl ModernSource {
    /// `None` when the plugin lacks the positional exports.
    pub fn new(plugin: &Arc<LoadedPlugin>) -> Option<Self> {
        let s = &plugin.symbols;
        if s.init_positional_data.is_none()
            || s.fetch_positional_data.is_none()
            || s.shutdown_positional_data.is_none()
        {
            return None;
        }
        Some(Self {
            plugin: Arc::clone(plugin),
            prefix: Mutex::new(None),
        })
    }

    fn prefix(&self) -> Vec<u8> {
        if let Some(p) = self.prefix.lock().clone() {
            return p;
        }
        let syms = &self.plugin.symbols;
        let p = match syms.get_positional_data_context_prefix {
            // SAFETY: plugin export; the wrapper follows the Mumble contract.
            Some(f) => unsafe { super::loader::take_string(syms, f()) }.into_bytes(),
            None => self.plugin.name.clone().into_bytes(),
        };
        *self.prefix.lock() = Some(p.clone());
        p
    }
}

impl Source for ModernSource {
    fn key(&self) -> SourceKey {
        SourceKey::Plugin(self.plugin.id)
    }
    fn name(&self) -> String {
        self.plugin.name.clone()
    }
    fn try_link(&self, procs: &ProcessList) -> u8 {
        let Some(f) = self.plugin.symbols.init_positional_data else {
            return Pdec::ERROR_PERM;
        };
        let ptrs: Vec<*const c_char> = procs.names.iter().map(|c| c.as_ptr()).collect();
        // SAFETY: plugin export; arrays of `count` valid entries that outlive
        // the call.
        let code = unsafe { f(ptrs.as_ptr(), procs.pids.as_ptr(), ptrs.len()) };
        if code == Pdec::OK {
            // Re-read the prefix for every link (the game may have changed).
            *self.prefix.lock() = None;
        }
        code
    }
    fn fetch(&self) -> Option<PositionalFrame> {
        let f = self.plugin.symbols.fetch_positional_data?;
        let mut v = [[0f32; 3]; 6];
        let mut ctx: *const c_char = std::ptr::null();
        let mut ident: *const c_char = std::ptr::null();
        let [a, b, c, d, e, g] = &mut v;
        // SAFETY: plugin export; six 3-float arrays and two out pointers.
        let ok = unsafe {
            f(
                a.as_mut_ptr(),
                b.as_mut_ptr(),
                c.as_mut_ptr(),
                d.as_mut_ptr(),
                e.as_mut_ptr(),
                g.as_mut_ptr(),
                &mut ctx,
                &mut ident,
            )
        };
        if !ok {
            return None;
        }
        // SAFETY: the plugin returns NULL or NUL-terminated strings that stay
        // valid until its next fetch.
        let (ctx, ident) = unsafe { (bounded_bytes(ctx), bounded_bytes(ident)) };
        Some(PositionalFrame {
            plugin: Some(self.plugin.id),
            avatar_pos: v[0],
            avatar_dir: v[1],
            avatar_axis: v[2],
            camera_pos: v[3],
            camera_dir: v[4],
            camera_axis: v[5],
            context: prefixed_context(&self.prefix(), &ctx),
            identity: String::from_utf8_lossy(&ident).into_owned(),
        })
    }
    fn unlink(&self) {
        if let Some(f) = self.plugin.symbols.shutdown_positional_data {
            // SAFETY: plugin export, plugin-main.
            unsafe { f() }
        }
    }
    fn context_connection(&self) -> Option<ConnId> {
        self.plugin.audio_connection()
    }
}

/// A legacy plugin driven through the C++ shim.
pub struct LegacySource {
    id: u64,
    plugin: LegacyPlugin,
}

// SAFETY: the shim handle is only used from plugin-main (the poller) and the
// shim serialises calls internally.
unsafe impl Send for LegacySource {}
unsafe impl Sync for LegacySource {}

impl Source for LegacySource {
    fn key(&self) -> SourceKey {
        SourceKey::Legacy(self.id)
    }
    fn name(&self) -> String {
        self.plugin.name.clone()
    }
    fn try_link(&self, _procs: &ProcessList) -> u8 {
        // The shim's fetch runs trylock (with the process map for
        // getMumblePlugin2) and one fetch; the frame is fetched again on the
        // next tick.
        if self.plugin.fetch().is_some() {
            Pdec::OK
        } else {
            Pdec::ERROR_TEMP
        }
    }
    fn fetch(&self) -> Option<PositionalFrame> {
        self.plugin.fetch()
    }
    fn unlink(&self) {
        self.plugin.unlink()
    }
    fn context_connection(&self) -> Option<ConnId> {
        super::manager().connections.focused()
    }
}

// ---------------------------------------------------------------------------
// Poller
// ---------------------------------------------------------------------------

/// Sends a plugin context; returns whether it was handed to the connection.
type ContextSender = Box<dyn Fn(ConnId, Vec<u8>, String) -> bool + Send + Sync>;

struct Entry {
    src: Arc<dyn Source>,
    perm_failed: bool,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    linked: Option<SourceKey>,
    last_init: Option<Instant>,
    /// Time of the last fetch tick while linked.
    last_fetch: Option<Instant>,
    /// Context last sent: (connection, context, identity).
    sent: Option<(ConnId, Vec<u8>, String)>,
    /// Sending `sent` failed: send it again on the next fetch even if the
    /// context did not change.
    resend: bool,
}

/// The positional state machine. The process-wide instance is driven by the
/// ticker; tests build their own and call [`Poller::tick`] directly.
pub struct Poller {
    state: Mutex<State>,
    slot: ArcSwapOption<PositionalFrame>,
    sender: ContextSender,
    processes: Box<dyn Fn() -> ProcessList + Send + Sync>,
}

/// What to do once the state lock is released.
enum Action {
    Context(ConnId, Vec<u8>, String),
}

impl Poller {
    pub fn new(
        sender: impl Fn(ConnId, Vec<u8>, String) -> bool + Send + Sync + 'static,
        processes: impl Fn() -> ProcessList + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Mutex::new(State::default()),
            slot: ArcSwapOption::empty(),
            sender: Box::new(sender),
            processes: Box::new(processes),
        }
    }

    /// Latest published frame.
    pub fn frame(&self) -> Option<Arc<PositionalFrame>> {
        self.slot.load_full()
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().entries.is_empty()
    }

    /// Source currently linked.
    pub fn linked(&self) -> Option<SourceKey> {
        self.state.lock().linked
    }

    /// Register a source (ignored if its key is already registered).
    pub fn add(&self, src: Arc<dyn Source>) {
        let mut st = self.state.lock();
        if st.entries.iter().any(|e| e.src.key() == src.key()) {
            return;
        }
        st.entries.push(Entry {
            src,
            perm_failed: false,
        });
        // Try the newcomer on the next tick.
        st.last_init = None;
        drop(st);
        wake_ticker();
    }

    /// Unregister a source; calls `shutdownPositionalData` if it was linked.
    pub fn remove(&self, key: SourceKey) {
        let (src, was_linked) = {
            let mut st = self.state.lock();
            let Some(pos) = st.entries.iter().position(|e| e.src.key() == key) else {
                return;
            };
            let e = st.entries.remove(pos);
            let was_linked = st.linked == Some(key);
            (e.src, was_linked)
        };
        if was_linked {
            src.unlink();
            self.unlinked();
        }
        // The deadline may have moved out (or gone).
        wake_ticker();
    }

    /// Clear the frame and the sent context after an unlink. `last_init`
    /// stays: it was set by the link attempt, so relinking is throttled to
    /// [`INIT_INTERVAL`] (no init/fetch/shutdown churn every tick when a
    /// plugin links but cannot fetch).
    fn unlinked(&self) {
        let sends = {
            let mut st = self.state.lock();
            st.linked = None;
            st.last_fetch = None;
            self.slot.store(None);
            Self::context_change(&mut st, None)
        };
        // Back to the init cadence (or nothing to do).
        wake_ticker();
        self.run(sends);
    }

    /// When the next [`Poller::tick`] should run: [`FETCH_INTERVAL`] after
    /// the last fetch while linked; otherwise [`INIT_INTERVAL`] after the
    /// last link attempt (immediately if none yet) while any source can
    /// still link; `None` when nothing can happen until a source is added.
    /// A returned instant may be at or before `now` (due already).
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        let st = self.state.lock();
        if st.linked.is_some() {
            return Some(st.last_fetch.map_or(now, |t| t + FETCH_INTERVAL));
        }
        if st.entries.iter().any(|e| !e.perm_failed) {
            return Some(st.last_init.map_or(now, |t| t + INIT_INTERVAL));
        }
        None
    }

    /// Compute the context messages for moving from the last sent context to
    /// `next` (`None` = nothing / unlinked).
    fn context_change(
        st: &mut State,
        next: Option<(Option<ConnId>, Vec<u8>, String)>,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        let next_conn = next.as_ref().and_then(|n| n.0);
        if let Some((c, ctx, id)) = &st.sent {
            let moved = next_conn != Some(*c);
            if moved && !(ctx.is_empty() && id.is_empty()) {
                out.push(Action::Context(*c, Vec::new(), String::new()));
            }
            if moved {
                st.sent = None;
                st.resend = false;
            }
        }
        if let Some((Some(conn), ctx, id)) = next {
            // Nothing sent yet counts as an empty context.
            let changed = st.resend
                || match &st.sent {
                    None => !(ctx.is_empty() && id.is_empty()),
                    Some((c, sc, si)) => *c != conn || *sc != ctx || *si != id,
                };
            if changed {
                out.push(Action::Context(conn, ctx.clone(), id.clone()));
                st.sent = Some((conn, ctx, id));
                st.resend = false;
            }
        }
        out
    }

    fn run(&self, sends: Vec<Action>) {
        for s in sends {
            match s {
                Action::Context(c, ctx, id) => {
                    let key = (c, ctx.clone(), id.clone());
                    if !(self.sender)(c, ctx, id) {
                        // Not delivered (queue full, connection not live):
                        // retry on the next fetch tick if it is still the
                        // context we want there. A failed clear of a
                        // connection we moved away from is not retried.
                        let mut st = self.state.lock();
                        if st.sent.as_ref() == Some(&key) {
                            st.resend = true;
                        }
                    }
                }
            }
        }
    }

    /// One timer event (every [`FETCH_INTERVAL`]). While linked: fetch.
    /// Otherwise, at most every [`INIT_INTERVAL`]: try to link each source in
    /// order. Plugin calls happen with no lock held.
    pub fn tick(&self, now: Instant) {
        let linked = {
            let st = self.state.lock();
            st.linked
                .and_then(|k| st.entries.iter().find(|e| e.src.key() == k))
                .map(|e| Arc::clone(&e.src))
        };
        if let Some(src) = linked {
            self.state.lock().last_fetch = Some(now);
            self.fetch_linked(&src);
            return;
        }
        let candidates: Vec<Arc<dyn Source>> = {
            let mut st = self.state.lock();
            if st
                .last_init
                .is_some_and(|t| now.duration_since(t) < INIT_INTERVAL)
            {
                return;
            }
            st.last_init = Some(now);
            st.entries
                .iter()
                .filter(|e| !e.perm_failed)
                .map(|e| Arc::clone(&e.src))
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let procs = (self.processes)();
        for src in candidates {
            let code = src.try_link(&procs);
            let mut st = self.state.lock();
            // The source may have been removed meanwhile (not on plugin-main).
            let Some(e) = st.entries.iter_mut().find(|e| e.src.key() == src.key()) else {
                drop(st);
                if code == Pdec::OK {
                    src.unlink();
                }
                continue;
            };
            match code {
                Pdec::OK => {
                    st.linked = Some(src.key());
                    st.last_fetch = Some(now);
                    drop(st);
                    // Switch the ticker to the fetch cadence.
                    wake_ticker();
                    // Mumble fetches right after linking.
                    self.fetch_linked(&src);
                    return;
                }
                Pdec::ERROR_PERM => e.perm_failed = true,
                _ => {}
            }
        }
    }

    fn fetch_linked(&self, src: &Arc<dyn Source>) {
        match src.fetch() {
            None => {
                src.unlink();
                self.unlinked();
            }
            Some(frame) => {
                let conn = src.context_connection();
                let mut appeared = false;
                let sends = {
                    let mut st = self.state.lock();
                    if st.linked != Some(src.key()) {
                        return;
                    }
                    let sends = Self::context_change(
                        &mut st,
                        Some((conn, frame.context.clone(), frame.identity.clone())),
                    );
                    if frame.is_finite() {
                        appeared = self.slot.swap(Some(Arc::new(frame))).is_none();
                    } else {
                        self.slot.store(None);
                    }
                    sends
                };
                if appeared {
                    // Connection tickers poll the listener only while a
                    // frame is published (see `needs_listener_poll`).
                    crate::client::wake_all_tickers();
                }
                self.run(sends);
            }
        }
    }

    /// Text for the positioning diagnostics pane.
    pub fn diagnostics(&self) -> String {
        let st = self.state.lock();
        if st.entries.is_empty() {
            return "No positional plugin registered.".into();
        }
        let mut out = String::new();
        for e in &st.entries {
            let tag = if st.linked == Some(e.src.key()) {
                "linked"
            } else if e.perm_failed {
                "unsupported (permanent error)"
            } else {
                "searching"
            };
            out.push_str(&format!("{}: {tag}\n", e.src.name()));
        }
        out
    }
}

fn send_context(conn: ConnId, ctx: Vec<u8>, ident: String) -> bool {
    let Some(c) = super::manager().connections.get(conn) else {
        return false;
    };
    match HostConnection::set_plugin_context(&*c, ctx, ident) {
        Ok(()) => true,
        Err(e) => {
            crate::log!("[plugins] positional context for {conn:?} not sent: {e}");
            false
        }
    }
}

/// The process-wide poller.
pub fn poller() -> &'static Poller {
    static POLLER: OnceLock<Poller> = OnceLock::new();
    POLLER.get_or_init(|| Poller::new(send_context, ProcessList::running))
}

static TICK_PENDING: AtomicBool = AtomicBool::new(false);
/// The ticker thread, once started (for [`wake_ticker`]).
static TICKER: OnceLock<std::thread::Thread> = OnceLock::new();

/// Make the ticker re-read [`Poller::next_due`]. A wake that arrives before
/// it parks is kept as the park token, so none is lost; a spurious one only
/// costs a re-check.
fn wake_ticker() {
    if let Some(t) = TICKER.get() {
        t.unpark();
    }
}

/// What the ticker does for a given deadline.
#[derive(Debug, PartialEq)]
enum TickerStep {
    /// Nothing scheduled: park until woken.
    Park,
    /// Park until the deadline (or a wake), then re-check.
    Wait(Duration),
    /// Due: post a tick.
    Tick,
}

fn ticker_step(due: Option<Instant>, now: Instant) -> TickerStep {
    match due {
        None => TickerStep::Park,
        Some(d) if d > now => TickerStep::Wait(d - now),
        Some(_) => TickerStep::Tick,
    }
}

fn ticker_loop() {
    let _ = TICKER.set(std::thread::current());
    loop {
        let now = Instant::now();
        match ticker_step(poller().next_due(now), now) {
            TickerStep::Park => std::thread::park(),
            TickerStep::Wait(d) => std::thread::park_timeout(d),
            TickerStep::Tick => {
                if !TICK_PENDING.swap(true, Ordering::AcqRel) {
                    let posted = plugin_main().post(|| {
                        poller().tick(Instant::now());
                        TICK_PENDING.store(false, Ordering::Release);
                    });
                    if posted.is_err() {
                        TICK_PENDING.store(false, Ordering::Release);
                    }
                }
                // The deadline moves once the tick has run on plugin-main;
                // until then (or while one is still in flight) it reads as
                // due. Wait one fetch period instead of spinning, as the old
                // fixed 20 ms timer did.
                std::thread::park_timeout(FETCH_INTERVAL);
            }
        }
    }
}

fn ensure_ticker() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let r = std::thread::Builder::new()
            .name("swimble-positional".into())
            .spawn(ticker_loop);
        if let Err(e) = r {
            crate::log!("[plugins] positional ticker failed to start: {e}");
        }
    });
}

/// Start polling `plugin` (no-op without the three positional exports).
/// Called on plugin-main by the enable sequence.
pub fn start(plugin: &Arc<LoadedPlugin>) {
    if let Some(src) = ModernSource::new(plugin) {
        poller().add(Arc::new(src));
        ensure_ticker();
    }
}

/// Whether `plugin` is registered with the poller.
pub fn is_polled(plugin: PluginId) -> bool {
    let key = SourceKey::Plugin(plugin);
    poller()
        .state
        .lock()
        .entries
        .iter()
        .any(|e| e.src.key() == key)
}

/// Stop polling `plugin` (calls `shutdownPositionalData` if linked).
pub fn stop(plugin: &LoadedPlugin) {
    let key = SourceKey::Plugin(plugin.id);
    if is_plugin_main() {
        poller().remove(key);
    } else {
        let _ = plugin_main().call_api(move || poller().remove(key));
    }
}

/// Register a legacy plugin; returns the handle for [`stop_legacy`].
pub fn start_legacy(plugin: LegacyPlugin) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    poller().add(Arc::new(LegacySource { id, plugin }));
    ensure_ticker();
    id
}

/// Unregister a legacy plugin (unlinks it on plugin-main if linked).
pub fn stop_legacy(handle: u64) {
    let key = SourceKey::Legacy(handle);
    if is_plugin_main() {
        poller().remove(key);
    } else {
        let _ = plugin_main().call_api(move || poller().remove(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn publish_and_read() {
        let p = Poller::new(|_, _, _| true, ProcessList::default);
        p.slot.store(Some(Arc::new(PositionalFrame {
            identity: "p".into(),
            ..Default::default()
        })));
        assert_eq!(p.frame().unwrap().identity, "p");
        p.slot.store(None);
        assert!(p.frame().is_none());
    }

    #[test]
    fn context_prefix_rule() {
        assert_eq!(prefixed_context(b"Game", b"w"), b"Game\0w");
        assert!(prefixed_context(b"Game", b"").is_empty());
        assert_eq!(prefixed_context(b"", b"w"), b"\0w");
    }

    #[test]
    fn frame_finiteness() {
        let mut f = PositionalFrame::default();
        assert!(f.is_finite());
        f.camera_axis[2] = f32::NAN;
        assert!(!f.is_finite());
    }

    #[test]
    fn process_list_contains_self() {
        let l = ProcessList::running();
        assert_eq!(l.names.len(), l.pids.len());
        assert!(l.pids.contains(&(std::process::id() as u64)));
    }

    /// Scripted source.
    struct Mock {
        key: u64,
        link: Mutex<Vec<u8>>, // codes returned by successive try_link
        fetch: Mutex<Vec<Option<PositionalFrame>>>,
        conn: Mutex<Option<ConnId>>,
        log: Arc<Mutex<Vec<String>>>,
        links: AtomicU32,
    }
    impl Mock {
        fn new(key: u64, log: &Arc<Mutex<Vec<String>>>) -> Arc<Self> {
            Arc::new(Self {
                key,
                link: Mutex::new(vec![]),
                fetch: Mutex::new(vec![]),
                conn: Mutex::new(Some(ConnId(7))),
                log: Arc::clone(log),
                links: AtomicU32::new(0),
            })
        }
    }
    fn frame(ctx: &[u8], id: &str, x: f32) -> PositionalFrame {
        PositionalFrame {
            avatar_pos: [x, 0.0, 0.0],
            context: ctx.to_vec(),
            identity: id.into(),
            ..Default::default()
        }
    }
    impl Source for Mock {
        fn key(&self) -> SourceKey {
            SourceKey::Legacy(self.key)
        }
        fn name(&self) -> String {
            format!("mock{}", self.key)
        }
        fn try_link(&self, procs: &ProcessList) -> u8 {
            self.links.fetch_add(1, Ordering::SeqCst);
            self.log
                .lock()
                .push(format!("init{}:{}", self.key, procs.names.len()));
            let mut l = self.link.lock();
            if l.is_empty() {
                Pdec::ERROR_TEMP
            } else {
                l.remove(0)
            }
        }
        fn fetch(&self) -> Option<PositionalFrame> {
            self.log.lock().push(format!("fetch{}", self.key));
            let mut f = self.fetch.lock();
            if f.is_empty() {
                None
            } else {
                f.remove(0)
            }
        }
        fn unlink(&self) {
            self.log.lock().push(format!("shutdown{}", self.key));
        }
        fn context_connection(&self) -> Option<ConnId> {
            *self.conn.lock()
        }
    }

    type Sent = Arc<Mutex<Vec<(ConnId, Vec<u8>, String)>>>;

    fn poller_with_log() -> (Poller, Sent, Arc<Mutex<Vec<String>>>) {
        let sent: Sent = Arc::default();
        let s2 = Arc::clone(&sent);
        let p = Poller::new(
            move |c, ctx, id| {
                s2.lock().push((c, ctx, id));
                true
            },
            || ProcessList {
                names: vec![CString::new("game").unwrap()],
                pids: vec![42],
            },
        );
        (p, sent, Arc::default())
    }

    #[test]
    fn init_retries_every_second_until_ok_then_fetches_each_tick() {
        let (p, sent, log) = poller_with_log();
        let m = Mock::new(1, &log);
        *m.link.lock() = vec![Pdec::ERROR_TEMP, Pdec::OK];
        *m.fetch.lock() = vec![
            Some(frame(b"G\0w", "me", 1.0)),
            Some(frame(b"G\0w", "me", 2.0)),
            Some(frame(b"G\0x", "me", 3.0)),
        ];
        p.add(m.clone());
        let t0 = Instant::now();
        p.tick(t0);
        assert_eq!(m.links.load(Ordering::SeqCst), 1);
        // Within the second: no retry.
        p.tick(t0 + Duration::from_millis(500));
        assert_eq!(m.links.load(Ordering::SeqCst), 1);
        assert!(p.frame().is_none());
        // After a second: link and immediate fetch.
        p.tick(t0 + Duration::from_millis(1000));
        assert_eq!(p.linked(), Some(SourceKey::Legacy(1)));
        assert_eq!(p.frame().unwrap().avatar_pos[0], 1.0);
        assert_eq!(*log.lock(), vec!["init1:1", "init1:1", "fetch1"]);
        // Linked: fetch on every tick, no init.
        p.tick(t0 + Duration::from_millis(1020));
        assert_eq!(p.frame().unwrap().avatar_pos[0], 2.0);
        // Context sent once for the first frame, again only on change.
        p.tick(t0 + Duration::from_millis(1040));
        assert_eq!(
            *sent.lock(),
            vec![
                (ConnId(7), b"G\0w".to_vec(), "me".to_string()),
                (ConnId(7), b"G\0x".to_vec(), "me".to_string()),
            ]
        );
        // Fetch fails: shutdown, unlink, empty context, cleared frame.
        p.tick(t0 + Duration::from_millis(1060));
        assert!(p.linked().is_none());
        assert!(p.frame().is_none());
        assert_eq!(log.lock().last().unwrap(), "shutdown1");
        assert_eq!(
            sent.lock().last().unwrap(),
            &(ConnId(7), Vec::new(), String::new())
        );
        // Relinking stays throttled to once per second since the last
        // attempt (t0 + 1000 ms).
        let n = m.links.load(Ordering::SeqCst);
        p.tick(t0 + Duration::from_millis(1080));
        p.tick(t0 + Duration::from_millis(1980));
        assert_eq!(m.links.load(Ordering::SeqCst), n);
        p.tick(t0 + Duration::from_millis(2000));
        assert_eq!(m.links.load(Ordering::SeqCst), n + 1);
    }

    #[test]
    fn init_ok_but_fetch_failing_inits_at_most_once_per_second() {
        let (p, _sent, log) = poller_with_log();
        let m = Mock::new(1, &log);
        // Every init succeeds, every fetch fails (game in a menu).
        *m.link.lock() = vec![Pdec::OK; 100];
        p.add(m.clone());
        let t0 = Instant::now();
        // Three seconds of 20 ms ticks.
        for i in 0..150u64 {
            p.tick(t0 + Duration::from_millis(i * 20));
        }
        // Inits at 0, 1000, 2000 ms only; each followed by fetch + shutdown.
        assert_eq!(m.links.load(Ordering::SeqCst), 3);
        let fetches = log.lock().iter().filter(|l| *l == "fetch1").count();
        let shutdowns = log.lock().iter().filter(|l| *l == "shutdown1").count();
        assert_eq!((fetches, shutdowns), (3, 3));
        assert!(p.linked().is_none());
        // A newcomer is still tried on the next tick (after the first source,
        // which now fails to link).
        m.link.lock().clear();
        let n = Mock::new(2, &log);
        p.add(n.clone());
        p.tick(t0 + Duration::from_millis(3000) + Duration::from_millis(1));
        assert_eq!(n.links.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_context_send_is_retried_on_next_fetch() {
        let sent: Sent = Arc::default();
        let s2 = Arc::clone(&sent);
        let fail = Arc::new(AtomicBool::new(true));
        let f2 = Arc::clone(&fail);
        let p = Poller::new(
            move |c, ctx, id| {
                s2.lock().push((c, ctx, id));
                !f2.load(Ordering::SeqCst)
            },
            ProcessList::default,
        );
        let log = Arc::default();
        let m = Mock::new(1, &log);
        *m.link.lock() = vec![Pdec::OK];
        *m.fetch.lock() = vec![
            Some(frame(b"G\0w", "me", 1.0)),
            Some(frame(b"G\0w", "me", 2.0)),
            Some(frame(b"G\0w", "me", 3.0)),
            Some(frame(b"", "", 4.0)),
            Some(frame(b"", "", 5.0)),
            Some(frame(b"", "", 6.0)),
        ];
        p.add(m.clone());
        let t0 = Instant::now();
        let want = (ConnId(7), b"G\0w".to_vec(), "me".to_string());
        // Link + first fetch: send fails (e.g. Busy).
        p.tick(t0);
        assert_eq!(*sent.lock(), vec![want.clone()]);
        // Unchanged context, but retried because it was not delivered.
        fail.store(false, Ordering::SeqCst);
        p.tick(t0 + Duration::from_millis(20));
        assert_eq!(*sent.lock(), vec![want.clone(), want.clone()]);
        // Delivered: no more sends while unchanged.
        p.tick(t0 + Duration::from_millis(40));
        assert_eq!(sent.lock().len(), 2);
        // A change to the empty context that fails is retried too.
        fail.store(true, Ordering::SeqCst);
        p.tick(t0 + Duration::from_millis(60));
        assert_eq!(sent.lock().len(), 3);
        fail.store(false, Ordering::SeqCst);
        p.tick(t0 + Duration::from_millis(80));
        let empty = (ConnId(7), Vec::new(), String::new());
        assert_eq!(sent.lock()[3], empty);
        p.tick(t0 + Duration::from_millis(100));
        assert_eq!(sent.lock().len(), 4);
    }

    #[test]
    fn next_due_follows_link_state() {
        let (p, _sent, log) = poller_with_log();
        let t0 = Instant::now();
        // Nothing registered: nothing to do, ever.
        assert_eq!(p.next_due(t0), None);
        let m = Mock::new(1, &log);
        *m.link.lock() = vec![Pdec::ERROR_TEMP, Pdec::OK];
        *m.fetch.lock() = vec![Some(frame(b"", "", 1.0)); 2];
        p.add(m.clone());
        // A newcomer is due at once.
        assert_eq!(p.next_due(t0), Some(t0));
        // Failed attempt: the next one a second later, not every 20 ms.
        p.tick(t0);
        assert_eq!(p.next_due(t0), Some(t0 + INIT_INTERVAL));
        // Linked (with the immediate fetch): fetch cadence from there.
        let t1 = t0 + INIT_INTERVAL;
        p.tick(t1);
        assert_eq!(p.linked(), Some(SourceKey::Legacy(1)));
        assert_eq!(p.next_due(t1), Some(t1 + FETCH_INTERVAL));
        let t2 = t1 + FETCH_INTERVAL;
        p.tick(t2);
        assert_eq!(p.next_due(t2), Some(t2 + FETCH_INTERVAL));
        // Fetch fails: unlinked, relink throttled from the last attempt.
        p.tick(t2 + FETCH_INTERVAL);
        assert!(p.linked().is_none());
        assert_eq!(p.next_due(t2), Some(t1 + INIT_INTERVAL));
        // Removed: nothing scheduled.
        p.remove(SourceKey::Legacy(1));
        assert_eq!(p.next_due(t2), None);
    }

    #[test]
    fn next_due_is_none_once_every_source_failed_permanently() {
        let (p, _sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        *a.link.lock() = vec![Pdec::ERROR_PERM];
        p.add(a.clone());
        let t0 = Instant::now();
        p.tick(t0);
        assert_eq!(p.next_due(t0), None);
        // A new source brings the init retry back, immediately.
        let b = Mock::new(2, &log);
        p.add(b.clone());
        assert_eq!(p.next_due(t0), Some(t0));
        p.tick(t0);
        assert_eq!(a.links.load(Ordering::SeqCst), 1);
        assert_eq!(b.links.load(Ordering::SeqCst), 1);
        assert_eq!(p.next_due(t0), Some(t0 + INIT_INTERVAL));
        // Removing a linked source while linked also clears the fetch timer.
        *b.link.lock() = vec![Pdec::OK];
        *b.fetch.lock() = vec![Some(frame(b"", "", 1.0)); 2];
        p.tick(t0 + INIT_INTERVAL);
        assert_eq!(p.linked(), Some(SourceKey::Legacy(2)));
        p.remove(SourceKey::Legacy(2));
        assert_eq!(p.next_due(t0), None);
    }

    #[test]
    fn ticker_parks_waits_or_ticks_by_deadline() {
        let now = Instant::now();
        assert_eq!(ticker_step(None, now), TickerStep::Park);
        assert_eq!(
            ticker_step(Some(now + FETCH_INTERVAL), now),
            TickerStep::Wait(FETCH_INTERVAL)
        );
        assert_eq!(ticker_step(Some(now), now), TickerStep::Tick);
        assert_eq!(
            ticker_step(Some(now), now + Duration::from_millis(5)),
            TickerStep::Tick
        );
    }

    #[test]
    fn perm_error_stops_retrying_and_order_decides() {
        let (p, _sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        let b = Mock::new(2, &log);
        *a.link.lock() = vec![Pdec::ERROR_PERM];
        *b.link.lock() = vec![Pdec::ERROR_TEMP, Pdec::OK];
        *b.fetch.lock() = vec![Some(frame(b"", "", 0.0)); 3];
        p.add(a.clone());
        p.add(b.clone());
        p.add(b.clone()); // duplicate ignored
        let t0 = Instant::now();
        p.tick(t0);
        p.tick(t0 + INIT_INTERVAL);
        assert_eq!(a.links.load(Ordering::SeqCst), 1);
        assert_eq!(b.links.load(Ordering::SeqCst), 2);
        assert_eq!(p.linked(), Some(SourceKey::Legacy(2)));
        assert!(p.diagnostics().contains("mock1: unsupported"));
        assert!(p.diagnostics().contains("mock2: linked"));
    }

    #[test]
    fn first_ok_wins_and_later_sources_are_not_initialized() {
        let (p, _sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        let b = Mock::new(2, &log);
        *a.link.lock() = vec![Pdec::OK];
        *a.fetch.lock() = vec![Some(frame(b"", "", 0.0))];
        p.add(a.clone());
        p.add(b.clone());
        p.tick(Instant::now());
        assert_eq!(b.links.load(Ordering::SeqCst), 0);
        assert_eq!(p.linked(), Some(SourceKey::Legacy(1)));
    }

    #[test]
    fn remove_unlinks_and_clears_context() {
        let (p, sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        *a.link.lock() = vec![Pdec::OK];
        *a.fetch.lock() = vec![Some(frame(b"G\0c", "id", 1.0))];
        p.add(a.clone());
        p.tick(Instant::now());
        assert!(p.frame().is_some());
        p.remove(SourceKey::Legacy(1));
        assert!(p.frame().is_none());
        assert!(p.is_empty());
        assert_eq!(log.lock().last().unwrap(), "shutdown1");
        assert_eq!(sent.lock().len(), 2);
        assert_eq!(sent.lock()[1], (ConnId(7), Vec::new(), String::new()));
        // Removing an unknown / unlinked source does nothing.
        p.remove(SourceKey::Legacy(1));
        let b = Mock::new(2, &log);
        p.add(b.clone());
        p.remove(SourceKey::Legacy(2));
        assert!(!log.lock().contains(&"shutdown2".to_string()));
    }

    #[test]
    fn non_finite_frames_are_not_published_but_stay_linked() {
        let (p, _sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        *a.link.lock() = vec![Pdec::OK];
        *a.fetch.lock() = vec![
            Some(frame(b"", "", f32::INFINITY)),
            Some(frame(b"", "", 5.0)),
        ];
        p.add(a.clone());
        let t = Instant::now();
        p.tick(t);
        assert!(p.frame().is_none());
        assert_eq!(p.linked(), Some(SourceKey::Legacy(1)));
        p.tick(t + FETCH_INTERVAL);
        assert_eq!(p.frame().unwrap().avatar_pos[0], 5.0);
    }

    #[test]
    fn connection_change_clears_old_and_none_sends_nothing() {
        let (p, sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        *a.link.lock() = vec![Pdec::OK];
        *a.fetch.lock() = vec![Some(frame(b"G\0c", "i", 0.0)); 4];
        p.add(a.clone());
        let t = Instant::now();
        p.tick(t);
        *a.conn.lock() = Some(ConnId(8));
        p.tick(t + FETCH_INTERVAL);
        *a.conn.lock() = None;
        p.tick(t + FETCH_INTERVAL * 2);
        p.tick(t + FETCH_INTERVAL * 3);
        assert_eq!(
            *sent.lock(),
            vec![
                (ConnId(7), b"G\0c".to_vec(), "i".to_string()),
                (ConnId(7), Vec::new(), String::new()),
                (ConnId(8), b"G\0c".to_vec(), "i".to_string()),
                (ConnId(8), Vec::new(), String::new()),
            ]
        );
    }

    #[test]
    fn empty_context_is_not_resent_and_unlink_after_empty_sends_nothing() {
        let (p, sent, log) = poller_with_log();
        let a = Mock::new(1, &log);
        *a.link.lock() = vec![Pdec::OK];
        *a.fetch.lock() = vec![Some(frame(b"", "", 0.0)); 2];
        p.add(a.clone());
        let t = Instant::now();
        p.tick(t);
        p.tick(t + FETCH_INTERVAL);
        p.tick(t + FETCH_INTERVAL * 2); // fetch fails -> unlink
                                        // An empty context equals "nothing sent": no message at all.
        assert!(sent.lock().is_empty());
    }

    #[test]
    fn modern_plugin_end_to_end_sends_context_to_bound_connection_once() {
        use crate::plugin_host::loader::{self, fixtures::build};
        use crate::plugin_host::testing::{fake_lock, FakeCall, FakeConnection};
        use crate::plugin_host::{manager, Activation};
        let _g = fake_lock();
        let m = manager();
        let fake = FakeConnection::new();
        fake.update(|s| s.synchronized = true);
        let dyn_conn: Arc<dyn HostConnection> = fake.clone();
        let conn = m.connections.register(&dyn_conn, 1);
        let lib = loader::open(&build("positional_plugin.cpp", "positional_e2e", &[])).unwrap();
        let key = "test:positional-e2e".to_string();
        let plugin = m
            .activate(Activation {
                key: key.clone(),
                path: lib.realpath.clone(),
                symbols: loader::resolve(&lib).unwrap(),
                library: Some(Arc::clone(&lib)),
                granted_caps: 0,
                extension_allowed: false,
                positional_enabled: true,
                keyboard_enabled: false,
                audio_hooks_enabled: false,
                binding: crate::plugin_host::binding::BindingPolicy::BoundConnection,
                follow_focus: false,
            })
            .unwrap();
        if plugin.audio_connection() != Some(conn) {
            m.bind_to_connection(&key, conn).unwrap();
        }
        // The fixture declares no features (Mumble polls on the exports).
        let p2 = Arc::clone(&plugin);
        plugin_main().call_api(move || start(&p2)).unwrap();
        let ctx = |c: &FakeCall| matches!(c, FakeCall::SetPluginContext { .. });
        let end = Instant::now() + Duration::from_secs(5);
        while fake.calls().iter().filter(|c| ctx(c)).count() == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Several more fetches; the unchanged context is not resent.
        std::thread::sleep(FETCH_INTERVAL * 5);
        let sent: Vec<FakeCall> = fake.calls().into_iter().filter(ctx).collect();
        assert_eq!(
            sent,
            vec![FakeCall::SetPluginContext {
                context: b"SharedGame\0world".to_vec(),
                identity: "player".into(),
            }]
        );
        assert_eq!(current().unwrap().plugin, Some(plugin.id));
        assert!(poller().diagnostics().contains("Fixture: linked"));
        // Disable: unlink before shutdown, empty context, frame cleared.
        m.deactivate(plugin.id).unwrap();
        assert!(current().is_none_or(|f| f.plugin != Some(plugin.id)));
        let sent: Vec<FakeCall> = fake.calls().into_iter().filter(ctx).collect();
        assert_eq!(
            sent.last().unwrap(),
            &FakeCall::SetPluginContext {
                context: Vec::new(),
                identity: String::new(),
            }
        );
        assert!(!poller().diagnostics().contains("Fixture"));
    }
}
