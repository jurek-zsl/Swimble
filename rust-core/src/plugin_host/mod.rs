//! Swimble plugin host: Mumble-compatible plugin loading plus the Swimble
//! extension ABI. See `ARCHITECTURE.md` in this directory for the module map,
//! threading model and ownership rules.
//!
//! The central types live here:
//! * [`PluginManager`] — the process-wide singleton ([`manager`]) owning the
//!   connection registry, curator, host mirror, event sink, records and the
//!   set of active plugins.
//! * [`LoadedPlugin`] — one active plugin (id, key, symbols, binding, state,
//!   extension attachment).
//! * [`HostError`] — the error type of every host operation, convertible to
//!   Mumble error codes and Swimble status codes.
//!
//! `client.rs` registers every connection as a [`connections::HostConnection`]
//! and posts [`events::HostEvent`]s; Swift drives everything else through
//! `crate::plugin_ffi`. `crate::plugins` is the thin "Advanced audio →
//! positional plugin" path on top of this host.

pub mod api_v1;
pub mod audio_hooks;
pub mod binding;
pub mod bridge;
pub mod bundle;
pub mod connections;
pub mod curator;
pub mod dispatcher;
pub mod events;
pub mod ext;
pub mod host_mirror;
pub mod ids;
pub mod keycodes;
pub mod legacy;
pub mod loader;
pub mod mumble_ffi;
pub mod positional;
pub mod records;
#[doc(hidden)]
pub mod testing;

pub use crate::plugin_ffi::{PluginError, PluginInfo, PluginUiDelegate};

use self::api_v1::ApiTable;
use self::binding::{Binding, BindingPolicy, Delivery, Lifecycle, WorldView};
use self::connections::{ConnId, ConnectionRegistry, HostConnection};
use self::curator::{Curator, LeakReport};
use self::dispatcher::{is_plugin_main, plugin_main, CallError};
use self::events::{EventSink, HostEvent};
use self::ext::abi::{SWIMBLE_CAP_ALL_V1, SWIMBLE_CAP_MULTI_CONNECTION};
use self::ext::Attachment;
use self::host_mirror::HostMirror;
use self::ids::PluginId;
use self::loader::{Library, PluginSymbols};
use self::mumble_ffi::{ErrorCode, Feature, MumbleVersion};
use self::records::RecordStore;
use parking_lot::{Mutex, RwLock};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How long `enable`/`disable` wait for plugin-main (plugin init can be slow).
/// These calls block their caller: never make them from the MainActor or a
/// tokio worker (the uniffi surface runs them on a helper thread).
pub const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest `deactivate` waits for a running `mumble_hasUpdate` /
/// `mumble_getUpdateDownloadURL` call of the same plugin before
/// `mumble_shutdown` (update checks run off plugin-main, as in Mumble).
pub const UPDATE_CHECK_SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

/// Keys of plugins with an update check in flight (see `plugin_ffi`). One
/// check per plugin at a time, so a plugin that blocks forever costs one
/// thread, not one per check, and is never re-entered by a second check.
static UPDATE_CHECKS: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

/// Claim the update-check slot of `key`; `None` if a check is still running.
/// The slot is released when the guard drops (also on panic).
pub fn claim_update_check(key: &str) -> Option<UpdateCheckGuard> {
    UPDATE_CHECKS
        .lock()
        .insert(key.to_string())
        .then(|| UpdateCheckGuard(key.to_string()))
}

/// Whether an update check of `key` is in flight.
pub fn update_check_running(key: &str) -> bool {
    UPDATE_CHECKS.lock().contains(key)
}

/// See [`claim_update_check`].
#[derive(Debug)]
pub struct UpdateCheckGuard(String);

impl Drop for UpdateCheckGuard {
    fn drop(&mut self) {
        UPDATE_CHECKS.lock().remove(&self.0);
    }
}

