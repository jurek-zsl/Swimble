//! The attached Swimble host (`SwimbleHostV1`) and capability bits.

use crate::error::{Error, Result};
use crate::sys;
use std::ffi::{c_void, CString};
use std::fmt;
use std::ops::{BitAnd, BitOr, BitOrAssign};

/// `SWIMBLE_CAP_*` bits a plugin requests in `attach` and the user grants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Caps(pub u64);

#[allow(missing_docs)]
impl Caps {
    pub const NONE: Caps = Caps(0);
    pub const UI: Caps = Caps(sys::SWIMBLE_CAP_UI);
    pub const STORAGE: Caps = Caps(sys::SWIMBLE_CAP_STORAGE);
    pub const SECRETS: Caps = Caps(sys::SWIMBLE_CAP_SECRETS);
    pub const NOTIFY: Caps = Caps(sys::SWIMBLE_CAP_NOTIFY);
    pub const PROMPTS: Caps = Caps(sys::SWIMBLE_CAP_PROMPTS);
    pub const NET_PLUGIN_DATA: Caps = Caps(sys::SWIMBLE_CAP_NET_PLUGIN_DATA);
    pub const CHAT_READ: Caps = Caps(sys::SWIMBLE_CAP_CHAT_READ);
    pub const CHAT_WRITE: Caps = Caps(sys::SWIMBLE_CAP_CHAT_WRITE);
    pub const CHAT_FILTER: Caps = Caps(sys::SWIMBLE_CAP_CHAT_FILTER);
    pub const SERVER_ACTIONS: Caps = Caps(sys::SWIMBLE_CAP_SERVER_ACTIONS);
    pub const SHORTCUTS: Caps = Caps(sys::SWIMBLE_CAP_SHORTCUTS);
    pub const OVERLAY: Caps = Caps(sys::SWIMBLE_CAP_OVERLAY);
    pub const VIDEO: Caps = Caps(sys::SWIMBLE_CAP_VIDEO);
    pub const CAPTURE_SCREEN: Caps = Caps(sys::SWIMBLE_CAP_CAPTURE_SCREEN);
    pub const CAPTURE_CAMERA: Caps = Caps(sys::SWIMBLE_CAP_CAPTURE_CAMERA);
    pub const CAPTURE_AUDIO: Caps = Caps(sys::SWIMBLE_CAP_CAPTURE_AUDIO);
    pub const AUDIO_SOURCE: Caps = Caps(sys::SWIMBLE_CAP_AUDIO_SOURCE);
    pub const AUDIO_TRANSMIT: Caps = Caps(sys::SWIMBLE_CAP_AUDIO_TRANSMIT);
    pub const MULTI_CONNECTION: Caps = Caps(sys::SWIMBLE_CAP_MULTI_CONNECTION);
    pub const OPEN_URL: Caps = Caps(sys::SWIMBLE_CAP_OPEN_URL);
    pub const ALL_V1: Caps = Caps(sys::SWIMBLE_CAP_ALL_V1);

    /// True when every bit of `other` is set.
    pub const fn contains(self, other: Caps) -> bool {
        self.0 & other.0 == other.0
    }

    /// Stable lower-case names (`"ui"`, `"chat_write"`, ...) as used in
    /// `manifest.xml` `<permission>` elements and permission events.
    pub fn names(self) -> Vec<&'static str> {
        CAP_NAMES
            .iter()
            .filter(|(bit, _)| self.0 & bit != 0)
            .map(|(_, n)| *n)
            .collect()
    }

    /// Bits for the given names (unknown names are ignored).
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Caps {
        Caps(names.iter().fold(0, |acc, n| {
            acc | CAP_NAMES
                .iter()
                .find(|(_, name)| *name == n.as_ref())
                .map_or(0, |(bit, _)| *bit)
        }))
    }
}

