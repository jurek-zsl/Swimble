//! `#[repr(C)]` mirrors of `include/swimble_plugin.h` (Swimble Extension ABI v1).
//!
//! This file is the single Rust source of truth for the extension ABI layout.
//! It must stay byte-for-byte compatible with the C header; the layout test at
//! the bottom compiles `tests/fixtures/swimble_abi_layout.c` against the header
//! and compares every `sizeof`/`offsetof` with the Rust values.
//!
//! Every function pointer is an `Option<unsafe extern "C" fn ..>` so a NULL
//! coming from a plugin is representable; host-built tables always use `Some`.
//! The first parameter of every host/service function (`host: *const c_void`) is
//! the `SwimbleHostV1` pointer handed to `swimble_plugin_attach`.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};

/// The Mumble typedefs the header redeclares (identical to `MumblePlugin.h`).
pub use crate::plugin_host::mumble_ffi::{
    mumble_channelid_t, mumble_connection_t, mumble_plugin_id_t, mumble_userid_t,
};
/// `swimble_status_t`.
pub type swimble_status_t = i32;

/// Opaque per-plugin host pointer (the `SwimbleHostV1 *` cast to `void *`).
pub type HostPtr = *const c_void;

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

pub const SWIMBLE_EXT_ABI_MAJOR: u32 = 1;
pub const SWIMBLE_EXT_ABI_MINOR: u32 = 0;
/// Packed ABI version (`major << 16 | minor`).
pub const SWIMBLE_EXT_ABI_VERSION: u32 = (SWIMBLE_EXT_ABI_MAJOR << 16) | SWIMBLE_EXT_ABI_MINOR;

/// Major part of a packed ABI version.
pub const fn abi_major_of(v: u32) -> u32 {
    v >> 16
}

/// Minor part of a packed ABI version.
pub const fn abi_minor_of(v: u32) -> u32 {
    v & 0xFFFF
}

/// `SWIMBLE_VERSION_PACK(major, minor, patch)`.
pub const fn version_pack(major: u32, minor: u32, patch: u32) -> u32 {
    (major << 16) | (minor << 8) | patch
}

// ---------------------------------------------------------------------------
// Status codes
// ---------------------------------------------------------------------------

pub const SWIMBLE_OK: swimble_status_t = 0;
pub const SWIMBLE_UNSUPPORTED: swimble_status_t = -1;
pub const SWIMBLE_DENIED: swimble_status_t = -2;
pub const SWIMBLE_INVALID_ARG: swimble_status_t = -3;
pub const SWIMBLE_DETACHED: swimble_status_t = -4;
pub const SWIMBLE_BUSY: swimble_status_t = -5;
pub const SWIMBLE_NOT_FOUND: swimble_status_t = -6;
pub const SWIMBLE_TIMEOUT: swimble_status_t = -7;
pub const SWIMBLE_RATE_LIMITED: swimble_status_t = -8;
pub const SWIMBLE_TOO_LARGE: swimble_status_t = -9;
pub const SWIMBLE_INTERNAL: swimble_status_t = -10;

// ---------------------------------------------------------------------------
// Capabilities
// ---------------------------------------------------------------------------

pub const SWIMBLE_CAP_UI: u64 = 1 << 0;
pub const SWIMBLE_CAP_STORAGE: u64 = 1 << 1;
pub const SWIMBLE_CAP_SECRETS: u64 = 1 << 2;
pub const SWIMBLE_CAP_NOTIFY: u64 = 1 << 3;
pub const SWIMBLE_CAP_PROMPTS: u64 = 1 << 4;
pub const SWIMBLE_CAP_NET_PLUGIN_DATA: u64 = 1 << 5;
pub const SWIMBLE_CAP_CHAT_READ: u64 = 1 << 6;
pub const SWIMBLE_CAP_CHAT_WRITE: u64 = 1 << 7;
pub const SWIMBLE_CAP_CHAT_FILTER: u64 = 1 << 8;
pub const SWIMBLE_CAP_SERVER_ACTIONS: u64 = 1 << 9;
pub const SWIMBLE_CAP_SHORTCUTS: u64 = 1 << 10;
pub const SWIMBLE_CAP_OVERLAY: u64 = 1 << 11;
pub const SWIMBLE_CAP_VIDEO: u64 = 1 << 12;
pub const SWIMBLE_CAP_CAPTURE_SCREEN: u64 = 1 << 13;
pub const SWIMBLE_CAP_CAPTURE_CAMERA: u64 = 1 << 14;
pub const SWIMBLE_CAP_CAPTURE_AUDIO: u64 = 1 << 15;
pub const SWIMBLE_CAP_AUDIO_SOURCE: u64 = 1 << 16;
pub const SWIMBLE_CAP_AUDIO_TRANSMIT: u64 = 1 << 17;
pub const SWIMBLE_CAP_MULTI_CONNECTION: u64 = 1 << 18;
pub const SWIMBLE_CAP_OPEN_URL: u64 = 1 << 19;
pub const SWIMBLE_CAP_ALL_V1: u64 = (1 << 20) - 1;

