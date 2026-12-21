//! Typed handles for the Swimble extension services.
//!
//! Get them from [`Host`] (`host.ui()`, `host.chat()`, ...). A handle is
//! `None` when the host does not offer the service (an older Swimble);
//! calls whose capability is not granted fail with [`Error::Denied`].
//! Handles are `Copy + Send + Sync` and may be used from any thread.

use crate::error::{Error, Result};
use crate::events::FilterVerdict;
use crate::host::{Caps, Host};
use crate::sui::{Document, Patch};
use crate::sys::{self, SwimbleStr};
use crate::{ChannelId, ConnId, UserId};
use serde_json::{json, Value};
use std::fmt::Display;

macro_rules! handle {
    ($(#[$m:meta])* $name:ident, $vt:ty, $svc:expr, $ver:expr, $getter:ident) => {
        $(#[$m])*
        #[derive(Clone, Copy)]
        pub struct $name {
            host: Host,
            vt: &'static $vt,
        }

        // SAFETY: vtables are static and immutable; host functions may be
        // called from any thread.
        unsafe impl Send for $name {}
        // SAFETY: see above.
        unsafe impl Sync for $name {}

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(stringify!($name))
            }
        }

        impl $name {
            /// Service name.
            pub const NAME: &'static str = $svc;
        }

        impl Host {
            /// This service, if the host offers it (see the handle type).
            pub fn $getter(&self) -> Option<$name> {
                // SAFETY: the vtable type matches the service name.
                unsafe { self.service::<$vt>($svc, $ver) }.map(|vt| $name { host: *self, vt })
            }
        }
    };
}

/// Call a vtable function; a NULL pointer is `Error::Unsupported`.
macro_rules! vcall {
    ($s:ident . $f:ident ( $($a:expr),* $(,)? )) => {
        match $s.vt.$f {
            // SAFETY: host function with the documented signature; borrowed
            // arguments outlive the call.
            Some(f) => Error::check(unsafe { f($s.host.raw(), $($a),*) }),
            None => Err(Error::Unsupported),
        }
    };
}

/// Like `vcall!` for functions with a `SwimbleBuf` out parameter.
macro_rules! vbuf {
    ($s:ident . $kind:ident . $f:ident ( $($a:expr),* $(,)? )) => {
        match $s.vt.$f {
            // SAFETY: as in vcall!; the buffer pointer comes from buf_call.
            Some(f) => $s.host.$kind(|buf| unsafe { f($s.host.raw(), $($a,)* buf) }),
            None => Err(Error::Unsupported),
        }
    };
}

fn s(x: &str) -> SwimbleStr {
    SwimbleStr::new(x)
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.core`: process information and URL opening.
    Core, sys::SwimbleCoreV1, sys::SWIMBLE_SERVICE_CORE, 1, core
);

impl Core {
    /// `{"app_version","abi","bundle_dir","data_dir","plugin_key","plugin_id","platform"}`.
    pub fn info(&self) -> Result<Value> {
        vbuf!(self.json_call.get_info())
    }

    /// The per-plugin writable data directory.
    pub fn data_dir(&self) -> Result<String> {
        self.info()?["data_dir"]
            .as_str()
            .map(str::to_string)
            .ok_or(Error::BadResponse)
    }

    /// The directory the plugin library was loaded from.
    pub fn bundle_dir(&self) -> Result<String> {
        self.info()?["bundle_dir"]
            .as_str()
            .map(str::to_string)
            .ok_or(Error::BadResponse)
    }

    /// Open an http(s)/mailto URL (needs `OPEN_URL`).
    pub fn open_url(&self, url: &str) -> Result<()> {
        vcall!(self.open_url(s(url)))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.connections`: Swimble windows and richer user/channel info.
    Connections, sys::SwimbleConnectionsV1, sys::SWIMBLE_SERVICE_CONNECTIONS, 1, connections
);

impl Connections {
    /// The bound connection (`Error::NotFound` when unbound).
    pub fn bound(&self) -> Result<ConnId> {
        let mut c = -1;
        vcall!(self.get_bound(&mut c))?;
        Ok(c)
    }

