//! The 38 Mumble API functions and the two API tables.
//!
//! # Contract
//!
//! * Version negotiation ([`negotiate`], implemented): a plugin requesting
//!   `[1.0, 1.2)` gets [`api_table_v1_0`], `[1.2, 1.3)` gets [`api_table_v1_2`];
//!   anything else (including 1.3+) is rejected and the plugin is not loaded.
//! * Every function is an `extern "C"` entry point wrapped in `catch_unwind`
//!   (panics become `MUMBLE_EC_INTERNAL_ERROR`) and runs its body through
//!   [`run_api`]: inline on plugin-main, otherwise via
//!   `Dispatcher::call_api` with the 800 ms timeout →
//!   `MUMBLE_EC_API_REQUEST_TIMEOUT`; a panicking body →
//!   `MUMBLE_EC_INTERNAL_ERROR` on either path. Bodies compute plain values; out-params
//!   are written on the calling thread only after success.
//! * Error codes must match Mumble exactly (plan §1.3): unknown caller id → 9
//!   (every function except `freeMemory`), dead/unbound connection → 5 (use
//!   [`super::PluginManager::resolve_connection`]), unsynchronized → 11,
//!   `sendData` payload > 1000 B → 17, data id > 100 B → 18, unknown receiver →
//!   3 (nothing sent), server < 1.4 → 20; comments/descriptions not fetched →
//!   13; `setMumbleSetting_int` always 15; no bool/string setting keys.
//! * Strings/arrays returned to plugins come from `manager().curator` with the
//!   API function name, so `freeMemory` and leak reports work.
//! * Write-backs (self mute/deaf, transmission mode, local mutes, settings,
//!   `log`, `playSample`) go through the UI delegate (`apply_setting`,
//!   `post_chat_line`, `play_sample`).
//! * Input strings/buffers are copied on the calling thread before the body is
//!   queued; results are allocated on the calling thread after success, so a
//!   timed-out call never leaks curated memory.
//! * Upstream details kept: `getAllUsers`/`getAllChannels` include self and
//!   root; name lookups are exact and case-sensitive; `requestUserMove` is a
//!   no-op when the user already is in the channel and otherwise passes the
//!   password as an access token; `requestLocalMute` on oneself → 10;
//!   `log` posts `<b>Plugin name:</b> escaped message` as a plugin chat line in
//!   the caller's active connection (-1 when none); `playSample` without a
//!   delegate → 7, unplayable → 8; settings getters/setters: unknown key → 14,
//!   key of another type → 15.
//! * Write-backs are also applied optimistically to the mirror (upstream
//!   changes them synchronously, so an immediate read sees the new value);
//!   Swift's echo then confirms or corrects them. The mic-activation override
//!   is host-owned: one global flag in the mirror.

use super::connections::{BlobState, ConnId, ConnSnapshot, HostConnection, SnapChannel, SnapUser};
use super::dispatcher::{plugin_main, CallError};
use super::host_mirror::SettingValue;
use super::ids::PluginId;
use super::mumble_ffi::*;
use super::{manager, HostError, LoadedPlugin, PluginManager};
use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Negotiated API table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiTable {
    V1_0,
    V1_2,
}

impl ApiTable {
    /// Pointer passed to `mumble_registerAPIFunctions`. The tables are static,
    /// but each plugin gets its own copy in Mumble; plugins only read it.
    pub fn as_ptr(self) -> *mut c_void {
        match self {
            ApiTable::V1_0 => (api_table_v1_0() as *const MumbleAPI_v_1_0_x)
                .cast_mut()
                .cast(),
            ApiTable::V1_2 => (api_table_v1_2() as *const MumbleAPI_v_1_2_x)
                .cast_mut()
                .cast(),
        }
    }
}

/// Choose the API table for the version a plugin requests.
pub fn negotiate(requested: MumbleVersion) -> Option<ApiTable> {
    match (requested.major, requested.minor) {
        (1, 0..=1) => Some(ApiTable::V1_0),
        (1, 2) => Some(ApiTable::V1_2),
        _ => None,
    }
}

/// Run an API body on plugin-main (inline when already there). A timeout maps
/// to `MUMBLE_EC_API_REQUEST_TIMEOUT`, a panic to `MUMBLE_EC_INTERNAL_ERROR`.
pub fn run_api<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, i32> + Send + 'static,
) -> Result<T, i32> {
    match plugin_main().call_api(f) {
        Ok(r) => r,
        Err(CallError::Timeout) => Err(ErrorCode::API_REQUEST_TIMEOUT),
        Err(CallError::Panicked) => Err(ErrorCode::INTERNAL_ERROR),
    }
}

/// Wrap an entry point body: panics become `MUMBLE_EC_INTERNAL_ERROR`.
fn guard(f: impl FnOnce() -> mumble_error_t) -> mumble_error_t {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(ErrorCode::INTERNAL_ERROR)
}

/// Write `value` to `out` when non-NULL; returns the status code.
///
/// # Safety
/// `out` must be NULL or valid for writes.
unsafe fn write_out<T>(out: *mut T, r: Result<T, i32>) -> mumble_error_t {
    match r {
        Ok(v) => {
            if out.is_null() {
                return ErrorCode::GENERIC_ERROR;
            }
            out.write(v);
            ErrorCode::OK
        }
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Implemented entry points
// ---------------------------------------------------------------------------

unsafe extern "C" fn free_memory(
    _caller: mumble_plugin_id_t,
    pointer: *const c_void,
) -> mumble_error_t {
    // Like upstream, freeMemory does not validate the caller id.
    guard(|| manager().curator.free(pointer))
}

unsafe extern "C" fn get_active_server_connection(
    caller: mumble_plugin_id_t,
    connection: *mut mumble_connection_t,
) -> mumble_error_t {
    guard(|| {
        let r = run_api(move || {
            let m = manager();
            let plugin = m
                .plugin(PluginId(caller))
                .ok_or(ErrorCode::INVALID_PLUGIN_ID)?;
            plugin
                .active_connection(m)
                .map(ConnId::raw)
                .ok_or(ErrorCode::NO_ACTIVE_CONNECTION)
        });
        write_out(connection, r)
    })
}

unsafe extern "C" fn is_connection_synchronized(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    synchronized: *mut bool,
) -> mumble_error_t {
    guard(|| {
        let r = run_api(move || {
            let m = manager();
            let plugin = m
                .plugin(PluginId(caller))
                .ok_or(ErrorCode::INVALID_PLUGIN_ID)?;
            let (_, conn) = m
                .resolve_connection(&plugin, connection)
                .map_err(|e| e.to_mumble())?;
            Ok(conn.snapshot().synchronized)
        });
        write_out(synchronized, r)
    })
}

// ---------------------------------------------------------------------------
// Shared helpers for the remaining entry points
// ---------------------------------------------------------------------------

/// Largest `sendData` payload Mumble accepts (bytes).
pub const MAX_PLUGIN_DATA_LEN: usize = 1000;
/// Longest `sendData` data id Mumble accepts (bytes, without the NUL).
pub const MAX_PLUGIN_DATA_ID_LEN: usize = 100;

/// The `sendData` checks after connection resolution, in upstream order:
/// payload > 1000 B → [`HostError::DataTooBig`], data id > 100 B →
/// [`HostError::DataIdTooLong`], any receiver unknown on `snap` →
/// [`HostError::UserNotFound`] (nothing may be sent), server older than 1.4
/// → [`HostError::UnsupportedByServer`]. Shared with `swimble.net`, whose
/// `HostError::to_swimble` mapping yields the extension status codes.
pub fn validate_plugin_data(
    snap: &ConnSnapshot,
    receivers: &[u32],
    data_len: usize,
    data_id_len: usize,
) -> Result<(), HostError> {
    if data_len > MAX_PLUGIN_DATA_LEN {
        return Err(HostError::DataTooBig);
    }
    if data_id_len > MAX_PLUGIN_DATA_ID_LEN {
        return Err(HostError::DataIdTooLong);
    }
    if receivers.iter().any(|r| snap.user(*r).is_none()) {
        return Err(HostError::UserNotFound);
    }
    if !snap.server_at_least(1, 4) {
        return Err(HostError::UnsupportedByServer);
    }
    Ok(())
}

/// Run `f` on plugin-main for a known caller (`MUMBLE_EC_INVALID_PLUGIN_ID`
/// otherwise). `f` gets the manager and the caller's [`LoadedPlugin`].
fn with_caller<T: Send + 'static>(
    caller: mumble_plugin_id_t,
    f: impl FnOnce(&'static PluginManager, &LoadedPlugin) -> Result<T, i32> + Send + 'static,
) -> Result<T, i32> {
    run_api(move || {
        let m = manager();
        let plugin = m
            .plugin(PluginId(caller))
            .ok_or(ErrorCode::INVALID_PLUGIN_ID)?;
        f(m, &plugin)
    })
}

/// A connection the caller may see (5) that is synchronized (11), with one
/// consistent snapshot.
type Synced = (ConnId, Arc<dyn HostConnection>, Arc<ConnSnapshot>);

fn synced(
    m: &PluginManager,
    plugin: &LoadedPlugin,
    raw: mumble_connection_t,
) -> Result<Synced, i32> {
    let (id, conn) = m
        .resolve_connection(plugin, raw)
        .map_err(|e| e.to_mumble())?;
    let snap = conn.snapshot();
    if !snap.synchronized {
        return Err(ErrorCode::CONNECTION_UNSYNCHRONIZED);
    }
    Ok((id, conn, snap))
}

/// [`with_caller`] + [`synced`].
fn with_synced<T: Send + 'static>(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    f: impl FnOnce(&'static PluginManager, &LoadedPlugin, Synced) -> Result<T, i32> + Send + 'static,
) -> Result<T, i32> {
    with_caller(caller, move |m, p| {
        let s = synced(m, p, connection)?;
        f(m, p, s)
    })
}