/// Stable string names of the capability bits, used in `plugins.json`, the
/// manifest `<permission>` element and the uniffi surface.
pub const CAPABILITY_NAMES: [(u64, &str); 20] = [
    (SWIMBLE_CAP_UI, "ui"),
    (SWIMBLE_CAP_STORAGE, "storage"),
    (SWIMBLE_CAP_SECRETS, "secrets"),
    (SWIMBLE_CAP_NOTIFY, "notify"),
    (SWIMBLE_CAP_PROMPTS, "prompts"),
    (SWIMBLE_CAP_NET_PLUGIN_DATA, "net_plugin_data"),
    (SWIMBLE_CAP_CHAT_READ, "chat_read"),
    (SWIMBLE_CAP_CHAT_WRITE, "chat_write"),
    (SWIMBLE_CAP_CHAT_FILTER, "chat_filter"),
    (SWIMBLE_CAP_SERVER_ACTIONS, "server_actions"),
    (SWIMBLE_CAP_SHORTCUTS, "shortcuts"),
    (SWIMBLE_CAP_OVERLAY, "overlay"),
    (SWIMBLE_CAP_VIDEO, "video"),
    (SWIMBLE_CAP_CAPTURE_SCREEN, "capture_screen"),
    (SWIMBLE_CAP_CAPTURE_CAMERA, "capture_camera"),
    (SWIMBLE_CAP_CAPTURE_AUDIO, "capture_audio"),
    (SWIMBLE_CAP_AUDIO_SOURCE, "audio_source"),
    (SWIMBLE_CAP_AUDIO_TRANSMIT, "audio_transmit"),
    (SWIMBLE_CAP_MULTI_CONNECTION, "multi_connection"),
    (SWIMBLE_CAP_OPEN_URL, "open_url"),
];

/// Convert capability bits to their names (unknown bits are skipped).
pub fn caps_to_names(caps: u64) -> Vec<String> {
    CAPABILITY_NAMES
        .iter()
        .filter(|(bit, _)| caps & bit != 0)
        .map(|(_, n)| (*n).to_string())
        .collect()
}

/// Convert capability names to bits (unknown names are ignored).
pub fn names_to_caps<S: AsRef<str>>(names: &[S]) -> u64 {
    names.iter().fold(0, |acc, n| {
        acc | CAPABILITY_NAMES
            .iter()
            .find(|(_, name)| *name == n.as_ref())
            .map_or(0, |(bit, _)| *bit)
    })
}

// ---------------------------------------------------------------------------
// Log levels, events, flags
// ---------------------------------------------------------------------------

pub const SWIMBLE_LOG_ERROR: i32 = 0;
pub const SWIMBLE_LOG_WARN: i32 = 1;
pub const SWIMBLE_LOG_INFO: i32 = 2;
pub const SWIMBLE_LOG_DEBUG: i32 = 3;

pub const SWIMBLE_EV_UI: u32 = 1;
pub const SWIMBLE_EV_PROMPT_RESULT: u32 = 2;
pub const SWIMBLE_EV_SURFACE_VISIBILITY: u32 = 3;
pub const SWIMBLE_EV_FOCUSED_CONNECTION: u32 = 4;
pub const SWIMBLE_EV_BINDING_CHANGED: u32 = 5;
pub const SWIMBLE_EV_CAPTURE_STARTED: u32 = 6;
pub const SWIMBLE_EV_CAPTURE_ENDED: u32 = 7;
pub const SWIMBLE_EV_PERMISSION: u32 = 8;
pub const SWIMBLE_EV_SETTINGS_CHANGED: u32 = 9;
pub const SWIMBLE_EV_TEXT_MESSAGE: u32 = 10;
pub const SWIMBLE_EV_CHAT_COMMAND: u32 = 11;
pub const SWIMBLE_EV_SHORTCUT: u32 = 12;
pub const SWIMBLE_EV_TIMER: u32 = 13;
pub const SWIMBLE_EV_USER_STATE: u32 = 14;
pub const SWIMBLE_EV_CHANNEL_STATE: u32 = 15;
pub const SWIMBLE_EV_TRANSMISSION: u32 = 16;
pub const SWIMBLE_EV_APP_STATE: u32 = 17;
pub const SWIMBLE_EV_CONNECTION_STATE: u32 = 18;
pub const SWIMBLE_EV_SERVER_ACTION_RESULT: u32 = 19;

pub const SWIMBLE_CONN_CONNECTED: i64 = 1;
pub const SWIMBLE_CONN_SYNCHRONIZED: i64 = 2;
pub const SWIMBLE_CONN_DISCONNECTED: i64 = 3;

pub const SWIMBLE_TEXTF_INCOMING: i64 = 0x1;
pub const SWIMBLE_TEXTF_OUTGOING: i64 = 0x2;
pub const SWIMBLE_TEXTF_FILTER: i64 = 0x4;

pub const SWIMBLE_FILTER_PASS: i32 = 0;
pub const SWIMBLE_FILTER_REPLACE: i32 = 1;
pub const SWIMBLE_FILTER_DROP: i32 = 2;

pub const SWIMBLE_FRAME_KEY: u32 = 0x1;
pub const SWIMBLE_FRAME_MIRRORED: u32 = 0x2;

pub const SWIMBLE_PLUGIN_DATA_MAX: usize = 1000;
pub const SWIMBLE_PLUGIN_DATA_ID_MAX: usize = 100;
pub const SWIMBLE_STORAGE_KEY_MAX: usize = 256;
pub const SWIMBLE_STORAGE_VALUE_MAX: usize = 1024 * 1024;

// ---------------------------------------------------------------------------
// Service names and versions
// ---------------------------------------------------------------------------