    /// The focused window's connection.
    pub fn focused(&self) -> Result<ConnId> {
        let mut c = -1;
        vcall!(self.get_focused(&mut c))?;
        Ok(c)
    }

    /// Visible connections as a JSON array.
    pub fn list(&self) -> Result<Value> {
        vbuf!(self.json_call.list())
    }

    /// A connection's window title.
    pub fn title(&self, conn: ConnId) -> Result<String> {
        vbuf!(self.text_call.title(conn))
    }

    /// Ask the user to bind this plugin to `conn`.
    pub fn request_bind(&self, conn: ConnId) -> Result<()> {
        vcall!(self.request_bind(conn))
    }

    /// Full description of a user.
    pub fn user(&self, conn: ConnId, session: UserId) -> Result<Value> {
        vbuf!(self.json_call.get_user(conn, session))
    }

    /// Full description of a channel.
    pub fn channel(&self, conn: ConnId, channel: ChannelId) -> Result<Value> {
        vbuf!(self.json_call.get_channel(conn, channel))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.net`: plugin data with Swimble's rate-budget estimate.
    Net, sys::SwimbleNetV1, sys::SWIMBLE_SERVICE_NET, 1, net
);

impl Net {
    /// Send plugin data (same limits as Mumble's `sendData`).
    pub fn send_plugin_data(
        &self,
        conn: ConnId,
        receivers: &[UserId],
        data: &[u8],
        data_id: &str,
    ) -> Result<()> {
        vcall!(self.send_plugin_data(
            conn,
            receivers.as_ptr(),
            receivers.len(),
            data.as_ptr(),
            data.len(),
            s(data_id)
        ))
    }

    /// `(refill tokens per second, tokens available now)`.
    pub fn rate_budget(&self, conn: ConnId) -> Result<(f64, f64)> {
        let (mut rate, mut avail) = (0.0, 0.0);
        vcall!(self.rate_budget(conn, &mut rate, &mut avail))?;
        Ok((rate, avail))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.ui`: `sui/1` trees in every UI slot, and plugin windows.
    Ui, sys::SwimbleUiV1, sys::SWIMBLE_SERVICE_UI, 1, ui
);

impl Ui {
    /// Replace the tree of `slot` (a [`crate::sui::Slot`] or a slot name).
    pub fn set_tree(&self, slot: impl Display, doc: &Document) -> Result<()> {
        self.set_tree_json(slot, &doc.to_json())
    }

    /// Replace the tree of `slot` with raw JSON.
    pub fn set_tree_json(&self, slot: impl Display, json: &str) -> Result<()> {
        let slot = slot.to_string();
        vcall!(self.set_tree(s(&slot), s(json)))
    }

    /// Patch the tree of `slot`.
    pub fn patch_tree(&self, slot: impl Display, patch: &Patch) -> Result<()> {
        let slot = slot.to_string();
        let json = patch.to_json();
        vcall!(self.patch_tree(s(&slot), s(&json)))
    }

    /// Remove the tree of `slot`.
    pub fn clear_tree(&self, slot: impl Display) -> Result<()> {
        let slot = slot.to_string();
        vcall!(self.clear_tree(s(&slot)))
    }

    /// Open the window whose tree lives in `window:<id>`. `options`:
    /// `{"title","width","height","resizable","floating"}`.
    pub fn open_window(&self, id: &str, options: &Value) -> Result<()> {
        let o = options.to_string();
        vcall!(self.open_window(s(id), s(&o)))
    }