/// Copy a C string on the calling thread (lossy UTF-8, like `QString::fromUtf8`).
///
/// # Safety
/// `p` must be NULL or a valid NUL-terminated string.
unsafe fn c_string(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

/// Hand `r` to the plugin as a curated C string.
///
/// # Safety
/// `out` must be NULL or valid for writes.
unsafe fn write_string(
    caller: mumble_plugin_id_t,
    function: &'static str,
    out: *mut *const c_char,
    r: Result<String, i32>,
) -> mumble_error_t {
    let s = match r {
        Ok(s) => s,
        Err(code) => return code,
    };
    if out.is_null() {
        return ErrorCode::GENERIC_ERROR;
    }
    let ptr = manager()
        .curator
        .alloc_cstring(PluginId(caller), function, &s);
    if ptr.is_null() {
        return ErrorCode::INTERNAL_ERROR;
    }
    out.write(ptr);
    ErrorCode::OK
}

/// Hand `r` to the plugin as a curated array plus its length.
///
/// # Safety
/// `out`/`count` must be NULL or valid for writes.
unsafe fn write_array<T: Copy>(
    caller: mumble_plugin_id_t,
    function: &'static str,
    out: *mut *mut T,
    count: *mut usize,
    r: Result<Vec<T>, i32>,
) -> mumble_error_t {
    let items = match r {
        Ok(v) => v,
        Err(code) => return code,
    };
    if out.is_null() || count.is_null() {
        return ErrorCode::GENERIC_ERROR;
    }
    let ptr = manager()
        .curator
        .alloc_array(PluginId(caller), function, &items);
    if ptr.is_null() {
        return ErrorCode::INTERNAL_ERROR;
    }
    out.write(ptr);
    count.write(items.len());
    ErrorCode::OK
}

/// Write back a Swift-owned value (no host lock is held here).
fn apply_setting(key: &str, value: serde_json::Value) {
    if let Some(d) = manager().delegate() {
        d.apply_setting(key.to_string(), value.to_string());
    }
}

/// Minimal HTML escaping as `QString::toHtmlEscaped` does it.
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

fn user_of(snap: &ConnSnapshot, session: u32) -> Result<&SnapUser, i32> {
    snap.user(session).ok_or(ErrorCode::USER_NOT_FOUND)
}

fn channel_of(snap: &ConnSnapshot, id: i32) -> Result<&SnapChannel, i32> {
    snap.channel(id).ok_or(ErrorCode::CHANNEL_NOT_FOUND)
}

/// Blob content; an unsynchronized one is requested from the server (once)
/// so a later call can return it, as in Mumble.
fn blob(b: &BlobState<Arc<str>>, request: impl FnOnce()) -> Result<String, i32> {
    match b {
        BlobState::Absent => Ok(String::new()),
        BlobState::Unsynchronized => {
            request();
            Err(ErrorCode::UNSYNCHRONIZED_BLOB)
        }
        BlobState::Known(s) => Ok(s.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

unsafe extern "C" fn get_local_user_id(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: *mut mumble_userid_t,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, |_, _, (_, _, snap)| {
            snap.local_session.ok_or(ErrorCode::GENERIC_ERROR)
        });
        write_out(user_id, r)
    })
}

unsafe extern "C" fn get_user_name(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    name: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            Ok(user_of(&snap, user_id)?.name.clone())
        });
        write_string(caller, "getUserName", name, r)
    })
}

unsafe extern "C" fn get_channel_name(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    channel_id: mumble_channelid_t,
    name: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            Ok(channel_of(&snap, channel_id)?.name.clone())
        });
        write_string(caller, "getChannelName", name, r)
    })
}

unsafe extern "C" fn get_all_users(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    users: *mut *mut mumble_userid_t,
    count: *mut usize,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, |_, _, (_, _, snap)| {
            Ok(snap.users.iter().map(|u| u.session).collect::<Vec<_>>())
        });
        write_array(caller, "getAllUsers", users, count, r)
    })
}

unsafe extern "C" fn get_all_channels(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    channels: *mut *mut mumble_channelid_t,
    count: *mut usize,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, |_, _, (_, _, snap)| {
            Ok(snap.channels.iter().map(|c| c.id).collect::<Vec<_>>())
        });
        write_array(caller, "getAllChannels", channels, count, r)
    })
}

unsafe extern "C" fn get_channel_of_user(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    channel: *mut mumble_channelid_t,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            Ok(user_of(&snap, user_id)?.channel_id)
        });
        write_out(channel, r)
    })
}

unsafe extern "C" fn get_users_in_channel(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    channel_id: mumble_channelid_t,
    users: *mut *mut mumble_userid_t,
    count: *mut usize,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            channel_of(&snap, channel_id)?;
            Ok(snap
                .users_in_channel(channel_id)
                .map(|u| u.session)
                .collect::<Vec<_>>())
        });
        write_array(caller, "getUsersInChannel", users, count, r)
    })
}

unsafe extern "C" fn get_local_user_transmission_mode(
    caller: mumble_plugin_id_t,
    mode: *mut mumble_transmission_mode_t,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, |m, _| match m.mirror.transmission_mode() {
            v @ (TransmissionMode::CONTINOUS
            | TransmissionMode::VOICE_ACTIVATION
            | TransmissionMode::PUSH_TO_TALK) => Ok(v),
            _ => Err(ErrorCode::GENERIC_ERROR),
        });
        write_out(mode, r)
    })
}

unsafe extern "C" fn is_user_locally_muted(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    muted: *mut bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |m, _, (id, _, snap)| {
            user_of(&snap, user_id)?;
            Ok(m.mirror.is_locally_muted(id, user_id))
        });
        write_out(muted, r)
    })
}

unsafe extern "C" fn is_local_user_muted(
    caller: mumble_plugin_id_t,
    muted: *mut bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, |m, _| Ok(m.mirror.self_mute()));
        write_out(muted, r)
    })
}

unsafe extern "C" fn is_local_user_deafened(
    caller: mumble_plugin_id_t,
    deafened: *mut bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, |m, _| Ok(m.mirror.self_deaf()));
        write_out(deafened, r)
    })
}

unsafe extern "C" fn get_user_hash(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    hash: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            Ok(user_of(&snap, user_id)?.cert_hash.clone())
        });
        write_string(caller, "getUserHash", hash, r)
    })
}

unsafe extern "C" fn get_server_hash(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    hash: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, |_, _, (_, _, snap)| {
            snap.server_cert_sha1_hex
                .clone()
                .ok_or(ErrorCode::GENERIC_ERROR)
        });
        write_string(caller, "getServerHash", hash, r)
    })
}

unsafe extern "C" fn get_user_comment(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    comment: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, conn, snap)| {
            blob(&user_of(&snap, user_id)?.comment, || {
                conn.request_blobs(&[user_id], &[])
            })
        });
        write_string(caller, "getUserComment", comment, r)
    })
}

unsafe extern "C" fn get_channel_description(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    channel_id: mumble_channelid_t,
    description: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |_, _, (_, conn, snap)| {
            blob(&channel_of(&snap, channel_id)?.description, || {
                conn.request_blobs(&[], &[channel_id as u32])
            })
        });
        write_string(caller, "getChannelDescription", description, r)
    })
}

unsafe extern "C" fn find_user_by_name(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    name: *const c_char,
    user_id: *mut mumble_userid_t,
) -> mumble_error_t {
    guard(|| {
        let name = c_string(name);
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            let name = name.ok_or(ErrorCode::GENERIC_ERROR)?;
            snap.user_by_name(&name)
                .map(|u| u.session)
                .ok_or(ErrorCode::USER_NOT_FOUND)
        });
        write_out(user_id, r)
    })
}

unsafe extern "C" fn find_channel_by_name(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    name: *const c_char,
    channel_id: *mut mumble_channelid_t,
) -> mumble_error_t {
    guard(|| {
        let name = c_string(name);
        let r = with_synced(caller, connection, move |_, _, (_, _, snap)| {
            let name = name.ok_or(ErrorCode::GENERIC_ERROR)?;
            snap.channel_by_name(&name)
                .map(|c| c.id)
                .ok_or(ErrorCode::CHANNEL_NOT_FOUND)
        });
        write_out(channel_id, r)
    })
}

// ---------------------------------------------------------------------------
// Requests (write-backs)
// ---------------------------------------------------------------------------