pub const SWIMBLE_SERVICE_CORE: &str = "swimble.core";
pub const SWIMBLE_SERVICE_CONNECTIONS: &str = "swimble.connections";
pub const SWIMBLE_SERVICE_NET: &str = "swimble.net";
pub const SWIMBLE_SERVICE_UI: &str = "swimble.ui";
pub const SWIMBLE_SERVICE_SETTINGS: &str = "swimble.settings";
pub const SWIMBLE_SERVICE_PROMPTS: &str = "swimble.prompts";
pub const SWIMBLE_SERVICE_NOTIFY: &str = "swimble.notify";
pub const SWIMBLE_SERVICE_STORAGE: &str = "swimble.storage";
pub const SWIMBLE_SERVICE_PERMISSIONS: &str = "swimble.permissions";
pub const SWIMBLE_SERVICE_CHAT: &str = "swimble.chat";
pub const SWIMBLE_SERVICE_SERVER_ACTIONS: &str = "swimble.server_actions";
pub const SWIMBLE_SERVICE_SHORTCUTS: &str = "swimble.shortcuts";
pub const SWIMBLE_SERVICE_TIMERS: &str = "swimble.timers";
pub const SWIMBLE_SERVICE_OVERLAY: &str = "swimble.overlay";
pub const SWIMBLE_SERVICE_VIDEO: &str = "swimble.video";
pub const SWIMBLE_SERVICE_CAPTURE: &str = "swimble.capture";
pub const SWIMBLE_SERVICE_AUDIO: &str = "swimble.audio";

pub const SWIMBLE_SERVICE_CORE_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_CONNECTIONS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_NET_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_UI_VERSION: u32 = 2;
pub const SWIMBLE_SERVICE_SETTINGS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_PROMPTS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_NOTIFY_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_STORAGE_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_PERMISSIONS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_CHAT_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_SHORTCUTS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_TIMERS_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_OVERLAY_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_VIDEO_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_CAPTURE_VERSION: u32 = 1;
pub const SWIMBLE_SERVICE_AUDIO_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Strings and buffers
// ---------------------------------------------------------------------------

/// Borrowed UTF-8 slice (`SwimbleStr`). `ptr` may be NULL iff `len == 0`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleStr {
    pub ptr: *const c_char,
    pub len: usize,
}

impl SwimbleStr {
    /// The empty string.
    pub const EMPTY: SwimbleStr = SwimbleStr {
        ptr: std::ptr::null(),
        len: 0,
    };

    /// Borrow a Rust string. The result is valid only while `s` lives.
    pub fn new(s: &str) -> SwimbleStr {
        SwimbleStr {
            ptr: s.as_ptr().cast(),
            len: s.len(),
        }
    }

    /// View as bytes. Returns `None` for a NULL pointer with non-zero length.
    ///
    /// # Safety
    /// `ptr` must point to `len` readable bytes that outlive `'a`.
    pub unsafe fn as_bytes<'a>(&self) -> Option<&'a [u8]> {
        if self.len == 0 {
            Some(&[])
        } else if self.ptr.is_null() {
            None
        } else {
            Some(std::slice::from_raw_parts(self.ptr.cast(), self.len))
        }
    }

    /// View as UTF-8. Returns `None` on NULL-with-length or invalid UTF-8.
    ///
    /// # Safety
    /// Same as [`SwimbleStr::as_bytes`].
    pub unsafe fn as_str<'a>(&self) -> Option<&'a str> {
        std::str::from_utf8(self.as_bytes()?).ok()
    }
}

/// Host-allocated output buffer (`SwimbleBuf`), returned via `host->release`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleBuf {
    pub ptr: *const u8,
    pub len: usize,
    pub token: u64,
}

impl SwimbleBuf {
    /// A zeroed buffer (what the host leaves on error).
    pub const ZERO: SwimbleBuf = SwimbleBuf {
        ptr: std::ptr::null(),
        len: 0,
        token: 0,
    };
}

// ---------------------------------------------------------------------------
// Events and top-level tables
// ---------------------------------------------------------------------------

/// `SwimbleEvent`; see the event table in the header for field meanings.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleEvent {
    pub struct_size: u32,
    pub kind: u32,
    pub connection: mumble_connection_t,
    pub reserved: u32,
    pub id: u64,
    pub value: i64,
    pub json: SwimbleStr,
    pub data: *const c_void,
    pub data_len: usize,
}

/// `SwimbleHostV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleHostV1 {
    pub struct_size: u32,
    pub abi: u32,
    pub host_version: u32,
    pub plugin_id: mumble_plugin_id_t,
    pub granted_caps: u64,
    pub get_service: Option<
        unsafe extern "C" fn(
            host: HostPtr,
            name: *const c_char,
            min_version: u32,
            out_vtable: *mut *const c_void,
            out_version: *mut u32,
        ) -> swimble_status_t,
    >,
    pub release: Option<unsafe extern "C" fn(host: HostPtr, buf: *mut SwimbleBuf)>,
    pub log: Option<unsafe extern "C" fn(host: HostPtr, level: i32, message: SwimbleStr)>,
}

/// `SwimblePluginV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimblePluginV1 {
    pub struct_size: u32,
    pub abi: u32,
    pub requested_caps: u64,
    pub user_data: *mut c_void,
    pub on_host_event:
        Option<unsafe extern "C" fn(user_data: *mut c_void, event: *const SwimbleEvent)>,
    pub on_detach: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
}

/// `swimble_plugin_abi_version` export.
pub type SwimblePluginAbiVersionFn = unsafe extern "C" fn() -> u32;
/// `swimble_plugin_attach` export.
pub type SwimblePluginAttachFn =
    unsafe extern "C" fn(host: *const SwimbleHostV1, out: *mut SwimblePluginV1) -> swimble_status_t;

// ---------------------------------------------------------------------------
// Service vtables
// ---------------------------------------------------------------------------

type Status = swimble_status_t;

/// `SwimbleCoreV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleCoreV1 {
    pub struct_size: u32,
    pub get_info: Option<unsafe extern "C" fn(HostPtr, *mut SwimbleBuf) -> Status>,
    pub open_url: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
}