const CAP_NAMES: [(u64, &str); 20] = [
    (sys::SWIMBLE_CAP_UI, "ui"),
    (sys::SWIMBLE_CAP_STORAGE, "storage"),
    (sys::SWIMBLE_CAP_SECRETS, "secrets"),
    (sys::SWIMBLE_CAP_NOTIFY, "notify"),
    (sys::SWIMBLE_CAP_PROMPTS, "prompts"),
    (sys::SWIMBLE_CAP_NET_PLUGIN_DATA, "net_plugin_data"),
    (sys::SWIMBLE_CAP_CHAT_READ, "chat_read"),
    (sys::SWIMBLE_CAP_CHAT_WRITE, "chat_write"),
    (sys::SWIMBLE_CAP_CHAT_FILTER, "chat_filter"),
    (sys::SWIMBLE_CAP_SERVER_ACTIONS, "server_actions"),
    (sys::SWIMBLE_CAP_SHORTCUTS, "shortcuts"),
    (sys::SWIMBLE_CAP_OVERLAY, "overlay"),
    (sys::SWIMBLE_CAP_VIDEO, "video"),
    (sys::SWIMBLE_CAP_CAPTURE_SCREEN, "capture_screen"),
    (sys::SWIMBLE_CAP_CAPTURE_CAMERA, "capture_camera"),
    (sys::SWIMBLE_CAP_CAPTURE_AUDIO, "capture_audio"),
    (sys::SWIMBLE_CAP_AUDIO_SOURCE, "audio_source"),
    (sys::SWIMBLE_CAP_AUDIO_TRANSMIT, "audio_transmit"),
    (sys::SWIMBLE_CAP_MULTI_CONNECTION, "multi_connection"),
    (sys::SWIMBLE_CAP_OPEN_URL, "open_url"),
];

impl BitOr for Caps {
    type Output = Caps;
    fn bitor(self, rhs: Caps) -> Caps {
        Caps(self.0 | rhs.0)
    }
}

impl BitOrAssign for Caps {
    fn bitor_assign(&mut self, rhs: Caps) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Caps {
    type Output = Caps;
    fn bitand(self, rhs: Caps) -> Caps {
        Caps(self.0 & rhs.0)
    }
}

/// Level of a line written with [`Host::log`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

impl LogLevel {
    fn raw(self) -> i32 {
        match self {
            LogLevel::Error => sys::SWIMBLE_LOG_ERROR,
            LogLevel::Warn => sys::SWIMBLE_LOG_WARN,
            LogLevel::Info => sys::SWIMBLE_LOG_INFO,
            LogLevel::Debug => sys::SWIMBLE_LOG_DEBUG,
        }
    }
}

/// The Swimble host this plugin is attached to.
///
/// Only obtainable while attached ([`crate::Context::host`]). The underlying
/// table stays valid for the life of the process: after the plugin is
/// disabled every call returns [`Error::Detached`], so a `Host` kept on
/// another thread is always safe to use.
#[derive(Clone, Copy)]
pub struct Host {
    ptr: *const sys::SwimbleHostV1,
}

// SAFETY: the host table is immutable, lives forever, and every host function
// is documented as callable from any thread.
unsafe impl Send for Host {}
// SAFETY: see above.
unsafe impl Sync for Host {}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host")
            .field("plugin_id", &self.plugin_id())
            .field("host_version", &self.host_version())
            .finish()
    }
}

impl Host {
    /// # Safety
    /// `ptr` must be the non-NULL table passed to `swimble_plugin_attach`.
    pub(crate) unsafe fn from_raw(ptr: *const sys::SwimbleHostV1) -> Host {
        Host { ptr }
    }

    fn table(&self) -> &sys::SwimbleHostV1 {
        // SAFETY: valid for the life of the process (see type docs).
        unsafe { &*self.ptr }
    }

    /// The raw `const void *host` passed as first argument to every host and
    /// service function.
    pub fn raw(&self) -> sys::HostPtr {
        self.ptr.cast()
    }

