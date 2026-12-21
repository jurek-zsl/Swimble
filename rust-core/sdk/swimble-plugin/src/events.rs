//! Typed Swimble extension events, parsed from `SwimbleEvent` and its JSON.

use crate::host::Caps;
use crate::sys;
use crate::{ChannelId, ConnId, UserId};
use serde_json::Value;

/// State reported by [`Event::ConnectionState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ConnectionState {
    Connected,
    Synchronized,
    Disconnected,
}

/// A user interaction with a `sui/1` tree (`SWIMBLE_EV_UI`).
#[derive(Clone, Debug, PartialEq)]
pub struct UiEvent {
    /// Slot of the tree, e.g. `"settings"`, `"hud:0"`, `"user_menu"`.
    pub slot: String,
    /// `id` of the node.
    pub node: String,
    /// `"click"`, `"change"`, `"submit"`, `"select"`, ...
    pub action: String,
    /// The new value for `change`/`submit` (bool, number, string), else null.
    pub value: Value,
    /// Context of menu slots: `{"conn", "session"}` or `{"conn", "channel"}`.
    pub context: Value,
    /// Context connection, if any.
    pub conn: Option<ConnId>,
}

impl UiEvent {
    /// `context.session` (user menus, user decorations).
    pub fn session(&self) -> Option<UserId> {
        self.context
            .get("session")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
    }

    /// `context.channel` (channel menus, channel decorations).
    pub fn channel(&self) -> Option<ChannelId> {
        self.context
            .get("channel")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    }

    /// The value as bool (toggles).
    pub fn bool_value(&self) -> Option<bool> {
        self.value.as_bool()
    }

    /// The value as number (sliders, steppers).
    pub fn number_value(&self) -> Option<f64> {
        self.value.as_f64()
    }

    /// The value as string (text fields, string pickers).
    pub fn str_value(&self) -> Option<&str> {
        self.value.as_str()
    }
}

/// A text message (`SWIMBLE_EV_TEXT_MESSAGE`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextMessage {
    /// Connection of the message.
    pub conn: ConnId,
    /// Sender session (`None` for server messages).
    pub actor: Option<UserId>,
    /// Target channels.
    pub channels: Vec<ChannelId>,
    /// Target users.
    pub users: Vec<UserId>,
    /// Target channel trees.
    pub trees: Vec<ChannelId>,
    /// Message html.
    pub html: String,
    /// True for messages the local user sends.
    pub outgoing: bool,
}

/// A filter request: the message must be answered with a [`FilterVerdict`]
/// (the SDK does that with the return value of
/// [`crate::SwimblePlugin::on_chat_filter`]).
#[derive(Clone, Debug, PartialEq)]
pub struct FilterRequest {
    /// Request id for `chat->resolve_filter`.
    pub request: u64,
    /// The message (html as rewritten by earlier filters).
    pub message: TextMessage,
}

/// Answer to a chat filter request.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum FilterVerdict {
    /// Leave the message unchanged.
    #[default]
    Pass,
    /// Replace the html.
    Replace(String),
    /// Drop the message (not shown / not sent).
    Drop,
}

/// A composer slash command (`SWIMBLE_EV_CHAT_COMMAND`).
#[derive(Clone, Debug, PartialEq)]
pub struct ChatCommand {
    /// Connection of the composer.
    pub conn: ConnId,
    /// Command name, lower-case, without `/`.
    pub name: String,
    /// Everything after the name, trimmed.
    pub args: String,
    /// Channel the composer is in.
    pub channel: ChannelId,
}