/// `SwimbleConnectionsV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleConnectionsV1 {
    pub struct_size: u32,
    pub get_bound: Option<unsafe extern "C" fn(HostPtr, *mut mumble_connection_t) -> Status>,
    pub get_focused: Option<unsafe extern "C" fn(HostPtr, *mut mumble_connection_t) -> Status>,
    pub list: Option<unsafe extern "C" fn(HostPtr, *mut SwimbleBuf) -> Status>,
    pub title:
        Option<unsafe extern "C" fn(HostPtr, mumble_connection_t, *mut SwimbleBuf) -> Status>,
    pub request_bind: Option<unsafe extern "C" fn(HostPtr, mumble_connection_t) -> Status>,
    pub get_user: Option<
        unsafe extern "C" fn(
            HostPtr,
            mumble_connection_t,
            mumble_userid_t,
            *mut SwimbleBuf,
        ) -> Status,
    >,
    pub get_channel: Option<
        unsafe extern "C" fn(
            HostPtr,
            mumble_connection_t,
            mumble_channelid_t,
            *mut SwimbleBuf,
        ) -> Status,
    >,
}

/// `SwimbleNetV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleNetV1 {
    pub struct_size: u32,
    pub send_plugin_data: Option<
        unsafe extern "C" fn(
            HostPtr,
            mumble_connection_t,
            *const mumble_userid_t,
            usize,
            *const u8,
            usize,
            SwimbleStr,
        ) -> Status,
    >,
    pub rate_budget:
        Option<unsafe extern "C" fn(HostPtr, mumble_connection_t, *mut f64, *mut f64) -> Status>,
}

/// `SwimbleUiV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleUiV1 {
    pub struct_size: u32,
    pub set_tree: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, SwimbleStr) -> Status>,
    pub patch_tree: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, SwimbleStr) -> Status>,
    pub clear_tree: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub open_window: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, SwimbleStr) -> Status>,
    pub close_window: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
}

/// `SwimbleSettingsV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleSettingsV1 {
    pub struct_size: u32,
    pub register_schema: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub get: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, *mut SwimbleBuf) -> Status>,
    pub set: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, SwimbleStr) -> Status>,
    pub get_secret: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, *mut SwimbleBuf) -> Status>,
    pub set_secret: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, SwimbleStr) -> Status>,
}

/// `SwimblePromptsV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimblePromptsV1 {
    pub struct_size: u32,
    pub show: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, *mut u64) -> Status>,
    pub cancel: Option<unsafe extern "C" fn(HostPtr, u64) -> Status>,
}

/// `SwimbleNotifyV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleNotifyV1 {
    pub struct_size: u32,
    pub post: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub withdraw: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
}

/// `SwimbleStorageV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleStorageV1 {
    pub struct_size: u32,
    pub kv_get: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, *mut SwimbleBuf) -> Status>,
    pub kv_set: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, *const u8, usize) -> Status>,
    pub kv_delete: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub kv_list: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, *mut SwimbleBuf) -> Status>,
}

/// `SwimblePermissionsV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimblePermissionsV1 {
    pub struct_size: u32,
    pub query: Option<unsafe extern "C" fn(HostPtr, *mut u64) -> Status>,
    pub request: Option<unsafe extern "C" fn(HostPtr, u64, SwimbleStr, *mut u64) -> Status>,
}

/// `SwimbleChatV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleChatV1 {
    pub struct_size: u32,
    pub send_message: Option<
        unsafe extern "C" fn(HostPtr, mumble_connection_t, SwimbleStr, SwimbleStr) -> Status,
    >,
    pub register_command: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub unregister_command: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub set_incoming_filter: Option<unsafe extern "C" fn(HostPtr, bool) -> Status>,
    pub set_outgoing_filter: Option<unsafe extern "C" fn(HostPtr, bool) -> Status>,
    pub resolve_filter: Option<unsafe extern "C" fn(HostPtr, u64, i32, SwimbleStr) -> Status>,
    pub post_card: Option<unsafe extern "C" fn(HostPtr, mumble_connection_t, SwimbleStr) -> Status>,
}

/// `SwimbleServerActionsV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleServerActionsV1 {
    pub struct_size: u32,
    pub perform:
        Option<unsafe extern "C" fn(HostPtr, mumble_connection_t, SwimbleStr, *mut u64) -> Status>,
}

/// `SwimbleShortcutsV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleShortcutsV1 {
    pub struct_size: u32,
    pub declare: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub get_bindings: Option<unsafe extern "C" fn(HostPtr, *mut SwimbleBuf) -> Status>,
}

/// `SwimbleTimersV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleTimersV1 {
    pub struct_size: u32,
    pub start: Option<unsafe extern "C" fn(HostPtr, u32, bool, *mut u64) -> Status>,
    pub cancel: Option<unsafe extern "C" fn(HostPtr, u64) -> Status>,
}

/// `SwimbleOverlayV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleOverlayV1 {
    pub struct_size: u32,
    pub set_contribution: Option<unsafe extern "C" fn(HostPtr, SwimbleStr) -> Status>,
    pub clear_contribution: Option<unsafe extern "C" fn(HostPtr) -> Status>,
}

/// `SwimbleVideoV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleVideoV1 {
    pub struct_size: u32,
    pub create_surface:
        Option<unsafe extern "C" fn(HostPtr, mumble_connection_t, SwimbleStr, *mut u64) -> Status>,
    pub push_pixel_buffer:
        Option<unsafe extern "C" fn(HostPtr, u64, *mut c_void, i64, u32) -> Status>,
    #[allow(clippy::type_complexity)]
    pub push_i420: Option<
        unsafe extern "C" fn(
            HostPtr,
            u64,
            *const u8,
            *const u8,
            *const u8,
            i32,
            i32,
            i32,
            u32,
            u32,
            u32,
            i64,
        ) -> Status,
    >,
    pub update_surface: Option<unsafe extern "C" fn(HostPtr, u64, SwimbleStr) -> Status>,
    pub end_surface: Option<unsafe extern "C" fn(HostPtr, u64) -> Status>,
}

