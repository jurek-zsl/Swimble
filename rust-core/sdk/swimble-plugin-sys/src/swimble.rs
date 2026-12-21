//! `#[repr(C)]` mirrors of `include/swimble_plugin.h` (Swimble Extension ABI v1).
//!
//! Copied from the Swimble host (`rust-core/src/plugin_host/ext/abi.rs`). It
//! must stay byte-for-byte compatible with the C header; `tests/layout.rs`
//! compiles `rust-core/tests/fixtures/swimble_abi_layout.c` against the header
//! and compares every `sizeof`/`offsetof`/constant with the Rust values.
//!
//! Every function pointer is an `Option<unsafe extern "C" fn ..>` so a NULL
//! coming from a plugin is representable; host-built tables always use `Some`.
//! The first parameter of every host/service function (`host: *const c_void`) is
//! the `SwimbleHostV1` pointer handed to `swimble_plugin_attach` (never a copy).

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};

/// The Mumble typedefs the header redeclares (identical to `MumblePlugin.h`).
pub use crate::mumble::{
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