/// A typed extension event. Unknown kinds arrive as [`Event::Unknown`].
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum Event {
    /// A UI interaction.
    Ui(UiEvent),
    /// Answer to `prompts.show`. `button` is `None` when cancelled.
    PromptResult {
        request: u64,
        button: Option<String>,
        button_index: i64,
        fields: Value,
        cancelled: bool,
    },
    /// A video surface became (in)visible or changed size.
    SurfaceVisibility {
        conn: Option<ConnId>,
        surface: u64,
        visible: bool,
        width: f64,
        height: f64,
        scale: f64,
    },
    /// The focused Swimble window changed.
    FocusedConnection {
        new: Option<ConnId>,
        old: Option<ConnId>,
    },
    /// The plugin's bound connection changed (`policy` is `"bound"` or `"all"`).
    BindingChanged {
        new: Option<ConnId>,
        old: Option<ConnId>,
        policy: String,
    },
    /// A capture stream started.
    CaptureStarted { stream: u64, info: Value },
    /// A capture stream (or a declared capture with `stream == 0`) ended.
    CaptureEnded {
        stream: u64,
        status: i64,
        reason: Option<String>,
        json: Value,
    },
    /// Answer to `permissions.request`.
    Permission {
        request: u64,
        granted: Caps,
        granted_names: Vec<String>,
        denied_names: Vec<String>,
    },
    /// The user edited settings.
    SettingsChanged { keys: Vec<String> },
    /// An observed text message (needs `CHAT_READ`). Filter requests go to
    /// [`crate::SwimblePlugin::on_chat_filter`] instead.
    TextMessage(TextMessage),
    /// A slash command.
    ChatCommand(ChatCommand),
    /// A declared shortcut was pressed (or released, for `hold` actions).
    Shortcut { action: String, pressed: bool },
    /// A timer fired; `count` starts at 1.
    Timer { timer: u64, count: i64 },
    /// A user's state changed (`changed` lists the fields).
    UserState {
        conn: ConnId,
        session: UserId,
        changed: Vec<String>,
        user: Value,
    },
    /// A channel's state changed.
    ChannelState {
        conn: ConnId,
        channel: ChannelId,
        changed: Vec<String>,
        channel_info: Value,
    },
    /// The local user's transmission state changed.
    Transmission {
        conn: ConnId,
        talking: bool,
        mode: String,
    },
    /// Swimble moved to the foreground or background.
    AppState { foreground: bool },
    /// Extension counterpart of onServerConnected/Synchronized/Disconnected.
    ConnectionState {
        conn: ConnId,
        state: ConnectionState,
    },
    /// Result of a server action.
    ServerActionResult {
        conn: ConnId,
        request: u64,
        status: i64,
        json: Value,
    },
    /// An event kind this SDK version does not know.
    Unknown {
        kind: u32,
        conn: ConnId,
        id: u64,
        value: i64,
        json: Value,
    },
}

fn conn_opt(c: i32) -> Option<ConnId> {
    (c >= 0).then_some(c)
}