    /// Close a plugin window (its tree is kept).
    pub fn close_window(&self, id: &str) -> Result<()> {
        vcall!(self.close_window(s(id)))
    }
}

// ---------------------------------------------------------------------------

/// One field of a settings schema.
#[derive(Clone, Debug, PartialEq)]
pub struct Field(Value);

impl Field {
    fn new(ty: &str, key: &str, label: &str) -> Field {
        Field(json!({"key": key, "type": ty, "label": label}))
    }
    /// A boolean.
    pub fn bool(key: &str, label: &str, default: bool) -> Field {
        Field::new("bool", key, label).default(default)
    }
    /// An integer in `min..=max`.
    pub fn int(key: &str, label: &str, default: i64, min: i64, max: i64) -> Field {
        Field::new("int", key, label)
            .default(default)
            .with("min", min)
            .with("max", max)
    }
    /// A number in `min..=max`.
    pub fn double(key: &str, label: &str, default: f64, min: f64, max: f64) -> Field {
        Field::new("double", key, label)
            .default(default)
            .with("min", min)
            .with("max", max)
    }
    /// A string.
    pub fn string(key: &str, label: &str, default: &str) -> Field {
        Field::new("string", key, label).default(default)
    }
    /// One of `options` (string values).
    pub fn choice(key: &str, label: &str, options: &[&str], default: &str) -> Field {
        Field::new("choice", key, label)
            .with("options", options.to_vec())
            .default(default)
    }
    /// A Keychain secret (needs `SECRETS`; read with [`Settings::secret`]).
    pub fn secret(key: &str, label: &str) -> Field {
        Field::new("secret", key, label)
    }
    /// Help text.
    pub fn help(self, help: &str) -> Field {
        self.with("help", help)
    }
    /// Default value.
    pub fn default(self, v: impl Into<Value>) -> Field {
        self.with("default", v)
    }
    /// Any other property.
    pub fn with(mut self, k: &str, v: impl Into<Value>) -> Field {
        self.0[k] = v.into();
        self
    }
}

/// A settings schema (`{"v":1,"fields":[...]}`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsSchema {
    fields: Vec<Value>,
}

impl SettingsSchema {
    /// An empty schema.
    pub fn new() -> Self {
        Self::default()
    }
    /// Append a field.
    pub fn field(mut self, f: Field) -> Self {
        self.fields.push(f.0);
        self
    }
    /// The schema as JSON text.
    pub fn to_json(&self) -> String {
        json!({"v": 1, "fields": self.fields}).to_string()
    }
}

handle!(
    /// `swimble.settings`: a natively rendered, persisted settings schema.
    Settings, sys::SwimbleSettingsV1, sys::SWIMBLE_SERVICE_SETTINGS, 1, settings
);

impl Settings {
    /// Register (replace) the schema. Edits arrive as `Event::SettingsChanged`.
    pub fn register_schema(&self, schema: &SettingsSchema) -> Result<()> {
        let j = schema.to_json();
        vcall!(self.register_schema(s(&j)))
    }

    /// The JSON value of `key` (schema default if never set).
    pub fn get(&self, key: &str) -> Result<Value> {
        vbuf!(self.json_call.get(s(key)))
    }

    /// `key` as bool, falling back to `default`.
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    /// `key` as number, falling back to `default`.
    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.get(key)
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(default)
    }

    /// `key` as integer, falling back to `default`.
    pub fn get_i64(&self, key: &str, default: i64) -> i64 {
        self.get(key)
            .ok()
            .and_then(|v| v.as_i64())
            .unwrap_or(default)
    }

    /// `key` as string, falling back to `default`.
    pub fn get_string(&self, key: &str, default: &str) -> String {
        self.get(key)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| default.to_string())
    }

    /// Set `key` (validated against the schema). Does not emit `SettingsChanged`.
    pub fn set(&self, key: &str, value: &Value) -> Result<()> {
        let j = value.to_string();
        vcall!(self.set(s(key), s(&j)))
    }

    /// Read a Keychain secret (needs `SECRETS`).
    pub fn secret(&self, key: &str) -> Result<String> {
        vbuf!(self.text_call.get_secret(s(key)))
    }

    /// Store a secret; an empty value deletes it (needs `SECRETS`).
    pub fn set_secret(&self, key: &str, value: &str) -> Result<()> {
        vcall!(self.set_secret(s(key), s(value)))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.prompts`: native sheets titled "‹Plugin› asks".
    Prompts, sys::SwimblePromptsV1, sys::SWIMBLE_SERVICE_PROMPTS, 1, prompts
);

impl Prompts {
    /// Show a prompt (`{"title","message","buttons":[...],"fields":[...]}`);
    /// the answer arrives as `Event::PromptResult` with the returned id.
    pub fn show(&self, prompt: &Value) -> Result<u64> {
        let j = prompt.to_string();
        let mut req = 0u64;
        vcall!(self.show(s(&j), &mut req))?;
        Ok(req)
    }

    /// Dismiss a pending prompt.
    pub fn cancel(&self, request: u64) -> Result<()> {
        vcall!(self.cancel(request))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.notify`: user notifications.
    Notify, sys::SwimbleNotifyV1, sys::SWIMBLE_SERVICE_NOTIFY, 1, notify
);