/// `SwimbleCaptureSinkV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleCaptureSinkV1 {
    pub struct_size: u32,
    pub user_data: *mut c_void,
    pub on_video_frame: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, i64, u32)>,
    pub on_audio: Option<unsafe extern "C" fn(*mut c_void, *const f32, usize, u32, u32, i64)>,
    pub on_ended: Option<unsafe extern "C" fn(*mut c_void, swimble_status_t)>,
}

/// `SwimbleCaptureV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleCaptureV1 {
    pub struct_size: u32,
    pub start: Option<
        unsafe extern "C" fn(HostPtr, SwimbleStr, *const SwimbleCaptureSinkV1, *mut u64) -> Status,
    >,
    pub stop: Option<unsafe extern "C" fn(HostPtr, u64) -> Status>,
    pub list_devices: Option<unsafe extern "C" fn(HostPtr, *mut SwimbleBuf) -> Status>,
    pub declare_capture_active: Option<unsafe extern "C" fn(HostPtr, SwimbleStr, bool) -> Status>,
}

/// `SwimbleAudioV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwimbleAudioV1 {
    pub struct_size: u32,
    pub create_source:
        Option<unsafe extern "C" fn(HostPtr, mumble_connection_t, SwimbleStr, *mut u64) -> Status>,
    pub push: Option<unsafe extern "C" fn(HostPtr, u64, *const f32, usize, u32, u32) -> Status>,
    pub destroy_source: Option<unsafe extern "C" fn(HostPtr, u64) -> Status>,
}

/// `struct_size` value for a host-built table of type `T`.
pub const fn struct_size_of<T>() -> u32 {
    std::mem::size_of::<T>() as u32
}

