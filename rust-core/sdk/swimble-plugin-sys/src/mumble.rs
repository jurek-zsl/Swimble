//! Hand-written `#[repr(C)]` mirrors of Mumble's `MumblePlugin.h` (plugin API 1.2).
//!
//! Copied from the Swimble host (`rust-core/src/plugin_host/mumble_ffi.rs`)
//! and layout-tested against the same header (`tests/layout.rs`), so plugin
//! and host agree byte for byte.
//!
//! * Enums are `i32` constants in modules named after the C enum, because C
//!   enums are `int`-sized and plugins may pass values Rust enums cannot hold.
//! * [`MumbleAPI_v_1_0_x`] and [`MumbleAPI_v_1_2_x`] keep every field in exact
//!   header order with the header's (camelCase) names. The header generates the
//!   v1.0 struct when compiled with `MUMBLE_PLUGIN_API_MINOR_MACRO 0`; the only
//!   difference is that v1.0 `playSample` has no `volume` parameter (as in
//!   upstream Mumble's `MumbleAPI_v_1_0_x`).
//! * `*Fn` aliases describe every function a plugin may export.
//!
//! The layout test compiles `rust-core/tests/fixtures/ffi_layout.c` against
//! the header and compares sizes, offsets, constants and (with clang)
//! function signatures with these definitions.

#![allow(non_camel_case_types, non_snake_case)]

use std::ffi::{c_char, c_void};

pub type mumble_plugin_id_t = u32;
pub type mumble_connection_t = i32;
pub type mumble_userid_t = u32;
pub type mumble_channelid_t = i32;
/// `enum Mumble_ErrorCode` (int-sized).
pub type mumble_error_t = i32;
/// `enum Mumble_TalkingState`.
pub type mumble_talking_state_t = i32;
/// `enum Mumble_TransmissionMode`.
pub type mumble_transmission_mode_t = i32;
/// `enum Mumble_SettingsKey`.
pub type mumble_settings_key_t = i32;
/// `enum Mumble_KeyCode`.
pub type mumble_keycode_t = i32;

/// `struct MumbleVersion`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MumbleVersion {
    pub major: i32,
    pub minor: i32,
    pub patch: i32,
}