impl From<CallError> for HostError {
    fn from(e: CallError) -> Self {
        match e {
            CallError::Timeout => HostError::Timeout,
            CallError::Panicked => HostError::Internal("panic on plugin-main".into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Error type of every host operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    /// The named function is a stub in this build.
    Unimplemented(&'static str),
    InvalidPluginId,
    /// Unknown, dead, or (for bound plugins) invisible connection.
    ConnectionNotFound,
    NoActiveConnection,
    NotSynchronized,
    UserNotFound,
    ChannelNotFound,
    /// Comment/description announced but not fetched yet.
    UnsynchronizedBlob,
    DataTooBig,
    DataIdTooLong,
    UnsupportedByServer,
    InvalidApiVersion,
    Timeout,
    Detached,
    Busy,
    RateLimited,
    TooLarge,
    Denied(String),
    InvalidArgument(String),
    NotFound(String),
    /// The library could not be loaded/resolved.
    Load(String),
    /// `mumble_init` failed (message includes the code).
    InitFailed(String),
    /// `plugins.json` has not been loaded.
    RecordsNotLoaded,
    /// The library (with this sha256) is not trusted yet, or changed since it
    /// was trusted: Swift shows the trust dialog and calls `trust`.
    TrustRequired {
        sha256: String,
    },
    Io(String),
    Internal(String),
}

impl HostError {
    /// The matching `Mumble_ErrorCode`.
    pub fn to_mumble(&self) -> i32 {
        use HostError::*;
        match self {
            InvalidPluginId => ErrorCode::INVALID_PLUGIN_ID,
            ConnectionNotFound => ErrorCode::CONNECTION_NOT_FOUND,
            NoActiveConnection => ErrorCode::NO_ACTIVE_CONNECTION,
            NotSynchronized => ErrorCode::CONNECTION_UNSYNCHRONIZED,
            UserNotFound => ErrorCode::USER_NOT_FOUND,
            ChannelNotFound => ErrorCode::CHANNEL_NOT_FOUND,
            UnsynchronizedBlob => ErrorCode::UNSYNCHRONIZED_BLOB,
            DataTooBig | TooLarge => ErrorCode::DATA_TOO_BIG,
            DataIdTooLong => ErrorCode::DATA_ID_TOO_LONG,
            UnsupportedByServer => ErrorCode::OPERATION_UNSUPPORTED_BY_SERVER,
            InvalidApiVersion => ErrorCode::INVALID_API_VERSION,
            Timeout => ErrorCode::API_REQUEST_TIMEOUT,
            Internal(_) => ErrorCode::INTERNAL_ERROR,
            _ => ErrorCode::GENERIC_ERROR,
        }
    }

    /// The matching `swimble_status_t`.
    pub fn to_swimble(&self) -> i32 {
        use self::ext::abi::*;
        use HostError::*;
        match self {
            Unimplemented(_) | UnsupportedByServer | InvalidApiVersion => SWIMBLE_UNSUPPORTED,
            Denied(_) | TrustRequired { .. } => SWIMBLE_DENIED,
            InvalidArgument(_) | DataIdTooLong => SWIMBLE_INVALID_ARG,
            Detached => SWIMBLE_DETACHED,
            Busy => SWIMBLE_BUSY,
            InvalidPluginId | ConnectionNotFound | NoActiveConnection | UserNotFound
            | ChannelNotFound | NotFound(_) => SWIMBLE_NOT_FOUND,
            Timeout => SWIMBLE_TIMEOUT,
            RateLimited => SWIMBLE_RATE_LIMITED,
            TooLarge | DataTooBig => SWIMBLE_TOO_LARGE,
            NotSynchronized | UnsynchronizedBlob => SWIMBLE_BUSY,
            Load(_) | InitFailed(_) | RecordsNotLoaded | Io(_) | Internal(_) => SWIMBLE_INTERNAL,
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use HostError::*;
        match self {
            Unimplemented(what) => write!(f, "{what} is not implemented yet"),
            Denied(m) => write!(f, "denied: {m}"),
            InvalidArgument(m) => write!(f, "invalid argument: {m}"),
            NotFound(m) => write!(f, "not found: {m}"),
            Load(m) => write!(f, "load failed: {m}"),
            InitFailed(m) => write!(f, "mumble_init failed: {m}"),
            TrustRequired { sha256 } => write!(f, "library {sha256} is not trusted"),
            Io(m) => write!(f, "I/O error: {m}"),
            Internal(m) => write!(f, "internal error: {m}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for HostError {}

// ---------------------------------------------------------------------------
// LoadedPlugin
// ---------------------------------------------------------------------------

/// Lifecycle state of a [`LoadedPlugin`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PluginState {
    /// Between `registerAPIFunctions` and the end of `mumble_init`.
    Initializing = 0,
    /// Receiving callbacks.
    Active = 1,
    /// Inside the disable sequence.
    ShuttingDown = 2,
    /// Shut down; the id is dead.
    Shutdown = 3,
}

impl PluginState {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => PluginState::Initializing,
            1 => PluginState::Active,
            2 => PluginState::ShuttingDown,
            _ => PluginState::Shutdown,
        }
    }
}

/// One plugin between enable and disable. Shared via `Arc`; the library stays
/// mapped forever even after the last `Arc` is dropped.
pub struct LoadedPlugin {
    pub id: PluginId,
    pub key: String,
    pub path: PathBuf,
    pub symbols: Arc<PluginSymbols>,
    /// `None` for symbol tables built in tests.
    pub library: Option<Arc<Library>>,
    pub api: ApiTable,
    /// API version the plugin requested.
    pub api_version: MumbleVersion,
    pub name: String,
    state: AtomicU8,
    binding: Mutex<Binding>,
    /// Lock-free copy of the connection audio hooks and positional data use
    /// (`ConnId::NONE` when none); republished after every binding change.
    audio_conn: AtomicI32,
    keyboard: AtomicBool,
    audio_hooks: AtomicBool,
    granted_caps: AtomicU64,
    ext: Mutex<Option<Arc<Attachment>>>,
}

impl fmt::Debug for LoadedPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedPlugin")
            .field("id", &self.id)
            .field("key", &self.key)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl LoadedPlugin {
    pub fn state(&self) -> PluginState {
        PluginState::from_u8(self.state.load(Ordering::Acquire))
    }

    fn set_state(&self, s: PluginState) {
        self.state.store(s as u8, Ordering::Release);
    }

    /// Copy of the binding state.
    pub fn binding(&self) -> Binding {
        self.binding.lock().clone()
    }

    /// `policy`, downgraded to `BoundConnection` unless the plugin holds
    /// `SWIMBLE_CAP_MULTI_CONNECTION`.
    fn effective_policy(&self, policy: BindingPolicy) -> BindingPolicy {
        if policy == BindingPolicy::AllConnections
            && self.granted_caps() & SWIMBLE_CAP_MULTI_CONNECTION == 0
        {
            BindingPolicy::BoundConnection
        } else {
            policy
        }
    }

    /// The connection whose audio this plugin's hooks see (its bound
    /// connection; under `AllConnections` the focused/first one). Lock-free,
    /// safe on audio threads.
    pub fn audio_connection(&self) -> Option<ConnId> {
        match self.audio_conn.load(Ordering::Acquire) {
            ConnId::NONE => None,
            raw => Some(ConnId(raw)),
        }
    }

    /// Whether audio hooks are allowed for this plugin (record switch).
    pub fn audio_hooks_enabled(&self) -> bool {
        self.audio_hooks.load(Ordering::Acquire)
    }

    /// Toggle audio hooks at runtime and rebuild the real-time hook list.
    pub fn set_audio_hooks_enabled(&self, on: bool) {
        self.audio_hooks.store(on, Ordering::Release);
        audio_hooks::refresh();
    }

    /// Apply a binding mutation on plugin-main: run `f` under the binding lock,
    /// then — with the lock released — deliver the resulting callbacks and,
    /// if the active connection or policy changed, republish
    /// [`Self::audio_connection`], send `SWIMBLE_EV_BINDING_CHANGED`, refresh
    /// the audio-hook list and tell Swift (`plugins_changed`). Returns whether
    /// the binding changed.
    fn apply_binding(
        &self,
        m: &PluginManager,
        view: &WorldView<'_>,
        f: impl FnOnce(&mut Binding, &WorldView<'_>) -> Vec<Delivery>,
    ) -> bool {
        let (old, new, policy, deliveries) = {
            let mut b = self.binding.lock();
            let old = (b.active_connection(view), b.policy);
            let deliveries = f(&mut b, view);
            let new = (b.active_connection(view), b.policy);
            (old, new, b.policy, deliveries)
        };
        for d in deliveries {
            self.deliver_lifecycle(m, d);
        }
        if old == new {
            return false;
        }
        self.audio_conn
            .store(new.0.map_or(ConnId::NONE, ConnId::raw), Ordering::Release);
        if let Some(att) = self.attachment() {
            let ev = ext::binding_changed_event(new.0, old.0, policy);
            att.deliver(&ev.as_abi());
        }
        audio_hooks::refresh();
        m.notify_plugins_changed();
        true
    }

    /// Whether events/API calls for `conn` are visible to this plugin.
    pub fn admits(&self, conn: ConnId) -> bool {
        self.binding.lock().admits(conn)
    }

    /// What `getActiveServerConnection` reports.
    pub fn active_connection(&self, m: &PluginManager) -> Option<ConnId> {
        let (focused, conns) = m.world();
        let view = WorldView {
            focused,
            conns: &conns,
        };
        self.binding.lock().active_connection(&view)
    }

    pub fn keyboard_enabled(&self) -> bool {
        self.keyboard.load(Ordering::Relaxed)
    }

    pub fn set_keyboard_enabled(&self, on: bool) {
        self.keyboard.store(on, Ordering::Relaxed);
    }

    pub fn granted_caps(&self) -> u64 {
        self.granted_caps.load(Ordering::Acquire)
    }

    /// Update the grant bits (also on the extension instance, if attached).
    /// Does not touch the binding; use [`PluginManager::set_grants`], which
    /// also downgrades an `AllConnections` policy when
    /// `SWIMBLE_CAP_MULTI_CONNECTION` is revoked.
    fn store_granted_caps(&self, caps: u64) {
        let caps = caps & SWIMBLE_CAP_ALL_V1;
        self.granted_caps.store(caps, Ordering::Release);
        if let Some(att) = self.attachment() {
            att.instance.set_granted_caps(caps);
        }
    }

    /// The extension attachment, if `swimble_plugin_attach` succeeded.
    pub fn attachment(&self) -> Option<Arc<Attachment>> {
        self.ext.lock().clone()
    }

    /// Capabilities requested through the extension ABI (0 for plain plugins).
    pub fn requested_caps(&self) -> u64 {
        self.attachment().map_or(0, |a| a.requested_caps())
    }

    /// Invoke the Mumble lifecycle callback for `d` (plugin-main only).
    fn deliver_lifecycle(&self, m: &PluginManager, d: Delivery) {
        let s = &self.symbols;
        // SAFETY: plugin exports with the documented signatures.
        unsafe {
            match d {
                Delivery::Connected(c) => {
                    if let Some(f) = s.on_server_connected {
                        f(c.raw())
                    }
                }
                Delivery::Replay(c) => {
                    self.replay_world(m, c);
                    return;
                }
                Delivery::Synchronized(c) => {
                    if let Some(f) = s.on_server_synchronized {
                        f(c.raw())
                    }
                }
                Delivery::Disconnected(c) => {
                    if let Some(f) = s.on_server_disconnected {
                        f(c.raw())
                    }
                }
            }
        }
        if let (Some(att), Some(ev)) = (self.attachment(), ext::lifecycle_event(d)) {
            att.deliver(&ev.as_abi());
        }
    }

    /// Synthesize the initial-sync callbacks of `conn` from its snapshot:
    /// `onChannelAdded` for every channel, then `onUserAdded` and
    /// `onChannelEntered(prev = -1)` for every user (plugin-main only).
    fn replay_world(&self, m: &PluginManager, conn: ConnId) {
        let Some(c) = m.connections.get(conn) else {
            return;
        };
        let snap = c.snapshot();
        let s = &self.symbols;
        // SAFETY: plugin exports with the documented signatures.
        unsafe {
            if let Some(f) = s.on_channel_added {
                for ch in &snap.channels {
                    f(conn.raw(), ch.id);
                }
            }
            for u in &snap.users {
                if let Some(f) = s.on_user_added {
                    f(conn.raw(), u.session);
                }
                if let Some(f) = s.on_channel_entered {
                    f(conn.raw(), u.session, -1, u.channel_id);
                }
            }
        }
    }

    /// Invoke the Mumble callback matching a non-lifecycle event, if the
    /// binding admits it (plugin-main only).
    fn deliver_mumble(&self, ev: &HostEvent) {
        use HostEvent::*;
        if let Some(c) = ev.conn() {
            if !ev.is_extension_only() && !self.admits(c) {
                return;
            }
        }
        let s = &self.symbols;
        // SAFETY: plugin exports with the documented signatures; pointers
        // passed outlive the calls.
        unsafe {
            match ev {
                ChannelEntered {
                    conn,
                    user,
                    prev,
                    new,
                } => {
                    if let Some(f) = s.on_channel_entered {
                        f(conn.raw(), *user, prev.unwrap_or(-1), *new)
                    }
                }
                ChannelExited {
                    conn,
                    user,
                    channel,
                } => {
                    if let Some(f) = s.on_channel_exited {
                        f(conn.raw(), *user, *channel)
                    }
                }
                UserAdded { conn, user } => {
                    if let Some(f) = s.on_user_added {
                        f(conn.raw(), *user)
                    }
                }
                UserRemoved { conn, user } => {
                    if let Some(f) = s.on_user_removed {
                        f(conn.raw(), *user)
                    }
                }
                ChannelAdded { conn, channel } => {
                    if let Some(f) = s.on_channel_added {
                        f(conn.raw(), *channel)
                    }
                }
                ChannelRemoved { conn, channel } => {
                    if let Some(f) = s.on_channel_removed {
                        f(conn.raw(), *channel)
                    }
                }
                ChannelRenamed { conn, channel } => {
                    if let Some(f) = s.on_channel_renamed {
                        f(conn.raw(), *channel)
                    }
                }
                UserTalkingStateChanged { conn, user, state } => {
                    if let Some(f) = s.on_user_talking_state_changed {
                        f(conn.raw(), *user, *state)
                    }
                }
                ReceiveData {
                    conn,
                    sender,
                    data,
                    data_id,
                } => {
                    if let (Some(f), Ok(id)) = (s.on_receive_data, CString::new(data_id.as_bytes()))
                    {
                        // Return value ignored, as upstream does.
                        let _ = f(conn.raw(), *sender, data.as_ptr(), data.len(), id.as_ptr());
                    }
                }
                KeyEvent { code, pressed } if self.keyboard_enabled() => {
                    if let Some(f) = s.on_key_event {
                        f(*code, *pressed)
                    }
                }
                _ => {}
            }
        }
    }

    /// Deliver an event routed to this plugin only (e.g. a server action
    /// result). Plugin-main only.
    fn deliver_routed(&self, ev: &HostEvent) {
        let Some(att) = self.attachment() else { return };
        if let HostEvent::ServerActionResult {
            conn,
            request,
            status,
            json,
            ..
        } = ev
        {
            let owned = ext::server_action_result_event(*conn, *request, *status, json);
            att.deliver(&owned.as_abi());
        }
    }

    /// Forward an event to the extension plugin, if attached and visible.
    fn deliver_extension(&self, ev: &HostEvent) {
        let Some(att) = self.attachment() else { return };
        if let Some(c) = ev.conn() {
            if !matches!(ev, HostEvent::FocusChanged { .. }) && !self.admits(c) {
                return;
            }
        }
        let need = ext::event_required_caps(ev);
        if att.instance.granted_caps() & need != need {
            return;
        }
        if let Some(owned) = ext::to_swimble_event(ev) {
            att.deliver(&owned.as_abi());
        }
    }
}

/// Withdraw everything an extension instance published or started through
/// its services (UI trees, shortcuts, prompts, chat hooks, timers, surfaces,
/// capture streams, audio sources, pending permission requests). Runs before
/// `on_detach`, with no host lock held, on both the disable path and the
/// `mumble_init`-failure path.
fn stop_services(inst: &ext::HostInstance) {
    ext::services::ui::clear_plugin(inst);
    ext::services::timers::cancel_all(inst);
    ext::services::video::end_all(inst);
    ext::services::capture::stop_all(inst);
    ext::services::audio::destroy_all(inst);
    ext::services::permissions::forget_plugin(inst);
}

// ---------------------------------------------------------------------------
// PluginManager
// ---------------------------------------------------------------------------

/// Everything needed to activate a plugin whose symbols are resolved.
pub struct Activation {
    pub key: String,
    pub path: PathBuf,
    pub symbols: PluginSymbols,
    pub library: Option<Arc<Library>>,
    /// Capability grants from the record.
    pub granted_caps: u64,
    /// Trusted for its hash and extension switched on.
    pub extension_allowed: bool,
    pub positional_enabled: bool,
    pub keyboard_enabled: bool,
    pub audio_hooks_enabled: bool,
    pub binding: BindingPolicy,
    pub follow_focus: bool,
}

/// The plugin host. One per process ([`manager`]); [`PluginManager::new`]
/// exists for tests of logic that does not call into plugins.
pub struct PluginManager {
    plugins: RwLock<BTreeMap<PluginId, Arc<LoadedPlugin>>>,
    pub connections: ConnectionRegistry,
    pub curator: Curator,
    pub mirror: HostMirror,
    pub events: EventSink,
    records: Mutex<Option<RecordStore>>,
    delegate: RwLock<Option<Arc<dyn PluginUiDelegate>>>,
    safe_mode: AtomicBool,
    /// Legacy (`getMumblePlugin`) plugins enabled from the plugin list, by
    /// record key. They have no plugin id or Mumble API; they only feed the
    /// positional poller.
    legacy: Mutex<BTreeMap<String, LegacyEntry>>,
}

/// A legacy plugin enabled through [`PluginManager::enable`].
#[derive(Clone, Debug)]
pub struct LegacyEntry {
    pub realpath: PathBuf,
    pub name: String,
    pub description: String,
    /// Poller handle; `None` while positional audio is switched off for it.
    pub handle: Option<u64>,
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new()
    }
}

/// The process-wide plugin manager. Its event sink drains on
/// `swimble-plugin-main`.
/// Names of the Mumble feature bits the UI cares about.
pub(crate) fn mumble_feature_names(features: u32) -> Vec<String> {
    let mut names = Vec::new();
    if features & mumble_ffi::Feature::POSITIONAL != 0 {
        names.push("positional".to_string());
    }
    if features & mumble_ffi::Feature::AUDIO != 0 {
        names.push("audio".to_string());
    }
    names
}

/// Number of plugins in the manager's map (initializing, active or shutting
/// down). Producers check [`has_plugins`] so that with nothing loaded they
/// skip building and queueing host events; such events would be dropped by
/// `dispatch_event` anyway, which only delivers to active plugins.
static LOADED_PLUGINS: AtomicUsize = AtomicUsize::new(0);

/// True when at least one plugin is loaded (see [`LOADED_PLUGINS`]). Cheap,
/// lock-free, and does not initialize the manager.
#[inline]
pub fn has_plugins() -> bool {
    LOADED_PLUGINS.load(Ordering::Acquire) != 0
}

pub fn manager() -> &'static PluginManager {
    static MANAGER: OnceLock<PluginManager> = OnceLock::new();
    MANAGER.get_or_init(|| {
        let m = PluginManager::new();
        m.events.set_notifier(|| {
            let _ = plugin_main().post(|| manager().pump_events());
        });
        // No periodic tick for `EventSink::post_rt`: nothing posts real-time
        // events, and a 10 ms timer thread would only cost idle wakeups. An
        // audio-thread producer must arrange for `take_rt_pending` to be called.
        m
    })
}

impl PluginManager {
    pub fn new() -> Self {
        Self {
            plugins: RwLock::new(BTreeMap::new()),
            connections: ConnectionRegistry::new(),
            curator: Curator::new(),
            mirror: HostMirror::new(),
            events: EventSink::default(),
            records: Mutex::new(None),
            delegate: RwLock::new(None),
            safe_mode: AtomicBool::new(false),
            legacy: Mutex::new(BTreeMap::new()),
        }
    }

    // -- lookup -------------------------------------------------------------

    /// A plugin by id (initializing, active or shutting down).
    pub fn plugin(&self, id: PluginId) -> Option<Arc<LoadedPlugin>> {
        self.plugins.read().get(&id).cloned()
    }

    pub fn plugin_by_key(&self, key: &str) -> Option<Arc<LoadedPlugin>> {
        self.plugins.read().values().find(|p| p.key == key).cloned()
    }

    /// All plugins in enable order (ids are monotonic).
    pub fn plugins(&self) -> Vec<Arc<LoadedPlugin>> {
        self.plugins.read().values().cloned().collect()
    }

    /// `(focused, [(conn, synchronized)])` for the binding state machine.
    pub fn world(&self) -> (Option<ConnId>, Vec<(ConnId, bool)>) {
        (self.connections.focused(), self.connections.sync_states())
    }

    /// Resolve a raw connection id for `plugin`: must be live and admitted by
    /// its binding, else [`HostError::ConnectionNotFound`] (Mumble code 5).
    pub fn resolve_connection(
        &self,
        plugin: &LoadedPlugin,
        raw: i32,
    ) -> Result<(ConnId, Arc<dyn HostConnection>), HostError> {
        let id = ConnId(raw);
        if !plugin.admits(id) {
            return Err(HostError::ConnectionNotFound);
        }
        let conn = self
            .connections
            .get(id)
            .ok_or(HostError::ConnectionNotFound)?;
        Ok((id, conn))
    }

    /// [`Self::resolve_connection`] that also requires synchronization
    /// ([`HostError::NotSynchronized`], Mumble code 11).
    pub fn resolve_synced_connection(
        &self,
        plugin: &LoadedPlugin,
        raw: i32,
    ) -> Result<(ConnId, Arc<dyn HostConnection>), HostError> {
        let (id, conn) = self.resolve_connection(plugin, raw)?;
        if !conn.snapshot().synchronized {
            return Err(HostError::NotSynchronized);
        }
        Ok((id, conn))
    }

    // -- delegate, records, modes -------------------------------------------

    pub fn set_delegate(&self, delegate: Option<Arc<dyn PluginUiDelegate>>) {
        *self.delegate.write() = delegate;
    }

    /// The Swift delegate, cloned out of the lock (call it without locks held).
    pub fn delegate(&self) -> Option<Arc<dyn PluginUiDelegate>> {
        self.delegate.read().clone()
    }

    /// Tell Swift the plugin list changed.
    pub fn notify_plugins_changed(&self) {
        if let Some(d) = self.delegate() {
            d.plugins_changed();
        }
    }

    pub fn safe_mode(&self) -> bool {
        self.safe_mode.load(Ordering::Relaxed)
    }

    pub fn set_safe_mode(&self, on: bool) {
        self.safe_mode.store(on, Ordering::Relaxed);
    }

    /// Load `plugins.json` from `path` (replacing any loaded store).
    pub fn load_records(&self, path: impl Into<PathBuf>) -> Result<(), HostError> {
        let store = RecordStore::load(path)?;
        *self.records.lock() = Some(store);
        Ok(())
    }

    /// Load the default `plugins.json` unless a store is already loaded.
    pub fn load_default_records(&self) -> Result<(), HostError> {
        if self.records.lock().is_some() {
            return Ok(());
        }
        let path = records::default_records_path()
            .ok_or_else(|| HostError::Io("no data directory".into()))?;
        self.load_records(path)
    }

    /// Run `f` on the loaded record store.
    pub fn with_records<R>(&self, f: impl FnOnce(&mut RecordStore) -> R) -> Result<R, HostError> {
        let mut guard = self.records.lock();
        let store = guard.as_mut().ok_or(HostError::RecordsNotLoaded)?;
        Ok(f(store))
    }

    // -- lifecycle -------------------------------------------------------------

    /// Enable the plugin with record `key`: re-hash the library, check trust,
    /// open + resolve it and [`Self::activate`] it. Blocking (hashing, I/O,
    /// plugin init): call from a helper thread, never the MainActor.
    ///
    /// The library's sha256 is recomputed on every enable and stored in the
    /// record; when it differs from `trusted_sha256` (first enable, or the file
    /// changed on disk) nothing is loaded and [`HostError::TrustRequired`] is
    /// returned so Swift can show the trust dialog (plan §1.6).
    pub fn enable(&'static self, key: &str) -> Result<(), HostError> {
        if self.plugin_by_key(key).is_some() || self.legacy_plugin(key).is_some() {
            return Ok(());
        }
        let path = self
            .with_records(|s| s.get(key).map(|r| r.path.clone()))?
            .ok_or_else(|| HostError::NotFound(key.to_string()))?;
        let sha256 = records::sha256_file(&path)?;
        let rec = self.with_records(|s| -> Result<_, HostError> {
            let r = s
                .get_mut(key)
                .ok_or_else(|| HostError::NotFound(key.to_string()))?;
            if r.lib_sha256.as_deref() != Some(sha256.as_str()) {
                r.lib_sha256 = Some(sha256.clone());
                let rec = r.clone();
                s.save()?;
                Ok(rec)
            } else {
                Ok(r.clone())
            }
        })??;
        if !rec.is_trusted() {
            return Err(HostError::TrustRequired { sha256 });
        }
        let lib = loader::open(&rec.path)?;
        let (kind, symbols) = loader::classify(&lib)?;
        if kind == loader::PluginKind::Legacy {
            return self.enable_legacy(&rec, &lib);
        }
        let info = loader::read_info(symbols, kind)?;
        let granted = ext::abi::names_to_caps(&rec.grants);
        let plugin = self.activate(Activation {
            key: rec.key.clone(),
            path: rec.path.clone(),
            symbols,
            library: Some(lib),
            granted_caps: granted,
            extension_allowed: rec.extension_enabled,
            positional_enabled: rec.positional_enabled,
            keyboard_enabled: rec.keyboard_enabled,
            audio_hooks_enabled: rec.audio_hooks_enabled,
            binding: rec.binding,
            follow_focus: rec.follow_focus,
        })?;
        let requested = plugin
            .attachment()
            .map(|a| ext::abi::caps_to_names(a.requested_caps()));
        let features = mumble_feature_names(plugin.symbols.features());
        self.with_records(|s| {
            if let Some(r) = s.get_mut(key) {
                r.enabled = true;
                r.features = features;
                if !plugin.name.is_empty() {
                    r.name = Some(plugin.name.clone());
                }
                // Installing never loads the library, so this is the first
                // time its own details are known. A manifest `<version>`
                // (then equal to `bundle_version`) wins, as in Mumble.
                r.author = info.author;
                r.description = info.description;
                if r.version.is_none() || r.version != r.bundle_version {
                    r.version = info
                        .version
                        .filter(|v| *v != mumble_ffi::MUMBLE_VERSION_UNKNOWN)
                        .map(|v| format!("{}.{}.{}", v.major, v.minor, v.patch));
                }
                if let Some(caps) = requested {
                    r.requested_caps = caps;
                }
            }
            s.save()
        })??;
        Ok(())
    }

    /// Enable a legacy plugin: validate it through the shim and register it
    /// with the positional poller (if positional audio is on for it).
    fn enable_legacy(
        &'static self,
        rec: &records::PluginRecord,
        lib: &Arc<Library>,
    ) -> Result<(), HostError> {
        if crate::plugins::legacy_path_loaded(&lib.realpath) {
            return Err(HostError::Denied(format!(
                "{} is already loaded as the positional plugin (Advanced audio); unload it there first",
                lib.realpath.display()
            )));
        }
        let plugin = legacy::load(lib)?;
        let (name, description) = (plugin.name.clone(), plugin.description.clone());
        let handle = if rec.positional_enabled {
            Some(positional::start_legacy(plugin))
        } else {
            drop(plugin);
            None
        };
        self.legacy.lock().insert(
            rec.key.clone(),
            LegacyEntry {
                realpath: lib.realpath.clone(),
                name: name.clone(),
                description: description.clone(),
                handle,
            },
        );
        self.with_records(|s| {
            if let Some(r) = s.get_mut(&rec.key) {
                r.enabled = true;
                r.features = vec!["positional".to_string()];
                if !name.is_empty() {
                    r.name = Some(name);
                }
                if r.description.is_none() && !description.is_empty() {
                    r.description = Some(description);
                }
            }
            s.save()
        })??;
        self.notify_plugins_changed();
        Ok(())
    }

    /// A legacy plugin enabled from the plugin list, by record key.
    pub fn legacy_plugin(&self, key: &str) -> Option<LegacyEntry> {
        self.legacy.lock().get(key).cloned()
    }

    /// Whether the legacy library at `realpath` is enabled (and polled) from
    /// the plugin list.
    pub fn legacy_active_for(&self, realpath: &std::path::Path) -> bool {
        self.legacy
            .lock()
            .values()
            .any(|e| e.handle.is_some() && e.realpath == realpath)
    }

    /// Disable the plugin with key `key` (see [`Self::deactivate`]).
    pub fn disable(&'static self, key: &str) -> Result<(), HostError> {
        if let Some(p) = self.plugin_by_key(key) {
            self.deactivate(p.id)?;
        }
        let legacy = self.legacy.lock().remove(key);
        if let Some(entry) = legacy {
            if let Some(h) = entry.handle {
                positional::stop_legacy(h);
            }
            self.notify_plugins_changed();
        }
        let _ = self.with_records(|s| {
            if let Some(r) = s.get_mut(key) {
                r.enabled = false;
            }
            s.save()
        });
        Ok(())
    }

    /// Run the Mumble 1.5 enable sequence on plugin-main (plan §1.3):
    /// `setMumbleInfo` → `getAPIVersion` (negotiate) → `registerAPIFunctions`
    /// → bind-before-init → [Swimble attach] → `mumble_init`, then
    /// `deactivateFeatures(POSITIONAL)` if positional is off. On init failure
    /// the plugin is removed again. Must be called on the global manager.
    pub fn activate(&'static self, req: Activation) -> Result<Arc<LoadedPlugin>, HostError> {
        if !is_plugin_main() {
            return plugin_main()
                .call_api_timeout(LIFECYCLE_TIMEOUT, move || self.activate(req))?;
        }
        // A library image is never activated twice (plugins keep global
        // state such as their id; a second mumble_shutdown would tear down
        // the first instance).
        if let Some(lib) = &req.library {
            if let Some(other) = self.plugins().into_iter().find(|p| {
                p.state() != PluginState::Shutdown
                    && p.library.as_ref().is_some_and(|l| Arc::ptr_eq(l, lib))
            }) {
                return Err(HostError::Denied(format!(
                    "{} is already active as {}",
                    req.path.display(),
                    other.key
                )));
            }
        }
        let syms = req.symbols;
        if syms.kind().is_none() {
            return Err(HostError::Load(format!(
                "{} lacks the mandatory Mumble plugin exports",
                req.path.display()
            )));
        }
        let id = ids::next_plugin_id()
            .ok_or_else(|| HostError::Internal("plugin ids exhausted".into()))?;

        // SAFETY (whole block): plugin exports with documented signatures,
        // called on plugin-main as Mumble does.
        unsafe {
            if let Some(f) = syms.set_mumble_info {
                f(
                    mumble_ffi::HOST_MUMBLE_VERSION,
                    mumble_ffi::HOST_API_VERSION,
                    mumble_ffi::MINIMUM_EXPECTED_API_VERSION,
                );
            }
        }
        let api_version = syms
            .get_api_version
            .map(|f| unsafe { f() })
            .unwrap_or_default();
        let api = api_v1::negotiate(api_version).ok_or(HostError::InvalidApiVersion)?;
        if let Some(f) = syms.register_api_functions {
            unsafe { f(api.as_ptr()) };
        }
        let name = syms
            .get_name
            .map(|f| unsafe { loader::take_string(&syms, f()) })
            .unwrap_or_default();

        let plugin = Arc::new(LoadedPlugin {
            id,
            key: req.key,
            path: req.path,
            symbols: Arc::new(syms),
            library: req.library,
            api,
            api_version,
            name,
            state: AtomicU8::new(PluginState::Initializing as u8),
            binding: Mutex::new(Binding::new(BindingPolicy::BoundConnection)),
            audio_conn: AtomicI32::new(ConnId::NONE),
            keyboard: AtomicBool::new(req.keyboard_enabled),
            audio_hooks: AtomicBool::new(req.audio_hooks_enabled),
            granted_caps: AtomicU64::new(req.granted_caps & SWIMBLE_CAP_ALL_V1),
            ext: Mutex::new(None),
        });
        {
            let (focused, conns) = self.world();
            let view = WorldView {
                focused,
                conns: &conns,
            };
            let mut b = plugin.binding.lock();
            b.policy = plugin.effective_policy(req.binding);
            b.follow_focus = req.follow_focus;
            b.bind_before_init(&view);
            let active = b.active_connection(&view);
            plugin
                .audio_conn
                .store(active.map_or(ConnId::NONE, ConnId::raw), Ordering::Release);
        }
        {
            let mut plugins = self.plugins.write();
            plugins.insert(id, Arc::clone(&plugin));
            LOADED_PLUGINS.store(plugins.len(), Ordering::Release);
        }

        if req.extension_allowed {
            match ext::try_attach(&plugin.symbols, id, &plugin.key, plugin.granted_caps()) {
                Ok(Some(att)) => *plugin.ext.lock() = Some(Arc::new(att)),
                Ok(None) => {}
                Err(e) => crate::log!("[plugins] attach of {} failed: {e}", plugin.key),
            }
        }

        let code = plugin
            .symbols
            .init
            .map_or(ErrorCode::OK, |f| unsafe { f(id.raw()) });
        if code != ErrorCode::OK {
            {
                let mut plugins = self.plugins.write();
                plugins.remove(&id);
                LOADED_PLUGINS.store(plugins.len(), Ordering::Release);
            }
            // Take the attachment in its own statement: the guard must not
            // live across the plugin callback in `detach`.
            let att = plugin.ext.lock().take();
            if let Some(att) = att {
                // Withdraw UI trees, shortcuts, prompts and chat hooks the
                // plugin published from inside mumble_init.
                stop_services(att.instance);
                ext::detach(&att);
            }
            plugin.set_state(PluginState::Shutdown);
            self.curator.release_plugin(id);
            return Err(HostError::InitFailed(format!(
                "{} returned {code}",
                plugin.key
            )));
        }
        if !req.positional_enabled && plugin.symbols.features() & Feature::POSITIONAL != 0 {
            if let Some(f) = plugin.symbols.deactivate_features {
                unsafe { f(Feature::POSITIONAL) };
            }
        }
        plugin.set_state(PluginState::Active);
        if req.positional_enabled && plugin.symbols.features() & Feature::POSITIONAL != 0 {
            positional::start(&plugin);
        }
        audio_hooks::refresh();
        self.notify_plugins_changed();
        Ok(plugin)
    }

    /// Run the disable sequence on plugin-main: positional stop
    /// (`shutdownPositionalData` if linked) → `mumble_shutdown` → remove →
    /// extension cleanup and `on_detach` → leak report.
    pub fn deactivate(&'static self, id: PluginId) -> Result<LeakReport, HostError> {
        if !is_plugin_main() {
            return plugin_main()
                .call_api_timeout(LIFECYCLE_TIMEOUT, move || self.deactivate(id))?;
        }
        let plugin = self.plugin(id).ok_or(HostError::InvalidPluginId)?;
        if plugin.state() != PluginState::Active {
            return Err(HostError::InvalidPluginId);
        }
        plugin.set_state(PluginState::ShuttingDown);
        // An update check re-checks the state before each call; wait
        // (bounded) for a call already in progress to return.
        let waited = std::time::Instant::now();
        while update_check_running(&plugin.key) && waited.elapsed() < UPDATE_CHECK_SHUTDOWN_WAIT {
            std::thread::sleep(Duration::from_millis(10));
        }
        // No audio hook may run during or after mumble_shutdown.
        audio_hooks::quiesce(id);
        positional::stop(&plugin);
        if let Some(f) = plugin.symbols.shutdown {
            // SAFETY: plugin export, plugin-main.
            unsafe { f() };
        }
        {
            let mut plugins = self.plugins.write();
            plugins.remove(&id);
            LOADED_PLUGINS.store(plugins.len(), Ordering::Release);
        }
        // Own statement: no lock may be held while services stop and the
        // plugin's on_detach runs (capture stop waits for sink callbacks).
        let att = plugin.ext.lock().take();
        if let Some(att) = att {
            stop_services(att.instance);
            ext::detach(&att);
        }
        plugin.set_state(PluginState::Shutdown);
        audio_hooks::refresh();
        let report = self.curator.release_plugin(id);
        self.notify_plugins_changed();
        Ok(report)
    }

    /// "Use ‹plugin› in this window": rebind and deliver the synthetic
    /// Disconnected → Connected → Synchronized sequence on plugin-main.
    pub fn bind_to_connection(&'static self, key: &str, conn: ConnId) -> Result<(), HostError> {
        let plugin = self
            .plugin_by_key(key)
            .ok_or_else(|| HostError::NotFound(key.to_string()))?;
        if self.connections.get(conn).is_none() {
            return Err(HostError::ConnectionNotFound);
        }
        self.post_binding(plugin, move |b, view| b.bind_to(conn, view))
    }

    /// Change binding policy/follow-focus of an active plugin at runtime
    /// (non-blocking; applied on plugin-main). `AllConnections` is downgraded
    /// without `SWIMBLE_CAP_MULTI_CONNECTION`. The plugin's view is reconciled
    /// immediately (see [`Binding::set_policy`]).
    pub fn set_binding(
        &'static self,
        key: &str,
        policy: BindingPolicy,
        follow_focus: bool,
    ) -> Result<(), HostError> {
        let Some(plugin) = self.plugin_by_key(key) else {
            return Ok(()); // Applied from the record on next enable.
        };
        let p = Arc::clone(&plugin);
        self.post_binding(plugin, move |b, view| {
            b.set_policy(p.effective_policy(policy), follow_focus, view)
        })
    }

    /// Replace an active plugin's capability grants (non-blocking). Revoking
    /// `SWIMBLE_CAP_MULTI_CONNECTION` downgrades an `AllConnections` binding
    /// on plugin-main exactly like [`Self::set_binding`].
    pub fn set_grants(&'static self, key: &str, caps: u64) -> Result<(), HostError> {
        let Some(plugin) = self.plugin_by_key(key) else {
            return Ok(());
        };
        plugin.store_granted_caps(caps);
        let p = Arc::clone(&plugin);
        self.post_binding(plugin, move |b, view| {
            let follow = b.follow_focus;
            b.set_policy(p.effective_policy(b.policy), follow, view)
        })
    }

    /// Run a binding mutation for `plugin` on plugin-main (see
    /// [`LoadedPlugin::apply_binding`]).
    fn post_binding(
        &'static self,
        plugin: Arc<LoadedPlugin>,
        f: impl FnOnce(&mut Binding, &WorldView<'_>) -> Vec<Delivery> + Send + 'static,
    ) -> Result<(), HostError> {
        plugin_main()
            .post(move || {
                if plugin.state() != PluginState::Active {
                    return;
                }
                let (focused, conns) = self.world();
                let view = WorldView {
                    focused,
                    conns: &conns,
                };
                plugin.apply_binding(self, &view, f);
            })
            .map_err(|_| HostError::Internal("plugin-main stopped".into()))
    }

    /// Record the focused window's connection and emit `FocusChanged`.
    pub fn set_focused_connection(&self, conn: Option<ConnId>) {
        let old = self.connections.set_focused(conn);
        if old != conn {
            self.events.post(HostEvent::FocusChanged { old, new: conn });
        }
    }

    // -- events -------------------------------------------------------------

    /// Drain the event sink and dispatch every event (plugin-main only).
    pub fn pump_events(&self) {
        self.events.drain(|ev| self.dispatch_event(&ev));
    }

    /// Post `event` and get a receiver that resolves once it (and everything
    /// queued before it) was delivered. Used for `ServerDisconnected`, which
    /// the connection awaits with a 1 s timeout before tearing down — await it
    /// with `tokio::time::timeout`, never block a runtime worker.
    pub fn post_and_flush(&'static self, event: HostEvent) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.events.post(event);
        let _ = plugin_main().post(move || {
            self.pump_events();
            let _ = tx.send(());
        });
        rx
    }

    /// Deliver one event to every active plugin, applying each plugin's
    /// binding (plugin-main only).
    pub fn dispatch_event(&self, ev: &HostEvent) {
        let plugins: Vec<_> = self
            .plugins()
            .into_iter()
            .filter(|p| p.state() == PluginState::Active)
            .collect();
        if plugins.is_empty() {
            return;
        }
        let lifecycle = match ev {
            HostEvent::ServerConnected { conn } => Some(Lifecycle::Connected(*conn)),
            HostEvent::ServerSynchronized { conn } => Some(Lifecycle::Synchronized(*conn)),
            HostEvent::ServerDisconnected { conn } => Some(Lifecycle::Disconnected(*conn)),
            HostEvent::FocusChanged { new, .. } => Some(Lifecycle::FocusChanged(*new)),
            _ => None,
        };
        let (mut focused, mut conns) = self.world();
        if let Some(Lifecycle::Disconnected(gone)) = lifecycle {
            conns.retain(|(c, _)| *c != gone);
            focused = focused.filter(|f| *f != gone);
        }
        let view = WorldView {
            focused,
            conns: &conns,
        };
        for p in plugins {
            if let Some(target) = ev.target_plugin() {
                if p.id == target {
                    p.deliver_routed(ev);
                }
                continue;
            }
            if let Some(lc) = lifecycle {
                p.apply_binding(self, &view, |b, v| b.on_lifecycle(lc, v));
            } else {
                p.deliver_mumble(ev);
            }
            p.deliver_extension(ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::testing::{self, FakeConnection};

    #[test]
    fn host_error_codes() {
        assert_eq!(HostError::InvalidPluginId.to_mumble(), 9);
        assert_eq!(HostError::ConnectionNotFound.to_mumble(), 5);
        assert_eq!(HostError::NotSynchronized.to_mumble(), 11);
        assert_eq!(HostError::DataTooBig.to_mumble(), 17);
        assert_eq!(HostError::DataIdTooLong.to_mumble(), 18);
        assert_eq!(HostError::UnsupportedByServer.to_mumble(), 20);
        assert_eq!(HostError::Timeout.to_mumble(), 19);
        assert_eq!(
            HostError::Unimplemented("x").to_swimble(),
            ext::abi::SWIMBLE_UNSUPPORTED
        );
        assert_eq!(
            HostError::RateLimited.to_swimble(),
            ext::abi::SWIMBLE_RATE_LIMITED
        );
    }

    #[test]
    fn records_require_loading() {
        let m = PluginManager::new();
        assert_eq!(m.with_records(|_| ()), Err(HostError::RecordsNotLoaded));
        let dir = tempfile::tempdir().unwrap();
        m.load_records(dir.path().join("plugins.json")).unwrap();
        assert_eq!(m.with_records(|s| s.records().len()), Ok(0));
    }

    #[test]
    fn activation_sequence_and_lifecycle_delivery() {
        let _g = testing::fake_lock();
        let m = manager();
        let conn = FakeConnection::new();
        conn.update(|s| s.synchronized = true);
        let dyn_conn: Arc<dyn HostConnection> = conn.clone();
        let cid = m.connections.register(&dyn_conn, 1);

        let plugin = m.activate(testing::fake_activation("fake-seq")).unwrap();
        let log = testing::fake_log_take();
        let pos = |needle: &str| {
            log.iter()
                .position(|l| l.starts_with(needle))
                .unwrap_or_else(|| panic!("{needle} in {log:?}"))
        };
        assert!(pos("setMumbleInfo:1.5.0/1.2.0/1.0.0") < pos("getAPIVersion"));
        assert!(pos("getAPIVersion") < pos("registerAPIFunctions"));
        assert!(pos("registerAPIFunctions") < pos("init"));
        // Inside init the plugin already sees its (bound) connection.
        assert_eq!(
            log[pos("init")],
            format!("init:{}:active=0:{}", plugin.id.raw(), cid.raw())
        );
        assert_eq!(plugin.state(), PluginState::Active);
        assert_eq!(plugin.name, "Fake Plugin");

        // Lifecycle through the sink: disconnect of the bound connection.
        let rx = m.post_and_flush(HostEvent::ServerDisconnected { conn: cid });
        rx.blocking_recv().unwrap();
        assert!(testing::fake_log_take().contains(&format!("disconnected:{}", cid.raw())));
        m.connections.retire(cid);

        let report = m.deactivate(plugin.id).unwrap();
        assert!(report.is_empty());
        assert!(m.plugin(plugin.id).is_none());
        assert_eq!(plugin.state(), PluginState::Shutdown);
        assert!(testing::fake_log_take().contains(&"shutdown".to_string()));
    }

    #[test]
    fn init_failure_unloads_and_reenable_gets_new_id() {
        let _g = testing::fake_lock();
        let m = manager();
        testing::FAKE_INIT_RESULT.store(ErrorCode::GENERIC_ERROR, Ordering::SeqCst);
        let r = m.activate(testing::fake_activation("fake-fail"));
        testing::FAKE_INIT_RESULT.store(ErrorCode::OK, Ordering::SeqCst);
        assert!(matches!(r, Err(HostError::InitFailed(_))));
        assert!(m.plugin_by_key("fake-fail").is_none());
        let a = m.activate(testing::fake_activation("fake-fail")).unwrap();
        m.deactivate(a.id).unwrap();
        let b = m.activate(testing::fake_activation("fake-fail")).unwrap();
        assert!(b.id > a.id);
        m.deactivate(b.id).unwrap();
        testing::fake_log_take();
    }

    #[test]
    fn api_1_3_is_rejected() {
        let _g = testing::fake_lock();
        testing::FAKE_API_MINOR.store(3, Ordering::SeqCst);
        let r = manager().activate(testing::fake_activation("fake-13"));
        testing::FAKE_API_MINOR.store(2, Ordering::SeqCst);
        assert_eq!(r.unwrap_err(), HostError::InvalidApiVersion);
        assert!(!testing::fake_log_take()
            .iter()
            .any(|l| l.starts_with("init")));
    }

    /// A synced fake connection with root + one channel and two users.
    fn populated_connection() -> Arc<FakeConnection> {
        use crate::plugin_host::connections::{SnapChannel, SnapUser};
        let c = FakeConnection::new();
        c.update(|s| {
            s.synchronized = true;
            s.channels = vec![
                Arc::new(SnapChannel {
                    id: 0,
                    name: "Root".into(),
                    ..Default::default()
                }),
                Arc::new(SnapChannel {
                    id: 3,
                    parent: Some(0),
                    name: "Lobby".into(),
                    ..Default::default()
                }),
            ];
            s.users = vec![
                Arc::new(SnapUser {
                    session: 1,
                    channel_id: 0,
                    ..Default::default()
                }),
                Arc::new(SnapUser {
                    session: 2,
                    channel_id: 3,
                    ..Default::default()
                }),
            ];
        });
        c
    }

    /// Wait until everything queued on plugin-main so far has run.
    fn settle() {
        plugin_main().call_api(|| ()).unwrap();
    }

    #[test]
    fn rebind_replays_world_and_reports_binding_changed() {
        let _g = testing::fake_lock();
        let m = manager();
        let a = FakeConnection::new();
        a.update(|s| s.synchronized = true);
        let a_dyn: Arc<dyn HostConnection> = a.clone();
        let ia = m.connections.register(&a_dyn, 1);
        let plugin = m
            .activate(testing::fake_extension_activation("fake-replay", 0))
            .unwrap();
        if plugin.binding().bound() != Some(ia) {
            m.bind_to_connection("fake-replay", ia).unwrap();
            settle();
        }
        assert_eq!(plugin.audio_connection(), Some(ia));
        let b = populated_connection();
        let b_dyn: Arc<dyn HostConnection> = b.clone();
        let ib = m.connections.register(&b_dyn, 1);
        testing::fake_log_take();

        m.bind_to_connection("fake-replay", ib).unwrap();
        settle();
        let log = testing::fake_log_take();
        let (a_raw, b_raw) = (ia.raw(), ib.raw());
        let expected_mumble = vec![
            format!("disconnected:{a_raw}"),
            format!("connected:{b_raw}"),
            format!("channelAdded:{b_raw}:0"),
            format!("channelAdded:{b_raw}:3"),
            format!("userAdded:{b_raw}:1"),
            format!("channelEntered:{b_raw}:1:-1:0"),
            format!("userAdded:{b_raw}:2"),
            format!("channelEntered:{b_raw}:2:-1:3"),
            format!("synchronized:{b_raw}"),
        ];
        let mumble: Vec<_> = log
            .iter()
            .filter(|l| !l.starts_with("ev:"))
            .cloned()
            .collect();
        assert_eq!(mumble, expected_mumble);
        let binding_ev = format!(
            "ev:{}:{b_raw}:0:{a_raw}:{{\"policy\":\"bound\"}}",
            ext::abi::SWIMBLE_EV_BINDING_CHANGED
        );
        assert_eq!(log.last(), Some(&binding_ev), "{log:?}");
        assert_eq!(plugin.audio_connection(), Some(ib));

        m.deactivate(plugin.id).unwrap();
        m.connections.retire(ia);
        m.connections.retire(ib);
        testing::fake_log_take();
    }

    #[test]
    fn runtime_policy_change_and_capability_revoke_rebind() {
        let _g = testing::fake_lock();
        let m = manager();
        let a = FakeConnection::new();
        a.update(|s| s.synchronized = true);
        let a_dyn: Arc<dyn HostConnection> = a.clone();
        let ia = m.connections.register(&a_dyn, 1);
        let mut act =
            testing::fake_extension_activation("fake-policy", SWIMBLE_CAP_MULTI_CONNECTION);
        act.binding = BindingPolicy::AllConnections;
        let plugin = m.activate(act).unwrap();
        assert_eq!(plugin.binding().policy, BindingPolicy::AllConnections);
        assert_eq!(plugin.binding().bound(), None);

        // All → Bound: the plugin is bound right away, not on a later event.
        m.set_binding("fake-policy", BindingPolicy::BoundConnection, false)
            .unwrap();
        settle();
        let b = plugin.binding();
        assert_eq!(b.policy, BindingPolicy::BoundConnection);
        assert!(b.bound().is_some());
        assert!(plugin.active_connection(m).is_some());

        // Back to All, then revoke the capability: downgraded and rebound.
        m.set_binding("fake-policy", BindingPolicy::AllConnections, false)
            .unwrap();
        settle();
        assert_eq!(plugin.binding().policy, BindingPolicy::AllConnections);
        m.set_grants("fake-policy", 0).unwrap();
        settle();
        let b = plugin.binding();
        assert_eq!(b.policy, BindingPolicy::BoundConnection);
        assert!(b.bound().is_some());
        assert_eq!(plugin.granted_caps(), 0);
        assert_eq!(plugin.attachment().unwrap().instance.granted_caps(), 0);

        m.deactivate(plugin.id).unwrap();
        m.connections.retire(ia);
        testing::fake_log_take();
    }

    #[test]
    fn server_action_result_reaches_only_the_requesting_plugin() {
        let _g = testing::fake_lock();
        let m = manager();
        let c = FakeConnection::new();
        c.update(|s| s.synchronized = true);
        let c_dyn: Arc<dyn HostConnection> = c.clone();
        let ic = m.connections.register(&c_dyn, 1);
        let p1 = m
            .activate(testing::fake_extension_activation("fake-sa-1", 0))
            .unwrap();
        let p2 = m
            .activate(testing::fake_extension_activation("fake-sa-2", 0))
            .unwrap();
        testing::fake_log_take();
        m.post_and_flush(HostEvent::ServerActionResult {
            conn: ic,
            plugin: p2.id,
            request: 77,
            status: ext::abi::SWIMBLE_DENIED,
            json: Arc::from("{\"error\":\"permission denied\"}"),
        })
        .blocking_recv()
        .unwrap();
        let hits: Vec<_> = testing::fake_log_take()
            .into_iter()
            .filter(|l| {
                l.starts_with(&format!(
                    "ev:{}:",
                    ext::abi::SWIMBLE_EV_SERVER_ACTION_RESULT
                ))
            })
            .collect();
        assert_eq!(
            hits,
            vec![format!(
                "ev:{}:{}:77:{}:{{\"error\":\"permission denied\"}}",
                ext::abi::SWIMBLE_EV_SERVER_ACTION_RESULT,
                ic.raw(),
                ext::abi::SWIMBLE_DENIED
            )]
        );
        m.deactivate(p1.id).unwrap();
        m.deactivate(p2.id).unwrap();
        m.connections.retire(ic);
        testing::fake_log_take();
    }

    #[test]
    fn enable_rehashes_and_requires_trust() {
        let m: &'static PluginManager = Box::leak(Box::new(PluginManager::new()));
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("libdemo.so");
        std::fs::write(&lib, b"version one").unwrap();
        m.load_records(dir.path().join("plugins.json")).unwrap();
        let key = m
            .with_records(|s| {
                let rec = records::PluginRecord::for_path(&lib);
                let key = rec.key.clone();
                s.upsert(rec);
                key
            })
            .unwrap();
        let sha1 = records::sha256_file(&lib).unwrap();
        assert_eq!(
            m.enable(&key),
            Err(HostError::TrustRequired {
                sha256: sha1.clone()
            })
        );
        let stored = m.with_records(|s| s.get(&key).unwrap().lib_sha256.clone());
        assert_eq!(stored, Ok(Some(sha1.clone())));
        // Trusted for this hash: enable proceeds to the loader.
        m.with_records(|s| s.get_mut(&key).unwrap().trusted_sha256 = Some(sha1.clone()))
            .unwrap();
        assert!(!matches!(
            m.enable(&key),
            Err(HostError::TrustRequired { .. })
        ));
        // The file changes on disk: trust is void again.
        std::fs::write(&lib, b"version two").unwrap();
        let sha2 = records::sha256_file(&lib).unwrap();
        assert_ne!(sha1, sha2);
        assert_eq!(
            m.enable(&key),
            Err(HostError::TrustRequired { sha256: sha2 })
        );
    }

    #[test]
    fn bound_plugin_does_not_see_other_connections() {
        let _g = testing::fake_lock();
        let m = manager();
        let a = FakeConnection::new();
        a.update(|s| s.synchronized = true);
        let a_dyn: Arc<dyn HostConnection> = a.clone();
        let ia = m.connections.register(&a_dyn, 1);
        let plugin = m.activate(testing::fake_activation("fake-bound")).unwrap();
        let b = FakeConnection::new();
        let b_dyn: Arc<dyn HostConnection> = b.clone();
        let ib = m.connections.register(&b_dyn, 1);
        // The plugin may have bound to a connection of a parallel test; force A.
        if plugin.binding().bound() != Some(ia) {
            m.bind_to_connection("fake-bound", ia).unwrap();
            plugin_main().call_api(|| ()).unwrap();
        }
        testing::fake_log_take();
        m.events.post(HostEvent::UserAdded { conn: ib, user: 9 });
        m.events.post(HostEvent::UserAdded { conn: ia, user: 7 });
        m.post_and_flush(HostEvent::AppState { foreground: true })
            .blocking_recv()
            .unwrap();
        let log = testing::fake_log_take();
        assert!(
            log.contains(&format!("userAdded:{}:7", ia.raw())),
            "{log:?}"
        );
        assert!(!log
            .iter()
            .any(|l| l == &format!("userAdded:{}:9", ib.raw())));
        assert!(matches!(
            m.resolve_connection(&plugin, ib.raw()),
            Err(HostError::ConnectionNotFound)
        ));
        m.deactivate(plugin.id).unwrap();
        m.connections.retire(ia);
        m.connections.retire(ib);
        testing::fake_log_take();
    }
}