    /// The Mumble plugin id this plugin received (or will receive) in
    /// `mumble_init`.
    pub fn plugin_id(&self) -> u32 {
        self.table().plugin_id
    }

    /// Swimble's version as `(major, minor, patch)`.
    pub fn host_version(&self) -> (u32, u32, u32) {
        let v = self.table().host_version;
        (v >> 16, (v >> 8) & 0xFF, v & 0xFF)
    }

    /// The extension ABI version the host implements (packed).
    pub fn abi(&self) -> u32 {
        self.table().abi
    }

    /// Capabilities granted at attach time (a snapshot; query
    /// [`crate::Permissions::query`] for the current grants).
    pub fn granted_caps_at_attach(&self) -> Caps {
        Caps(self.table().granted_caps)
    }

    /// Write a line to Swimble's plugin log (not to chat).
    pub fn log(&self, level: LogLevel, message: &str) {
        if let Some(f) = self.table().log {
            // SAFETY: host function with the documented signature; the
            // string is borrowed for the call.
            unsafe { f(self.raw(), level.raw(), sys::SwimbleStr::new(message)) }
        }
    }

    /// Look up a service vtable by name. Returns `(vtable, version)`.
    pub fn raw_service(&self, name: &str, min_version: u32) -> Result<(*const c_void, u32)> {
        let f = self.table().get_service.ok_or(Error::Unsupported)?;
        let name = CString::new(name).map_err(|_| Error::InvalidArg)?;
        let mut vt: *const c_void = std::ptr::null();
        let mut version = 0u32;
        // SAFETY: host function with the documented signature.
        Error::check(unsafe {
            f(
                self.raw(),
                name.as_ptr(),
                min_version,
                &mut vt,
                &mut version,
            )
        })?;
        if vt.is_null() {
            return Err(Error::NotFound);
        }
        Ok((vt, version))
    }

    /// Typed service lookup. `T` must be the vtable type of `name`.
    ///
    /// # Safety
    /// `T` must match the vtable layout of service `name`.
    pub(crate) unsafe fn service<T>(&self, name: &str, min_version: u32) -> Option<&'static T> {
        let (vt, _) = self.raw_service(name, min_version).ok()?;
        let vt = &*vt.cast::<T>();
        Some(vt)
    }

    /// Copy a host buffer out and hand it back with `release`.
    ///
    /// # Safety
    /// `buf` must be a buffer the host filled on `SWIMBLE_OK`.
    pub(crate) unsafe fn take_buf(&self, mut buf: sys::SwimbleBuf) -> Vec<u8> {
        let out = if buf.ptr.is_null() || buf.len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(buf.ptr, buf.len).to_vec()
        };
        if let Some(release) = self.table().release {
            release(self.raw(), &mut buf);
        }
        out
    }

    /// Run a host call filling a `SwimbleBuf` and return the bytes.
    pub(crate) fn buf_call(
        &self,
        f: impl FnOnce(*mut sys::SwimbleBuf) -> sys::swimble_status_t,
    ) -> Result<Vec<u8>> {
        let mut buf = sys::SwimbleBuf::ZERO;
        Error::check(f(&mut buf))?;
        // SAFETY: filled by the host on OK.
        Ok(unsafe { self.take_buf(buf) })
    }

    /// [`Host::buf_call`] for UTF-8 text results.
    pub(crate) fn text_call(
        &self,
        f: impl FnOnce(*mut sys::SwimbleBuf) -> sys::swimble_status_t,
    ) -> Result<String> {
        String::from_utf8(self.buf_call(f)?).map_err(|_| Error::BadResponse)
    }

    /// [`Host::buf_call`] for JSON results.
    pub(crate) fn json_call(
        &self,
        f: impl FnOnce(*mut sys::SwimbleBuf) -> sys::swimble_status_t,
    ) -> Result<serde_json::Value> {
        serde_json::from_slice(&self.buf_call(f)?).map_err(|_| Error::BadResponse)
    }
}