/// Rust equivalent of `SWIMBLE_HAS(tbl, field)`: true when a table whose
/// declared size is `struct_size` contains a field at `offset` of `size` bytes.
pub const fn has_field(struct_size: u32, offset: usize, size: usize) -> bool {
    struct_size as usize >= offset + size
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::testing::c_layout::{compare_layout_with_strings, Layout};
    use std::mem::{offset_of, size_of};

    macro_rules! layout {
        ($out:ident; $($ty:ident { $($field:ident),* $(,)? })*) => {
            $(
                $out.push((stringify!($ty).to_string(), size_of::<$ty>()));
                $( $out.push((format!("{}.{}", stringify!($ty), stringify!($field)), offset_of!($ty, $field))); )*
            )*
        };
    }

    fn rust_layout() -> Layout {
        let mut v = Vec::new();
        layout!(v;
            SwimbleStr { ptr, len }
            SwimbleBuf { ptr, len, token }
            SwimbleEvent { struct_size, kind, connection, reserved, id, value, json, data, data_len }
            SwimbleHostV1 { struct_size, abi, host_version, plugin_id, granted_caps, get_service, release, log }
            SwimblePluginV1 { struct_size, abi, requested_caps, user_data, on_host_event, on_detach }
            SwimbleCoreV1 { struct_size, get_info, open_url }
            SwimbleConnectionsV1 { struct_size, get_bound, get_focused, list, title, request_bind, get_user, get_channel }
            SwimbleNetV1 { struct_size, send_plugin_data, rate_budget }
            SwimbleUiV1 { struct_size, set_tree, patch_tree, clear_tree, open_window, close_window }
            SwimbleSettingsV1 { struct_size, register_schema, get, set, get_secret, set_secret }
            SwimblePromptsV1 { struct_size, show, cancel }
            SwimbleNotifyV1 { struct_size, post, withdraw }
            SwimbleStorageV1 { struct_size, kv_get, kv_set, kv_delete, kv_list }
            SwimblePermissionsV1 { struct_size, query, request }
            SwimbleChatV1 { struct_size, send_message, register_command, unregister_command, set_incoming_filter, set_outgoing_filter, resolve_filter, post_card }
            SwimbleServerActionsV1 { struct_size, perform }
            SwimbleShortcutsV1 { struct_size, declare, get_bindings }
            SwimbleTimersV1 { struct_size, start, cancel }
            SwimbleOverlayV1 { struct_size, set_contribution, clear_contribution }
            SwimbleVideoV1 { struct_size, create_surface, push_pixel_buffer, push_i420, update_surface, end_surface }
            SwimbleCaptureSinkV1 { struct_size, user_data, on_video_frame, on_audio, on_ended }
            SwimbleCaptureV1 { struct_size, start, stop, list_devices, declare_capture_active }
            SwimbleAudioV1 { struct_size, create_source, push, destroy_source }
        );
        v
    }

    /// Every integer constant of the header (checked against the C values).
    #[allow(clippy::unnecessary_cast)] // Uniform `as i64` over mixed types.
    fn constants() -> Layout {
        let c = |n: &str, v: i64| (format!("#{n}"), v as usize);
        vec![
            c("SWIMBLE_EXT_ABI_MAJOR", SWIMBLE_EXT_ABI_MAJOR as i64),
            c("SWIMBLE_EXT_ABI_MINOR", SWIMBLE_EXT_ABI_MINOR as i64),
            c("SWIMBLE_EXT_ABI_VERSION", SWIMBLE_EXT_ABI_VERSION as i64),
            c("SWIMBLE_OK", SWIMBLE_OK as i64),
            c("SWIMBLE_UNSUPPORTED", SWIMBLE_UNSUPPORTED as i64),
            c("SWIMBLE_DENIED", SWIMBLE_DENIED as i64),
            c("SWIMBLE_INVALID_ARG", SWIMBLE_INVALID_ARG as i64),
            c("SWIMBLE_DETACHED", SWIMBLE_DETACHED as i64),
            c("SWIMBLE_BUSY", SWIMBLE_BUSY as i64),
            c("SWIMBLE_NOT_FOUND", SWIMBLE_NOT_FOUND as i64),
            c("SWIMBLE_TIMEOUT", SWIMBLE_TIMEOUT as i64),
            c("SWIMBLE_RATE_LIMITED", SWIMBLE_RATE_LIMITED as i64),
            c("SWIMBLE_TOO_LARGE", SWIMBLE_TOO_LARGE as i64),
            c("SWIMBLE_INTERNAL", SWIMBLE_INTERNAL as i64),
            c("SWIMBLE_CAP_UI", SWIMBLE_CAP_UI as i64),
            c("SWIMBLE_CAP_STORAGE", SWIMBLE_CAP_STORAGE as i64),
            c("SWIMBLE_CAP_SECRETS", SWIMBLE_CAP_SECRETS as i64),
            c("SWIMBLE_CAP_NOTIFY", SWIMBLE_CAP_NOTIFY as i64),
            c("SWIMBLE_CAP_PROMPTS", SWIMBLE_CAP_PROMPTS as i64),
            c(
                "SWIMBLE_CAP_NET_PLUGIN_DATA",
                SWIMBLE_CAP_NET_PLUGIN_DATA as i64,
            ),
            c("SWIMBLE_CAP_CHAT_READ", SWIMBLE_CAP_CHAT_READ as i64),
            c("SWIMBLE_CAP_CHAT_WRITE", SWIMBLE_CAP_CHAT_WRITE as i64),
            c("SWIMBLE_CAP_CHAT_FILTER", SWIMBLE_CAP_CHAT_FILTER as i64),
            c(
                "SWIMBLE_CAP_SERVER_ACTIONS",
                SWIMBLE_CAP_SERVER_ACTIONS as i64,
            ),
            c("SWIMBLE_CAP_SHORTCUTS", SWIMBLE_CAP_SHORTCUTS as i64),
            c("SWIMBLE_CAP_OVERLAY", SWIMBLE_CAP_OVERLAY as i64),
            c("SWIMBLE_CAP_VIDEO", SWIMBLE_CAP_VIDEO as i64),
            c(
                "SWIMBLE_CAP_CAPTURE_SCREEN",
                SWIMBLE_CAP_CAPTURE_SCREEN as i64,
            ),
            c(
                "SWIMBLE_CAP_CAPTURE_CAMERA",
                SWIMBLE_CAP_CAPTURE_CAMERA as i64,
            ),
            c(
                "SWIMBLE_CAP_CAPTURE_AUDIO",
                SWIMBLE_CAP_CAPTURE_AUDIO as i64,
            ),
            c("SWIMBLE_CAP_AUDIO_SOURCE", SWIMBLE_CAP_AUDIO_SOURCE as i64),
            c(
                "SWIMBLE_CAP_AUDIO_TRANSMIT",
                SWIMBLE_CAP_AUDIO_TRANSMIT as i64,
            ),
            c(
                "SWIMBLE_CAP_MULTI_CONNECTION",
                SWIMBLE_CAP_MULTI_CONNECTION as i64,
            ),
            c("SWIMBLE_CAP_OPEN_URL", SWIMBLE_CAP_OPEN_URL as i64),
            c("SWIMBLE_CAP_ALL_V1", SWIMBLE_CAP_ALL_V1 as i64),
            c("SWIMBLE_LOG_ERROR", SWIMBLE_LOG_ERROR as i64),
            c("SWIMBLE_LOG_WARN", SWIMBLE_LOG_WARN as i64),
            c("SWIMBLE_LOG_INFO", SWIMBLE_LOG_INFO as i64),
            c("SWIMBLE_LOG_DEBUG", SWIMBLE_LOG_DEBUG as i64),
            c("SWIMBLE_EV_UI", SWIMBLE_EV_UI as i64),
            c("SWIMBLE_EV_PROMPT_RESULT", SWIMBLE_EV_PROMPT_RESULT as i64),
            c(
                "SWIMBLE_EV_SURFACE_VISIBILITY",
                SWIMBLE_EV_SURFACE_VISIBILITY as i64,
            ),
            c(
                "SWIMBLE_EV_FOCUSED_CONNECTION",
                SWIMBLE_EV_FOCUSED_CONNECTION as i64,
            ),
            c(
                "SWIMBLE_EV_BINDING_CHANGED",
                SWIMBLE_EV_BINDING_CHANGED as i64,
            ),
            c(
                "SWIMBLE_EV_CAPTURE_STARTED",
                SWIMBLE_EV_CAPTURE_STARTED as i64,
            ),
            c("SWIMBLE_EV_CAPTURE_ENDED", SWIMBLE_EV_CAPTURE_ENDED as i64),
            c("SWIMBLE_EV_PERMISSION", SWIMBLE_EV_PERMISSION as i64),
            c(
                "SWIMBLE_EV_SETTINGS_CHANGED",
                SWIMBLE_EV_SETTINGS_CHANGED as i64,
            ),
            c("SWIMBLE_EV_TEXT_MESSAGE", SWIMBLE_EV_TEXT_MESSAGE as i64),
            c("SWIMBLE_EV_CHAT_COMMAND", SWIMBLE_EV_CHAT_COMMAND as i64),
            c("SWIMBLE_EV_SHORTCUT", SWIMBLE_EV_SHORTCUT as i64),
            c("SWIMBLE_EV_TIMER", SWIMBLE_EV_TIMER as i64),
            c("SWIMBLE_EV_USER_STATE", SWIMBLE_EV_USER_STATE as i64),
            c("SWIMBLE_EV_CHANNEL_STATE", SWIMBLE_EV_CHANNEL_STATE as i64),
            c("SWIMBLE_EV_TRANSMISSION", SWIMBLE_EV_TRANSMISSION as i64),
            c("SWIMBLE_EV_APP_STATE", SWIMBLE_EV_APP_STATE as i64),
            c(
                "SWIMBLE_EV_CONNECTION_STATE",
                SWIMBLE_EV_CONNECTION_STATE as i64,
            ),
            c(
                "SWIMBLE_EV_SERVER_ACTION_RESULT",
                SWIMBLE_EV_SERVER_ACTION_RESULT as i64,
            ),
            c("SWIMBLE_CONN_CONNECTED", SWIMBLE_CONN_CONNECTED as i64),
            c(
                "SWIMBLE_CONN_SYNCHRONIZED",
                SWIMBLE_CONN_SYNCHRONIZED as i64,
            ),
            c(
                "SWIMBLE_CONN_DISCONNECTED",
                SWIMBLE_CONN_DISCONNECTED as i64,
            ),
            c("SWIMBLE_TEXTF_INCOMING", SWIMBLE_TEXTF_INCOMING as i64),
            c("SWIMBLE_TEXTF_OUTGOING", SWIMBLE_TEXTF_OUTGOING as i64),
            c("SWIMBLE_TEXTF_FILTER", SWIMBLE_TEXTF_FILTER as i64),
            c(
                "SWIMBLE_SERVICE_CORE_VERSION",
                SWIMBLE_SERVICE_CORE_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_CONNECTIONS_VERSION",
                SWIMBLE_SERVICE_CONNECTIONS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_NET_VERSION",
                SWIMBLE_SERVICE_NET_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_UI_VERSION",
                SWIMBLE_SERVICE_UI_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_SETTINGS_VERSION",
                SWIMBLE_SERVICE_SETTINGS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_PROMPTS_VERSION",
                SWIMBLE_SERVICE_PROMPTS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_NOTIFY_VERSION",
                SWIMBLE_SERVICE_NOTIFY_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_STORAGE_VERSION",
                SWIMBLE_SERVICE_STORAGE_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_PERMISSIONS_VERSION",
                SWIMBLE_SERVICE_PERMISSIONS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_CHAT_VERSION",
                SWIMBLE_SERVICE_CHAT_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION",
                SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_SHORTCUTS_VERSION",
                SWIMBLE_SERVICE_SHORTCUTS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_TIMERS_VERSION",
                SWIMBLE_SERVICE_TIMERS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_OVERLAY_VERSION",
                SWIMBLE_SERVICE_OVERLAY_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_VIDEO_VERSION",
                SWIMBLE_SERVICE_VIDEO_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_CAPTURE_VERSION",
                SWIMBLE_SERVICE_CAPTURE_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_AUDIO_VERSION",
                SWIMBLE_SERVICE_AUDIO_VERSION as i64,
            ),
            c("SWIMBLE_PLUGIN_DATA_MAX", SWIMBLE_PLUGIN_DATA_MAX as i64),
            c(
                "SWIMBLE_PLUGIN_DATA_ID_MAX",
                SWIMBLE_PLUGIN_DATA_ID_MAX as i64,
            ),
            c("SWIMBLE_STORAGE_KEY_MAX", SWIMBLE_STORAGE_KEY_MAX as i64),
            c(
                "SWIMBLE_STORAGE_VALUE_MAX",
                SWIMBLE_STORAGE_VALUE_MAX as i64,
            ),
            c("SWIMBLE_FILTER_PASS", SWIMBLE_FILTER_PASS as i64),
            c("SWIMBLE_FILTER_REPLACE", SWIMBLE_FILTER_REPLACE as i64),
            c("SWIMBLE_FILTER_DROP", SWIMBLE_FILTER_DROP as i64),
            c("SWIMBLE_FRAME_KEY", SWIMBLE_FRAME_KEY as i64),
            c("SWIMBLE_FRAME_MIRRORED", SWIMBLE_FRAME_MIRRORED as i64),
        ]
    }

    /// Every string constant of the header.
    fn string_constants() -> Vec<(&'static str, &'static str)> {
        vec![
            ("SWIMBLE_SERVICE_CORE", SWIMBLE_SERVICE_CORE),
            ("SWIMBLE_SERVICE_CONNECTIONS", SWIMBLE_SERVICE_CONNECTIONS),
            ("SWIMBLE_SERVICE_NET", SWIMBLE_SERVICE_NET),
            ("SWIMBLE_SERVICE_UI", SWIMBLE_SERVICE_UI),
            ("SWIMBLE_SERVICE_SETTINGS", SWIMBLE_SERVICE_SETTINGS),
            ("SWIMBLE_SERVICE_PROMPTS", SWIMBLE_SERVICE_PROMPTS),
            ("SWIMBLE_SERVICE_NOTIFY", SWIMBLE_SERVICE_NOTIFY),
            ("SWIMBLE_SERVICE_STORAGE", SWIMBLE_SERVICE_STORAGE),
            ("SWIMBLE_SERVICE_PERMISSIONS", SWIMBLE_SERVICE_PERMISSIONS),
            ("SWIMBLE_SERVICE_CHAT", SWIMBLE_SERVICE_CHAT),
            (
                "SWIMBLE_SERVICE_SERVER_ACTIONS",
                SWIMBLE_SERVICE_SERVER_ACTIONS,
            ),
            ("SWIMBLE_SERVICE_SHORTCUTS", SWIMBLE_SERVICE_SHORTCUTS),
            ("SWIMBLE_SERVICE_TIMERS", SWIMBLE_SERVICE_TIMERS),
            ("SWIMBLE_SERVICE_OVERLAY", SWIMBLE_SERVICE_OVERLAY),
            ("SWIMBLE_SERVICE_VIDEO", SWIMBLE_SERVICE_VIDEO),
            ("SWIMBLE_SERVICE_CAPTURE", SWIMBLE_SERVICE_CAPTURE),
            ("SWIMBLE_SERVICE_AUDIO", SWIMBLE_SERVICE_AUDIO),
        ]
    }

    #[test]
    fn swimble_abi_layout_matches_c_header() {
        let mut expected = rust_layout();
        expected.extend(constants());
        compare_layout_with_strings(
            "swimble_abi_layout.c",
            &["include"],
            &expected,
            &string_constants(),
        );
    }

    macro_rules! signatures {
        ($out:ident; $($ty:ident { $($field:ident),* $(,)? })*) => {
            $( $( $out.push((
                format!("{}.{}", stringify!($ty), stringify!($field)),
                field_type_name(|t: &$ty| &t.$field),
            )); )* )*
        };
    }

    /// Parameter/return types of every function pointer and export must match
    /// the header exactly (sizes alone cannot catch e.g. f32 vs f64).
    #[test]
    fn swimble_signatures_match_c_header() {
        use crate::plugin_host::testing::c_layout::{
            c_signatures, compare_signatures, field_type_name,
        };
        let Some(c) = c_signatures("swimble_abi_layout.c", &["include"]) else {
            return;
        };
        let mut v: Vec<(String, &'static str)> = Vec::new();
        signatures!(v;
            SwimbleHostV1 { get_service, release, log }
            SwimblePluginV1 { on_host_event, on_detach }
            SwimbleCoreV1 { get_info, open_url }
            SwimbleConnectionsV1 { get_bound, get_focused, list, title, request_bind, get_user, get_channel }
            SwimbleNetV1 { send_plugin_data, rate_budget }
            SwimbleUiV1 { set_tree, patch_tree, clear_tree, open_window, close_window }
            SwimbleSettingsV1 { register_schema, get, set, get_secret, set_secret }
            SwimblePromptsV1 { show, cancel }
            SwimbleNotifyV1 { post, withdraw }
            SwimbleStorageV1 { kv_get, kv_set, kv_delete, kv_list }
            SwimblePermissionsV1 { query, request }
            SwimbleChatV1 { send_message, register_command, unregister_command, set_incoming_filter, set_outgoing_filter, resolve_filter, post_card }
            SwimbleServerActionsV1 { perform }
            SwimbleShortcutsV1 { declare, get_bindings }
            SwimbleTimersV1 { start, cancel }
            SwimbleOverlayV1 { set_contribution, clear_contribution }
            SwimbleVideoV1 { create_surface, push_pixel_buffer, push_i420, update_surface, end_surface }
            SwimbleCaptureSinkV1 { on_video_frame, on_audio, on_ended }
            SwimbleCaptureV1 { start, stop, list_devices, declare_capture_active }
            SwimbleAudioV1 { create_source, push, destroy_source }
        );
        v.push((
            "fn swimble_plugin_abi_version".into(),
            std::any::type_name::<SwimblePluginAbiVersionFn>(),
        ));
        v.push((
            "fn swimble_plugin_attach".into(),
            std::any::type_name::<SwimblePluginAttachFn>(),
        ));
        let structs = [
            "SwimbleHostV1",
            "SwimblePluginV1",
            "SwimbleCoreV1",
            "SwimbleConnectionsV1",
            "SwimbleNetV1",
            "SwimbleUiV1",
            "SwimbleSettingsV1",
            "SwimblePromptsV1",
            "SwimbleNotifyV1",
            "SwimbleStorageV1",
            "SwimblePermissionsV1",
            "SwimbleChatV1",
            "SwimbleServerActionsV1",
            "SwimbleShortcutsV1",
            "SwimbleTimersV1",
            "SwimbleOverlayV1",
            "SwimbleVideoV1",
            "SwimbleCaptureSinkV1",
            "SwimbleCaptureV1",
            "SwimbleAudioV1",
        ];
        compare_signatures(&c, &structs, &v);
    }

    #[test]
    fn header_idioms_compile_as_c_and_cxx() {
        use crate::plugin_host::testing::c_layout::compile_check;
        let fx = "swimble_header_usage.c";
        compile_check(
            fx,
            &["include"],
            false,
            &["-x", "c", "-std=c11", "-pedantic"],
        );
        compile_check(fx, &["include"], false, &["-x", "c", "-std=gnu11"]);
        compile_check(
            fx,
            &["include"],
            true,
            &["-x", "c++", "-std=c++17", "-pedantic"],
        );
    }

    #[test]
    fn capability_names_roundtrip() {
        let caps = SWIMBLE_CAP_UI | SWIMBLE_CAP_VIDEO | SWIMBLE_CAP_OPEN_URL;
        let names = caps_to_names(caps);
        assert_eq!(names, vec!["ui", "video", "open_url"]);
        assert_eq!(names_to_caps(&names), caps);
        assert_eq!(names_to_caps(&["bogus"]), 0);
        let all: u64 = CAPABILITY_NAMES.iter().map(|(b, _)| b).sum();
        assert_eq!(all, SWIMBLE_CAP_ALL_V1);
    }

    #[test]
    fn swimble_str_views() {
        let s = SwimbleStr::new("héllo");
        assert_eq!(unsafe { s.as_str() }, Some("héllo"));
        assert_eq!(unsafe { SwimbleStr::EMPTY.as_str() }, Some(""));
        let bad = SwimbleStr {
            ptr: std::ptr::null(),
            len: 3,
        };
        assert!(unsafe { bad.as_bytes() }.is_none());
    }
}