impl MumbleVersion {
    pub const fn new(major: i32, minor: i32, patch: i32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

/// `typedef struct MumbleVersion mumble_version_t`.
pub type mumble_version_t = MumbleVersion;

/// Version Swimble reports as "Mumble version" in `setMumbleInfo` (informational).
pub const HOST_MUMBLE_VERSION: MumbleVersion = MumbleVersion::new(1, 5, 0);
/// Highest plugin API version Swimble implements.
pub const HOST_API_VERSION: MumbleVersion = MumbleVersion::new(1, 2, 0);
/// Minimum API version Swimble expects plugins to use.
pub const MINIMUM_EXPECTED_API_VERSION: MumbleVersion = MumbleVersion::new(1, 0, 0);
/// `MUMBLE_VERSION_UNKNOWN`.
pub const MUMBLE_VERSION_UNKNOWN: MumbleVersion = MumbleVersion::new(0, 0, 0);

/// `struct MumbleStringWrapper`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MumbleStringWrapper {
    pub data: *const c_char,
    pub size: usize,
    pub needsReleasing: bool,
}

/// `enum Mumble_ErrorCode`.
pub mod ErrorCode {
    pub const INTERNAL_ERROR: i32 = -2;
    pub const GENERIC_ERROR: i32 = -1;
    pub const OK: i32 = 0;
    pub const POINTER_NOT_FOUND: i32 = 1;
    pub const NO_ACTIVE_CONNECTION: i32 = 2;
    pub const USER_NOT_FOUND: i32 = 3;
    pub const CHANNEL_NOT_FOUND: i32 = 4;
    pub const CONNECTION_NOT_FOUND: i32 = 5;
    pub const UNKNOWN_TRANSMISSION_MODE: i32 = 6;
    pub const AUDIO_NOT_AVAILABLE: i32 = 7;
    pub const INVALID_SAMPLE: i32 = 8;
    pub const INVALID_PLUGIN_ID: i32 = 9;
    pub const INVALID_MUTE_TARGET: i32 = 10;
    pub const CONNECTION_UNSYNCHRONIZED: i32 = 11;
    pub const INVALID_API_VERSION: i32 = 12;
    pub const UNSYNCHRONIZED_BLOB: i32 = 13;
    pub const UNKNOWN_SETTINGS_KEY: i32 = 14;
    pub const WRONG_SETTINGS_TYPE: i32 = 15;
    pub const SETTING_WAS_REMOVED: i32 = 16;
    pub const DATA_TOO_BIG: i32 = 17;
    pub const DATA_ID_TOO_LONG: i32 = 18;
    pub const API_REQUEST_TIMEOUT: i32 = 19;
    pub const OPERATION_UNSUPPORTED_BY_SERVER: i32 = 20;
}

/// `enum Mumble_TalkingState`.
pub mod TalkingState {
    pub const INVALID: i32 = -1;
    pub const PASSIVE: i32 = 0;
    pub const TALKING: i32 = 1;
    pub const WHISPERING: i32 = 2;
    pub const SHOUTING: i32 = 3;
    pub const TALKING_MUTED: i32 = 4;
}

/// `enum Mumble_TransmissionMode` (the misspelling `CONTINOUS` is upstream's).
pub mod TransmissionMode {
    pub const CONTINOUS: i32 = 0;
    pub const VOICE_ACTIVATION: i32 = 1;
    pub const PUSH_TO_TALK: i32 = 2;
}

/// `enum Mumble_SettingsKey`.
pub mod SettingsKey {
    pub const INVALID: i32 = -1;
    pub const AUDIO_INPUT_VOICE_HOLD: i32 = 0;
    pub const AUDIO_INPUT_VAD_SILENCE_THRESHOLD: i32 = 1;
    pub const AUDIO_INPUT_VAD_SPEECH_THRESHOLD: i32 = 2;
    pub const AUDIO_OUTPUT_PA_MINIMUM_DISTANCE: i32 = 3;
    pub const AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE: i32 = 4;
    pub const AUDIO_OUTPUT_PA_BLOOM: i32 = 5;
    pub const AUDIO_OUTPUT_PA_MINIMUM_VOLUME: i32 = 6;
}

/// `enum Mumble_PositionalDataErrorCode`.
pub mod PositionalDataErrorCode {
    pub const OK: u8 = 0;
    pub const ERROR_TEMP: u8 = 1;
    pub const ERROR_PERM: u8 = 2;
}

/// `enum Mumble_PluginFeature`.
pub mod Feature {
    pub const NONE: u32 = 0;
    pub const POSITIONAL: u32 = 1 << 0;
    pub const AUDIO: u32 = 1 << 1;
}

/// `enum Mumble_KeyCode` (complete). Printable ASCII keys use their upper-case
/// ASCII value.
pub mod KeyCode {
    pub const INVALID: i32 = -1;
    pub const NULL: i32 = 0;
    pub const END: i32 = 1;
    pub const LEFT: i32 = 2;
    pub const RIGHT: i32 = 4;
    pub const UP: i32 = 5;
    pub const DOWN: i32 = 6;
    pub const DELETE: i32 = 7;
    pub const BACKSPACE: i32 = 8;
    pub const TAB: i32 = 9;
    pub const ENTER: i32 = 10;
    pub const ESCAPE: i32 = 27;
    pub const PAGE_UP: i32 = 11;
    pub const PAGE_DOWN: i32 = 12;
    pub const SHIFT: i32 = 13;
    pub const CONTROL: i32 = 14;
    pub const META: i32 = 15;
    pub const ALT: i32 = 16;
    pub const ALT_GR: i32 = 17;
    pub const CAPSLOCK: i32 = 18;
    pub const NUMLOCK: i32 = 19;
    pub const SUPER: i32 = 20;
    pub const HOME: i32 = 21;
    pub const PRINT: i32 = 22;
    pub const SCROLLLOCK: i32 = 23;
    pub const SPACE: i32 = b' ' as i32;
    pub const EXCLAMATION_MARK: i32 = b'!' as i32;
    pub const DOUBLE_QUOTE: i32 = b'"' as i32;
    pub const HASHTAG: i32 = b'#' as i32;
    pub const DOLLAR: i32 = b'$' as i32;
    pub const PERCENT: i32 = b'%' as i32;
    pub const AMPERSAND: i32 = b'&' as i32;
    pub const SINGLE_QUOTE: i32 = b'\'' as i32;
    pub const OPEN_PARENTHESIS: i32 = b'(' as i32;
    pub const CLOSE_PARENTHESIS: i32 = b')' as i32;
    pub const ASTERISK: i32 = b'*' as i32;
    pub const PLUS: i32 = b'+' as i32;
    pub const COMMA: i32 = b',' as i32;
    pub const MINUS: i32 = b'-' as i32;
    pub const PERIOD: i32 = b'.' as i32;
    pub const SLASH: i32 = b'/' as i32;
    pub const KC_0: i32 = b'0' as i32;
    pub const KC_1: i32 = b'1' as i32;
    pub const KC_2: i32 = b'2' as i32;
    pub const KC_3: i32 = b'3' as i32;
    pub const KC_4: i32 = b'4' as i32;
    pub const KC_5: i32 = b'5' as i32;
    pub const KC_6: i32 = b'6' as i32;
    pub const KC_7: i32 = b'7' as i32;
    pub const KC_8: i32 = b'8' as i32;
    pub const KC_9: i32 = b'9' as i32;
    pub const COLON: i32 = b':' as i32;
    pub const SEMICOLON: i32 = b';' as i32;
    pub const LESS_THAN: i32 = b'<' as i32;
    pub const EQUALS: i32 = b'=' as i32;
    pub const GREATER_THAN: i32 = b'>' as i32;
    pub const QUESTION_MARK: i32 = b'?' as i32;
    pub const AT_SYMBOL: i32 = b'@' as i32;
    pub const A: i32 = b'A' as i32;
    pub const B: i32 = b'B' as i32;
    pub const C: i32 = b'C' as i32;
    pub const D: i32 = b'D' as i32;
    pub const E: i32 = b'E' as i32;
    pub const F: i32 = b'F' as i32;
    pub const G: i32 = b'G' as i32;
    pub const H: i32 = b'H' as i32;
    pub const I: i32 = b'I' as i32;
    pub const J: i32 = b'J' as i32;
    pub const K: i32 = b'K' as i32;
    pub const L: i32 = b'L' as i32;
    pub const M: i32 = b'M' as i32;
    pub const N: i32 = b'N' as i32;
    pub const O: i32 = b'O' as i32;
    pub const P: i32 = b'P' as i32;
    pub const Q: i32 = b'Q' as i32;
    pub const R: i32 = b'R' as i32;
    pub const S: i32 = b'S' as i32;
    pub const T: i32 = b'T' as i32;
    pub const U: i32 = b'U' as i32;
    pub const V: i32 = b'V' as i32;
    pub const W: i32 = b'W' as i32;
    pub const X: i32 = b'X' as i32;
    pub const Y: i32 = b'Y' as i32;
    pub const Z: i32 = b'Z' as i32;
    pub const OPEN_BRACKET: i32 = b'[' as i32;
    pub const BACKSLASH: i32 = b'\\' as i32;
    pub const CLOSE_BRACKET: i32 = b']' as i32;
    pub const CIRCUMFLEX: i32 = b'^' as i32;
    pub const UNDERSCORE: i32 = b'_' as i32;
    /// Upstream spells it `MUMBLE_KC_GRAVE_AKCENT`.
    pub const GRAVE_AKCENT: i32 = b'`' as i32;
    pub const OPEN_BRACE: i32 = b'{' as i32;
    pub const VERTICAL_BAR: i32 = b'|' as i32;
    pub const CLOSE_BRACE: i32 = b'}' as i32;
    pub const TILDE: i32 = b'~' as i32;
    pub const DEGREE_SIGN: i32 = 176;
    pub const F1: i32 = 256;
    pub const F2: i32 = 257;
    pub const F3: i32 = 258;
    pub const F4: i32 = 259;
    pub const F5: i32 = 260;
    pub const F6: i32 = 261;
    pub const F7: i32 = 262;
    pub const F8: i32 = 263;
    pub const F9: i32 = 264;
    pub const F10: i32 = 265;
    pub const F11: i32 = 266;
    pub const F12: i32 = 267;
    pub const F13: i32 = 268;
    pub const F14: i32 = 269;
    pub const F15: i32 = 270;
    pub const F16: i32 = 271;
    pub const F17: i32 = 272;
    pub const F18: i32 = 273;
    pub const F19: i32 = 274;
}

type Id = mumble_plugin_id_t;
type Conn = mumble_connection_t;
type Err = mumble_error_t;

/// Declares an API struct; `$play` is the `playSample` signature.
macro_rules! mumble_api_struct {
    ($(#[$m:meta])* $name:ident, $play:ty) => {
        $(#[$m])*
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct $name {
            pub freeMemory: unsafe extern "C" fn(Id, *const c_void) -> Err,
            pub getActiveServerConnection: unsafe extern "C" fn(Id, *mut Conn) -> Err,
            pub isConnectionSynchronized: unsafe extern "C" fn(Id, Conn, *mut bool) -> Err,
            pub getLocalUserID: unsafe extern "C" fn(Id, Conn, *mut mumble_userid_t) -> Err,
            pub getUserName: unsafe extern "C" fn(Id, Conn, mumble_userid_t, *mut *const c_char) -> Err,
            pub getChannelName: unsafe extern "C" fn(Id, Conn, mumble_channelid_t, *mut *const c_char) -> Err,
            pub getAllUsers: unsafe extern "C" fn(Id, Conn, *mut *mut mumble_userid_t, *mut usize) -> Err,
            pub getAllChannels: unsafe extern "C" fn(Id, Conn, *mut *mut mumble_channelid_t, *mut usize) -> Err,
            pub getChannelOfUser: unsafe extern "C" fn(Id, Conn, mumble_userid_t, *mut mumble_channelid_t) -> Err,
            pub getUsersInChannel:
                unsafe extern "C" fn(Id, Conn, mumble_channelid_t, *mut *mut mumble_userid_t, *mut usize) -> Err,
            pub getLocalUserTransmissionMode: unsafe extern "C" fn(Id, *mut mumble_transmission_mode_t) -> Err,
            pub isUserLocallyMuted: unsafe extern "C" fn(Id, Conn, mumble_userid_t, *mut bool) -> Err,
            pub isLocalUserMuted: unsafe extern "C" fn(Id, *mut bool) -> Err,
            pub isLocalUserDeafened: unsafe extern "C" fn(Id, *mut bool) -> Err,
            pub getUserHash: unsafe extern "C" fn(Id, Conn, mumble_userid_t, *mut *const c_char) -> Err,
            pub getServerHash: unsafe extern "C" fn(Id, Conn, *mut *const c_char) -> Err,
            pub getUserComment: unsafe extern "C" fn(Id, Conn, mumble_userid_t, *mut *const c_char) -> Err,
            pub getChannelDescription:
                unsafe extern "C" fn(Id, Conn, mumble_channelid_t, *mut *const c_char) -> Err,
            pub requestLocalUserTransmissionMode: unsafe extern "C" fn(Id, mumble_transmission_mode_t) -> Err,
            pub requestUserMove:
                unsafe extern "C" fn(Id, Conn, mumble_userid_t, mumble_channelid_t, *const c_char) -> Err,
            /// Upstream spells it "Ovewrite".
            pub requestMicrophoneActivationOvewrite: unsafe extern "C" fn(Id, bool) -> Err,
            pub requestLocalMute: unsafe extern "C" fn(Id, Conn, mumble_userid_t, bool) -> Err,
            pub requestLocalUserMute: unsafe extern "C" fn(Id, bool) -> Err,
            pub requestLocalUserDeaf: unsafe extern "C" fn(Id, bool) -> Err,
            pub requestSetLocalUserComment: unsafe extern "C" fn(Id, Conn, *const c_char) -> Err,
            pub findUserByName: unsafe extern "C" fn(Id, Conn, *const c_char, *mut mumble_userid_t) -> Err,
            pub findChannelByName: unsafe extern "C" fn(Id, Conn, *const c_char, *mut mumble_channelid_t) -> Err,
            pub getMumbleSetting_bool: unsafe extern "C" fn(Id, mumble_settings_key_t, *mut bool) -> Err,
            pub getMumbleSetting_int: unsafe extern "C" fn(Id, mumble_settings_key_t, *mut i64) -> Err,
            pub getMumbleSetting_double: unsafe extern "C" fn(Id, mumble_settings_key_t, *mut f64) -> Err,
            pub getMumbleSetting_string:
                unsafe extern "C" fn(Id, mumble_settings_key_t, *mut *const c_char) -> Err,
            pub setMumbleSetting_bool: unsafe extern "C" fn(Id, mumble_settings_key_t, bool) -> Err,
            pub setMumbleSetting_int: unsafe extern "C" fn(Id, mumble_settings_key_t, i64) -> Err,
            pub setMumbleSetting_double: unsafe extern "C" fn(Id, mumble_settings_key_t, f64) -> Err,
            pub setMumbleSetting_string: unsafe extern "C" fn(Id, mumble_settings_key_t, *const c_char) -> Err,
            pub sendData: unsafe extern "C" fn(
                Id,
                Conn,
                *const mumble_userid_t,
                usize,
                *const u8,
                usize,
                *const c_char,
            ) -> Err,
            pub log: unsafe extern "C" fn(Id, *const c_char) -> Err,
            pub playSample: $play,
        }
    };
}

/// `playSample` in API 1.0: `(callerID, samplePath)`.
pub type PlaySampleV10Fn = unsafe extern "C" fn(Id, *const c_char) -> Err;
/// `playSample` in API 1.2: `(callerID, samplePath, volume)`.
pub type PlaySampleV12Fn = unsafe extern "C" fn(Id, *const c_char, f32) -> Err;

mumble_api_struct!(
    /// `struct MumbleAPI_v_1_0_x` — the API table for plugins requesting [1.0, 1.2).
    MumbleAPI_v_1_0_x,
    PlaySampleV10Fn
);
mumble_api_struct!(
    /// `struct MumbleAPI_v_1_2_x` — the API table for plugins requesting [1.2, 1.3).
    MumbleAPI_v_1_2_x,
    PlaySampleV12Fn
);

/// Number of function pointers in either API struct.
pub const API_FUNCTION_COUNT: usize = 38;

// ---------------------------------------------------------------------------
// Plugin exports
// ---------------------------------------------------------------------------

pub type MumbleInitFn = unsafe extern "C" fn(mumble_plugin_id_t) -> mumble_error_t;
pub type MumbleShutdownFn = unsafe extern "C" fn();
pub type MumbleGetNameFn = unsafe extern "C" fn() -> MumbleStringWrapper;
pub type MumbleGetApiVersionFn = unsafe extern "C" fn() -> MumbleVersion;
pub type MumbleRegisterApiFunctionsFn = unsafe extern "C" fn(*mut c_void);
pub type MumbleReleaseResourceFn = unsafe extern "C" fn(*const c_void);
pub type MumbleSetMumbleInfoFn = unsafe extern "C" fn(MumbleVersion, MumbleVersion, MumbleVersion);
pub type MumbleGetVersionFn = unsafe extern "C" fn() -> MumbleVersion;
pub type MumbleGetAuthorFn = unsafe extern "C" fn() -> MumbleStringWrapper;
pub type MumbleGetDescriptionFn = unsafe extern "C" fn() -> MumbleStringWrapper;
pub type MumbleGetFeaturesFn = unsafe extern "C" fn() -> u32;
pub type MumbleDeactivateFeaturesFn = unsafe extern "C" fn(u32) -> u32;
pub type MumbleInitPositionalDataFn =
    unsafe extern "C" fn(*const *const c_char, *const u64, usize) -> u8;
pub type MumbleFetchPositionalDataFn = unsafe extern "C" fn(
    *mut f32,
    *mut f32,
    *mut f32,
    *mut f32,
    *mut f32,
    *mut f32,
    *mut *const c_char,
    *mut *const c_char,
) -> bool;
pub type MumbleShutdownPositionalDataFn = unsafe extern "C" fn();
pub type MumbleGetPositionalDataContextPrefixFn = unsafe extern "C" fn() -> MumbleStringWrapper;
pub type MumbleOnServerConnectedFn = unsafe extern "C" fn(mumble_connection_t);
pub type MumbleOnServerDisconnectedFn = unsafe extern "C" fn(mumble_connection_t);
pub type MumbleOnServerSynchronizedFn = unsafe extern "C" fn(mumble_connection_t);
pub type MumbleOnChannelEnteredFn = unsafe extern "C" fn(
    mumble_connection_t,
    mumble_userid_t,
    mumble_channelid_t,
    mumble_channelid_t,
);
pub type MumbleOnChannelExitedFn =
    unsafe extern "C" fn(mumble_connection_t, mumble_userid_t, mumble_channelid_t);
pub type MumbleOnUserTalkingStateChangedFn =
    unsafe extern "C" fn(mumble_connection_t, mumble_userid_t, mumble_talking_state_t);
pub type MumbleOnAudioInputFn = unsafe extern "C" fn(*mut i16, u32, u16, u32, bool) -> bool;
pub type MumbleOnAudioSourceFetchedFn =
    unsafe extern "C" fn(*mut f32, u32, u16, u32, bool, mumble_userid_t) -> bool;
pub type MumbleOnAudioOutputAboutToPlayFn = unsafe extern "C" fn(*mut f32, u32, u16, u32) -> bool;
pub type MumbleOnReceiveDataFn = unsafe extern "C" fn(
    mumble_connection_t,
    mumble_userid_t,
    *const u8,
    usize,
    *const c_char,
) -> bool;
pub type MumbleOnUserAddedFn = unsafe extern "C" fn(mumble_connection_t, mumble_userid_t);
pub type MumbleOnUserRemovedFn = unsafe extern "C" fn(mumble_connection_t, mumble_userid_t);
pub type MumbleOnChannelAddedFn = unsafe extern "C" fn(mumble_connection_t, mumble_channelid_t);
pub type MumbleOnChannelRemovedFn = unsafe extern "C" fn(mumble_connection_t, mumble_channelid_t);
pub type MumbleOnChannelRenamedFn = unsafe extern "C" fn(mumble_connection_t, mumble_channelid_t);
pub type MumbleOnKeyEventFn = unsafe extern "C" fn(u32, bool);
pub type MumbleHasUpdateFn = unsafe extern "C" fn() -> bool;
pub type MumbleGetUpdateDownloadUrlFn = unsafe extern "C" fn() -> MumbleStringWrapper;
/// `mumble_getPluginFunctionsVersion` (provided by the header's default implementation).
pub type MumbleGetPluginFunctionsVersionFn = unsafe extern "C" fn() -> MumbleVersion;

/// Symbol names of the six exports Mumble requires for a "modern" plugin.
pub const MANDATORY_EXPORTS: [&str; 6] = [
    "mumble_init",
    "mumble_shutdown",
    "mumble_getName",
    "mumble_getAPIVersion",
    "mumble_registerAPIFunctions",
    "mumble_releaseResource",
];