impl Notify {
    /// Post `{"id"?,"title","body","sound","conn"?}`.
    pub fn post(&self, notification: &Value) -> Result<()> {
        let j = notification.to_string();
        vcall!(self.post(s(&j)))
    }

    /// Post a simple notification.
    pub fn simple(&self, title: &str, body: &str) -> Result<()> {
        self.post(&json!({"title": title, "body": body}))
    }

    /// Withdraw a notification posted with an `id`.
    pub fn withdraw(&self, id: &str) -> Result<()> {
        vcall!(self.withdraw(s(id)))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.storage`: per-plugin persistent key-value store.
    Storage, sys::SwimbleStorageV1, sys::SWIMBLE_SERVICE_STORAGE, 1, storage
);

impl Storage {
    /// The bytes under `key`, `None` when absent.
    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match vbuf!(self.buf_call.kv_get(s(key))) {
            Ok(v) => Ok(Some(v)),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Store bytes (durable on return).
    pub fn set(&self, key: &str, value: &[u8]) -> Result<()> {
        vcall!(self.kv_set(s(key), value.as_ptr(), value.len()))
    }

    /// Delete `key`.
    pub fn delete(&self, key: &str) -> Result<()> {
        vcall!(self.kv_delete(s(key)))
    }

    /// Keys starting with `prefix`.
    pub fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let v = vbuf!(self.json_call.kv_list(s(prefix)))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|k| k.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.permissions`: query and request capabilities.
    Permissions, sys::SwimblePermissionsV1, sys::SWIMBLE_SERVICE_PERMISSIONS, 1, permissions
);

impl Permissions {
    /// Currently granted capabilities.
    pub fn query(&self) -> Result<Caps> {
        let mut c = 0u64;
        vcall!(self.query(&mut c))?;
        Ok(Caps(c))
    }

    /// Ask the user for more; the answer arrives as `Event::Permission`.
    pub fn request(&self, caps: Caps, reason: &str) -> Result<u64> {
        let mut req = 0u64;
        vcall!(self.request(caps.0, s(reason), &mut req))?;
        Ok(req)
    }
}

// ---------------------------------------------------------------------------

/// Where [`Chat::send_message`] sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A channel (`tree`: and its subchannels).
    Channel {
        /// Channel id.
        id: ChannelId,
        /// Include subchannels.
        tree: bool,
    },
    /// Private message to users.
    Users(Vec<UserId>),
    /// The local user's current channel.
    Current,
}

impl Target {
    fn to_json(&self) -> String {
        match self {
            Target::Channel { id, tree } => json!({"channel": id, "tree": tree}),
            Target::Users(u) => json!({"users": u}),
            Target::Current => json!({"current": true}),
        }
        .to_string()
    }
}

/// A composer slash command to register.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSpec {
    /// `[a-z0-9_-]{1,32}`, without `/`.
    pub name: String,
    /// One-line description.
    pub summary: String,
    /// Usage, e.g. `/roll 2d6`.
    pub usage: String,
    /// Static argument completions.
    pub completions: Vec<String>,
}

impl CommandSpec {
    /// A command with a summary and usage line.
    pub fn new(name: &str, summary: &str, usage: &str) -> Self {
        CommandSpec {
            name: name.into(),
            summary: summary.into(),
            usage: usage.into(),
            completions: Vec::new(),
        }
    }

    /// Add argument completions.
    pub fn completions(mut self, c: &[&str]) -> Self {
        self.completions = c.iter().map(|s| s.to_string()).collect();
        self
    }

