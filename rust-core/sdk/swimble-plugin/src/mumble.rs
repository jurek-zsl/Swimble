//! Safe wrapper around the Mumble plugin API table (`MumbleAPI_v_1_x`).

use crate::__rt::{self, ApiTable};
use crate::error::MumbleError;
use crate::sys;
use crate::{ChannelId, ConnId, UserId};
use std::ffi::{c_char, c_void, CStr, CString};

type MResult<T> = std::result::Result<T, MumbleError>;

/// `Mumble_TalkingState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum TalkingState {
    Invalid,
    Passive,
    Talking,
    Whispering,
    Shouting,
    TalkingMuted,
}

impl TalkingState {
    /// From the raw C enum value.
    pub fn from_raw(v: i32) -> TalkingState {
        use sys::TalkingState as T;
        match v {
            T::PASSIVE => TalkingState::Passive,
            T::TALKING => TalkingState::Talking,
            T::WHISPERING => TalkingState::Whispering,
            T::SHOUTING => TalkingState::Shouting,
            T::TALKING_MUTED => TalkingState::TalkingMuted,
            _ => TalkingState::Invalid,
        }
    }
}

/// `Mumble_TransmissionMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum TransmissionMode {
    Continuous,
    VoiceActivation,
    PushToTalk,
}

impl TransmissionMode {
    fn from_raw(v: i32) -> Option<TransmissionMode> {
        use sys::TransmissionMode as T;
        match v {
            T::CONTINOUS => Some(TransmissionMode::Continuous),
            T::VOICE_ACTIVATION => Some(TransmissionMode::VoiceActivation),
            T::PUSH_TO_TALK => Some(TransmissionMode::PushToTalk),
            _ => None,
        }
    }

    fn raw(self) -> i32 {
        use sys::TransmissionMode as T;
        match self {
            TransmissionMode::Continuous => T::CONTINOUS,
            TransmissionMode::VoiceActivation => T::VOICE_ACTIVATION,
            TransmissionMode::PushToTalk => T::PUSH_TO_TALK,
        }
    }
}

/// The Mumble API of the running host (stock Mumble or Swimble).
///
/// Available from `mumble_registerAPIFunctions` on; every call before that
/// fails with [`MumbleError::GENERIC`]. Memory returned by the host is copied
/// and freed with `freeMemory` automatically. Callable from any thread (the
/// host may then take up to 800 ms to answer, see Mumble's docs).
#[derive(Clone, Copy, Debug, Default)]
pub struct Mumble {
    _p: (),
}

macro_rules! api {
    ($t:expr, $f:ident ( $($a:expr),* $(,)? )) => {
        match $t {
            ApiTable::V10(t) => (t.$f)($($a),*),
            ApiTable::V12(t) => (t.$f)($($a),*),
        }
    };
}

fn cstring(s: &str) -> MResult<CString> {
    CString::new(s).map_err(|_| MumbleError::GENERIC)
}

impl Mumble {
    pub(crate) const fn new() -> Mumble {
        Mumble { _p: () }
    }

    fn table(&self) -> MResult<(ApiTable, u32)> {
        let t = __rt::api_table().ok_or(MumbleError::GENERIC)?;
        Ok((t, __rt::plugin_id()))
    }

    /// Run `f` with the table and plugin id, mapping the error code.
    fn call(&self, f: impl FnOnce(&ApiTable, u32) -> sys::mumble_error_t) -> MResult<()> {
        let (t, id) = self.table()?;
        MumbleError::check(f(&t, id))
    }

