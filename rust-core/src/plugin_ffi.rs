//! uniffi surface of the plugin host for Swift.
//!
//! * [`PluginManagerFfi`] — the object Swift's `PluginCenter` owns. It wraps
//!   the process-wide [`crate::plugin_host::manager`]; creating several is
//!   harmless.
//! * [`PluginUiDelegate`] — implemented by Swift (`PluginCenter`). Called from
//!   plugin-main or service threads, never while host locks are held; Swift
//!   must hop to the MainActor itself and must not block (in particular it
//!   must never synchronously wait for the MainActor inside a delegate call).
//!
//! Lifecycle methods that load, initialise or shut down plugins (`bootstrap`,
//! `install`, `enable`, `disable`, `remove`) are `async`: the work runs on a
//! helper thread and plugin-main, and the Swift caller just awaits, so the
//! MainActor is never blocked by a slow `mumble_init`. Binding and grant
//! changes are non-blocking (applied on plugin-main).
//!
//! Every method is live. Per-plugin failures of background enables
//! (bootstrap auto-load, re-enable after an update install) are reported in
//! `PluginInfo.error` until the next successful enable or a disable.

use crate::plugin_host::binding::BindingPolicy;
use crate::plugin_host::connections::ConnId;
use crate::plugin_host::events::HostEvent;
use crate::plugin_host::ext::abi::{caps_to_names, names_to_caps};
use crate::plugin_host::ext::services;
use crate::plugin_host::loader::{self, PluginKind};
use crate::plugin_host::records::PluginRecord;
use crate::plugin_host::{
    bundle, keycodes, manager, HostError, LegacyEntry, LoadedPlugin, PluginState,
};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Last enable failure per plugin key (shown as `PluginInfo.error`).
static LOAD_ERRORS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// Code-signing identity per plugin key, cached for the hash it was computed
/// for: `key -> (sha256, identity)`.
static SIGNING: Mutex<BTreeMap<String, (String, Option<String>)>> = Mutex::new(BTreeMap::new());

/// Remember the outcome of an enable attempt for `PluginInfo.error`.
fn note_enable_result(key: &str, result: &Result<(), HostError>) {
    let mut errors = LOAD_ERRORS.lock();
    match result {
        Ok(()) => {
            errors.remove(key);
        }
        Err(e) => {
            errors.insert(key.to_string(), PluginError::from(e.clone()).to_string());
        }
    }
}

/// Refresh the cached signing identity of `key` for its current hash through
/// the delegate (`SecStaticCode` in Swift). Blocking-ish: helper threads only,
/// no host lock held.
fn refresh_signing(key: &str) {
    let Ok(Some((path, Some(sha)))) =
        manager().with_records(|s| s.get(key).map(|r| (r.path.clone(), r.lib_sha256.clone())))
    else {
        return;
    };
    if SIGNING
        .lock()
        .get(key)
        .is_some_and(|(cached, _)| *cached == sha)
    {
        return;
    }
    let Some(delegate) = manager().delegate() else {
        return;
    };
    let identity = delegate.verify_code_signature(path.to_string_lossy().into_owned());
    SIGNING.lock().insert(key.to_string(), (sha, identity));
}

/// Enable `key` and record the outcome (error text, signing identity).
fn enable_and_note(key: &str) -> Result<(), HostError> {
    let r = manager().enable(key);
    refresh_signing(key);
    note_enable_result(key, &r);
    r
}

/// Run blocking host work on a fresh helper thread and await its result
/// without blocking the caller's executor (runtime-agnostic oneshot).
async fn off_thread<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, PluginError> + Send + 'static,
) -> Result<T, PluginError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("swimble-plugin-lifecycle".into())
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
                .unwrap_or_else(|_| Err(PluginError::Internal("panic in plugin lifecycle".into())));
            let _ = tx.send(r);
        })
        .map_err(|e| PluginError::Internal(format!("cannot spawn lifecycle thread: {e}")))?;
    rx.await
        .map_err(|_| PluginError::Internal("lifecycle thread vanished".into()))?
}

// ---------------------------------------------------------------------------
// Records and enums
// ---------------------------------------------------------------------------

/// How a plugin talks to Swimble.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginApiKind {
    /// Not loaded/probed yet.
    Unknown,
    /// `getMumblePlugin` positional plugin.
    Legacy,
    /// Mumble plugin API 1.0/1.2.
    Modern,
    /// Modern plugin with the Swimble extension ABI.
    Extension,
}

impl From<Option<PluginKind>> for PluginApiKind {
    fn from(k: Option<PluginKind>) -> Self {
        match k {
            None => PluginApiKind::Unknown,
            Some(PluginKind::Legacy) => PluginApiKind::Legacy,
            Some(PluginKind::Modern) => PluginApiKind::Modern,
            Some(PluginKind::Extension) => PluginApiKind::Extension,
        }
    }
}

/// Multi-connection policy (plan §1.4).
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginBinding {
    BoundConnection,
    AllConnections,
}

impl From<BindingPolicy> for PluginBinding {
    fn from(p: BindingPolicy) -> Self {
        match p {
            BindingPolicy::BoundConnection => PluginBinding::BoundConnection,
            BindingPolicy::AllConnections => PluginBinding::AllConnections,
        }
    }
}

impl From<PluginBinding> for BindingPolicy {
    fn from(p: PluginBinding) -> Self {
        match p {
            PluginBinding::BoundConnection => BindingPolicy::BoundConnection,
            PluginBinding::AllConnections => BindingPolicy::AllConnections,
        }
    }
}

/// Everything the Plugins tab shows about one plugin.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct PluginInfo {
    pub key: String,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub path: String,
    pub enabled: bool,
    pub loaded: bool,
    /// Negotiated/requested Mumble API version, e.g. "1.2.0".
    pub api_version: Option<String>,
    pub kind: PluginApiKind,
    /// Mumble features: "positional", "audio".
    pub features: Vec<String>,
    pub requested_caps: Vec<String>,
    pub granted_caps: Vec<String>,
    pub positional: bool,
    pub keyboard: bool,
    pub audio_hooks: bool,
    pub extension_enabled: bool,
    pub binding: PluginBinding,
    pub follow_focus: bool,
    /// Bound connection id, if any.
    pub bound_connection: Option<i32>,
    pub error: Option<String>,
    pub found_in_mumble: bool,
    pub sha256: Option<String>,
    pub trusted: bool,
    /// Trusted before for a different SHA-256: the library changed since.
    pub trust_outdated: bool,
    /// Code-signing identity as reported by `verify_code_signature`.
    pub signing: Option<String>,
    /// `<update url>` from the bundle manifest.
    pub update_url: Option<String>,
}

/// A composer slash command registered by a plugin (`swimble.chat`).
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ChatCommand {
    pub plugin_key: String,
    pub name: String,
    pub summary: String,
    pub usage: String,
    pub completions: Vec<String>,
}

/// One stored `sui/1` tree of a plugin.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct UiTree {
    pub slot: String,
    pub json: String,
}

/// A plugin that reported an update (`mumble_hasUpdate` returned true).
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct PluginUpdate {
    /// Plugin record key (pass it to `install_update`).
    pub key: String,
    /// Display name.
    pub name: String,
    /// Installed version, if known.
    pub current_version: Option<String>,
    /// `mumble_getUpdateDownloadURL`, validated: `https://` only, at most 2048
    /// bytes, with a host.
    pub download_url: String,
}

/// Errors returned to Swift.
#[derive(uniffi::Error, Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    NotFound(String),
    InvalidArgument(String),
    LoadFailed(String),
    Denied(String),
    /// The library (sha256 attached) must be trusted first: show the trust
    /// dialog, then call `trust(key, sha256)` and retry.
    TrustRequired(String),
    Io(String),
    Unimplemented(String),
    Internal(String),
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PluginError::NotFound(s) => write!(f, "plugin not found: {s}"),
            PluginError::InvalidArgument(s) => write!(f, "invalid argument: {s}"),
            PluginError::LoadFailed(s) => write!(f, "could not load plugin: {s}"),
            PluginError::Denied(s) => write!(f, "denied: {s}"),
            PluginError::TrustRequired(s) => write!(f, "library {s} must be trusted first"),
            PluginError::Io(s) => write!(f, "I/O error: {s}"),
            PluginError::Unimplemented(s) => write!(f, "not implemented yet: {s}"),
            PluginError::Internal(s) => write!(f, "internal error: {s}"),
        }
    }
}

impl std::error::Error for PluginError {}