    fn to_json(&self) -> String {
        json!({"name": self.name, "summary": self.summary, "usage": self.usage,
               "completions": self.completions})
        .to_string()
    }
}

handle!(
    /// `swimble.chat`: send, slash commands, filters, message cards.
    Chat, sys::SwimbleChatV1, sys::SWIMBLE_SERVICE_CHAT, 1, chat
);

impl Chat {
    /// Send a text message (needs `CHAT_WRITE`).
    pub fn send_message(&self, conn: ConnId, target: &Target, html: &str) -> Result<()> {
        let t = target.to_json();
        vcall!(self.send_message(conn, s(&t), s(html)))
    }

    /// Register a slash command (needs `CHAT_FILTER`).
    pub fn register_command(&self, spec: &CommandSpec) -> Result<()> {
        let j = spec.to_json();
        vcall!(self.register_command(s(&j)))
    }

    /// Remove a slash command.
    pub fn unregister_command(&self, name: &str) -> Result<()> {
        vcall!(self.unregister_command(s(name)))
    }

    /// Opt in/out of filtering incoming messages.
    pub fn set_incoming_filter(&self, enabled: bool) -> Result<()> {
        vcall!(self.set_incoming_filter(enabled))
    }

    /// Opt in/out of filtering outgoing messages.
    pub fn set_outgoing_filter(&self, enabled: bool) -> Result<()> {
        vcall!(self.set_outgoing_filter(enabled))
    }

    /// Answer a filter request (the SDK does this for
    /// [`crate::SwimblePlugin::on_chat_filter`]).
    pub fn resolve_filter(&self, request: u64, verdict: &FilterVerdict) -> Result<()> {
        let (v, html) = match verdict {
            FilterVerdict::Pass => (sys::SWIMBLE_FILTER_PASS, ""),
            FilterVerdict::Replace(h) => (sys::SWIMBLE_FILTER_REPLACE, h.as_str()),
            FilterVerdict::Drop => (sys::SWIMBLE_FILTER_DROP, ""),
        };
        vcall!(self.resolve_filter(request, v, s(html)))
    }

    /// Post a local-only card into the chat of `conn` (needs `CHAT_WRITE`).
    ///
    /// The card is validated and accepted, but this version of Swimble does
    /// not display cards yet, and controls inside a card send no UI events.
    pub fn post_card(&self, conn: ConnId, title: Option<&str>, tree: &Document) -> Result<()> {
        let mut card = json!({"tree": tree.to_value()});
        if let Some(t) = title {
            card["title"] = Value::from(t);
        }
        let j = card.to_string();
        vcall!(self.post_card(conn, s(&j)))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.server_actions`: permission-checked server actions.
    ServerActions, sys::SwimbleServerActionsV1, sys::SWIMBLE_SERVICE_SERVER_ACTIONS, 1, server_actions
);

impl ServerActions {
    /// Perform `{"action":...}`; the outcome arrives as
    /// `Event::ServerActionResult` with the returned id.
    pub fn perform(&self, conn: ConnId, action: &Value) -> Result<u64> {
        let j = action.to_string();
        let mut req = 0u64;
        vcall!(self.perform(conn, s(&j), &mut req))?;
        Ok(req)
    }
}

// ---------------------------------------------------------------------------

/// A named action the user can bind in Swimble's Shortcuts settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutAction {
    /// `[A-Za-z0-9_.-]{1,64}`.
    pub id: String,
    /// Shown in the Shortcuts settings.
    pub label: String,
    /// Report releases too.
    pub hold: bool,
}

impl ShortcutAction {
    /// A press-only action.
    pub fn new(id: &str, label: &str) -> Self {
        ShortcutAction {
            id: id.into(),
            label: label.into(),
            hold: false,
        }
    }
}

handle!(
    /// `swimble.shortcuts`: named, user-bindable actions.
    Shortcuts, sys::SwimbleShortcutsV1, sys::SWIMBLE_SERVICE_SHORTCUTS, 1, shortcuts
);

impl Shortcuts {
    /// Replace the declared actions. Presses arrive as `Event::Shortcut`.
    pub fn declare(&self, actions: &[ShortcutAction]) -> Result<()> {
        let v: Vec<Value> = actions
            .iter()
            .map(|a| json!({"id": a.id, "label": a.label, "hold": a.hold}))
            .collect();
        let j = Value::Array(v).to_string();
        vcall!(self.declare(s(&j)))
    }

    /// `{"action_id": "⌥F5" | null}` for every declared action.
    pub fn bindings(&self) -> Result<Value> {
        vbuf!(self.json_call.get_bindings())
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.timers`: timers delivered as `Event::Timer` on plugin-main.
    Timers, sys::SwimbleTimersV1, sys::SWIMBLE_SERVICE_TIMERS, 1, timers
);

impl Timers {
    /// Start a timer (≥ 10 ms). Returns its id.
    pub fn start(&self, interval_ms: u32, repeat: bool) -> Result<u64> {
        let mut id = 0u64;
        vcall!(self.start(interval_ms, repeat, &mut id))?;
        Ok(id)
    }

