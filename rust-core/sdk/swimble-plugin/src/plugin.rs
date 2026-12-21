//! The [`SwimblePlugin`] trait and the [`Context`] passed to its methods.

use crate::__rt;
use crate::error::MumbleError;
use crate::events::{Event, FilterVerdict, TextMessage};
use crate::host::{Caps, Host, LogLevel};
use crate::mumble::{Mumble, TalkingState};
use crate::sys;
use crate::{ChannelId, ConnId, UserId, Version};

/// What a plugin can reach from inside a callback.
#[derive(Debug)]
pub struct Context {
    _p: (),
}

impl Context {
    pub(crate) const fn new() -> Context {
        Context { _p: () }
    }

    /// The Mumble API (works in stock Mumble and in Swimble).
    pub fn mumble(&self) -> Mumble {
        Mumble::new()
    }

    /// The Swimble host, when the plugin is attached (`None` in stock Mumble,
    /// when the user switched the extension off, or after detach).
    pub fn host(&self) -> Option<Host> {
        __rt::host()
    }

    /// True when running inside Swimble with the extension attached.
    pub fn is_swimble(&self) -> bool {
        self.host().is_some()
    }

    /// The Mumble plugin id (valid from `mumble_init` on).
    pub fn plugin_id(&self) -> u32 {
        __rt::plugin_id()
    }

    /// `(mumble version, host API version, minimal expected API version)`
    /// from `mumble_setMumbleInfo`, if the host called it.
    pub fn mumble_info(&self) -> Option<(Version, Version, Version)> {
        __rt::mumble_info()
    }

    /// Write a diagnostic line: to Swimble's plugin log when attached, else
    /// to stderr (never to chat; use [`Mumble::log`] for that).
    pub fn log(&self, message: &str) {
        self.log_at(LogLevel::Info, message);
    }

    /// [`Context::log`] with a level.
    pub fn log_at(&self, level: LogLevel, message: &str) {
        match self.host() {
            Some(h) => h.log(level, message),
            None => eprintln!("[{}] {message}", __rt::plugin_name()),
        }
    }
}

/// A Mumble plugin with optional Swimble extension support.
///
/// Implement it and call [`crate::export_swimble_plugin!`] once in your
/// `cdylib` crate. The instance is created by [`SwimblePlugin::on_init`]
/// (`mumble_init`) and dropped after [`SwimblePlugin::on_shutdown`]
/// (`mumble_shutdown`); a re-enabled plugin gets a fresh instance. All methods
/// run on the host's plugin-main thread, one at a time.
///
/// Metadata functions are associated functions because hosts call them
/// before `mumble_init` (installers do a validation load without init).
#[allow(unused_variables)]
pub trait SwimblePlugin: Sized + Send + 'static {
    /// Plugin name (`mumble_getName`).
    fn name() -> &'static str;

    /// Plugin version (`mumble_getVersion`).
    fn version() -> Version {
        Version::new(0, 1, 0)
    }

    /// Author (`mumble_getAuthor`).
    fn author() -> &'static str {
        ""
    }

    /// Description (`mumble_getDescription`).
    fn description() -> &'static str {
        ""
    }

    /// `MUMBLE_FEATURE_*` bits (`mumble_getFeatures`). This SDK does not
    /// export positional-audio or audio-hook functions, so the default is
    /// `MUMBLE_FEATURE_NONE`.
    fn features() -> u32 {
        sys::Feature::NONE
    }

    /// Capabilities to request from Swimble in `swimble_plugin_attach`.
    fn requested_caps() -> Caps {
        Caps::NONE
    }

    /// `mumble_init`: create the plugin. Returning an error makes the host
    /// unload the plugin. [`Context::host`] tells whether Swimble attached.
    fn on_init(ctx: &Context) -> Result<Self, MumbleError>;

    /// `mumble_shutdown`: the instance is dropped right after this.
    fn on_shutdown(&mut self, ctx: &Context) {}

    /// A Swimble extension event (only while attached). Chat filter
    /// requests go to [`SwimblePlugin::on_chat_filter`] instead.
    fn on_event(&mut self, ctx: &Context, event: &Event) {}

    /// A chat filter request (after `chat.set_incoming_filter(true)` /
    /// `set_outgoing_filter(true)`); the returned verdict is sent to the
    /// host. Answer quickly: the host passes the message after 50 ms.
    fn on_chat_filter(&mut self, ctx: &Context, message: &TextMessage) -> FilterVerdict {
        FilterVerdict::Pass
    }

    /// `mumble_deactivateFeatures`: return the features that could NOT be
    /// deactivated.
    fn deactivate_features(&mut self, ctx: &Context, features: u32) -> u32 {
        features & Self::features()
    }

    /// `mumble_onServerConnected`.
    fn on_server_connected(&mut self, ctx: &Context, conn: ConnId) {}
    /// `mumble_onServerDisconnected`.
    fn on_server_disconnected(&mut self, ctx: &Context, conn: ConnId) {}
    /// `mumble_onServerSynchronized`.
    fn on_server_synchronized(&mut self, ctx: &Context, conn: ConnId) {}
    /// `mumble_onChannelEntered` (`previous` is `None` for a new user).
    fn on_channel_entered(
        &mut self,
        ctx: &Context,
        conn: ConnId,
        user: UserId,
        previous: Option<ChannelId>,
        new: ChannelId,
    ) {
    }
    /// `mumble_onChannelExited`.
    fn on_channel_exited(&mut self, ctx: &Context, conn: ConnId, user: UserId, channel: ChannelId) {
    }
    /// `mumble_onUserTalkingStateChanged`.
    fn on_user_talking_state_changed(
        &mut self,
        ctx: &Context,
        conn: ConnId,
        user: UserId,
        state: TalkingState,
    ) {
    }
    /// `mumble_onReceiveData`: return true when the data was for this plugin.
    fn on_receive_data(
        &mut self,
        ctx: &Context,
        conn: ConnId,
        sender: UserId,
        data: &[u8],
        data_id: &str,
    ) -> bool {
        false
    }
    /// `mumble_onUserAdded`.
    fn on_user_added(&mut self, ctx: &Context, conn: ConnId, user: UserId) {}
    /// `mumble_onUserRemoved`.
    fn on_user_removed(&mut self, ctx: &Context, conn: ConnId, user: UserId) {}
    /// `mumble_onChannelAdded`.
    fn on_channel_added(&mut self, ctx: &Context, conn: ConnId, channel: ChannelId) {}
    /// `mumble_onChannelRemoved`.
    fn on_channel_removed(&mut self, ctx: &Context, conn: ConnId, channel: ChannelId) {}
    /// `mumble_onChannelRenamed`.
    fn on_channel_renamed(&mut self, ctx: &Context, conn: ConnId, channel: ChannelId) {}
    /// `mumble_onKeyEvent` (`sys::KeyCode`). Swimble only delivers keys to
    /// plugins the user opted in; prefer `swimble.shortcuts`.
    fn on_key_event(&mut self, ctx: &Context, key_code: u32, pressed: bool) {}
}