impl From<HostError> for PluginError {
    fn from(e: HostError) -> Self {
        match e {
            HostError::Unimplemented(s) => PluginError::Unimplemented(s.to_string()),
            HostError::NotFound(s) => PluginError::NotFound(s),
            HostError::InvalidArgument(s) => PluginError::InvalidArgument(s),
            HostError::Load(s) | HostError::InitFailed(s) => PluginError::LoadFailed(s),
            HostError::Denied(s) => PluginError::Denied(s),
            HostError::TrustRequired { sha256 } => PluginError::TrustRequired(sha256),
            HostError::Io(s) => PluginError::Io(s),
            other => PluginError::Internal(other.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Swift delegate
// ---------------------------------------------------------------------------

/// Implemented by Swift. All methods must return promptly; long work is
/// dispatched to the MainActor/background by the Swift side.
#[uniffi::export(with_foreign)]
pub trait PluginUiDelegate: Send + Sync {
    /// The plugin list or a plugin's state changed; call `list_plugins`.
    fn plugins_changed(&self);
    /// A `sui/1` tree for `slot` changed (`json` empty = removed).
    fn ui_tree_changed(&self, plugin_key: String, slot: String, json: String);
    /// Open/raise a plugin window whose tree lives in `window:<window_id>`.
    fn open_window(&self, plugin_key: String, window_id: String, options_json: String);
    fn close_window(&self, plugin_key: String, window_id: String);
    /// Present a "‹Plugin› asks" sheet; answer via `prompt_result`.
    fn show_prompt(&self, plugin_key: String, request: u64, json: String);
    fn cancel_prompt(&self, plugin_key: String, request: u64);
    fn post_notification(&self, plugin_key: String, json: String);
    /// A plugin line in the chat of `conn` (Mumble API `log`; -1 = focused window).
    fn post_chat_line(&self, conn: i32, plugin_key: String, html: String);
    /// A local-only card in the chat of `conn`.
    fn post_chat_card(&self, conn: i32, plugin_key: String, json: String);
    /// Mumble API `playSample` through SoundManager; false if not playable.
    fn play_sample(&self, path: String, volume: f32) -> bool;
    /// Keychain read (secrets live in Swift).
    fn keychain_get(&self, service: String, account: String) -> Option<String>;
    /// Keychain write; `None` deletes. Returns success.
    fn keychain_set(&self, service: String, account: String, value: Option<String>) -> bool;
    /// `SecStaticCode` signing identity of a file, if signed and valid.
    fn verify_code_signature(&self, path: String) -> Option<String>;
    /// Write-back of a Swift-owned value requested by a plugin. Keys:
    /// `self_mute`, `self_deaf`, `transmission_mode` (MUMBLE_TM_*),
    /// `local_mute` (`{"conn","session","muted"}`), `mic_activation_override`,
    /// `mumble_setting:<MUMBLE_SK_*>`. `value_json` is JSON. Swift echoes the
    /// result through the mirror setters.
    fn apply_setting(&self, key: String, value_json: String);
    /// The settings schema of a plugin changed (native settings page).
    fn settings_schema_changed(&self, plugin_key: String, json: String);
    /// The declared shortcut actions of a plugin changed.
    fn shortcuts_changed(&self, plugin_key: String, json: String);
    /// Start a capture stream for a plugin (screen/window/camera/system audio).
    fn capture_request(&self, plugin_key: String, stream: u64, json: String);
    fn capture_stop(&self, plugin_key: String, stream: u64);
    /// Show/hide the "‹Plugin›: sharing \[Stop\]" chip.
    fn set_capture_chip(&self, plugin_key: String, json: String, active: bool);
    fn surface_created(&self, plugin_key: String, surface: u64, conn: i32, json: String);
    fn surface_ended(&self, plugin_key: String, surface: u64);
    /// A plugin performed a server action (UI attribution).
    fn plugin_action_attributed(&self, plugin_key: String, conn: i32, summary: String);
    /// Open an http(s)/mailto URL. Returns success.
    fn open_url(&self, url: String) -> bool;
    /// The set of plugin composer commands changed; call `chat_commands`.
    fn chat_commands_changed(&self);
    /// A plugin asks to be used in the window of `conn` ("Use ‹plugin› in
    /// this window"). On consent call `bind_to_connection`; declining needs
    /// no answer.
    fn request_bind(&self, plugin_key: String, conn: i32);
    /// A plugin asks for more capabilities (names from the ABI). Show the
    /// permission sheet with `reason`; answer with `permission_result` and the
    /// same `request`.
    fn request_permissions(
        &self,
        plugin_key: String,
        request: u64,
        caps: Vec<String>,
        reason: String,
    );
}

// ---------------------------------------------------------------------------
// Manager object
// ---------------------------------------------------------------------------

/// Swift's handle on the plugin host.
#[derive(uniffi::Object)]
pub struct PluginManagerFfi {}

fn record_to_info(rec: &PluginRecord, loaded: Option<&Arc<LoadedPlugin>>) -> PluginInfo {
    let legacy = if loaded.is_none() {
        manager().legacy_plugin(&rec.key)
    } else {
        None
    };
    let mut info = record_to_info_with(rec, loaded, legacy.as_ref());
    info.error = LOAD_ERRORS.lock().get(&rec.key).cloned();
    info.signing = SIGNING
        .lock()
        .get(&rec.key)
        .filter(|(sha, _)| rec.lib_sha256.as_deref() == Some(sha.as_str()))
        .and_then(|(_, id)| id.clone());
    info
}

fn record_to_info_with(
    rec: &PluginRecord,
    loaded: Option<&Arc<LoadedPlugin>>,
    legacy: Option<&LegacyEntry>,
) -> PluginInfo {
    // Live from the instance; the last-seen features for an unloaded plugin.
    let feature_names = if let Some(p) = loaded {
        crate::plugin_host::mumble_feature_names(p.symbols.features())
    } else if legacy.is_some() {
        vec!["positional".to_string()]
    } else {
        rec.features.clone()
    };
    PluginInfo {
        key: rec.key.clone(),
        name: loaded
            .map(|p| p.name.clone())
            .or_else(|| legacy.map(|l| l.name.clone()).filter(|n| !n.is_empty()))
            .or_else(|| rec.name.clone())
            .unwrap_or_else(|| rec.key.clone()),
        version: rec.version.clone(),
        author: rec.author.clone(),
        description: rec.description.clone(),
        path: rec.path.to_string_lossy().into_owned(),
        enabled: rec.enabled,
        loaded: loaded.is_some() || legacy.is_some(),
        api_version: loaded.map(|p| {
            let v = p.api_version;
            format!("{}.{}.{}", v.major, v.minor, v.patch)
        }),
        kind: if legacy.is_some() {
            PluginApiKind::Legacy
        } else {
            loaded.map(|p| p.symbols.kind()).unwrap_or(None).into()
        },
        features: feature_names,
        requested_caps: loaded
            .and_then(|p| p.attachment())
            .map(|a| caps_to_names(a.requested_caps()))
            .unwrap_or_else(|| rec.requested_caps.clone()),
        granted_caps: rec.grants.clone(),
        positional: rec.positional_enabled,
        keyboard: rec.keyboard_enabled,
        audio_hooks: loaded.map_or(rec.audio_hooks_enabled, |p| p.audio_hooks_enabled()),
        extension_enabled: rec.extension_enabled,
        binding: rec.binding.into(),
        follow_focus: rec.follow_focus,
        bound_connection: loaded.and_then(|p| p.audio_connection()).map(ConnId::raw),
        error: None,
        found_in_mumble: rec.found_in_mumble,
        sha256: rec.lib_sha256.clone(),
        trusted: rec.is_trusted(),
        trust_outdated: rec.trust_outdated(),
        signing: None,
        update_url: rec.update_url.clone(),
    }
}

impl PluginManagerFfi {
    fn update_record(
        &self,
        key: &str,
        f: impl FnOnce(&mut PluginRecord),
    ) -> Result<(), PluginError> {
        manager().with_records(|store| {
            let rec = store
                .get_mut(key)
                .ok_or_else(|| HostError::NotFound(key.to_string()))?;
            f(rec);
            store.save()
        })??;
        manager().notify_plugins_changed();
        Ok(())
    }
}

#[uniffi::export]
impl PluginManagerFfi {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        let _ = manager();
        Arc::new(Self {})
    }

    /// Install the Swift delegate (replaces any previous one).
    pub fn set_delegate(&self, delegate: Arc<dyn PluginUiDelegate>) {
        manager().set_delegate(Some(delegate));
    }

    /// Load `plugins.json`, migrate legacy `ClientPreferences.pluginPaths`
    /// and, unless `safe_mode` (Option held at launch), auto-load enabled
    /// plugins (per-plugin failures such as `TrustRequired` go to
    /// `PluginInfo.error` and do not fail bootstrap). Libraries in Mumble's
    /// own plugin folders that have no record yet are added disabled with
    /// `found_in_mumble` set (read-only scan; never auto-enabled). Returns the
    /// plugin list.
    pub async fn bootstrap(
        &self,
        legacy_paths: Vec<String>,
        safe_mode: bool,
    ) -> Result<Vec<PluginInfo>, PluginError> {
        off_thread(move || {
            let m = manager();
            m.set_safe_mode(safe_mode);
            m.load_default_records()?;
            let paths: Vec<_> = legacy_paths
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect();
            let found = bundle::scan_mumble_plugin_dirs();
            m.with_records(|s| {
                s.migrate_legacy_paths(&paths, true);
                for path in found {
                    if let Some(r) = s.records().iter().find(|r| r.path == path) {
                        if !r.found_in_mumble {
                            let key = r.key.clone();
                            if let Some(r) = s.get_mut(&key) {
                                r.found_in_mumble = true;
                            }
                        }
                        continue;
                    }
                    s.upsert(PluginRecord {
                        found_in_mumble: true,
                        ..PluginRecord::for_path(path)
                    });
                }
                s.save()
            })??;
            if !safe_mode {
                let enabled: Vec<String> = m.with_records(|s| {
                    s.records()
                        .iter()
                        .filter(|r| r.enabled)
                        .map(|r| r.key.clone())
                        .collect()
                })?;
                for key in enabled {
                    if let Err(e) = enable_and_note(&key) {
                        crate::log!("[plugins] auto-load of {key} failed: {e}");
                    }
                }
            }
            m.notify_plugins_changed();
            Ok(())
        })
        .await?;
        Ok(self.list_plugins())
    }

    /// Every known plugin (records plus anything loaded without a record).
    pub fn list_plugins(&self) -> Vec<PluginInfo> {
        let m = manager();
        let loaded = m.plugins();
        let mut out: Vec<PluginInfo> = m
            .with_records(|s| {
                s.records()
                    .iter()
                    .map(|r| record_to_info(r, loaded.iter().find(|p| p.key == r.key)))
                    .collect()
            })
            .unwrap_or_default();
        for p in &loaded {
            if !out.iter().any(|i| i.key == p.key) {
                let rec = PluginRecord {
                    key: p.key.clone(),
                    ..PluginRecord::for_path(&p.path)
                };
                out.push(record_to_info(&rec, Some(p)));
            }
        }
        out
    }

    /// Install a `.mumble_plugin` bundle or plain library (extraction and
    /// hashing run off the caller's thread). None of the plugin's code runs:
    /// that waits until the user trusted its hash and it is enabled.
    ///
    /// Installing a new version of an already installed plugin (same record
    /// key, or same `<slug>/` install folder) updates that record in place:
    /// the user's switches, grants, binding and trust decision are kept (the
    /// new hash needs trusting again), a running instance is disabled and,
    /// if it was enabled, re-enabled from the new files (failures such as
    /// `TrustRequired` go to `PluginInfo.error`), and the old version's
    /// folder is deleted.
    pub async fn install(&self, path: String) -> Result<PluginInfo, PluginError> {
        off_thread(move || {
            let dir = bundle::default_plugins_dir()
                .ok_or_else(|| PluginError::Io("no data directory".into()))?;
            install_into(std::path::Path::new(&path), &dir)
        })
        .await
    }

    /// Ask every loaded modern plugin that exports both update functions whether it has an update.
    ///
    /// Like Mumble, `mumble_hasUpdate` and `mumble_getUpdateDownloadURL`
    /// are called off the main thread: each plugin on its own short-lived
    /// thread (they may block, e.g. on an HTTPS check). Plugins that have not
    /// answered within 10 seconds count as "no update". Only
    /// active plugins are asked; invalid URLs are dropped (and logged). The
    /// result is sorted by name.
    pub async fn check_for_updates(&self) -> Vec<PluginUpdate> {
        off_thread(|| {
            Ok(check_updates_with(
                update_candidates(),
                UPDATE_CHECK_DEADLINE,
            ))
        })
        .await
        .unwrap_or_else(|e| {
            crate::log!("[plugins] update check failed: {e}");
            Vec::new()
        })
    }

    /// Install a downloaded update for plugin `key`. Fails with PluginError::InvalidArgument if the
    /// bundle/library at `path` is not an update of that same plugin (different record key / install slug).
    ///
    /// The download is extracted and validated in a staging folder first; a
    /// rejected download leaves nothing installed. An accepted one goes
    /// through the same path as `install` (settings, grants and trust
    /// decision kept; the new hash needs trusting again; re-enabled if it
    /// was enabled; the old version's folder deleted).
    pub async fn install_update(
        &self,
        key: String,
        path: String,
    ) -> Result<PluginInfo, PluginError> {
        off_thread(move || {
            let dir = bundle::default_plugins_dir()
                .ok_or_else(|| PluginError::Io("no data directory".into()))?;
            install_update_into(&key, std::path::Path::new(&path), &dir)
        })
        .await
    }

    /// Load and initialise a plugin. Fails with `TrustRequired(sha256)` when
    /// the library is not trusted for its current hash (first enable or the
    /// file changed); `PluginInfo.signing` then carries the signing identity
    /// for the trust dialog. Legacy positional plugins are registered with
    /// the positional poller.
    pub async fn enable(&self, key: String) -> Result<(), PluginError> {
        off_thread(move || {
            let r = enable_and_note(&key);
            manager().notify_plugins_changed();
            Ok(r?)
        })
        .await
    }

    /// Shut a plugin down (it stays mapped; re-enable gets a new id).
    pub async fn disable(&self, key: String) -> Result<(), PluginError> {
        off_thread(move || {
            LOAD_ERRORS.lock().remove(&key);
            manager().disable(&key)?;
            manager().notify_plugins_changed();
            Ok(())
        })
        .await
    }

    /// Disable and forget a plugin. Files Swimble installed (the
    /// `<slug>/<version>/` folder under the plugins directory) are deleted;
    /// libraries added from elsewhere (or found in Mumble's folders) are
    /// never touched. The library stays mapped until Swimble quits.
    pub async fn remove(&self, key: String) -> Result<(), PluginError> {
        off_thread(move || {
            let dir = bundle::default_plugins_dir();
            remove_from(&key, dir.as_deref())
        })
        .await
    }

    /// Replace the capability grants (names from the ABI, e.g. "ui").
    /// Non-blocking; revoking `multi_connection` downgrades the binding.
    pub fn set_grants(&self, key: String, grants: Vec<String>) -> Result<(), PluginError> {
        let caps = names_to_caps(&grants);
        self.update_record(&key, |r| r.grants = caps_to_names(caps))?;
        manager().set_grants(&key, caps)?;
        Ok(())
    }

    /// Trust the library with this sha256 (from the trust dialog).
    pub fn trust(&self, key: String, sha256: String) -> Result<(), PluginError> {
        self.update_record(&key, |r| {
            r.trusted_sha256 = Some(sha256.to_ascii_lowercase())
        })
    }

    /// Change the binding policy and follow-focus switch. Non-blocking; an
    /// active plugin is rebound on plugin-main.
    pub fn set_binding(
        &self,
        key: String,
        policy: PluginBinding,
        follow_focus: bool,
    ) -> Result<(), PluginError> {
        self.update_record(&key, |r| {
            r.binding = policy.into();
            r.follow_focus = follow_focus;
        })?;
        manager().set_binding(&key, policy.into(), follow_focus)?;
        Ok(())
    }

    /// Per-plugin switches. `keyboard` and `audio_hooks` apply at once;
    /// `positional` and `extension` on next enable.
    pub fn set_switches(
        &self,
        key: String,
        positional: bool,
        keyboard: bool,
        audio_hooks: bool,
        extension: bool,
    ) -> Result<(), PluginError> {
        self.update_record(&key, |r| {
            r.positional_enabled = positional;
            r.keyboard_enabled = keyboard;
            r.audio_hooks_enabled = audio_hooks;
            r.extension_enabled = extension;
        })?;
        if let Some(p) = manager().plugin_by_key(&key) {
            p.set_keyboard_enabled(keyboard);
            p.set_audio_hooks_enabled(audio_hooks);
        }
        Ok(())
    }

    /// "Use ‹plugin› in this window".
    pub fn bind_to_connection(&self, key: String, conn_id: i32) -> Result<(), PluginError> {
        Ok(manager().bind_to_connection(&key, ConnId(conn_id))?)
    }

    pub fn set_safe_mode(&self, enabled: bool) {
        manager().set_safe_mode(enabled);
    }

    // -- events from Swift ----------------------------------------------------

    /// User interaction with a plugin `sui` tree. **STUB** (ui service).
    pub fn ui_event(&self, plugin_key: String, json: String) -> Result<(), PluginError> {
        Ok(services::ui::ui_event(&plugin_key, &json)?)
    }

    /// Answer to `show_prompt`. **STUB** (prompts service).
    pub fn prompt_result(
        &self,
        plugin_key: String,
        request: u64,
        json: String,
    ) -> Result<(), PluginError> {
        Ok(services::prompts::prompt_result(
            &plugin_key,
            request,
            &json,
        )?)
    }

    /// Visibility/size of a video surface. **STUB** (video service).
    pub fn surface_visibility(
        &self,
        plugin_key: String,
        surface: u64,
        visible: bool,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Result<(), PluginError> {
        Ok(services::video::surface_visibility(
            &plugin_key,
            surface,
            visible,
            width,
            height,
            scale,
        )?)
    }

    /// A bound plugin shortcut was pressed/released. **STUB** (shortcuts service).
    pub fn shortcut_pressed(
        &self,
        plugin_key: String,
        action: String,
        pressed: bool,
    ) -> Result<(), PluginError> {
        Ok(services::shortcuts::shortcut_pressed(
            &plugin_key,
            &action,
            pressed,
        )?)
    }

    /// The user edited plugin settings. **STUB** (settings service).
    pub fn settings_changed(
        &self,
        plugin_key: String,
        keys: Vec<String>,
    ) -> Result<(), PluginError> {
        Ok(services::settings::settings_changed(&plugin_key, keys)?)
    }

    /// The user edited setting `key` of a plugin in the native settings page:
    /// validate `value_json` against the schema, persist it and notify the
    /// plugin (`SETTINGS_CHANGED`). Swift never writes `settings.json` itself.
    pub fn settings_user_set(
        &self,
        plugin_key: String,
        key: String,
        value_json: String,
    ) -> Result<(), PluginError> {
        Ok(services::settings::user_set(
            &plugin_key,
            &key,
            &value_json,
        )?)
    }

    /// JSON object of a plugin's stored setting values (for the native
    /// settings page; schema defaults apply to absent keys).
    pub fn settings_values(&self, plugin_key: String) -> Result<String, PluginError> {
        Ok(services::settings::values_json(&plugin_key)?)
    }

    /// Answer to `request_permissions`: `granted` are the capabilities the
    /// user granted from that request. They are added to the persisted grants
    /// (and applied live) before the plugin is told. Delivery is **STUB**
    /// (permissions service).
    pub fn permission_result(
        &self,
        plugin_key: String,
        request: u64,
        granted: Vec<String>,
    ) -> Result<(), PluginError> {
        let granted = names_to_caps(&granted);
        let mut all = 0;
        self.update_record(&plugin_key, |r| {
            all = names_to_caps(&r.grants) | granted;
            r.grants = caps_to_names(all);
        })?;
        manager().set_grants(&plugin_key, all)?;
        Ok(services::permissions::permission_result(
            &plugin_key,
            request,
            granted,
        )?)
    }

    // -- composer, shortcuts, capture devices, UI state ----------------------

    /// Registered plugin slash commands, for composer autocompletion.
    pub fn chat_commands(&self) -> Vec<ChatCommand> {
        services::chat::commands()
            .into_iter()
            .map(|c| ChatCommand {
                plugin_key: c.plugin_key,
                name: c.name,
                summary: c.summary,
                usage: c.usage,
                completions: c.completions,
            })
            .collect()
    }

    /// Offer a composer line to plugin commands before sending. Returns true
    /// when a plugin command consumed it (do not send it to the server).
    pub fn run_chat_command(&self, conn_id: i32, channel: i32, line: String) -> bool {
        services::chat::run_command(ConnId(conn_id), channel, &line)
    }

    /// Push the user's bindings for a plugin's declared shortcut actions:
    /// `{"action_id":"⌥F5"|null}`. **STUB** (shortcuts service).
    pub fn set_shortcut_bindings(
        &self,
        plugin_key: String,
        json: String,
    ) -> Result<(), PluginError> {
        Ok(services::shortcuts::set_bindings(&plugin_key, &json)?)
    }

    /// Push the current capture devices `[{"id","kind","name"}]` (call again
    /// when devices change). **STUB** (capture service).
    pub fn set_capture_devices(&self, json: String) -> Result<(), PluginError> {
        Ok(services::capture::set_devices(&json)?)
    }

    /// Every stored `sui/1` tree of a plugin, so views created after the
    /// tree was pushed (or before `set_delegate`) can render it.
    pub fn ui_snapshot(&self, plugin_key: String) -> Vec<UiTree> {
        services::ui::snapshot(&plugin_key)
            .into_iter()
            .map(|(slot, json)| UiTree { slot, json })
            .collect()
    }

    /// A capture stream started. **STUB** (capture service).
    pub fn capture_started(
        &self,
        plugin_key: String,
        stream: u64,
        json: String,
    ) -> Result<(), PluginError> {
        Ok(services::capture::capture_started(
            &plugin_key,
            stream,
            &json,
        )?)
    }

    /// A capture stream ended (`status` is a `swimble_status_t`). **STUB**.
    pub fn capture_ended(
        &self,
        plugin_key: String,
        stream: u64,
        status: i32,
    ) -> Result<(), PluginError> {
        Ok(services::capture::capture_ended(
            &plugin_key,
            stream,
            status,
        )?)
    }

    /// Key event from the focused-window monitor (`kVK_*` code). Delivered to
    /// plugins that opted in to keyboard events.
    pub fn report_key_event(&self, kvk: u16, pressed: bool) {
        if !crate::plugin_host::has_plugins() {
            return;
        }
        if let Some(code) = keycodes::mumble_keycode_for_kvk(kvk) {
            manager().events.post(HostEvent::KeyEvent { code, pressed });
        }
    }

    /// The focused server window changed (`None` = no server window focused).
    pub fn set_focused_connection(&self, conn_id: Option<i32>) {
        manager().set_focused_connection(conn_id.map(ConnId));
    }

    /// App moved to foreground/background.
    pub fn set_app_foreground(&self, foreground: bool) {
        if !crate::plugin_host::has_plugins() {
            return;
        }
        manager().events.post(HostEvent::AppState { foreground });
    }

    // -- host mirror setters ----------------------------------------------------

    /// `MUMBLE_TM_*` (0 continuous, 1 voice activation, 2 push-to-talk).
    pub fn set_transmission_mode(&self, mode: i32) {
        manager().mirror.set_transmission_mode(mode);
    }

    /// Voice hold in 10 ms frames.
    pub fn set_voice_hold(&self, frames: i64) {
        manager().mirror.set_voice_hold(frames);
    }

    pub fn set_vad_thresholds(&self, silence: f64, speech: f64) {
        manager().mirror.set_vad_thresholds(silence, speech);
    }

    pub fn set_positional_settings(
        &self,
        min_distance: f64,
        max_distance: f64,
        bloom: f64,
        min_volume: f64,
    ) {
        manager()
            .mirror
            .set_positional_settings(min_distance, max_distance, bloom, min_volume);
    }

    pub fn set_self_mute_deaf(&self, muted: bool, deafened: bool) {
        let m = &manager().mirror;
        m.set_self_mute(muted);
        m.set_self_deaf(deafened);
    }

    pub fn set_local_mute(&self, conn_id: i32, session: u32, muted: bool) {
        manager()
            .mirror
            .set_local_mute(ConnId(conn_id), session, muted);
    }

    pub fn replace_local_mutes(&self, conn_id: i32, sessions: Vec<u32>) {
        manager()
            .mirror
            .replace_local_mutes(ConnId(conn_id), &sessions);
    }

    /// Plugins' global microphone-activation override (read by the audio engine).
    pub fn mic_activation_override(&self) -> bool {
        manager().mirror.mic_activation_override()
    }

    /// Diagnostics: events dropped because the plugin event queue overflowed.
    pub fn dropped_event_count(&self) -> u64 {
        manager().events.dropped()
    }
}

// ---------------------------------------------------------------------------
// Install / remove helpers (blocking; helper threads only)
// ---------------------------------------------------------------------------

/// The `<slug>/` folder a record's install directory lives in.
fn slug_dir(rec: &PluginRecord, plugins_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    bundle::installed_dir(rec, plugins_dir).and_then(|d| d.parent().map(|p| p.to_path_buf()))
}

/// See [`PluginManagerFfi::install`].
fn install_into(
    source: &std::path::Path,
    plugins_dir: &std::path::Path,
) -> Result<PluginInfo, PluginError> {
    install_staged(bundle::stage(source, plugins_dir)?, plugins_dir)
}

/// The record a staged install would update in place: same record key, or
/// same `<slug>/` install folder. `None` = it installs as a new plugin.
fn previous_record(
    staged: &bundle::Staged,
    plugins_dir: &std::path::Path,
) -> Result<Option<PluginRecord>, PluginError> {
    let key = staged.record_key();
    // `slug_dir` canonicalizes the record's folder; compare like with like.
    let new_slug = staged
        .slug_dir()
        .and_then(|d| d.file_name())
        .and_then(|slug| {
            std::fs::canonicalize(plugins_dir)
                .ok()
                .map(|p| p.join(slug))
        });
    Ok(manager().with_records(|s| {
        s.records()
            .iter()
            .find(|r| r.key == key || (new_slug.is_some() && slug_dir(r, plugins_dir) == new_slug))
            .cloned()
    })?)
}

/// See [`PluginManagerFfi::install_update`]: stage the download, refuse it
/// unless it would update `key` in place, then install it like `install`.
fn install_update_into(
    key: &str,
    source: &std::path::Path,
    plugins_dir: &std::path::Path,
) -> Result<PluginInfo, PluginError> {
    let current = manager()
        .with_records(|s| s.get(key).cloned())?
        .ok_or_else(|| PluginError::NotFound(key.to_string()))?;
    let staged = bundle::stage_update(source, plugins_dir)?;
    let target = previous_record(&staged, plugins_dir)?;
    if target.as_ref().map(|r| r.key.as_str()) != Some(key) {
        let name = current.name.clone().unwrap_or_else(|| key.to_string());
        crate::log!(
            "[plugins] rejected update for {key}: {} would install as {}",
            source.display(),
            target.map_or_else(|| "a new plugin".to_string(), |r| r.key)
        );
        // Dropping `staged` deletes the staging directory.
        return Err(PluginError::InvalidArgument(format!(
            "the download is not an update of {name}"
        )));
    }
    // A plugin that keeps answering "update" for the version it already
    // runs (or offers an older one) must not replace its own loaded files.
    // (`bundle_version` is only a placeholder without a manifest version.)
    let installed = current
        .version
        .as_deref()
        .or(current.bundle_version.as_deref());
    if let Some(installed) = installed {
        if compare_versions(staged.version(), installed) != std::cmp::Ordering::Greater {
            let name = current.name.clone().unwrap_or_else(|| key.to_string());
            return Err(PluginError::InvalidArgument(format!(
                "the download ({}) is not newer than the installed {name} {installed}",
                staged.version()
            )));
        }
    }
    install_staged(staged, plugins_dir)
}

/// Commit a staged install and update/insert its record (see
/// [`PluginManagerFfi::install`]).
fn install_staged(
    staged: bundle::Staged,
    plugins_dir: &std::path::Path,
) -> Result<PluginInfo, PluginError> {
    let m = manager();
    let previous = previous_record(&staged, plugins_dir)?;
    let installed = bundle::commit(staged)?;
    let mut rec = installed.record;
    let mut reenable = false;
    if let Some(old) = &previous {
        // Not loaded yet: keep what the old version reported until the next
        // enable refreshes it.
        rec.author = old.author.clone();
        rec.description = old.description.clone();
        if old.name.is_some() {
            rec.name = old.name.clone();
        }
        if rec.version.is_none() && rec.lib_sha256 == old.lib_sha256 {
            rec.version = old.version.clone();
        }
        // Keep the user's decisions; the new hash still has to be trusted.
        rec.key = old.key.clone();
        rec.enabled = old.enabled;
        rec.positional_enabled = old.positional_enabled;
        rec.keyboard_enabled = old.keyboard_enabled;
        rec.audio_hooks_enabled = old.audio_hooks_enabled;
        rec.binding = old.binding;
        rec.follow_focus = old.follow_focus;
        rec.extension_enabled = old.extension_enabled;
        rec.grants = old.grants.clone();
        rec.trusted_sha256 = old.trusted_sha256.clone();
        rec.found_in_mumble = old.found_in_mumble;
        if m.plugin_by_key(&old.key).is_some() || m.legacy_plugin(&old.key).is_some() {
            m.disable(&old.key)?;
            reenable = old.enabled;
        }
    }
    let key = rec.key.clone();
    m.with_records(|s| {
        s.upsert(rec.clone());
        s.save()
    })??;
    if let Some(old) = &previous {
        if bundle::installed_dir(old, plugins_dir)
            .zip(std::fs::canonicalize(&installed.dir).ok())
            .is_some_and(|(o, n)| o != n)
        {
            if let Err(e) = bundle::remove_installed(old, plugins_dir) {
                crate::log!("[plugins] could not delete the previous version of {key}: {e}");
            }
        }
    }
    LOAD_ERRORS.lock().remove(&key);
    refresh_signing(&key);
    if reenable {
        // The record keeps enabled = true either way; a failure is shown.
        let _ = enable_and_note(&key);
    }
    m.notify_plugins_changed();
    let rec = m
        .with_records(|s| s.get(&key).cloned())?
        .ok_or_else(|| PluginError::NotFound(key.clone()))?;
    let loaded = m.plugin_by_key(&key);
    Ok(record_to_info(&rec, loaded.as_ref()))
}

// ---------------------------------------------------------------------------
// Plugin update check (Mumble's mumble_hasUpdate / mumble_getUpdateDownloadURL)
// ---------------------------------------------------------------------------

/// Overall time limit of [`PluginManagerFfi::check_for_updates`].
const UPDATE_CHECK_DEADLINE: Duration = Duration::from_secs(10);
/// Longest accepted update download URL.
pub const MAX_UPDATE_URL_BYTES: usize = 2048;

/// A plugin to ask for updates.
struct UpdateCandidate {
    key: String,
    name: String,
    current_version: Option<String>,
    plugin: Arc<crate::plugin_host::LoadedPlugin>,
}

/// Active modern plugins exporting both update functions.
fn update_candidates() -> Vec<UpdateCandidate> {
    update_candidates_in(bundle::default_plugins_dir())
}

/// [`update_candidates`] for plugins installed under `plugins_dir`.
fn update_candidates_in(plugins_dir: Option<std::path::PathBuf>) -> Vec<UpdateCandidate> {
    let m = manager();
    m.plugins()
        .into_iter()
        .filter(|p| p.state() == PluginState::Active)
        .filter(|p| p.symbols.kind().is_some())
        .filter(|p| p.symbols.has_update.is_some() && p.symbols.get_update_download_url.is_some())
        .filter_map(|p| {
            let rec = m.with_records(|s| s.get(&p.key).cloned()).ok().flatten();
            // Only bundles Swimble installed can be updated in place
            // (`install_update` refuses everything else), so don't offer
            // updates for libraries added by path or found in Mumble.
            let dir = plugins_dir.as_deref()?;
            let r = rec.as_ref()?;
            r.bundle_slug.as_ref()?;
            bundle::installed_dir(r, dir)?;
            let name = Some(p.name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| rec.as_ref().and_then(|r| r.name.clone()))
                .unwrap_or_else(|| p.key.clone());
            Some(UpdateCandidate {
                key: p.key.clone(),
                name,
                current_version: rec.and_then(|r| r.version),
                plugin: Arc::clone(&p),
            })
        })
        .collect()
}

/// Call `mumble_hasUpdate` and, when it returns true,
/// `mumble_getUpdateDownloadURL` (the string is released through
/// `mumble_releaseResource` if the plugin asks for it).
///
/// The state is re-checked before each call: a plugin that is being shut
/// down is not called again (`deactivate` waits, bounded, for a call already
/// in progress, see `UPDATE_CHECK_SHUTDOWN_WAIT`).
fn query_plugin_update(plugin: &crate::plugin_host::LoadedPlugin) -> Option<String> {
    let syms = &plugin.symbols;
    let (has_update, get_url) = (syms.has_update?, syms.get_update_download_url?);
    let active = || plugin.state() == PluginState::Active;
    if !active() {
        return None;
    }
    // SAFETY: plugin exports with the documented signatures; the library is
    // never unloaded.
    if !unsafe { has_update() } || !active() {
        return None;
    }
    // SAFETY: as above; the wrapper comes from this plugin.
    Some(unsafe { loader::take_string(syms, get_url()) })
}

/// Ask every candidate on its own thread and collect the answers that arrive
/// within `deadline`. A straggler keeps running detached and its answer is
/// dropped; that is safe because libraries are opened with `RTLD_NODELETE`
/// and never `dlclose`d, and the thread owns its `Arc<PluginSymbols>`.
fn check_updates_with(candidates: Vec<UpdateCandidate>, deadline: Duration) -> Vec<PluginUpdate> {
    let end = Instant::now() + deadline;
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Option<String>)>();
    let mut pending = 0usize;
    let mut answers: Vec<Option<Option<String>>> = vec![None; candidates.len()];
    for (i, c) in candidates.iter().enumerate() {
        // One check per plugin at a time: a plugin still blocked in an
        // earlier check is not called again (and costs no new thread).
        let Some(guard) = crate::plugin_host::claim_update_check(&c.key) else {
            crate::log!("[plugins] {}: previous update check still running", c.key);
            answers[i] = Some(None);
            continue;
        };
        let plugin = Arc::clone(&c.plugin);
        let tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("swimble-plugin-update-check".into())
            .spawn(move || {
                let url = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    query_plugin_update(&plugin)
                }))
                .unwrap_or(None);
                drop(guard);
                let _ = tx.send((i, url));
            });
        match spawned {
            Ok(_) => pending += 1,
            Err(e) => {
                crate::log!("[plugins] cannot check {} for updates: {e}", c.key);
                answers[i] = Some(None);
            }
        }
    }
    drop(tx);
    while pending > 0 {
        let left = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((i, url)) => {
                answers[i] = Some(url);
                pending -= 1;
            }
            Err(_) => break,
        }
    }
    let mut out = Vec::new();
    for (c, answer) in candidates.into_iter().zip(answers) {
        let url = match answer {
            None => {
                crate::log!(
                    "[plugins] {} did not answer the update check in time",
                    c.key
                );
                continue;
            }
            Some(None) => continue,
            Some(Some(url)) => url,
        };
        match validate_update_url(&url) {
            Ok(url) => out.push(PluginUpdate {
                key: c.key,
                name: c.name,
                current_version: c.current_version,
                download_url: url,
            }),
            Err(why) => crate::log!(
                "[plugins] ignoring update URL of {}: {why} ({:?})",
                c.key,
                url.chars().take(200).collect::<String>()
            ),
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.key.cmp(&b.key))
    });
    out
}