unsafe extern "C" fn request_local_user_transmission_mode(
    caller: mumble_plugin_id_t,
    mode: mumble_transmission_mode_t,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            if !matches!(
                mode,
                TransmissionMode::CONTINOUS
                    | TransmissionMode::VOICE_ACTIVATION
                    | TransmissionMode::PUSH_TO_TALK
            ) {
                return Err(ErrorCode::UNKNOWN_TRANSMISSION_MODE);
            }
            // Upstream changes the setting synchronously; mirror that so an
            // immediate read sees it, Swift's echo confirms it.
            m.mirror.set_transmission_mode(mode);
            apply_setting("transmission_mode", mode.into());
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn request_user_move(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    channel_id: mumble_channelid_t,
    password: *const c_char,
) -> mumble_error_t {
    guard(|| {
        let password = c_string(password);
        let r = with_synced(caller, connection, move |_, _, (_, conn, snap)| {
            let user = user_of(&snap, user_id)?;
            channel_of(&snap, channel_id)?;
            // Like upstream, only move when not already there; the password
            // is sent as an access token by the connection.
            if user.channel_id != channel_id {
                conn.request_user_move(user_id, channel_id, password.as_deref())
                    .map_err(|e| e.to_mumble())?;
            }
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn request_microphone_activation_overwrite(
    caller: mumble_plugin_id_t,
    activate: bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            // One global flag for all plugins (upstream quirk); the host owns
            // it and the audio engine reads it through the FFI.
            m.mirror.set_mic_activation_override(activate);
            apply_setting("mic_activation_override", activate.into());
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn request_local_mute(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    user_id: mumble_userid_t,
    muted: bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_synced(caller, connection, move |m, _, (id, _, snap)| {
            if snap.local_session == Some(user_id) {
                return Err(ErrorCode::INVALID_MUTE_TARGET);
            }
            user_of(&snap, user_id)?;
            m.mirror.set_local_mute(id, user_id, muted);
            apply_setting(
                "local_mute",
                serde_json::json!({ "conn": id.raw(), "session": user_id, "muted": muted }),
            );
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

/// Mumble's `bAutoUnmute`: set when a deafen request had to force self mute
/// on, so the matching undeafen also unmutes. Cleared by any explicit mute
/// request.
static AUTO_UNMUTE: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn request_local_user_mute(
    caller: mumble_plugin_id_t,
    muted: bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            // Mumble's setAudioMute: unmuting while deafened also undeafens.
            AUTO_UNMUTE.store(false, Ordering::SeqCst);
            m.mirror.set_self_mute(muted);
            if !muted {
                m.mirror.set_self_deaf(false);
            }
            apply_setting("self_mute", muted.into());
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn request_local_user_deaf(
    caller: mumble_plugin_id_t,
    deafened: bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            // Mumble's setAudioDeaf: deafening also mutes; if that forced
            // the mute on, undeafening later unmutes again (bAutoUnmute).
            m.mirror.set_self_deaf(deafened);
            if deafened {
                if !m.mirror.self_mute() {
                    AUTO_UNMUTE.store(true, Ordering::SeqCst);
                }
                m.mirror.set_self_mute(true);
            } else if AUTO_UNMUTE.swap(false, Ordering::SeqCst) {
                m.mirror.set_self_mute(false);
            }
            apply_setting("self_deaf", deafened.into());
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn request_set_local_user_comment(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    comment: *const c_char,
) -> mumble_error_t {
    guard(|| {
        let comment = c_string(comment);
        let r = with_synced(caller, connection, move |_, _, (_, conn, snap)| {
            let comment = comment.ok_or(ErrorCode::GENERIC_ERROR)?;
            snap.local_session.ok_or(ErrorCode::USER_NOT_FOUND)?;
            conn.set_comment(comment).map_err(|e| e.to_mumble())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// `Ok(value)` for a key of the expected type, 15 for a key of another type,
/// 14 for an unknown key.
fn typed_setting<T>(
    m: &PluginManager,
    key: mumble_settings_key_t,
    pick: impl FnOnce(SettingValue) -> Option<T>,
) -> Result<T, i32> {
    let v = m
        .mirror
        .setting(key)
        .ok_or(ErrorCode::UNKNOWN_SETTINGS_KEY)?;
    pick(v).ok_or(ErrorCode::WRONG_SETTINGS_TYPE)
}

unsafe extern "C" fn get_mumble_setting_bool(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    out: *mut bool,
) -> mumble_error_t {
    guard(|| {
        // There are no bool settings in Mumble 1.5.
        let r = with_caller(caller, move |m, _| typed_setting(m, key, |_| None::<bool>));
        write_out(out, r)
    })
}

unsafe extern "C" fn get_mumble_setting_int(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    out: *mut i64,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            typed_setting(m, key, |v| match v {
                SettingValue::Int(i) => Some(i),
                SettingValue::Double(_) => None,
            })
        });
        write_out(out, r)
    })
}

unsafe extern "C" fn get_mumble_setting_double(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    out: *mut f64,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            typed_setting(m, key, |v| match v {
                SettingValue::Double(d) => Some(d),
                SettingValue::Int(_) => None,
            })
        });
        write_out(out, r)
    })
}

unsafe extern "C" fn get_mumble_setting_string(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    out: *mut *const c_char,
) -> mumble_error_t {
    guard(|| {
        // There are no string settings in Mumble 1.5.
        let r = with_caller(caller, move |m, _| {
            typed_setting(m, key, |_| None::<String>)
        });
        write_string(caller, "getMumbleSetting_string", out, r)
    })
}

unsafe extern "C" fn set_mumble_setting_bool(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    _value: bool,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| typed_setting(m, key, |_| None::<()>));
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn set_mumble_setting_int(
    caller: mumble_plugin_id_t,
    _key: mumble_settings_key_t,
    _value: i64,
) -> mumble_error_t {
    guard(|| {
        // Upstream quirk: setMumbleSetting_int never succeeds.
        let r = with_caller(caller, |_, _| Err::<(), _>(ErrorCode::WRONG_SETTINGS_TYPE));
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn set_mumble_setting_double(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    value: f64,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| {
            typed_setting(m, key, |v| match v {
                SettingValue::Double(_) => Some(()),
                SettingValue::Int(_) => None,
            })?;
            m.mirror.store_setting(key, SettingValue::Double(value));
            apply_setting(&format!("mumble_setting:{key}"), value.into());
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn set_mumble_setting_string(
    caller: mumble_plugin_id_t,
    key: mumble_settings_key_t,
    _value: *const c_char,
) -> mumble_error_t {
    guard(|| {
        let r = with_caller(caller, move |m, _| typed_setting(m, key, |_| None::<()>));
        r.err().unwrap_or(ErrorCode::OK)
    })
}

// ---------------------------------------------------------------------------
// Plugin data, log, samples
// ---------------------------------------------------------------------------

unsafe extern "C" fn send_data(
    caller: mumble_plugin_id_t,
    connection: mumble_connection_t,
    users: *const mumble_userid_t,
    user_count: usize,
    data: *const u8,
    data_len: usize,
    data_id: *const c_char,
) -> mumble_error_t {
    guard(|| {
        // Copy everything on the calling thread; never read a payload that is
        // going to be rejected as too big.
        let receivers = if user_count == 0 {
            Some(Vec::new())
        } else if users.is_null() {
            None
        } else {
            Some(std::slice::from_raw_parts(users, user_count).to_vec())
        };
        // Too big: the length check below rejects it, so it is never read.
        let payload = if data_len > MAX_PLUGIN_DATA_LEN || data_len == 0 {
            Some(Vec::new())
        } else if data.is_null() {
            None
        } else {
            Some(std::slice::from_raw_parts(data, data_len).to_vec())
        };
        let id = if data_id.is_null() {
            None
        } else {
            Some(CStr::from_ptr(data_id).to_bytes().to_vec())
        };
        let r = with_synced(caller, connection, move |_, _, (cid, conn, snap)| {
            let (Some(receivers), Some(payload), Some(id)) = (receivers, payload, id) else {
                return Err(ErrorCode::GENERIC_ERROR);
            };
            validate_plugin_data(&snap, &receivers, data_len, id.len())
                .map_err(|e| e.to_mumble())?;
            // The wire id must equal the bytes the plugin passed, and the
            // connection API takes &str, so a non-UTF-8 id cannot be sent.
            let id = std::str::from_utf8(&id).map_err(|_| ErrorCode::GENERIC_ERROR)?;
            // Shared Murmur budget estimate; Mumble itself sends regardless.
            let _ = super::ext::services::net::charge(cid);
            conn.send_plugin_data(&receivers, &payload, id)
                .map_err(|e| e.to_mumble())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

unsafe extern "C" fn log_message(
    caller: mumble_plugin_id_t,
    message: *const c_char,
) -> mumble_error_t {
    guard(|| {
        let message = c_string(message);
        let r = with_caller(caller, move |m, p| {
            let message = message.ok_or(ErrorCode::GENERIC_ERROR)?;
            let html = format!("<b>{}:</b> {}", html_escape(&p.name), html_escape(&message));
            let conn = p.active_connection(m).map_or(ConnId::NONE, ConnId::raw);
            let key = p.key.clone();
            if let Some(d) = m.delegate() {
                d.post_chat_line(conn, key, html);
            }
            Ok(())
        });
        r.err().unwrap_or(ErrorCode::OK)
    })
}

fn play_sample(caller: mumble_plugin_id_t, path: Option<String>, volume: f32) -> mumble_error_t {
    let r = with_caller(caller, move |m, _| {
        let delegate = m.delegate().ok_or(ErrorCode::AUDIO_NOT_AVAILABLE)?;
        let path = path.ok_or(ErrorCode::INVALID_SAMPLE)?;
        if delegate.play_sample(path, volume) {
            Ok(())
        } else {
            Err(ErrorCode::INVALID_SAMPLE)
        }
    });
    r.err().unwrap_or(ErrorCode::OK)
}

unsafe extern "C" fn play_sample_v1_0(
    caller: mumble_plugin_id_t,
    path: *const c_char,
) -> mumble_error_t {
    guard(|| play_sample(caller, c_string(path), 1.0))
}

unsafe extern "C" fn play_sample_v1_2(
    caller: mumble_plugin_id_t,
    path: *const c_char,
    volume: f32,
) -> mumble_error_t {
    guard(|| play_sample(caller, c_string(path), volume))
}

macro_rules! api_table {
    ($ty:ident, $play:ident) => {
        $ty {
            freeMemory: free_memory,
            getActiveServerConnection: get_active_server_connection,
            isConnectionSynchronized: is_connection_synchronized,
            getLocalUserID: get_local_user_id,
            getUserName: get_user_name,
            getChannelName: get_channel_name,
            getAllUsers: get_all_users,
            getAllChannels: get_all_channels,
            getChannelOfUser: get_channel_of_user,
            getUsersInChannel: get_users_in_channel,
            getLocalUserTransmissionMode: get_local_user_transmission_mode,
            isUserLocallyMuted: is_user_locally_muted,
            isLocalUserMuted: is_local_user_muted,
            isLocalUserDeafened: is_local_user_deafened,
            getUserHash: get_user_hash,
            getServerHash: get_server_hash,
            getUserComment: get_user_comment,
            getChannelDescription: get_channel_description,
            requestLocalUserTransmissionMode: request_local_user_transmission_mode,
            requestUserMove: request_user_move,
            requestMicrophoneActivationOvewrite: request_microphone_activation_overwrite,
            requestLocalMute: request_local_mute,
            requestLocalUserMute: request_local_user_mute,
            requestLocalUserDeaf: request_local_user_deaf,
            requestSetLocalUserComment: request_set_local_user_comment,
            findUserByName: find_user_by_name,
            findChannelByName: find_channel_by_name,
            getMumbleSetting_bool: get_mumble_setting_bool,
            getMumbleSetting_int: get_mumble_setting_int,
            getMumbleSetting_double: get_mumble_setting_double,
            getMumbleSetting_string: get_mumble_setting_string,
            setMumbleSetting_bool: set_mumble_setting_bool,
            setMumbleSetting_int: set_mumble_setting_int,
            setMumbleSetting_double: set_mumble_setting_double,
            setMumbleSetting_string: set_mumble_setting_string,
            sendData: send_data,
            log: log_message,
            playSample: $play,
        }
    };
}

static API_V1_0: MumbleAPI_v_1_0_x = api_table!(MumbleAPI_v_1_0_x, play_sample_v1_0);
static API_V1_2: MumbleAPI_v_1_2_x = api_table!(MumbleAPI_v_1_2_x, play_sample_v1_2);

/// The API 1.0 table.
pub fn api_table_v1_0() -> &'static MumbleAPI_v_1_0_x {
    &API_V1_0
}

/// The API 1.2 table.
pub fn api_table_v1_2() -> &'static MumbleAPI_v_1_2_x {
    &API_V1_2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::{SnapChannel, SnapUser};
    use crate::plugin_host::testing::{self, FakeCall, FakeConnection, RecordingDelegate};
    use crate::plugin_host::PluginUiDelegate;
    use parking_lot::MutexGuard;
    use std::ffi::CString;
    use std::ptr;

    #[test]
    fn negotiation_ranges() {
        let v = MumbleVersion::new;
        assert_eq!(negotiate(v(1, 0, 0)), Some(ApiTable::V1_0));
        assert_eq!(negotiate(v(1, 1, 7)), Some(ApiTable::V1_0));
        assert_eq!(negotiate(v(1, 2, 0)), Some(ApiTable::V1_2));
        assert_eq!(negotiate(v(1, 2, 9)), Some(ApiTable::V1_2));
        assert_eq!(negotiate(v(1, 3, 0)), None);
        assert_eq!(negotiate(v(2, 0, 0)), None);
        assert_eq!(negotiate(v(0, 9, 0)), None);
    }

    #[test]
    fn tables_are_distinct_and_stable() {
        assert_ne!(ApiTable::V1_0.as_ptr(), ApiTable::V1_2.as_ptr());
        assert_eq!(ApiTable::V1_2.as_ptr(), ApiTable::V1_2.as_ptr());
    }

    // -- fixture ------------------------------------------------------------

    const ME: u32 = 1;
    const BOB: u32 = 2;
    const CAROL: u32 = 3;

    /// A loaded fake plugin bound to a synced, populated fake connection, with
    /// a recording delegate. Everything is undone on drop.
    struct Env {
        id: u32,
        cid: i32,
        conn: Arc<FakeConnection>,
        delegate: Arc<RecordingDelegate>,
        _dyn: Arc<dyn HostConnection>,
        _g: MutexGuard<'static, ()>,
    }

    fn populate(c: &FakeConnection) {
        c.update(|s| {
            s.synchronized = true;
            s.local_session = Some(ME);
            s.server_version = Some((1, 5, 0));
            s.server_cert_sha1_hex = Some("abcdef0123".into());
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
                    description: BlobState::Known("<i>hi</i>".into()),
                    ..Default::default()
                }),
                Arc::new(SnapChannel {
                    id: 4,
                    parent: Some(0),
                    name: "Secret".into(),
                    description: BlobState::Unsynchronized,
                    ..Default::default()
                }),
            ];
            s.users = vec![
                Arc::new(SnapUser {
                    session: ME,
                    name: "Me".into(),
                    channel_id: 0,
                    cert_hash: "11aa".into(),
                    ..Default::default()
                }),
                Arc::new(SnapUser {
                    session: BOB,
                    name: "Bob".into(),
                    channel_id: 3,
                    comment: BlobState::Known("bob's comment".into()),
                    ..Default::default()
                }),
                Arc::new(SnapUser {
                    session: CAROL,
                    name: "carol".into(),
                    channel_id: 3,
                    comment: BlobState::Unsynchronized,
                    ..Default::default()
                }),
            ];
        });
    }

    fn env() -> Env {
        let g = testing::fake_lock();
        let m = manager();
        let conn = FakeConnection::new();
        populate(&conn);
        let dyn_conn: Arc<dyn HostConnection> = conn.clone();
        let cid = m.connections.register(&dyn_conn, 1);
        m.set_focused_connection(Some(cid));
        let delegate = RecordingDelegate::new();
        m.set_delegate(Some(delegate.clone() as Arc<dyn PluginUiDelegate>));
        let plugin = m.activate(testing::fake_activation("api-v1-test")).unwrap();
        assert_eq!(plugin.active_connection(m), Some(cid));
        delegate.take();
        testing::fake_log_take();
        Env {
            id: plugin.id.raw(),
            cid: cid.raw(),
            conn,
            delegate,
            _dyn: dyn_conn,
            _g: g,
        }
    }

    impl Drop for Env {
        fn drop(&mut self) {
            let m = manager();
            let _ = m.deactivate(PluginId(self.id));
            m.connections.retire(ConnId(self.cid));
            m.mirror.forget_connection(ConnId(self.cid));
            m.set_delegate(None);
            let d = crate::plugin_host::host_mirror::HostMirror::default();
            m.mirror.set_transmission_mode(d.transmission_mode());
            m.mirror.set_self_mute(false);
            m.mirror.set_self_deaf(false);
            AUTO_UNMUTE.store(false, Ordering::SeqCst);
            m.mirror.set_mic_activation_override(false);
            let (s, sp) = d.vad_thresholds();
            m.mirror.set_vad_thresholds(s, sp);
            let (a, b, c, e) = d.positional_settings();
            m.mirror.set_positional_settings(a, b, c, e);
            m.mirror.set_voice_hold(d.voice_hold());
        }
    }

    fn api() -> &'static MumbleAPI_v_1_2_x {
        api_table_v1_2()
    }

    const BOGUS: u32 = u32::MAX - 7;

    /// Read and free a curated C string.
    unsafe fn take_str(p: *const c_char) -> String {
        assert!(manager().curator.contains(p.cast()));
        let s = CStr::from_ptr(p).to_string_lossy().into_owned();
        assert_eq!((api().freeMemory)(0, p.cast()), ErrorCode::OK);
        s
    }

    /// Read and free a curated array.
    unsafe fn take_arr<T: Copy>(p: *mut T, n: usize) -> Vec<T> {
        let v = std::slice::from_raw_parts(p, n).to_vec();
        assert_eq!((api().freeMemory)(0, p.cast()), ErrorCode::OK);
        v
    }

    // -- error code matrix ----------------------------------------------------

    /// Every connection-taking function, called with `conn`, returns this.
    unsafe fn connection_codes(id: u32, conn: i32) -> Vec<(&'static str, i32)> {
        let a = api();
        let mut u = 0u32;
        let mut ch = 0i32;
        let mut s: *const c_char = ptr::null();
        let mut arr: *mut u32 = ptr::null_mut();
        let mut carr: *mut i32 = ptr::null_mut();
        let mut n = 0usize;
        let mut b = false;
        let name = c"Bob";
        let cname = c"Lobby";
        vec![
            (
                "isConnectionSynchronized",
                (a.isConnectionSynchronized)(id, conn, &mut b),
            ),
            ("getLocalUserID", (a.getLocalUserID)(id, conn, &mut u)),
            ("getUserName", (a.getUserName)(id, conn, BOB, &mut s)),
            ("getChannelName", (a.getChannelName)(id, conn, 3, &mut s)),
            ("getAllUsers", (a.getAllUsers)(id, conn, &mut arr, &mut n)),
            (
                "getAllChannels",
                (a.getAllChannels)(id, conn, &mut carr, &mut n),
            ),
            (
                "getChannelOfUser",
                (a.getChannelOfUser)(id, conn, BOB, &mut ch),
            ),
            (
                "getUsersInChannel",
                (a.getUsersInChannel)(id, conn, 3, &mut arr, &mut n),
            ),
            (
                "isUserLocallyMuted",
                (a.isUserLocallyMuted)(id, conn, BOB, &mut b),
            ),
            ("getUserHash", (a.getUserHash)(id, conn, BOB, &mut s)),
            ("getServerHash", (a.getServerHash)(id, conn, &mut s)),
            ("getUserComment", (a.getUserComment)(id, conn, BOB, &mut s)),
            (
                "getChannelDescription",
                (a.getChannelDescription)(id, conn, 3, &mut s),
            ),
            (
                "requestUserMove",
                (a.requestUserMove)(id, conn, BOB, 0, ptr::null()),
            ),
            (
                "requestLocalMute",
                (a.requestLocalMute)(id, conn, BOB, true),
            ),
            (
                "requestSetLocalUserComment",
                (a.requestSetLocalUserComment)(id, conn, c"c".as_ptr()),
            ),
            (
                "findUserByName",
                (a.findUserByName)(id, conn, name.as_ptr(), &mut u),
            ),
            (
                "findChannelByName",
                (a.findChannelByName)(id, conn, cname.as_ptr(), &mut ch),
            ),
            (
                "sendData",
                (a.sendData)(id, conn, &BOB, 1, b"x".as_ptr(), 1, c"id".as_ptr()),
            ),
        ]
    }

    /// Every function without a connection parameter.
    unsafe fn global_codes(id: u32) -> Vec<(&'static str, i32)> {
        let a = api();
        let mut b = false;
        let mut i = 0i64;
        let mut d = 0f64;
        let mut s: *const c_char = ptr::null();
        let mut tm = 0;
        let mut c = 0;
        let vh = SettingsKey::AUDIO_INPUT_VOICE_HOLD;
        let bloom = SettingsKey::AUDIO_OUTPUT_PA_BLOOM;
        vec![
            (
                "getActiveServerConnection",
                (a.getActiveServerConnection)(id, &mut c),
            ),
            (
                "getLocalUserTransmissionMode",
                (a.getLocalUserTransmissionMode)(id, &mut tm),
            ),
            ("isLocalUserMuted", (a.isLocalUserMuted)(id, &mut b)),
            ("isLocalUserDeafened", (a.isLocalUserDeafened)(id, &mut b)),
            (
                "requestLocalUserTransmissionMode",
                (a.requestLocalUserTransmissionMode)(id, 1),
            ),
            (
                "requestMicrophoneActivationOvewrite",
                (a.requestMicrophoneActivationOvewrite)(id, false),
            ),
            ("requestLocalUserMute", (a.requestLocalUserMute)(id, false)),
            ("requestLocalUserDeaf", (a.requestLocalUserDeaf)(id, false)),
            (
                "getMumbleSetting_bool",
                (a.getMumbleSetting_bool)(id, vh, &mut b),
            ),
            (
                "getMumbleSetting_int",
                (a.getMumbleSetting_int)(id, vh, &mut i),
            ),
            (
                "getMumbleSetting_double",
                (a.getMumbleSetting_double)(id, bloom, &mut d),
            ),
            (
                "getMumbleSetting_string",
                (a.getMumbleSetting_string)(id, vh, &mut s),
            ),
            (
                "setMumbleSetting_bool",
                (a.setMumbleSetting_bool)(id, vh, true),
            ),
            ("setMumbleSetting_int", (a.setMumbleSetting_int)(id, vh, 5)),
            (
                "setMumbleSetting_double",
                (a.setMumbleSetting_double)(id, bloom, 0.5),
            ),
            (
                "setMumbleSetting_string",
                (a.setMumbleSetting_string)(id, vh, c"x".as_ptr()),
            ),
            ("log", (a.log)(id, c"x".as_ptr())),
            ("playSample", (a.playSample)(id, c"/x.wav".as_ptr(), 1.0)),
        ]
    }

    #[test]
    fn unknown_plugin_id_is_9_everywhere_except_free_memory() {
        let e = env();
        unsafe {
            for (name, code) in connection_codes(BOGUS, e.cid)
                .into_iter()
                .chain(global_codes(BOGUS))
            {
                assert_eq!(code, ErrorCode::INVALID_PLUGIN_ID, "{name}");
            }
            let x = 1u8;
            assert_eq!(
                (api_table_v1_0().freeMemory)(BOGUS, (&x as *const u8).cast()),
                ErrorCode::POINTER_NOT_FOUND
            );
            // v1.0 playSample too.
            assert_eq!(
                (api_table_v1_0().playSample)(BOGUS, c"/x.wav".as_ptr()),
                ErrorCode::INVALID_PLUGIN_ID
            );
        }
        assert!(e.conn.calls().is_empty());
        assert!(e.delegate.take().is_empty());
    }

    #[test]
    fn dead_unknown_and_unbound_connections_are_5() {
        let e = env();
        let m = manager();
        // A second live, synced connection the bound plugin cannot see.
        let other = FakeConnection::new();
        populate(&other);
        let other_dyn: Arc<dyn HostConnection> = other.clone();
        let oid = m.connections.register(&other_dyn, 2);
        unsafe {
            for conn in [oid.raw(), 9999, -1] {
                for (name, code) in connection_codes(e.id, conn) {
                    assert_eq!(code, ErrorCode::CONNECTION_NOT_FOUND, "{name} on {conn}");
                }
            }
        }
        m.connections.retire(oid);
        // The bound connection retired → 5 as well.
        m.connections.retire(ConnId(e.cid));
        unsafe {
            for (name, code) in connection_codes(e.id, e.cid) {
                assert_eq!(code, ErrorCode::CONNECTION_NOT_FOUND, "{name} after retire");
            }
        }
        assert!(e.conn.calls().is_empty());
        assert!(other.calls().is_empty());
    }

    #[test]
    fn unsynchronized_connection_is_11() {
        let e = env();
        e.conn.update(|s| s.synchronized = false);
        unsafe {
            for (name, code) in connection_codes(e.id, e.cid) {
                if name == "isConnectionSynchronized" {
                    assert_eq!(code, ErrorCode::OK);
                } else {
                    assert_eq!(code, ErrorCode::CONNECTION_UNSYNCHRONIZED, "{name}");
                }
            }
            let mut b = true;
            (api().isConnectionSynchronized)(e.id, e.cid, &mut b);
            assert!(!b);
        }
        assert!(e.conn.calls().is_empty());
    }

    #[test]
    fn null_out_pointers_are_generic_errors_without_leaks() {
        let e = env();
        let a = api();
        let before = manager().curator.outstanding(PluginId(e.id));
        unsafe {
            assert_eq!(
                (a.getLocalUserID)(e.id, e.cid, ptr::null_mut()),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!(
                (a.getUserName)(e.id, e.cid, BOB, ptr::null_mut()),
                ErrorCode::GENERIC_ERROR
            );
            let mut n = 0;
            assert_eq!(
                (a.getAllUsers)(e.id, e.cid, ptr::null_mut(), &mut n),
                ErrorCode::GENERIC_ERROR
            );
            let mut arr = ptr::null_mut();
            assert_eq!(
                (a.getAllChannels)(e.id, e.cid, &mut arr, ptr::null_mut()),
                ErrorCode::GENERIC_ERROR
            );
            // Errors win over NULL out pointers.
            assert_eq!(
                (a.getUserName)(e.id, e.cid, 77, ptr::null_mut()),
                ErrorCode::USER_NOT_FOUND
            );
            // NULL input strings.
            let mut u = 0;
            assert_eq!(
                (a.findUserByName)(e.id, e.cid, ptr::null(), &mut u),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!(
                (a.requestSetLocalUserComment)(e.id, e.cid, ptr::null()),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!((a.log)(e.id, ptr::null()), ErrorCode::GENERIC_ERROR);
        }
        assert_eq!(manager().curator.outstanding(PluginId(e.id)), before);
    }

    // -- queries ----------------------------------------------------------------

    #[test]
    fn user_and_channel_queries() {
        let e = env();
        let a = api();
        unsafe {
            let mut u = 0;
            assert_eq!((a.getLocalUserID)(e.id, e.cid, &mut u), ErrorCode::OK);
            assert_eq!(u, ME);

            let mut s = ptr::null();
            assert_eq!((a.getUserName)(e.id, e.cid, BOB, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "Bob");
            assert_eq!(
                (a.getUserName)(e.id, e.cid, 42, &mut s),
                ErrorCode::USER_NOT_FOUND
            );

            assert_eq!((a.getChannelName)(e.id, e.cid, 0, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "Root");
            assert_eq!((a.getChannelName)(e.id, e.cid, 3, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "Lobby");
            assert_eq!(
                (a.getChannelName)(e.id, e.cid, 99, &mut s),
                ErrorCode::CHANNEL_NOT_FOUND
            );

            // getAllUsers / getAllChannels include self and root.
            let mut arr: *mut u32 = ptr::null_mut();
            let mut n = 0;
            assert_eq!(
                (a.getAllUsers)(e.id, e.cid, &mut arr, &mut n),
                ErrorCode::OK
            );
            assert_eq!(take_arr(arr, n), vec![ME, BOB, CAROL]);
            let mut carr: *mut i32 = ptr::null_mut();
            assert_eq!(
                (a.getAllChannels)(e.id, e.cid, &mut carr, &mut n),
                ErrorCode::OK
            );
            assert_eq!(take_arr(carr, n), vec![0, 3, 4]);

            let mut ch = -5;
            assert_eq!(
                (a.getChannelOfUser)(e.id, e.cid, BOB, &mut ch),
                ErrorCode::OK
            );
            assert_eq!(ch, 3);
            assert_eq!(
                (a.getChannelOfUser)(e.id, e.cid, 42, &mut ch),
                ErrorCode::USER_NOT_FOUND
            );

            assert_eq!(
                (a.getUsersInChannel)(e.id, e.cid, 3, &mut arr, &mut n),
                ErrorCode::OK
            );
            assert_eq!(take_arr(arr, n), vec![BOB, CAROL]);
            // Empty channel: valid pointer, zero count, must still be freed.
            assert_eq!(
                (a.getUsersInChannel)(e.id, e.cid, 4, &mut arr, &mut n),
                ErrorCode::OK
            );
            assert_eq!(n, 0);
            assert!(!arr.is_null());
            assert_eq!(take_arr(arr, n), Vec::<u32>::new());
            assert_eq!(
                (a.getUsersInChannel)(e.id, e.cid, 99, &mut arr, &mut n),
                ErrorCode::CHANNEL_NOT_FOUND
            );
        }
        assert_eq!(manager().curator.outstanding(PluginId(e.id)), 0);
    }

    #[test]
    fn local_session_unknown_is_generic_error() {
        let e = env();
        e.conn.update(|s| s.local_session = None);
        let mut u = 0;
        unsafe {
            assert_eq!(
                (api().getLocalUserID)(e.id, e.cid, &mut u),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!(
                (api().requestSetLocalUserComment)(e.id, e.cid, c"x".as_ptr()),
                ErrorCode::USER_NOT_FOUND
            );
        }
    }

    #[test]
    fn hashes_comments_and_descriptions() {
        let e = env();
        let a = api();
        unsafe {
            let mut s = ptr::null();
            assert_eq!((a.getUserHash)(e.id, e.cid, ME, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "11aa");
            assert_eq!((a.getUserHash)(e.id, e.cid, BOB, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "");
            assert_eq!(
                (a.getUserHash)(e.id, e.cid, 42, &mut s),
                ErrorCode::USER_NOT_FOUND
            );

            assert_eq!((a.getServerHash)(e.id, e.cid, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "abcdef0123");

            assert_eq!((a.getUserComment)(e.id, e.cid, BOB, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "bob's comment");
            assert_eq!((a.getUserComment)(e.id, e.cid, ME, &mut s), ErrorCode::OK);
            assert_eq!(take_str(s), "");
            assert_eq!(
                (a.getUserComment)(e.id, e.cid, CAROL, &mut s),
                ErrorCode::UNSYNCHRONIZED_BLOB
            );
            assert_eq!(
                (a.getUserComment)(e.id, e.cid, 42, &mut s),
                ErrorCode::USER_NOT_FOUND
            );

            assert_eq!(
                (a.getChannelDescription)(e.id, e.cid, 3, &mut s),
                ErrorCode::OK
            );
            assert_eq!(take_str(s), "<i>hi</i>");
            assert_eq!(
                (a.getChannelDescription)(e.id, e.cid, 0, &mut s),
                ErrorCode::OK
            );
            assert_eq!(take_str(s), "");
            assert_eq!(
                (a.getChannelDescription)(e.id, e.cid, 4, &mut s),
                ErrorCode::UNSYNCHRONIZED_BLOB
            );
            assert_eq!(
                (a.getChannelDescription)(e.id, e.cid, 99, &mut s),
                ErrorCode::CHANNEL_NOT_FOUND
            );
        }
        e.conn.update(|s| s.server_cert_sha1_hex = None);
        let mut s = ptr::null();
        unsafe {
            assert_eq!(
                (a.getServerHash)(e.id, e.cid, &mut s),
                ErrorCode::GENERIC_ERROR
            );
        }
        assert_eq!(manager().curator.outstanding(PluginId(e.id)), 0);
    }

    #[test]
    fn name_lookups_are_exact_and_case_sensitive() {
        let e = env();
        let a = api();
        let mut u = 0;
        let mut ch = 0;
        unsafe {
            assert_eq!(
                (a.findUserByName)(e.id, e.cid, c"Bob".as_ptr(), &mut u),
                ErrorCode::OK
            );
            assert_eq!(u, BOB);
            assert_eq!(
                (a.findUserByName)(e.id, e.cid, c"Me".as_ptr(), &mut u),
                ErrorCode::OK
            );
            assert_eq!(u, ME);
            for bad in [c"bob", c"BOB", c"Bo", c"Bob ", c""] {
                assert_eq!(
                    (a.findUserByName)(e.id, e.cid, bad.as_ptr(), &mut u),
                    ErrorCode::USER_NOT_FOUND,
                    "{bad:?}"
                );
            }
            assert_eq!(
                (a.findChannelByName)(e.id, e.cid, c"Lobby".as_ptr(), &mut ch),
                ErrorCode::OK
            );
            assert_eq!(ch, 3);
            assert_eq!(
                (a.findChannelByName)(e.id, e.cid, c"Root".as_ptr(), &mut ch),
                ErrorCode::OK
            );
            assert_eq!(ch, 0);
            for bad in [c"lobby", c"LOBBY", c"Lob", c""] {
                assert_eq!(
                    (a.findChannelByName)(e.id, e.cid, bad.as_ptr(), &mut ch),
                    ErrorCode::CHANNEL_NOT_FOUND,
                    "{bad:?}"
                );
            }
        }
    }

    // -- self state and write-backs --------------------------------------------

    #[test]
    fn transmission_mode_read_and_request() {
        let e = env();
        let a = api();
        let m = manager();
        let mut tm = -1;
        unsafe {
            assert_eq!(
                (a.getLocalUserTransmissionMode)(e.id, &mut tm),
                ErrorCode::OK
            );
            assert_eq!(tm, TransmissionMode::VOICE_ACTIVATION);
            m.mirror
                .set_transmission_mode(TransmissionMode::PUSH_TO_TALK);
            assert_eq!(
                (a.getLocalUserTransmissionMode)(e.id, &mut tm),
                ErrorCode::OK
            );
            assert_eq!(tm, TransmissionMode::PUSH_TO_TALK);
            m.mirror.set_transmission_mode(17);
            assert_eq!(
                (a.getLocalUserTransmissionMode)(e.id, &mut tm),
                ErrorCode::GENERIC_ERROR
            );

            assert_eq!(
                (a.requestLocalUserTransmissionMode)(e.id, TransmissionMode::CONTINOUS),
                ErrorCode::OK
            );
            assert_eq!(
                (a.getLocalUserTransmissionMode)(e.id, &mut tm),
                ErrorCode::OK
            );
            assert_eq!(tm, TransmissionMode::CONTINOUS);
            for bad in [3, -1, 99] {
                assert_eq!(
                    (a.requestLocalUserTransmissionMode)(e.id, bad),
                    ErrorCode::UNKNOWN_TRANSMISSION_MODE
                );
            }
        }
        assert_eq!(e.delegate.take(), vec!["apply_setting:transmission_mode:0"]);
    }

    #[test]
    fn self_mute_and_deaf_write_back() {
        let e = env();
        let a = api();
        let mut b = true;
        unsafe {
            assert_eq!((a.isLocalUserMuted)(e.id, &mut b), ErrorCode::OK);
            assert!(!b);
            assert_eq!((a.isLocalUserDeafened)(e.id, &mut b), ErrorCode::OK);
            assert!(!b);

            assert_eq!((a.requestLocalUserMute)(e.id, true), ErrorCode::OK);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(b);

            assert_eq!((a.requestLocalUserDeaf)(e.id, true), ErrorCode::OK);
            (a.isLocalUserDeafened)(e.id, &mut b);
            assert!(b);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(b, "deafening implies mute");

            assert_eq!((a.requestLocalUserMute)(e.id, false), ErrorCode::OK);
            (a.isLocalUserDeafened)(e.id, &mut b);
            assert!(!b, "unmuting undeafens");

            // Swift's echo is authoritative.
            manager().mirror.set_self_mute(true);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(b);
        }
        assert_eq!(
            e.delegate.take(),
            vec![
                "apply_setting:self_mute:true",
                "apply_setting:self_deaf:true",
                "apply_setting:self_mute:false",
            ]
        );
        // Swimble's write-back goes to Swift, not to the connection.
        assert!(e.conn.calls().is_empty());
    }

    #[test]
    fn deaf_then_undeaf_auto_unmutes() {
        let e = env();
        let a = api();
        let mut b = false;
        unsafe {
            // Unmuted: deafen forces mute, undeafen restores unmuted.
            assert_eq!((a.requestLocalUserDeaf)(e.id, true), ErrorCode::OK);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(b);
            assert_eq!((a.requestLocalUserDeaf)(e.id, false), ErrorCode::OK);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(!b, "auto-unmute after undeafen");
            (a.isLocalUserDeafened)(e.id, &mut b);
            assert!(!b);

            // Already muted: undeafen keeps the mute.
            (a.requestLocalUserMute)(e.id, true);
            (a.requestLocalUserDeaf)(e.id, true);
            (a.requestLocalUserDeaf)(e.id, false);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(b, "explicit mute survives undeafen");

            // An explicit mute while deafened clears the auto-unmute flag.
            (a.requestLocalUserMute)(e.id, false);
            (a.requestLocalUserDeaf)(e.id, true);
            (a.requestLocalUserMute)(e.id, true);
            (a.requestLocalUserDeaf)(e.id, false);
            (a.isLocalUserMuted)(e.id, &mut b);
            assert!(b, "explicit mute clears auto-unmute");
        }
    }

    #[test]
    fn send_data_rejects_non_utf8_id() {
        let e = env();
        let a = api();
        let id = CString::new(vec![b'a', 0xFF, 0xFE, b'b']).unwrap();
        // 40 invalid bytes: under the 100-byte limit, but 120 bytes if lossily
        // converted.
        let id40 = CString::new(vec![0xFFu8; 40]).unwrap();
        unsafe {
            assert_eq!(
                (a.sendData)(e.id, e.cid, &BOB, 1, b"a".as_ptr(), 1, id.as_ptr()),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!(
                (a.sendData)(e.id, e.cid, &BOB, 1, b"a".as_ptr(), 1, id40.as_ptr()),
                ErrorCode::GENERIC_ERROR
            );
            // Length limit is still checked first.
            let id101 = CString::new(vec![0xFFu8; 101]).unwrap();
            assert_eq!(
                (a.sendData)(e.id, e.cid, &BOB, 1, b"a".as_ptr(), 1, id101.as_ptr()),
                ErrorCode::DATA_ID_TOO_LONG
            );
        }
        assert!(e.conn.calls().is_empty(), "nothing sent");
    }

    #[test]
    fn local_mutes() {
        let e = env();
        let a = api();
        let mut b = true;
        unsafe {
            assert_eq!(
                (a.isUserLocallyMuted)(e.id, e.cid, BOB, &mut b),
                ErrorCode::OK
            );
            assert!(!b);
            assert_eq!((a.requestLocalMute)(e.id, e.cid, BOB, true), ErrorCode::OK);
            assert_eq!(
                (a.isUserLocallyMuted)(e.id, e.cid, BOB, &mut b),
                ErrorCode::OK
            );
            assert!(b);
            assert_eq!(
                (a.requestLocalMute)(e.id, e.cid, ME, true),
                ErrorCode::INVALID_MUTE_TARGET
            );
            assert_eq!(
                (a.requestLocalMute)(e.id, e.cid, 42, true),
                ErrorCode::USER_NOT_FOUND
            );
            assert_eq!(
                (a.isUserLocallyMuted)(e.id, e.cid, 42, &mut b),
                ErrorCode::USER_NOT_FOUND
            );
            assert_eq!((a.requestLocalMute)(e.id, e.cid, BOB, false), ErrorCode::OK);
            (a.isUserLocallyMuted)(e.id, e.cid, BOB, &mut b);
            assert!(!b);
        }
        let calls = e.delegate.take();
        assert_eq!(calls.len(), 2);
        for (call, muted) in calls.iter().zip([true, false]) {
            let json = call.strip_prefix("apply_setting:local_mute:").unwrap();
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            assert_eq!(
                v,
                serde_json::json!({"conn": e.cid, "session": BOB, "muted": muted})
            );
        }
    }

    #[test]
    fn mic_activation_override_is_one_global_flag() {
        let e = env();
        let a = api();
        let m = manager();
        // A second plugin shares the same flag.
        let other = m
            .activate(testing::fake_activation("api-v1-other"))
            .unwrap();
        unsafe {
            assert_eq!(
                (a.requestMicrophoneActivationOvewrite)(e.id, true),
                ErrorCode::OK
            );
            assert!(m.mirror.mic_activation_override());
            assert_eq!(
                (a.requestMicrophoneActivationOvewrite)(other.id.raw(), false),
                ErrorCode::OK
            );
            assert!(!m.mirror.mic_activation_override());
            assert_eq!(
                (a.requestMicrophoneActivationOvewrite)(e.id, true),
                ErrorCode::OK
            );
        }
        m.deactivate(other.id).unwrap();
        assert!(m.mirror.mic_activation_override());
        let calls = e.delegate.take();
        let writes: Vec<_> = calls
            .iter()
            .filter(|c| c.starts_with("apply_setting:"))
            .collect();
        assert_eq!(
            writes,
            vec![
                "apply_setting:mic_activation_override:true",
                "apply_setting:mic_activation_override:false",
                "apply_setting:mic_activation_override:true",
            ]
        );
    }

    #[test]
    fn request_user_move_and_comment() {
        let e = env();
        let a = api();
        unsafe {
            assert_eq!(
                (a.requestUserMove)(e.id, e.cid, ME, 3, c"pw".as_ptr()),
                ErrorCode::OK
            );
            assert_eq!(
                (a.requestUserMove)(e.id, e.cid, BOB, 0, ptr::null()),
                ErrorCode::OK
            );
            // Already there: nothing is sent.
            assert_eq!(
                (a.requestUserMove)(e.id, e.cid, BOB, 3, ptr::null()),
                ErrorCode::OK
            );
            assert_eq!(
                (a.requestUserMove)(e.id, e.cid, 42, 3, ptr::null()),
                ErrorCode::USER_NOT_FOUND
            );
            assert_eq!(
                (a.requestUserMove)(e.id, e.cid, BOB, 99, ptr::null()),
                ErrorCode::CHANNEL_NOT_FOUND
            );
            assert_eq!(
                (a.requestSetLocalUserComment)(e.id, e.cid, c"<b>hey</b>".as_ptr()),
                ErrorCode::OK
            );
        }
        assert_eq!(
            e.conn.calls(),
            vec![
                FakeCall::RequestUserMove {
                    session: ME,
                    channel: 3,
                    password: Some("pw".into())
                },
                FakeCall::RequestUserMove {
                    session: BOB,
                    channel: 0,
                    password: None
                },
                FakeCall::SetComment("<b>hey</b>".into()),
            ]
        );
        // Connection-level failures map through HostError::to_mumble.
        *e.conn.fail_with.lock() = Some(HostError::Internal("x".into()));
        unsafe {
            assert_eq!(
                (a.requestUserMove)(e.id, e.cid, BOB, 0, ptr::null()),
                ErrorCode::INTERNAL_ERROR
            );
        }
    }

    // -- settings ---------------------------------------------------------------

    #[test]
    fn settings_types_and_quirks() {
        let e = env();
        let a = api();
        let vh = SettingsKey::AUDIO_INPUT_VOICE_HOLD;
        let speech = SettingsKey::AUDIO_INPUT_VAD_SPEECH_THRESHOLD;
        let doubles = [
            SettingsKey::AUDIO_INPUT_VAD_SILENCE_THRESHOLD,
            SettingsKey::AUDIO_INPUT_VAD_SPEECH_THRESHOLD,
            SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_DISTANCE,
            SettingsKey::AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE,
            SettingsKey::AUDIO_OUTPUT_PA_BLOOM,
            SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_VOLUME,
        ];
        unsafe {
            let mut i = 0i64;
            let mut d = 0f64;
            let mut b = false;
            let mut s: *const c_char = ptr::null();
            assert_eq!((a.getMumbleSetting_int)(e.id, vh, &mut i), ErrorCode::OK);
            assert_eq!(i, 50);
            assert_eq!(
                (a.getMumbleSetting_double)(e.id, vh, &mut d),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            assert_eq!(
                (a.getMumbleSetting_bool)(e.id, vh, &mut b),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            assert_eq!(
                (a.getMumbleSetting_string)(e.id, vh, &mut s),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            for k in doubles {
                assert_eq!((a.getMumbleSetting_double)(e.id, k, &mut d), ErrorCode::OK);
                assert_eq!(
                    (a.getMumbleSetting_int)(e.id, k, &mut i),
                    ErrorCode::WRONG_SETTINGS_TYPE
                );
                assert_eq!(
                    (a.getMumbleSetting_bool)(e.id, k, &mut b),
                    ErrorCode::WRONG_SETTINGS_TYPE
                );
            }
            assert_eq!(
                (a.getMumbleSetting_double)(e.id, speech, &mut d),
                ErrorCode::OK
            );
            assert_eq!(d, 0.5);
            for k in [SettingsKey::INVALID, 7, 1000] {
                assert_eq!(
                    (a.getMumbleSetting_int)(e.id, k, &mut i),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                assert_eq!(
                    (a.getMumbleSetting_double)(e.id, k, &mut d),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                assert_eq!(
                    (a.getMumbleSetting_bool)(e.id, k, &mut b),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                assert_eq!(
                    (a.getMumbleSetting_string)(e.id, k, &mut s),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                assert_eq!(
                    (a.setMumbleSetting_double)(e.id, k, 1.0),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                assert_eq!(
                    (a.setMumbleSetting_bool)(e.id, k, true),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                assert_eq!(
                    (a.setMumbleSetting_string)(e.id, k, c"x".as_ptr()),
                    ErrorCode::UNKNOWN_SETTINGS_KEY
                );
                // Upstream quirk: always 15, even for unknown keys.
                assert_eq!(
                    (a.setMumbleSetting_int)(e.id, k, 1),
                    ErrorCode::WRONG_SETTINGS_TYPE
                );
            }
            // setMumbleSetting_int never succeeds, even for the int key.
            assert_eq!(
                (a.setMumbleSetting_int)(e.id, vh, 20),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            assert_eq!(
                (a.setMumbleSetting_double)(e.id, vh, 2.0),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            assert_eq!(
                (a.setMumbleSetting_bool)(e.id, vh, true),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            assert_eq!(
                (a.setMumbleSetting_string)(e.id, speech, c"x".as_ptr()),
                ErrorCode::WRONG_SETTINGS_TYPE
            );
            assert_eq!(
                (a.setMumbleSetting_double)(e.id, speech, 0.75),
                ErrorCode::OK
            );
            assert_eq!(
                (a.getMumbleSetting_double)(e.id, speech, &mut d),
                ErrorCode::OK
            );
            assert_eq!(d, 0.75);
            assert_eq!((a.getMumbleSetting_int)(e.id, vh, &mut i), ErrorCode::OK);
            assert_eq!(i, 50);
        }
        assert_eq!(
            e.delegate.take(),
            vec![format!("apply_setting:mumble_setting:{speech}:0.75")]
        );
        assert_eq!(manager().curator.outstanding(PluginId(e.id)), 0);
    }

    // -- sendData ---------------------------------------------------------------

    #[test]
    fn send_data_limits_and_order() {
        let e = env();
        let a = api();
        let big = vec![7u8; 1001];
        let max = vec![7u8; 1000];
        let id100 = CString::new("i".repeat(100)).unwrap();
        let id101 = CString::new("i".repeat(101)).unwrap();
        unsafe {
            // Success: exact limits.
            assert_eq!(
                (a.sendData)(
                    e.id,
                    e.cid,
                    [BOB, CAROL].as_ptr(),
                    2,
                    max.as_ptr(),
                    1000,
                    id100.as_ptr()
                ),
                ErrorCode::OK
            );
            // Self as receiver and zero receivers are fine.
            assert_eq!(
                (a.sendData)(e.id, e.cid, &ME, 1, b"a".as_ptr(), 1, c"x".as_ptr()),
                ErrorCode::OK
            );
            assert_eq!(
                (a.sendData)(e.id, e.cid, ptr::null(), 0, ptr::null(), 0, c"".as_ptr()),
                ErrorCode::OK
            );
            assert_eq!(e.conn.calls().len(), 3);

            // 17 before 18 before 3.
            assert_eq!(
                (a.sendData)(e.id, e.cid, &42, 1, big.as_ptr(), 1001, id101.as_ptr()),
                ErrorCode::DATA_TOO_BIG
            );
            // A huge bogus length is rejected without reading the buffer.
            assert_eq!(
                (a.sendData)(
                    e.id,
                    e.cid,
                    &BOB,
                    1,
                    8 as *const u8,
                    usize::MAX,
                    c"x".as_ptr()
                ),
                ErrorCode::DATA_TOO_BIG
            );
            assert_eq!(
                (a.sendData)(e.id, e.cid, &42, 1, max.as_ptr(), 10, id101.as_ptr()),
                ErrorCode::DATA_ID_TOO_LONG
            );
            // Any unknown receiver: USER_NOT_FOUND and nothing sent.
            assert_eq!(
                (a.sendData)(
                    e.id,
                    e.cid,
                    [BOB, 42].as_ptr(),
                    2,
                    max.as_ptr(),
                    10,
                    c"x".as_ptr()
                ),
                ErrorCode::USER_NOT_FOUND
            );
            // NULL buffers with non-zero lengths.
            assert_eq!(
                (a.sendData)(e.id, e.cid, ptr::null(), 1, max.as_ptr(), 1, c"x".as_ptr()),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!(
                (a.sendData)(e.id, e.cid, &BOB, 1, ptr::null(), 1, c"x".as_ptr()),
                ErrorCode::GENERIC_ERROR
            );
            assert_eq!(
                (a.sendData)(e.id, e.cid, &BOB, 1, max.as_ptr(), 1, ptr::null()),
                ErrorCode::GENERIC_ERROR
            );
        }
        assert_eq!(e.conn.calls().len(), 3);
        assert_eq!(
            e.conn.calls()[0],
            FakeCall::SendPluginData {
                receivers: vec![BOB, CAROL],
                data: max.clone(),
                data_id: "i".repeat(100),
            }
        );

        // Server older than 1.4 (or unknown) → 20, checked last.
        for v in [Some((1, 3, 9)), None] {
            e.conn.update(|s| s.server_version = v);
            unsafe {
                assert_eq!(
                    (a.sendData)(e.id, e.cid, &BOB, 1, b"a".as_ptr(), 1, c"x".as_ptr()),
                    ErrorCode::OPERATION_UNSUPPORTED_BY_SERVER
                );
                assert_eq!(
                    (a.sendData)(e.id, e.cid, &42, 1, b"a".as_ptr(), 1, c"x".as_ptr()),
                    ErrorCode::USER_NOT_FOUND
                );
            }
        }
        e.conn.update(|s| s.server_version = Some((1, 4, 0)));
        unsafe {
            assert_eq!(
                (a.sendData)(e.id, e.cid, &BOB, 1, b"a".as_ptr(), 1, c"x".as_ptr()),
                ErrorCode::OK
            );
        }
        assert_eq!(e.conn.calls().len(), 4);
    }

    #[test]
    fn validate_plugin_data_helper() {
        let mut snap = ConnSnapshot::default();
        snap.users.push(Arc::new(SnapUser {
            session: 5,
            ..Default::default()
        }));
        snap.server_version = Some((1, 5, 0));
        assert_eq!(validate_plugin_data(&snap, &[5], 1000, 100), Ok(()));
        assert_eq!(
            validate_plugin_data(&snap, &[5], 1001, 100),
            Err(HostError::DataTooBig)
        );
        assert_eq!(
            validate_plugin_data(&snap, &[5], 0, 101),
            Err(HostError::DataIdTooLong)
        );
        assert_eq!(
            validate_plugin_data(&snap, &[5, 6], 0, 1),
            Err(HostError::UserNotFound)
        );
        snap.server_version = Some((1, 3, 0));
        assert_eq!(
            validate_plugin_data(&snap, &[5], 0, 1),
            Err(HostError::UnsupportedByServer)
        );
    }

    // -- log, playSample --------------------------------------------------------

    #[test]
    fn log_posts_escaped_plugin_chat_line() {
        let e = env();
        unsafe {
            assert_eq!((api().log)(e.id, c"a <b> & \"c\"".as_ptr()), ErrorCode::OK);
        }
        assert_eq!(
            e.delegate.take(),
            vec![format!(
                "post_chat_line:{}:api-v1-test:<b>Fake Plugin:</b> a &lt;b&gt; &amp; &quot;c&quot;",
                e.cid
            )]
        );
        // Without a connection the line goes to the focused window (-1).
        manager().connections.retire(ConnId(e.cid));
        let rx =
            manager().post_and_flush(crate::plugin_host::events::HostEvent::ServerDisconnected {
                conn: ConnId(e.cid),
            });
        rx.blocking_recv().unwrap();
        e.delegate.take();
        unsafe {
            assert_eq!((api().log)(e.id, c"x".as_ptr()), ErrorCode::OK);
        }
        assert_eq!(
            e.delegate.take(),
            vec!["post_chat_line:-1:api-v1-test:<b>Fake Plugin:</b> x".to_string()]
        );
        // Without a delegate log still succeeds.
        manager().set_delegate(None);
        unsafe {
            assert_eq!((api().log)(e.id, c"x".as_ptr()), ErrorCode::OK);
        }
    }

    struct RefusingDelegate(Arc<RecordingDelegate>);

    #[test]
    fn play_sample_via_delegate() {
        let e = env();
        unsafe {
            assert_eq!(
                (api().playSample)(e.id, c"/s.wav".as_ptr(), 0.25),
                ErrorCode::OK
            );
            assert_eq!(
                (api_table_v1_0().playSample)(e.id, c"/t.wav".as_ptr()),
                ErrorCode::OK
            );
            assert_eq!(
                (api().playSample)(e.id, ptr::null(), 1.0),
                ErrorCode::INVALID_SAMPLE
            );
        }
        assert_eq!(
            e.delegate.take(),
            vec!["play_sample:/s.wav:0.25", "play_sample:/t.wav:1"]
        );
        manager().set_delegate(None);
        unsafe {
            assert_eq!(
                (api().playSample)(e.id, c"/s.wav".as_ptr(), 1.0),
                ErrorCode::AUDIO_NOT_AVAILABLE
            );
        }
        let refusing = Arc::new(RefusingDelegate(RecordingDelegate::new()));
        manager().set_delegate(Some(refusing as Arc<dyn PluginUiDelegate>));
        unsafe {
            assert_eq!(
                (api().playSample)(e.id, c"/nope.xyz".as_ptr(), 1.0),
                ErrorCode::INVALID_SAMPLE
            );
        }
    }

    // -- threading ----------------------------------------------------------------

    #[test]
    fn inline_on_plugin_main_and_timeout_elsewhere() {
        let e = env();
        let (id, cid) = (e.id, e.cid);
        // Inline (re-entrant) on plugin-main.
        let r = plugin_main()
            .call_api(move || {
                let mut u = 0;
                let code = unsafe { (api().getLocalUserID)(id, cid, &mut u) };
                (code, u)
            })
            .unwrap();
        assert_eq!(r, (ErrorCode::OK, ME));

        // Block plugin-main; a foreign-thread call times out after ~800 ms.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        plugin_main()
            .post(move || {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
            })
            .unwrap();
        let start = std::time::Instant::now();
        let mut u = 0;
        let code = unsafe { (api().getLocalUserID)(id, cid, &mut u) };
        let elapsed = start.elapsed();
        tx.send(()).unwrap();
        assert_eq!(code, ErrorCode::API_REQUEST_TIMEOUT);
        assert!(
            elapsed >= std::time::Duration::from_millis(750),
            "{elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(3000),
            "{elapsed:?}"
        );
        // Recovered afterwards.
        let code = unsafe { (api().getLocalUserID)(id, cid, &mut u) };
        assert_eq!(code, ErrorCode::OK);
    }

    impl PluginUiDelegate for RefusingDelegate {
        fn plugins_changed(&self) {}
        fn ui_tree_changed(&self, a: String, b: String, c: String) {
            self.0.ui_tree_changed(a, b, c)
        }
        fn open_window(&self, a: String, b: String, c: String) {
            self.0.open_window(a, b, c)
        }
        fn close_window(&self, a: String, b: String) {
            self.0.close_window(a, b)
        }
        fn show_prompt(&self, a: String, b: u64, c: String) {
            self.0.show_prompt(a, b, c)
        }
        fn cancel_prompt(&self, a: String, b: u64) {
            self.0.cancel_prompt(a, b)
        }
        fn post_notification(&self, a: String, b: String) {
            self.0.post_notification(a, b)
        }
        fn post_chat_line(&self, a: i32, b: String, c: String) {
            self.0.post_chat_line(a, b, c)
        }
        fn post_chat_card(&self, a: i32, b: String, c: String) {
            self.0.post_chat_card(a, b, c)
        }
        fn play_sample(&self, _path: String, _volume: f32) -> bool {
            false
        }
        fn keychain_get(&self, a: String, b: String) -> Option<String> {
            self.0.keychain_get(a, b)
        }
        fn keychain_set(&self, a: String, b: String, c: Option<String>) -> bool {
            self.0.keychain_set(a, b, c)
        }
        fn verify_code_signature(&self, a: String) -> Option<String> {
            self.0.verify_code_signature(a)
        }
        fn apply_setting(&self, a: String, b: String) {
            self.0.apply_setting(a, b)
        }
        fn settings_schema_changed(&self, a: String, b: String) {
            self.0.settings_schema_changed(a, b)
        }
        fn shortcuts_changed(&self, a: String, b: String) {
            self.0.shortcuts_changed(a, b)
        }
        fn capture_request(&self, a: String, b: u64, c: String) {
            self.0.capture_request(a, b, c)
        }
        fn capture_stop(&self, a: String, b: u64) {
            self.0.capture_stop(a, b)
        }
        fn set_capture_chip(&self, a: String, b: String, c: bool) {
            self.0.set_capture_chip(a, b, c)
        }
        fn surface_created(&self, a: String, b: u64, c: i32, d: String) {
            self.0.surface_created(a, b, c, d)
        }
        fn surface_ended(&self, a: String, b: u64) {
            self.0.surface_ended(a, b)
        }
        fn plugin_action_attributed(&self, a: String, b: i32, c: String) {
            self.0.plugin_action_attributed(a, b, c)
        }
        fn open_url(&self, a: String) -> bool {
            self.0.open_url(a)
        }
        fn chat_commands_changed(&self) {}
        fn request_bind(&self, a: String, b: i32) {
            self.0.request_bind(a, b)
        }
        fn request_permissions(&self, a: String, b: u64, c: Vec<String>, d: String) {
            self.0.request_permissions(a, b, c, d)
        }
    }
}