fn str_vec(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn num_vec<T: TryFrom<i64>>(v: &Value) -> Vec<T> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|n| n.as_i64().and_then(|n| T::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn text_message(conn: ConnId, value: i64, json: &Value) -> TextMessage {
    TextMessage {
        conn,
        actor: json
            .get("actor")
            .and_then(Value::as_u64)
            .and_then(|a| u32::try_from(a).ok()),
        channels: num_vec(&json["channels"]),
        users: num_vec(&json["users"]),
        trees: num_vec(&json["trees"]),
        html: json["html"].as_str().unwrap_or_default().to_string(),
        outgoing: value & sys::SWIMBLE_TEXTF_OUTGOING != 0,
    }
}

/// What the runtime does with a raw event.
pub(crate) enum Parsed {
    Event(Event),
    Filter(FilterRequest),
}

impl Event {
    /// Parse the raw fields of a `SwimbleEvent`.
    pub fn from_parts(kind: u32, conn: i32, id: u64, value: i64, json: &str) -> Event {
        match parse(kind, conn, id, value, json) {
            Parsed::Event(e) => e,
            Parsed::Filter(f) => Event::TextMessage(f.message),
        }
    }

    /// Parse a raw `SwimbleEvent`.
    ///
    /// # Safety
    /// `ev` must be a valid event as delivered to `on_host_event`.
    pub unsafe fn from_raw(ev: &sys::SwimbleEvent) -> Event {
        let json = ev.json.as_str().unwrap_or("{}");
        Event::from_parts(ev.kind, ev.connection, ev.id, ev.value, json)
    }
}

pub(crate) fn parse(kind: u32, conn: i32, id: u64, value: i64, json: &str) -> Parsed {
    let j: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    let s = |k: &str| j.get(k).and_then(Value::as_str).map(str::to_string);
    let f = |k: &str| j.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let ev = match kind {
        sys::SWIMBLE_EV_UI => Event::Ui(UiEvent {
            slot: s("slot").unwrap_or_default(),
            node: s("node").unwrap_or_default(),
            action: s("action").unwrap_or_default(),
            value: j.get("value").cloned().unwrap_or(Value::Null),
            context: j.get("context").cloned().unwrap_or(Value::Null),
            conn: conn_opt(conn),
        }),
        sys::SWIMBLE_EV_PROMPT_RESULT => {
            let cancelled = j.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
            Event::PromptResult {
                request: id,
                button: if cancelled { None } else { s("button") },
                button_index: value,
                fields: j.get("fields").cloned().unwrap_or(Value::Null),
                cancelled,
            }
        }
        sys::SWIMBLE_EV_SURFACE_VISIBILITY => Event::SurfaceVisibility {
            conn: conn_opt(conn),
            surface: id,
            visible: j
                .get("visible")
                .and_then(Value::as_bool)
                .unwrap_or(value != 0),
            width: f("width"),
            height: f("height"),
            scale: f("scale"),
        },
        sys::SWIMBLE_EV_FOCUSED_CONNECTION => Event::FocusedConnection {
            new: conn_opt(conn),
            old: i32::try_from(value).ok().and_then(conn_opt),
        },
        sys::SWIMBLE_EV_BINDING_CHANGED => Event::BindingChanged {
            new: conn_opt(conn),
            old: i32::try_from(value).ok().and_then(conn_opt),
            policy: s("policy").unwrap_or_default(),
        },
        sys::SWIMBLE_EV_CAPTURE_STARTED => Event::CaptureStarted {
            stream: id,
            info: j.clone(),
        },
        sys::SWIMBLE_EV_CAPTURE_ENDED => Event::CaptureEnded {
            stream: id,
            status: value,
            reason: s("reason"),
            json: j.clone(),
        },
        sys::SWIMBLE_EV_PERMISSION => Event::Permission {
            request: id,
            granted: Caps(value as u64),
            granted_names: str_vec(&j["granted"]),
            denied_names: str_vec(&j["denied"]),
        },
        sys::SWIMBLE_EV_SETTINGS_CHANGED => Event::SettingsChanged {
            keys: str_vec(&j["keys"]),
        },
        sys::SWIMBLE_EV_TEXT_MESSAGE => {
            let message = text_message(conn, value, &j);
            if value & sys::SWIMBLE_TEXTF_FILTER != 0 {
                return Parsed::Filter(FilterRequest {
                    request: id,
                    message,
                });
            }
            Event::TextMessage(message)
        }
        sys::SWIMBLE_EV_CHAT_COMMAND => Event::ChatCommand(ChatCommand {
            conn,
            name: s("name").unwrap_or_default(),
            args: s("args").unwrap_or_default(),
            channel: j
                .get("channel")
                .and_then(Value::as_i64)
                .and_then(|c| i32::try_from(c).ok())
                .unwrap_or(-1),
        }),
        sys::SWIMBLE_EV_SHORTCUT => Event::Shortcut {
            action: s("action").unwrap_or_default(),
            pressed: value != 0,
        },
        sys::SWIMBLE_EV_TIMER => Event::Timer {
            timer: id,
            count: value,
        },
        sys::SWIMBLE_EV_USER_STATE => Event::UserState {
            conn,
            session: id as u32,
            changed: str_vec(&j["changed"]),
            user: j.get("user").cloned().unwrap_or(Value::Null),
        },
        sys::SWIMBLE_EV_CHANNEL_STATE => Event::ChannelState {
            conn,
            channel: id as i32,
            changed: str_vec(&j["changed"]),
            channel_info: j.get("channel").cloned().unwrap_or(Value::Null),
        },
        sys::SWIMBLE_EV_TRANSMISSION => Event::Transmission {
            conn,
            talking: value != 0,
            mode: s("mode").unwrap_or_default(),
        },
        sys::SWIMBLE_EV_APP_STATE => Event::AppState {
            foreground: value != 0,
        },
        sys::SWIMBLE_EV_CONNECTION_STATE => {
            let state = match value {
                sys::SWIMBLE_CONN_CONNECTED => Some(ConnectionState::Connected),
                sys::SWIMBLE_CONN_SYNCHRONIZED => Some(ConnectionState::Synchronized),
                sys::SWIMBLE_CONN_DISCONNECTED => Some(ConnectionState::Disconnected),
                _ => None,
            };
            match state {
                Some(state) => Event::ConnectionState { conn, state },
                None => Event::Unknown {
                    kind,
                    conn,
                    id,
                    value,
                    json: j,
                },
            }
        }
        sys::SWIMBLE_EV_SERVER_ACTION_RESULT => Event::ServerActionResult {
            conn,
            request: id,
            status: value,
            json: j,
        },
        _ => Event::Unknown {
            kind,
            conn,
            id,
            value,
            json: j,
        },
    };
    Parsed::Event(ev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ui_and_commands() {
        let e = Event::from_parts(
            sys::SWIMBLE_EV_UI,
            3,
            0,
            0,
            r#"{"slot":"user_menu","node":"kick","action":"click","value":null,"context":{"conn":3,"session":17}}"#,
        );
        let Event::Ui(ui) = e else { panic!() };
        assert_eq!((ui.slot.as_str(), ui.node.as_str()), ("user_menu", "kick"));
        assert_eq!(
            (ui.conn, ui.session(), ui.channel()),
            (Some(3), Some(17), None)
        );
        let e = Event::from_parts(
            sys::SWIMBLE_EV_CHAT_COMMAND,
            0,
            0,
            0,
            r#"{"name":"roll","args":"2d6","channel":4}"#,
        );
        assert_eq!(
            e,
            Event::ChatCommand(ChatCommand {
                conn: 0,
                name: "roll".into(),
                args: "2d6".into(),
                channel: 4
            })
        );
    }

    #[test]
    fn filter_requests_are_separate() {
        let flags = sys::SWIMBLE_TEXTF_OUTGOING | sys::SWIMBLE_TEXTF_FILTER;
        let json = r#"{"actor":1,"channels":[0],"users":[],"trees":[],"html":"hi"}"#;
        match parse(sys::SWIMBLE_EV_TEXT_MESSAGE, 2, 9, flags, json) {
            Parsed::Filter(f) => {
                assert_eq!(f.request, 9);
                assert!(f.message.outgoing);
                assert_eq!(f.message.actor, Some(1));
                assert_eq!(f.message.channels, vec![0]);
                assert_eq!(f.message.html, "hi");
            }
            Parsed::Event(e) => panic!("{e:?}"),
        }
    }

    #[test]
    fn lifecycle_and_unknown() {
        assert_eq!(
            Event::from_parts(
                sys::SWIMBLE_EV_CONNECTION_STATE,
                1,
                0,
                sys::SWIMBLE_CONN_SYNCHRONIZED,
                r#"{"state":"synchronized"}"#
            ),
            Event::ConnectionState {
                conn: 1,
                state: ConnectionState::Synchronized
            }
        );
        assert_eq!(
            Event::from_parts(
                sys::SWIMBLE_EV_BINDING_CHANGED,
                -1,
                0,
                2,
                r#"{"policy":"bound"}"#
            ),
            Event::BindingChanged {
                new: None,
                old: Some(2),
                policy: "bound".into()
            }
        );
        assert!(matches!(
            Event::from_parts(999, -1, 1, 2, "not json"),
            Event::Unknown { kind: 999, .. }
        ));
    }
}