/// Compare dotted versions numerically ("1.10.0" > "1.9.2"); a part that
/// is not a number compares as text, missing parts count as 0.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| -> Vec<String> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split(['.', '-', '+'])
            .map(str::to_string)
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).map_or("0", String::as_str),
            b.get(i).map_or("0", String::as_str),
        );
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// Accept only `https://<host>[:port][/path][?query][#fragment]` URLs of at
/// most [`MAX_UPDATE_URL_BYTES`] bytes, without whitespace, control
/// characters or user info. Returns the trimmed URL.
fn validate_update_url(raw: &str) -> Result<String, &'static str> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("empty URL");
    }
    if url.len() > MAX_UPDATE_URL_BYTES {
        return Err("URL is too long");
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '\\'))
    {
        return Err("URL contains invalid characters");
    }
    let scheme_end = url.find("://").ok_or("not an absolute URL")?;
    if !url[..scheme_end].eq_ignore_ascii_case("https") {
        return Err("only https:// URLs are accepted");
    }
    let rest = &url[scheme_end + 3..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if authority.contains('@') {
        return Err("URL must not contain user info");
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        let close = v6.find(']').ok_or("bad IPv6 host")?;
        let port = &v6[close + 1..];
        if !(port.is_empty() || port.strip_prefix(':').is_some_and(valid_port)) {
            return Err("bad port");
        }
        let addr = &v6[..close];
        if addr.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("bad IPv6 host");
        }
        addr
    } else {
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if port.is_some_and(|p| !valid_port(p)) {
            return Err("bad port");
        }
        let label_ok = |l: &str| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        let trimmed = host.strip_suffix('.').unwrap_or(host);
        if trimmed.is_empty() || trimmed.len() > 253 || !trimmed.split('.').all(label_ok) {
            return Err("URL has no valid host");
        }
        host
    };
    if host.is_empty() {
        return Err("URL has no valid host");
    }
    Ok(url.to_string())
}