    /// Copy a host-allocated C string and free it.
    fn take_string(&self, t: &ApiTable, id: u32, p: *const c_char) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: NUL-terminated string allocated by the host.
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        // SAFETY: memory handed out by the API is released with freeMemory.
        unsafe { api!(t, freeMemory(id, p.cast::<c_void>())) };
        s
    }

    /// Copy a host-allocated array and free it.
    fn take_array<T: Copy>(&self, t: &ApiTable, id: u32, p: *mut T, n: usize) -> Vec<T> {
        if p.is_null() {
            return Vec::new();
        }
        // SAFETY: `n` elements allocated by the host.
        let v = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
        // SAFETY: see take_string.
        unsafe { api!(t, freeMemory(id, p.cast_const().cast::<c_void>())) };
        v
    }

    fn string_out(
        &self,
        f: impl FnOnce(&ApiTable, u32, *mut *const c_char) -> sys::mumble_error_t,
    ) -> MResult<String> {
        let (t, id) = self.table()?;
        let mut p: *const c_char = std::ptr::null();
        MumbleError::check(f(&t, id, &mut p))?;
        Ok(self.take_string(&t, id, p))
    }

    /// The connection the user is currently viewing (in Swimble: the bound
    /// connection).
    pub fn active_connection(&self) -> MResult<ConnId> {
        let mut c = -1;
        // SAFETY (all API calls below): host function pointers with the
        // documented signatures and valid out pointers.
        self.call(|t, id| unsafe { api!(t, getActiveServerConnection(id, &mut c)) })?;
        Ok(c)
    }

    /// Whether `conn` finished its initial synchronization.
    pub fn is_connection_synchronized(&self, conn: ConnId) -> MResult<bool> {
        let mut b = false;
        self.call(|t, id| unsafe { api!(t, isConnectionSynchronized(id, conn, &mut b)) })?;
        Ok(b)
    }

    /// The local user's session id on `conn`.
    pub fn local_user_id(&self, conn: ConnId) -> MResult<UserId> {
        let mut u = 0;
        self.call(|t, id| unsafe { api!(t, getLocalUserID(id, conn, &mut u)) })?;
        Ok(u)
    }

    /// A user's name.
    pub fn user_name(&self, conn: ConnId, user: UserId) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getUserName(id, conn, user, p)) })
    }

    /// A channel's name.
    pub fn channel_name(&self, conn: ConnId, channel: ChannelId) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getChannelName(id, conn, channel, p)) })
    }

    /// Every user on `conn` (including the local user).
    pub fn all_users(&self, conn: ConnId) -> MResult<Vec<UserId>> {
        let (t, id) = self.table()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
        MumbleError::check(unsafe { api!(&t, getAllUsers(id, conn, &mut p, &mut n)) })?;
        Ok(self.take_array(&t, id, p, n))
    }

    /// Every channel on `conn` (including the root channel).
    pub fn all_channels(&self, conn: ConnId) -> MResult<Vec<ChannelId>> {
        let (t, id) = self.table()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
        MumbleError::check(unsafe { api!(&t, getAllChannels(id, conn, &mut p, &mut n)) })?;
        Ok(self.take_array(&t, id, p, n))
    }

    /// The channel a user is in.
    pub fn channel_of_user(&self, conn: ConnId, user: UserId) -> MResult<ChannelId> {
        let mut c = -1;
        self.call(|t, id| unsafe { api!(t, getChannelOfUser(id, conn, user, &mut c)) })?;
        Ok(c)
    }

    /// The users in a channel.
    pub fn users_in_channel(&self, conn: ConnId, channel: ChannelId) -> MResult<Vec<UserId>> {
        let (t, id) = self.table()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
        MumbleError::check(unsafe {
            api!(&t, getUsersInChannel(id, conn, channel, &mut p, &mut n))
        })?;
        Ok(self.take_array(&t, id, p, n))
    }

    /// The local transmission mode.
    pub fn transmission_mode(&self) -> MResult<TransmissionMode> {
        let mut m = 0;
        self.call(|t, id| unsafe { api!(t, getLocalUserTransmissionMode(id, &mut m)) })?;
        TransmissionMode::from_raw(m).ok_or(MumbleError::GENERIC)
    }

    /// Whether the local user muted `user` locally.
    pub fn is_user_locally_muted(&self, conn: ConnId, user: UserId) -> MResult<bool> {
        let mut b = false;
        self.call(|t, id| unsafe { api!(t, isUserLocallyMuted(id, conn, user, &mut b)) })?;
        Ok(b)
    }

    /// Whether the local user is self-muted.
    pub fn is_local_user_muted(&self) -> MResult<bool> {
        let mut b = false;
        self.call(|t, id| unsafe { api!(t, isLocalUserMuted(id, &mut b)) })?;
        Ok(b)
    }

    /// Whether the local user is self-deafened.
    pub fn is_local_user_deafened(&self) -> MResult<bool> {
        let mut b = false;
        self.call(|t, id| unsafe { api!(t, isLocalUserDeafened(id, &mut b)) })?;
        Ok(b)
    }

    /// A user's certificate hash.
    pub fn user_hash(&self, conn: ConnId, user: UserId) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getUserHash(id, conn, user, p)) })
    }

    /// The server certificate's SHA-1 hash.
    pub fn server_hash(&self, conn: ConnId) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getServerHash(id, conn, p)) })
    }

    /// A user's comment.
    pub fn user_comment(&self, conn: ConnId, user: UserId) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getUserComment(id, conn, user, p)) })
    }

    /// A channel's description.
    pub fn channel_description(&self, conn: ConnId, channel: ChannelId) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getChannelDescription(id, conn, channel, p)) })
    }

    /// Request a transmission mode change.
    pub fn request_transmission_mode(&self, mode: TransmissionMode) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, requestLocalUserTransmissionMode(id, mode.raw())) })
    }

    /// Ask the server to move `user` to `channel`.
    pub fn request_user_move(
        &self,
        conn: ConnId,
        user: UserId,
        channel: ChannelId,
        password: Option<&str>,
    ) -> MResult<()> {
        let pw = password.map(cstring).transpose()?;
        let pw_ptr = pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        self.call(|t, id| unsafe { api!(t, requestUserMove(id, conn, user, channel, pw_ptr)) })
    }

    /// Force the microphone open (`requestMicrophoneActivationOvewrite`).
    pub fn request_microphone_activation_override(&self, activate: bool) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, requestMicrophoneActivationOvewrite(id, activate)) })
    }

    /// Locally mute or unmute another user.
    pub fn request_local_mute(&self, conn: ConnId, user: UserId, muted: bool) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, requestLocalMute(id, conn, user, muted)) })
    }

    /// Self-mute.
    pub fn request_local_user_mute(&self, muted: bool) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, requestLocalUserMute(id, muted)) })
    }

    /// Self-deafen.
    pub fn request_local_user_deaf(&self, deafened: bool) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, requestLocalUserDeaf(id, deafened)) })
    }

    /// Set the local user's comment.
    pub fn set_local_user_comment(&self, conn: ConnId, comment: &str) -> MResult<()> {
        let c = cstring(comment)?;
        self.call(|t, id| unsafe { api!(t, requestSetLocalUserComment(id, conn, c.as_ptr())) })
    }

    /// Find a user by exact (case-sensitive) name.
    pub fn find_user_by_name(&self, conn: ConnId, name: &str) -> MResult<UserId> {
        let c = cstring(name)?;
        let mut u = 0;
        self.call(|t, id| unsafe { api!(t, findUserByName(id, conn, c.as_ptr(), &mut u)) })?;
        Ok(u)
    }

    /// Find a channel by exact (case-sensitive) name.
    pub fn find_channel_by_name(&self, conn: ConnId, name: &str) -> MResult<ChannelId> {
        let c = cstring(name)?;
        let mut ch = -1;
        self.call(|t, id| unsafe { api!(t, findChannelByName(id, conn, c.as_ptr(), &mut ch)) })?;
        Ok(ch)
    }

    /// A boolean Mumble setting (`sys::SettingsKey`).
    pub fn setting_bool(&self, key: i32) -> MResult<bool> {
        let mut v = false;
        self.call(|t, id| unsafe { api!(t, getMumbleSetting_bool(id, key, &mut v)) })?;
        Ok(v)
    }

    /// An integer Mumble setting.
    pub fn setting_int(&self, key: i32) -> MResult<i64> {
        let mut v = 0;
        self.call(|t, id| unsafe { api!(t, getMumbleSetting_int(id, key, &mut v)) })?;
        Ok(v)
    }

    /// A floating-point Mumble setting.
    pub fn setting_double(&self, key: i32) -> MResult<f64> {
        let mut v = 0.0;
        self.call(|t, id| unsafe { api!(t, getMumbleSetting_double(id, key, &mut v)) })?;
        Ok(v)
    }

    /// A string Mumble setting.
    pub fn setting_string(&self, key: i32) -> MResult<String> {
        self.string_out(|t, id, p| unsafe { api!(t, getMumbleSetting_string(id, key, p)) })
    }

    /// Change a boolean Mumble setting.
    pub fn set_setting_bool(&self, key: i32, value: bool) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, setMumbleSetting_bool(id, key, value)) })
    }

    /// Change an integer Mumble setting.
    pub fn set_setting_int(&self, key: i32, value: i64) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, setMumbleSetting_int(id, key, value)) })
    }

    /// Change a floating-point Mumble setting.
    pub fn set_setting_double(&self, key: i32, value: f64) -> MResult<()> {
        self.call(|t, id| unsafe { api!(t, setMumbleSetting_double(id, key, value)) })
    }

    /// Change a string Mumble setting.
    pub fn set_setting_string(&self, key: i32, value: &str) -> MResult<()> {
        let c = cstring(value)?;
        self.call(|t, id| unsafe { api!(t, setMumbleSetting_string(id, key, c.as_ptr())) })
    }

    /// Send plugin data to users on `conn` (≤ 1000 bytes, data id ≤ 100 bytes).
    pub fn send_data(
        &self,
        conn: ConnId,
        receivers: &[UserId],
        data: &[u8],
        data_id: &str,
    ) -> MResult<()> {
        let c = cstring(data_id)?;
        self.call(|t, id| unsafe {
            api!(
                t,
                sendData(
                    id,
                    conn,
                    receivers.as_ptr(),
                    receivers.len(),
                    data.as_ptr(),
                    data.len(),
                    c.as_ptr()
                )
            )
        })
    }

    /// Add a line to the chat log (shown as coming from this plugin).
    pub fn log(&self, message: &str) -> MResult<()> {
        let c = cstring(message)?;
        self.call(|t, id| unsafe { api!(t, log(id, c.as_ptr())) })
    }

    /// Play a sound file. `volume` is ignored by API 1.0 hosts.
    pub fn play_sample(&self, path: &str, volume: f32) -> MResult<()> {
        let c = cstring(path)?;
        self.call(|t, id| unsafe {
            match t {
                ApiTable::V10(t) => (t.playSample)(id, c.as_ptr()),
                ApiTable::V12(t) => (t.playSample)(id, c.as_ptr(), volume),
            }
        })
    }
}