    /// Cancel a timer; no event for it arrives afterwards.
    pub fn cancel(&self, timer: u64) -> Result<()> {
        vcall!(self.cancel(timer))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.overlay`: contributions to the floating speaker overlay.
    Overlay, sys::SwimbleOverlayV1, sys::SWIMBLE_SERVICE_OVERLAY, 1, overlay
);

impl Overlay {
    /// Set the contribution; `placement` is `top`, `bottom` or `per_user`.
    pub fn set(&self, doc: &Document, placement: &str, conn: Option<ConnId>) -> Result<()> {
        let mut v = doc.to_value();
        v["placement"] = Value::from(placement);
        if let Some(c) = conn {
            v["conn"] = Value::from(c);
        }
        let j = v.to_string();
        vcall!(self.set_contribution(s(&j)))
    }

    /// Remove the contribution.
    pub fn clear(&self) -> Result<()> {
        vcall!(self.clear_contribution())
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.video`: host-rendered video surfaces.
    Video, sys::SwimbleVideoV1, sys::SWIMBLE_SERVICE_VIDEO, 1, video
);

/// One I420 frame for [`Video::push_i420`].
#[derive(Clone, Copy, Debug)]
pub struct I420<'a> {
    /// Luma plane.
    pub y: &'a [u8],
    /// Cb plane.
    pub u: &'a [u8],
    /// Cr plane.
    pub v: &'a [u8],
    /// Row strides in bytes.
    pub strides: (i32, i32, i32),
    /// Frame size.
    pub width: u32,
    /// Frame size.
    pub height: u32,
    /// 0, 90, 180 or 270 (clockwise).
    pub rotation: u32,
    /// Presentation time in µs.
    pub pts_us: i64,
}

impl Video {
    /// Create a surface (`{"label","user"?,"kind","aspect"?}`), shown with
    /// `sui::video(id)`.
    pub fn create_surface(&self, conn: ConnId, options: &Value) -> Result<u64> {
        let j = options.to_string();
        let mut id = 0u64;
        vcall!(self.create_surface(conn, s(&j), &mut id))?;
        Ok(id)
    }

    /// Push an I420 frame (copied before return). Plane sizes are checked.
    pub fn push_i420(&self, surface: u64, f: &I420<'_>) -> Result<()> {
        let rows = f.height as usize;
        let crows = rows.div_ceil(2);
        let need = |len: usize, stride: i32, r: usize| stride > 0 && len >= stride as usize * r;
        if !need(f.y.len(), f.strides.0, rows)
            || !need(f.u.len(), f.strides.1, crows)
            || !need(f.v.len(), f.strides.2, crows)
        {
            return Err(Error::InvalidArg);
        }
        vcall!(self.push_i420(
            surface,
            f.y.as_ptr(),
            f.u.as_ptr(),
            f.v.as_ptr(),
            f.strides.0,
            f.strides.1,
            f.strides.2,
            f.width,
            f.height,
            f.rotation,
            f.pts_us
        ))
    }