fn valid_port(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 5
        && p.bytes().all(|b| b.is_ascii_digit())
        && p.parse::<u16>().is_ok_and(|n| n > 0)
}

/// See [`PluginManagerFfi::remove`].
fn remove_from(key: &str, plugins_dir: Option<&std::path::Path>) -> Result<(), PluginError> {
    let m = manager();
    m.disable(key)?;
    let rec = m.with_records(|s| -> Result<PluginRecord, HostError> {
        let rec = s
            .remove(key)
            .ok_or_else(|| HostError::NotFound(key.to_string()))?;
        s.save()?;
        Ok(rec)
    })??;
    LOAD_ERRORS.lock().remove(key);
    SIGNING.lock().remove(key);
    if let Some(dir) = plugins_dir {
        if let Err(e) = bundle::remove_installed(&rec, dir) {
            crate::log!("[plugins] could not delete the files of {key}: {e}");
        }
    }
    m.notify_plugins_changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::loader::fixtures::{build, LIB_EXT};
    use crate::plugin_host::loader::PluginSymbols;
    use crate::plugin_host::positional;
    use crate::plugin_host::testing::fake_lock;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// Point the global manager at a fresh `plugins.json` in a tempdir.
    fn fresh_records() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        manager()
            .load_records(dir.path().join("plugins.json"))
            .unwrap();
        dir
    }

    fn record(key: &str) -> PluginRecord {
        manager()
            .with_records(|s| s.get(key).cloned())
            .unwrap()
            .unwrap()
    }

    fn add_record(path: &Path, trusted: bool) -> String {
        let mut rec = PluginRecord::for_path(path);
        if trusted {
            rec.trusted_sha256 = Some(crate::plugin_host::records::sha256_file(path).unwrap());
        }
        let key = rec.key.clone();
        manager()
            .with_records(|s| {
                s.upsert(rec);
                s.save()
            })
            .unwrap()
            .unwrap();
        key
    }

    fn info(key: &str) -> PluginInfo {
        PluginManagerFfi::new()
            .list_plugins()
            .into_iter()
            .find(|i| i.key == key)
            .unwrap()
    }

    fn write_bundle(path: &Path, lib: &Path, version: &str) {
        write_named_bundle(path, lib, "Update Test", version);
    }

    fn write_named_bundle(path: &Path, lib: &Path, name: &str, version: &str) {
        let lib_name = format!("libupd.{LIB_EXT}");
        let os = bundle::native_os();
        let xml = format!(
            r#"<?xml version="1.0"?>
<bundle version="1.0.0">
  <assets><plugin os="{os}" arch="universal">{lib_name}</plugin></assets>
  <name>{name}</name>
  <version>{version}</version>
</bundle>"#
        );
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("manifest.xml", opts).unwrap();
        z.write_all(xml.as_bytes()).unwrap();
        z.start_file(lib_name.as_str(), opts).unwrap();
        z.write_all(&std::fs::read(lib).unwrap()).unwrap();
        z.finish().unwrap();
    }

    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn enable_failures_show_in_plugin_info_until_cleared() {
        let _g = fake_lock();
        let _dir = fresh_records();
        let lib = build("probe_plugin.c", "ffi_err", &["PLUGIN_NAME=\"FfiErr\""]);
        let key = add_record(&lib, false);
        let r = enable_and_note(&key);
        assert!(matches!(r, Err(HostError::TrustRequired { .. })));
        let i = info(&key);
        assert!(!i.loaded);
        assert!(
            i.error.as_deref().unwrap_or("").contains("must be trusted"),
            "{:?}",
            i.error
        );
        // Trust it: the next enable succeeds and clears the error.
        let sha = record(&key).lib_sha256.unwrap();
        manager()
            .with_records(|s| s.get_mut(&key).unwrap().trusted_sha256 = Some(sha))
            .unwrap();
        enable_and_note(&key).unwrap();
        let i = info(&key);
        assert!(i.loaded && i.enabled);
        assert_eq!(i.error, None);
        assert_eq!(i.kind, PluginApiKind::Modern);
        assert_eq!(i.name, "FfiErr");
        manager().disable(&key).unwrap();
        assert!(!info(&key).loaded);
    }

    #[test]
    fn legacy_plugins_enable_through_the_manager() {
        let _g = fake_lock();
        let _dir = fresh_records();
        let lib = build("legacy_plugin.cpp", "ffi_legacy", &[]);
        let key = add_record(&lib, true);
        manager()
            .with_records(|s| s.get_mut(&key).unwrap().positional_enabled = true)
            .unwrap();
        enable_and_note(&key).unwrap();
        let entry = manager().legacy_plugin(&key).expect("legacy entry");
        assert!(entry.handle.is_some());
        let i = info(&key);
        assert!(i.loaded && i.enabled, "{i:?}");
        assert_eq!(i.kind, PluginApiKind::Legacy);
        assert!(i.name.starts_with("Legacy Fixture"), "{}", i.name);
        assert_eq!(i.features, vec!["positional".to_string()]);
        assert_eq!(i.error, None);
        // Polled: frames arrive from the shim.
        wait_for("legacy frame", || {
            positional::current().is_some_and(|f| f.context.starts_with(b"Legacy Fixture"))
        });
        // Enabling again is a no-op; the path-loaded positional plugin reuses
        // the manager's instance instead of opening a second one.
        enable_and_note(&key).unwrap();
        let canon = std::fs::canonicalize(&lib).unwrap();
        assert!(manager().legacy_active_for(&canon));
        crate::plugins::load(lib.to_str().unwrap()).unwrap();
        assert!(!crate::plugins::legacy_path_loaded(&canon));
        crate::plugins::unload();
        assert!(manager().legacy_plugin(&key).is_some(), "still enabled");

        manager().disable(&key).unwrap();
        assert!(manager().legacy_plugin(&key).is_none());
        assert!(!info(&key).loaded);
        assert!(!record(&key).enabled);
        wait_for("legacy unlinked", || {
            positional::current().is_none_or(|f| !f.context.starts_with(b"Legacy Fixture"))
        });

        // The reverse: path-loaded first, enabling from the list is refused.
        crate::plugins::load(lib.to_str().unwrap()).unwrap();
        assert!(crate::plugins::legacy_path_loaded(&canon));
        let r = enable_and_note(&key);
        assert!(matches!(r, Err(HostError::Denied(_))), "{r:?}");
        assert!(info(&key).error.is_some());
        crate::plugins::unload();
    }

    #[test]
    fn install_updates_in_place_and_remove_deletes_files() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        let work = tempfile::tempdir().unwrap();
        let lib_v1 = build("probe_plugin.c", "ffi_upd_v1", &["PLUGIN_NAME=\"Upd\""]);
        let lib_v2 = build("probe_plugin.c", "ffi_upd_v2", &["PLUGIN_NAME=\"Upd2\""]);

        // v1: fresh record, disabled and untrusted.
        let src1 = work.path().join("v1.mumble_plugin");
        write_bundle(&src1, &lib_v1, "1.0.0");
        let i1 = install_into(&src1, &plugins).unwrap();
        assert!(!i1.enabled && !i1.trusted);
        assert_eq!(i1.version.as_deref(), Some("1.0.0"));
        let key = i1.key.clone();
        let dir1 = plugins.join("update-test").join("1.0.0");
        assert!(dir1.is_dir());

        // The user trusts, grants and enables it.
        let sha1 = record(&key).lib_sha256.unwrap();
        manager()
            .with_records(|s| {
                let r = s.get_mut(&key).unwrap();
                r.trusted_sha256 = Some(sha1.clone());
                r.grants = vec!["ui".into()];
                r.keyboard_enabled = true;
            })
            .unwrap();
        enable_and_note(&key).unwrap();
        assert!(info(&key).loaded);

        // v2 (different library): same record, settings kept, old folder
        // gone, re-enable needs the new hash trusted.
        let src2 = work.path().join("v2.mumble_plugin");
        write_bundle(&src2, &lib_v2, "2.0.0");
        let i2 = install_into(&src2, &plugins).unwrap();
        assert_eq!(i2.key, key);
        assert_eq!(i2.version.as_deref(), Some("2.0.0"));
        assert!(i2.enabled, "stays enabled");
        assert!(!i2.loaded, "new hash is not trusted yet");
        assert!(i2.error.as_deref().unwrap_or("").contains("trusted"));
        assert_eq!(i2.granted_caps, vec!["ui".to_string()]);
        assert!(i2.keyboard);
        assert!(!dir1.exists(), "old version deleted");
        let dir2 = plugins.join("update-test").join("2.0.0");
        assert!(dir2.is_dir());
        let count = manager().with_records(|s| s.records().len()).unwrap();
        assert_eq!(count, 1, "no duplicate record");
        assert_eq!(record(&key).trusted_sha256.as_deref(), Some(sha1.as_str()));

        // Trusting the new hash and enabling loads it from the new folder.
        let sha2 = record(&key).lib_sha256.unwrap();
        assert_ne!(sha1, sha2);
        manager()
            .with_records(|s| s.get_mut(&key).unwrap().trusted_sha256 = Some(sha2))
            .unwrap();
        enable_and_note(&key).unwrap();
        let p = manager().plugin_by_key(&key).unwrap();
        assert!(p.path.starts_with(&dir2), "{}", p.path.display());
        assert_eq!(info(&key).name, "Upd2");

        // Remove: disabled, record gone, files deleted (slug folder too).
        remove_from(&key, Some(&plugins)).unwrap();
        assert!(manager().plugin_by_key(&key).is_none());
        assert!(manager().with_records(|s| s.get(&key).is_none()).unwrap());
        assert!(!plugins.join("update-test").exists());
        assert!(matches!(
            remove_from(&key, Some(&plugins)),
            Err(PluginError::NotFound(_))
        ));
    }

    #[test]
    fn remove_never_deletes_foreign_libraries() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        // A library the user added from elsewhere.
        let work = tempfile::tempdir().unwrap();
        let foreign = work.path().join(format!("libforeign.{LIB_EXT}"));
        std::fs::copy(build("probe_plugin.c", "ffi_foreign", &[]), &foreign).unwrap();
        let key = add_record(&foreign, false);
        remove_from(&key, Some(&plugins)).unwrap();
        assert!(foreign.is_file());
        // A folder inside Plugins without an owner marker is kept too.
        let stray: PathBuf = plugins.join("stray").join("1.0");
        std::fs::create_dir_all(&stray).unwrap();
        let lib = stray.join(format!("libstray.{LIB_EXT}"));
        std::fs::write(&lib, b"x").unwrap();
        let key = add_record(&lib, false);
        remove_from(&key, Some(&plugins)).unwrap();
        assert!(lib.is_file());
    }

    #[test]
    fn reinstalling_a_plain_library_keeps_its_record() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join(format!("libplainre.{LIB_EXT}"));
        std::fs::copy(build("probe_plugin.c", "ffi_plain_re", &[]), &src).unwrap();
        let i1 = install_into(&src, &plugins).unwrap();
        manager()
            .with_records(|s| s.get_mut(&i1.key).unwrap().grants = vec!["storage".into()])
            .unwrap();
        let i2 = install_into(&src, &plugins).unwrap();
        assert_eq!(i1.key, i2.key);
        assert_eq!(i2.granted_caps, vec!["storage".to_string()]);
        assert_eq!(manager().with_records(|s| s.records().len()).unwrap(), 1);
        assert!(Path::new(&i2.path).is_file());
    }

    #[test]
    fn plugin_details_are_read_only_after_the_hash_is_trusted() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        let work = tempfile::tempdir().unwrap();
        let marker = work.path().join("constructor-ran");
        let define = format!("CTOR_MARKER=\"{}\"", marker.display());
        let lib = build(
            "probe_plugin.c",
            "ffi_details",
            &["PLUGIN_NAME=\"Details\"", &define],
        );
        let i = install_into(&lib, &plugins).unwrap();
        // Only what the file itself says until the user trusts it.
        assert_eq!(i.name, "ffi_details");
        assert_eq!((i.version, i.author, i.description), (None, None, None));
        assert!(matches!(
            enable_and_note(&i.key),
            Err(HostError::TrustRequired { .. })
        ));
        assert!(!marker.exists(), "code ran before the hash was trusted");

        manager()
            .with_records(|s| {
                let r = s.get_mut(&i.key).unwrap();
                r.trusted_sha256 = r.lib_sha256.clone();
            })
            .unwrap();
        enable_and_note(&i.key).unwrap();
        assert!(marker.exists());
        let i = info(&i.key);
        assert_eq!(i.name, "Details");
        assert_eq!(i.version.as_deref(), Some("2.3.4"));
        assert_eq!(i.author.as_deref(), Some("Fixture Author"));
        assert_eq!(i.description.as_deref(), Some("A fixture."));
        remove_from(&i.key, Some(&plugins)).unwrap();
    }

    #[test]
    fn enabling_keeps_the_version_of_the_bundle_manifest() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        let work = tempfile::tempdir().unwrap();
        // The library itself reports 2.3.4.
        let lib = build("probe_plugin.c", "ffi_manifest_version", &[]);
        let src = work.path().join("v.mumble_plugin");
        write_bundle(&src, &lib, "7.0.0");
        let key = install_into(&src, &plugins).unwrap().key;
        manager()
            .with_records(|s| {
                let r = s.get_mut(&key).unwrap();
                r.trusted_sha256 = r.lib_sha256.clone();
            })
            .unwrap();
        enable_and_note(&key).unwrap();
        let i = info(&key);
        assert_eq!(i.version.as_deref(), Some("7.0.0"));
        assert_eq!(i.author.as_deref(), Some("Fixture Author"));
        remove_from(&key, Some(&plugins)).unwrap();
    }

    #[test]
    fn bootstrap_auto_loads_enabled_plugins_unless_safe_mode() {
        let _g = fake_lock();
        let _dir = fresh_records();
        let good = build("probe_plugin.c", "ffi_boot_ok", &["PLUGIN_NAME=\"BootOk\""]);
        let untrusted = build("probe_plugin.c", "ffi_boot_untrusted", &[]);
        let k_good = add_record(&good, true);
        let k_bad = add_record(&untrusted, false);
        manager()
            .with_records(|s| {
                s.get_mut(&k_good).unwrap().enabled = true;
                s.get_mut(&k_bad).unwrap().enabled = true;
            })
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ffi = PluginManagerFfi::new();

        // Safe mode: nothing loads.
        let list = rt.block_on(ffi.bootstrap(vec![], true)).unwrap();
        let g = list.iter().find(|i| i.key == k_good).unwrap();
        assert!(g.enabled && !g.loaded);

        let list = rt.block_on(ffi.bootstrap(vec![], false)).unwrap();
        let g = list.iter().find(|i| i.key == k_good).unwrap();
        assert!(g.loaded && g.error.is_none(), "{g:?}");
        let b = list.iter().find(|i| i.key == k_bad).unwrap();
        assert!(!b.loaded && b.enabled);
        assert!(b.error.as_deref().unwrap_or("").contains("trusted"));

        // disable clears the error; remove disables a running plugin.
        rt.block_on(ffi.disable(k_bad.clone())).unwrap();
        assert_eq!(info(&k_bad).error, None);
        assert!(!record(&k_bad).enabled);
        manager().set_safe_mode(false);
        manager().disable(&k_good).unwrap();
    }

    // -- update check ---------------------------------------------------------

    use crate::plugin_host::mumble_ffi::MumbleStringWrapper;
    use crate::plugin_host::testing::{fake_activation, fake_symbols};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static GOOD_URL: &str = "https://example.com/plugins/good.mumble_plugin";
    static HTTP_URL: &str = "http://example.com/plugins/insecure.mumble_plugin";
    static GARBAGE_URL: &str = "not a url";
    static RELEASED: AtomicUsize = AtomicUsize::new(0);
    static NO_UPDATE_URL_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn wrap(s: &'static str, release: bool) -> MumbleStringWrapper {
        MumbleStringWrapper {
            data: s.as_ptr().cast(),
            size: s.len(),
            needsReleasing: release,
        }
    }
    unsafe extern "C" fn upd_true() -> bool {
        true
    }
    unsafe extern "C" fn upd_false() -> bool {
        false
    }
    unsafe extern "C" fn upd_slow() -> bool {
        std::thread::sleep(Duration::from_secs(3));
        true
    }
    unsafe extern "C" fn url_good_released() -> MumbleStringWrapper {
        wrap(GOOD_URL, true)
    }
    unsafe extern "C" fn url_good() -> MumbleStringWrapper {
        wrap(GOOD_URL, false)
    }
    unsafe extern "C" fn url_http() -> MumbleStringWrapper {
        wrap(HTTP_URL, false)
    }
    unsafe extern "C" fn url_garbage() -> MumbleStringWrapper {
        wrap(GARBAGE_URL, false)
    }
    unsafe extern "C" fn url_counting() -> MumbleStringWrapper {
        NO_UPDATE_URL_CALLS.fetch_add(1, Ordering::SeqCst);
        wrap(GOOD_URL, false)
    }
    unsafe extern "C" fn release_counting(p: *const std::ffi::c_void) {
        if p == GOOD_URL.as_ptr().cast() {
            RELEASED.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn update_symbols(
        has: crate::plugin_host::mumble_ffi::MumbleHasUpdateFn,
        url: crate::plugin_host::mumble_ffi::MumbleGetUpdateDownloadUrlFn,
    ) -> PluginSymbols {
        PluginSymbols {
            has_update: Some(has),
            get_update_download_url: Some(url),
            ..fake_symbols()
        }
    }

    /// An active fake plugin with these symbols, as an update candidate.
    fn candidate(key: &str, name: &str, syms: PluginSymbols) -> UpdateCandidate {
        let mut a = fake_activation(key);
        a.symbols = syms;
        UpdateCandidate {
            key: key.into(),
            name: name.into(),
            current_version: Some("1.0.0".into()),
            plugin: manager().activate(a).unwrap(),
        }
    }

    fn deactivate_all(keys: &[&str]) {
        let m = manager();
        for k in keys {
            if let Some(p) = m.plugin_by_key(k) {
                let _ = m.deactivate(p.id);
            }
        }
        let _ = crate::plugin_host::testing::fake_log_take();
    }

    #[test]
    fn update_check_reports_valid_https_updates_only() {
        let _g = fake_lock();
        let before = RELEASED.load(Ordering::SeqCst);
        let calls_before = NO_UPDATE_URL_CALLS.load(Ordering::SeqCst);
        let mut released = update_symbols(upd_true, url_good_released);
        released.release_resource = Some(release_counting);
        let found = check_updates_with(
            vec![
                candidate("zeta-1", "Zeta", update_symbols(upd_true, url_good)),
                candidate("none-1", "None", update_symbols(upd_false, url_counting)),
                candidate("http-1", "Http", update_symbols(upd_true, url_http)),
                candidate("junk-1", "Junk", update_symbols(upd_true, url_garbage)),
                candidate("alpha-1", "alpha", released),
            ],
            Duration::from_secs(5),
        );
        let keys: Vec<&str> = found.iter().map(|u| u.key.as_str()).collect();
        assert_eq!(keys, vec!["alpha-1", "zeta-1"], "sorted by name: {found:?}");
        assert_eq!(
            found[1],
            PluginUpdate {
                key: "zeta-1".into(),
                name: "Zeta".into(),
                current_version: Some("1.0.0".into()),
                download_url: GOOD_URL.into(),
            }
        );
        // hasUpdate false: the URL getter is never called.
        assert_eq!(NO_UPDATE_URL_CALLS.load(Ordering::SeqCst), calls_before);
        // needsReleasing: released through mumble_releaseResource.
        assert_eq!(RELEASED.load(Ordering::SeqCst), before + 1);
        deactivate_all(&["zeta-1", "none-1", "http-1", "junk-1", "alpha-1"]);
    }

    #[test]
    fn update_check_does_not_wait_for_a_blocking_plugin() {
        let _g = fake_lock();
        let start = Instant::now();
        let found = check_updates_with(
            vec![
                candidate("slow-1", "Slow", update_symbols(upd_slow, url_good)),
                candidate("fast-1", "Fast", update_symbols(upd_true, url_good)),
            ],
            Duration::from_millis(300),
        );
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(2), "waited {elapsed:?}");
        let keys: Vec<&str> = found.iter().map(|u| u.key.as_str()).collect();
        assert_eq!(keys, vec!["fast-1"]);
        assert!(check_updates_with(Vec::new(), Duration::ZERO).is_empty());

        // The straggler is still inside hasUpdate: a second check does not
        // call it again (no second thread, no re-entry).
        assert!(crate::plugin_host::update_check_running("slow-1"));
        let slow = manager().plugin_by_key("slow-1").unwrap();
        let again = check_updates_with(
            vec![UpdateCandidate {
                key: "slow-1".into(),
                name: "Slow".into(),
                current_version: None,
                plugin: Arc::clone(&slow),
            }],
            Duration::from_millis(100),
        );
        assert!(again.is_empty());
        // Deactivate waits (bounded) for the call in progress; afterwards the
        // straggler does not go on to call getUpdateDownloadURL.
        let t = Instant::now();
        manager().deactivate(slow.id).unwrap();
        assert!(
            t.elapsed()
                <= crate::plugin_host::UPDATE_CHECK_SHUTDOWN_WAIT + Duration::from_millis(500)
        );
        deactivate_all(&["fast-1"]);
    }

    #[test]
    fn versions_compare_numerically() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("1.10.0", "1.9.2"), Greater);
        assert_eq!(compare_versions("2.0", "2.0.0"), Equal);
        assert_eq!(compare_versions("v1.2.3", "1.2.3"), Equal);
        assert_eq!(compare_versions("1.2.3", "1.2.4"), Less);
        assert_eq!(compare_versions("0.9.0", "1.0.0"), Less);
    }

    #[test]
    fn update_urls_are_validated() {
        for ok in [
            "https://example.com/a.mumble_plugin",
            "HTTPS://Example.COM",
            "https://example.com:8443/x?y=1#z",
            "https://[::1]:443/x",
            "  https://example.com/trimmed  ",
        ] {
            assert!(validate_update_url(ok).is_ok(), "{ok}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_UPDATE_URL_BYTES));
        for bad in [
            "",
            "http://example.com/a",
            "ftp://example.com/a",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "https:///path",
            "https://user:pw@example.com/a",
            "https://exa mple.com/a",
            "https://example.com/a\nb",
            "https://example.com:99999/a",
            "https://example.com:/a",
            "https://-bad-.com/a",
            "https://[nothex]/a",
            "example.com/a",
            long.as_str(),
        ] {
            assert!(validate_update_url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn update_candidates_are_installed_active_plugins_with_both_exports() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        let work = tempfile::tempdir().unwrap();
        let lib = build("probe_plugin.c", "ffi_uc_v1", &["PLUGIN_NAME=\"UcOne\""]);
        let src = work.path().join("uc.mumble_plugin");
        write_bundle(&src, &lib, "1.0.0");
        let installed = install_into(&src, &plugins).unwrap().key;

        let m = manager();
        let syms = || update_symbols(upd_false, url_good);
        let mut with = fake_activation(&installed);
        with.symbols = syms();
        let mut half = fake_activation("upd-cand-half");
        half.symbols.has_update = Some(upd_true);
        // Both exports, but not installed by Swimble (no record / no bundle).
        let mut by_path = fake_activation("upd-cand-by-path");
        by_path.symbols = syms();
        let p_with = m.activate(with).unwrap();
        let p_half = m.activate(half).unwrap();
        let p_path = m.activate(by_path).unwrap();
        let keys: Vec<String> = update_candidates_in(Some(plugins.clone()))
            .into_iter()
            .map(|c| c.key)
            .collect();
        assert_eq!(keys, vec![installed.clone()]);
        for p in [&p_with, &p_half, &p_path] {
            m.deactivate(p.id).unwrap();
        }
        assert!(update_candidates_in(Some(plugins.clone())).is_empty());
        let _ = crate::plugin_host::testing::fake_log_take();
        remove_from(&installed, Some(&plugins)).unwrap();
    }

    #[test]
    fn install_update_rejects_a_different_plugin() {
        let _g = fake_lock();
        let records_dir = fresh_records();
        let plugins = records_dir.path().join("Plugins");
        let work = tempfile::tempdir().unwrap();
        let lib_v1 = build("probe_plugin.c", "ffi_iu_v1", &["PLUGIN_NAME=\"IuOne\""]);
        let lib_v2 = build("probe_plugin.c", "ffi_iu_v2", &["PLUGIN_NAME=\"IuTwo\""]);
        let src1 = work.path().join("v1.mumble_plugin");
        write_bundle(&src1, &lib_v1, "1.0.0");
        let key = install_into(&src1, &plugins).unwrap().key;

        // A bundle of another plugin: refused, nothing left behind.
        let other = work.path().join("other.mumble_plugin");
        write_named_bundle(&other, &lib_v2, "Other Plugin", "9.0.0");
        let r = install_update_into(&key, &other, &plugins);
        match r {
            Err(PluginError::InvalidArgument(msg)) => {
                assert!(msg.contains("not an update of Update Test"), "{msg}")
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }
        let mut entries: Vec<String> = std::fs::read_dir(&plugins)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["update-test".to_string()]);
        assert_eq!(manager().with_records(|s| s.records().len()).unwrap(), 1);
        assert_eq!(record(&key).version.as_deref(), Some("1.0.0"));

        // Unknown key.
        assert!(matches!(
            install_update_into("nope", &other, &plugins),
            Err(PluginError::NotFound(_))
        ));

        // The same version (or an older one) is not an update.
        let same = work.path().join("same.mumble_plugin");
        write_bundle(&same, &lib_v2, "1.0.0");
        assert!(matches!(
            install_update_into(&key, &same, &plugins),
            Err(PluginError::InvalidArgument(m)) if m.contains("not newer")
        ));
        // A plain library is refused (it cannot be checked without loading it).
        assert!(matches!(
            install_update_into(&key, &lib_v2, &plugins),
            Err(PluginError::InvalidArgument(m)) if m.contains(".mumble_plugin")
        ));
        let mut entries: Vec<String> = std::fs::read_dir(&plugins)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["update-test".to_string()]);

        // A real update of the same plugin is installed in place.
        let src2 = work.path().join("v2.mumble_plugin");
        write_bundle(&src2, &lib_v2, "2.0.0");
        let i2 = install_update_into(&key, &src2, &plugins).unwrap();
        assert_eq!(i2.key, key);
        assert_eq!(i2.version.as_deref(), Some("2.0.0"));
        assert!(!plugins.join("update-test").join("1.0.0").exists());
        assert!(plugins.join("update-test").join("2.0.0").is_dir());
        assert_eq!(manager().with_records(|s| s.records().len()).unwrap(), 1);
        remove_from(&key, Some(&plugins)).unwrap();
    }
}