    /// Push a `CVPixelBufferRef` (macOS only).
    ///
    /// # Safety
    /// `pixel_buffer` must be a valid `CVPixelBufferRef`.
    pub unsafe fn push_pixel_buffer(
        &self,
        surface: u64,
        pixel_buffer: *mut std::ffi::c_void,
        pts_us: i64,
        flags: u32,
    ) -> Result<()> {
        vcall!(self.push_pixel_buffer(surface, pixel_buffer, pts_us, flags))
    }

    /// Update label/user/kind.
    pub fn update_surface(&self, surface: u64, options: &Value) -> Result<()> {
        let j = options.to_string();
        vcall!(self.update_surface(surface, s(&j)))
    }

    /// End a surface.
    pub fn end_surface(&self, surface: u64) -> Result<()> {
        vcall!(self.end_surface(surface))
    }
}

// ---------------------------------------------------------------------------

handle!(
    /// `swimble.capture`: host-driven capture and the "sharing" chip.
    Capture, sys::SwimbleCaptureV1, sys::SWIMBLE_SERVICE_CAPTURE, 1, capture
);

impl Capture {
    /// Start a capture with a raw sink.
    ///
    /// # Safety
    /// `sink.user_data` must stay valid until `on_ended` was called, and the
    /// callbacks must be safe to call from host capture threads.
    pub unsafe fn start_raw(
        &self,
        request: &Value,
        sink: &sys::SwimbleCaptureSinkV1,
    ) -> Result<u64> {
        let j = request.to_string();
        let mut id = 0u64;
        vcall!(self.start(s(&j), sink, &mut id))?;
        Ok(id)
    }

    /// Stop a stream.
    pub fn stop(&self, stream: u64) -> Result<()> {
        vcall!(self.stop(stream))
    }

    /// Capture devices.
    pub fn devices(&self) -> Result<Value> {
        vbuf!(self.json_call.list_devices())
    }

    /// Show/hide the sharing chip for capture the plugin does itself.
    pub fn declare_active(&self, info: &Value, active: bool) -> Result<()> {
        let j = info.to_string();
        vcall!(self.declare_capture_active(s(&j), active))
    }
}

// ---------------------------------------------------------------------------

/// Options for [`Audio::create_source`].
#[derive(Clone, Debug, PartialEq)]
pub struct AudioSourceOptions {
    /// Shown in Swimble's audio source list.
    pub label: String,
    /// Mix into the outgoing voice (needs `AUDIO_TRANSMIT`).
    pub transmit: bool,
    /// Play locally.
    pub local: bool,
    /// 0..=4.
    pub gain: f32,
}

impl Default for AudioSourceOptions {
    fn default() -> Self {
        AudioSourceOptions {
            label: String::new(),
            transmit: false,
            local: true,
            gain: 1.0,
        }
    }
}

handle!(
    /// `swimble.audio`: virtual audio sources mixed by the host.
    Audio, sys::SwimbleAudioV1, sys::SWIMBLE_SERVICE_AUDIO, 1, audio
);

impl Audio {
    /// Create a source. `conn` (`None` = the active connection) selects where
    /// a transmitted source is sent.
    pub fn create_source(&self, conn: Option<ConnId>, o: &AudioSourceOptions) -> Result<u64> {
        let j = json!({"label": o.label, "transmit": o.transmit, "local": o.local,
                       "gain": o.gain})
        .to_string();
        let mut id = 0u64;
        vcall!(self.create_source(conn.unwrap_or(-1), s(&j), &mut id))?;
        Ok(id)
    }

    /// Queue interleaved float PCM (resampled by the host). `Error::Busy`
    /// when the ~500 ms queue cannot take all frames (nothing consumed).
    pub fn push(&self, source: u64, pcm: &[f32], channels: u32, sample_rate: u32) -> Result<()> {
        if channels == 0 || pcm.len() % channels as usize != 0 {
            return Err(Error::InvalidArg);
        }
        let frames = pcm.len() / channels as usize;
        vcall!(self.push(source, pcm.as_ptr(), frames, channels, sample_rate))
    }

    /// Destroy a source (queued audio is discarded).
    pub fn destroy_source(&self, source: u64) -> Result<()> {
        vcall!(self.destroy_source(source))
    }
}
