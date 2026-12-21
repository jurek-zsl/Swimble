//! `swimble.server_actions` — Murmur-checked server actions.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_SERVER_ACTIONS`. [`parse_action`] turns the JSON
//!   documented in the header into `connections::ServerAction`; `perform`
//!   resolves the connection (visible to the plugin, else
//!   `SWIMBLE_NOT_FOUND`; synchronized, else `SWIMBLE_BUSY`), checks that the
//!   sessions/channels the action names exist (`SWIMBLE_NOT_FOUND`),
//!   allocates a process-unique request id, calls
//!   `HostConnection::perform_server_action(plugin_id, request, action)` and
//!   tells Swift which plugin acted (`PluginUiDelegate::
//!   plugin_action_attributed(plugin_key, conn, summary)`, posted to
//!   plugin-main). The connection later posts
//!   `HostEvent::ServerActionResult { plugin, request, .. }`, which the manager
//!   routes to that plugin only as `SWIMBLE_EV_SERVER_ACTION_RESULT`
//!   (`PermissionDenied` from Murmur → status `SWIMBLE_DENIED`; `query_users`
//!   replies carry `{"users":[...]}`). If `perform_server_action` returns
//!   `Err`, `perform` returns the error, `*out_request` is 0 and no event
//!   follows.
//! * Argument rules: malformed JSON, unknown `action`, missing/mistyped
//!   members, out-of-range ids, `target_id` outside 1..=30, empty
//!   `listen`/`unlisten`/`query_users` lists or invalid base64 →
//!   `SWIMBLE_INVALID_ARG`; reasons > [`MAX_REASON`] B, comments >
//!   [`MAX_COMMENT`] B or avatars > [`MAX_AVATAR`] B → `SWIMBLE_TOO_LARGE`.

use super::ui::support::{arg_str, notify_swift, visible_synced_conn};
use crate::plugin_host::connections::{ConnSnapshot, ServerAction, WhisperTargetSpec};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ffi_status_cap;
use crate::plugin_host::HostError;
use base64::Engine;
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_SERVER_ACTIONS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION;
/// Longest kick/ban reason.
pub const MAX_REASON: usize = 1024;
/// Longest comment.
pub const MAX_COMMENT: usize = 128 * 1024;
/// Largest decoded avatar.
pub const MAX_AVATAR: usize = 1024 * 1024;
/// Most entries in a list member (channels, ids, names, targets).
pub const MAX_LIST: usize = 512;

static VTABLE: SwimbleServerActionsV1 = SwimbleServerActionsV1 {
    struct_size: struct_size_of::<SwimbleServerActionsV1>(),
    perform: Some(sa_perform),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleServerActionsV1> {
    Some(&VTABLE)
}

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

fn inv(m: impl Into<String>) -> HostError {
    HostError::InvalidArgument(m.into())
}

fn session(o: &Map<String, Value>) -> Result<u32, HostError> {
    o.get("session")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| inv("session must be a session id"))
}

fn channel_of(v: Option<&Value>, what: &str) -> Result<i32, HostError> {
    v.and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0)
        .ok_or_else(|| inv(format!("{what} must be a channel id")))
}

fn flag(o: &Map<String, Value>, key: &str) -> Result<bool, HostError> {
    o.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| inv(format!("{key} must be a bool")))
}

fn opt_flag(o: &Map<String, Value>, key: &str) -> Result<bool, HostError> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(inv(format!("{key} must be a bool"))),
    }
}

fn string(
    o: &Map<String, Value>,
    key: &str,
    max: usize,
    required: bool,
) -> Result<String, HostError> {
    match o.get(key) {
        None | Some(Value::Null) if !required => Ok(String::new()),
        Some(Value::String(s)) if s.len() <= max => Ok(s.clone()),
        Some(Value::String(_)) => Err(HostError::TooLarge),
        _ => Err(inv(format!("{key} must be a string"))),
    }
}

fn list<'a>(
    o: &'a Map<String, Value>,
    key: &str,
    required: bool,
) -> Result<&'a [Value], HostError> {
    match o.get(key) {
        None | Some(Value::Null) if !required => Ok(&[]),
        Some(Value::Array(a)) if a.len() <= MAX_LIST => Ok(a),
        Some(Value::Array(_)) => Err(HostError::TooLarge),
        _ => Err(inv(format!("{key} must be an array"))),
    }
}

fn channel_list(o: &Map<String, Value>) -> Result<Vec<i32>, HostError> {
    let l = list(o, "channels", true)?;
    if l.is_empty() {
        return Err(inv("channels must not be empty"));
    }
    l.iter()
        .map(|v| channel_of(Some(v), "channels[]"))
        .collect()
}

fn session_list(l: &[Value], what: &str) -> Result<Vec<u32>, HostError> {
    l.iter()
        .map(|v| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| inv(format!("{what} must hold session ids")))
        })
        .collect()
}

/// Parse an action JSON.
pub fn parse_action(json: &str) -> Result<ServerAction, HostError> {
    if json.len() > MAX_AVATAR * 2 {
        return Err(HostError::TooLarge);
    }
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(json) else {
        return Err(inv("action must be a JSON object"));
    };
    let action = o
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| inv("missing action"))?;
    Ok(match action {
        "move" => ServerAction::Move {
            session: session(&o)?,
            channel: channel_of(o.get("channel"), "channel")?,
        },
        "mute" => ServerAction::Mute {
            session: session(&o)?,
            muted: flag(&o, "muted")?,
        },
        "deafen" => ServerAction::Deafen {
            session: session(&o)?,
            deafened: flag(&o, "deafened")?,
        },
        "kick" => ServerAction::Kick {
            session: session(&o)?,
            reason: string(&o, "reason", MAX_REASON, false)?,
        },
        "ban" => ServerAction::Ban {
            session: session(&o)?,
            reason: string(&o, "reason", MAX_REASON, false)?,
        },
        "priority_speaker" => ServerAction::PrioritySpeaker {
            session: session(&o)?,
            enabled: flag(&o, "enabled")?,
        },
        "join" => ServerAction::Join {
            channel: channel_of(o.get("channel"), "channel")?,
            password: match o.get("password") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.len() <= MAX_REASON => Some(s.clone()),
                Some(Value::String(_)) => return Err(HostError::TooLarge),
                Some(_) => return Err(inv("password must be a string")),
            },
        },
        "listen" => ServerAction::Listen {
            channels: channel_list(&o)?,
        },
        "unlisten" => ServerAction::Unlisten {
            channels: channel_list(&o)?,
        },
        "set_comment" => ServerAction::SetComment {
            html: string(&o, "comment", MAX_COMMENT, true)?,
        },
        "set_avatar" => {
            let b64 = string(&o, "png_base64", MAX_AVATAR * 2, true)?;
            let png = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| inv("png_base64 is not valid base64"))?;
            if png.len() > MAX_AVATAR {
                return Err(HostError::TooLarge);
            }
            ServerAction::SetAvatar { png }
        }
        "set_whisper_target" => {
            let target_id = o
                .get("target_id")
                .and_then(Value::as_u64)
                .filter(|n| (1..=30).contains(n))
                .ok_or_else(|| inv("target_id must be 1..=30"))? as u32;
            let targets = list(&o, "targets", true)?
                .iter()
                .map(|t| {
                    let t = t
                        .as_object()
                        .ok_or_else(|| inv("targets[] must be objects"))?;
                    if let Some(users) = t.get("users") {
                        let users = users
                            .as_array()
                            .ok_or_else(|| inv("users must be an array"))?;
                        if users.is_empty() || users.len() > MAX_LIST {
                            return Err(inv("users must hold 1..512 sessions"));
                        }
                        Ok(WhisperTargetSpec::Users(session_list(users, "users")?))
                    } else {
                        let group = match t.get("group") {
                            None | Some(Value::Null) => None,
                            Some(Value::String(g)) if !g.is_empty() && g.len() <= 256 => {
                                Some(g.clone())
                            }
                            Some(_) => return Err(inv("group must be a non-empty string")),
                        };
                        Ok(WhisperTargetSpec::Channel {
                            id: channel_of(t.get("channel"), "channel")?,
                            links: opt_flag(t, "links")?,
                            children: opt_flag(t, "children")?,
                            group,
                        })
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            ServerAction::SetWhisperTarget { target_id, targets }
        }
        "query_users" => {
            let ids = session_list(list(&o, "ids", false)?, "ids")?;
            let names = list(&o, "names", false)?
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 512)
                        .map(str::to_string)
                        .ok_or_else(|| inv("names must hold non-empty strings"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if ids.is_empty() && names.is_empty() {
                return Err(inv("query_users needs ids or names"));
            }
            ServerAction::QueryUsers { ids, names }
        }
        other => return Err(inv(format!("unknown action {other:?}"))),
    })
}

/// Check that sessions/channels named by `action` exist in `snap`.
pub(crate) fn check_targets(snap: &ConnSnapshot, action: &ServerAction) -> Result<(), HostError> {
    let user = |s: u32| snap.user(s).map(|_| ()).ok_or(HostError::UserNotFound);
    let chan = |c: i32| {
        snap.channel(c)
            .map(|_| ())
            .ok_or(HostError::ChannelNotFound)
    };
    match action {
        ServerAction::Move { session, channel } => {
            user(*session)?;
            chan(*channel)
        }
        ServerAction::Mute { session, .. }
        | ServerAction::Deafen { session, .. }
        | ServerAction::Kick { session, .. }
        | ServerAction::Ban { session, .. }
        | ServerAction::PrioritySpeaker { session, .. } => user(*session),
        ServerAction::Join { channel, .. } => chan(*channel),
        ServerAction::Listen { channels } | ServerAction::Unlisten { channels } => {
            channels.iter().try_for_each(|c| chan(*c))
        }
        ServerAction::SetWhisperTarget { targets, .. } => {
            targets.iter().try_for_each(|t| match t {
                WhisperTargetSpec::Users(us) => us.iter().try_for_each(|u| user(*u)),
                WhisperTargetSpec::Channel { id, .. } => chan(*id),
            })
        }
        ServerAction::SetComment { .. }
        | ServerAction::SetAvatar { .. }
        | ServerAction::QueryUsers { .. } => Ok(()),
    }
}

/// Short human-readable summary for the attribution UI.
pub(crate) fn summary(snap: &ConnSnapshot, action: &ServerAction) -> String {
    let who = |s: u32| {
        snap.user(s)
            .map_or_else(|| format!("session {s}"), |u| u.name.clone())
    };
    let chan = |c: i32| {
        snap.channel(c)
            .map_or_else(|| format!("channel {c}"), |ch| ch.name.clone())
    };
    let on_off = |b: bool, on: &str, off: &str| if b { on.to_string() } else { off.to_string() };
    match action {
        ServerAction::Move { session, channel } => {
            format!("moved {} to {}", who(*session), chan(*channel))
        }
        ServerAction::Mute { session, muted } => {
            format!("{} {}", on_off(*muted, "muted", "unmuted"), who(*session))
        }
        ServerAction::Deafen { session, deafened } => {
            format!(
                "{} {}",
                on_off(*deafened, "deafened", "undeafened"),
                who(*session)
            )
        }
        ServerAction::Kick { session, .. } => format!("kicked {}", who(*session)),
        ServerAction::Ban { session, .. } => format!("banned {}", who(*session)),
        ServerAction::PrioritySpeaker { session, enabled } => format!(
            "{} priority speaker for {}",
            on_off(*enabled, "enabled", "disabled"),
            who(*session)
        ),
        ServerAction::Join { channel, .. } => format!("joined {}", chan(*channel)),
        ServerAction::Listen { channels } => format!(
            "started listening to {}",
            channels
                .iter()
                .map(|c| chan(*c))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ServerAction::Unlisten { channels } => format!(
            "stopped listening to {}",
            channels
                .iter()
                .map(|c| chan(*c))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ServerAction::SetComment { .. } => "changed your comment".into(),
        ServerAction::SetAvatar { png } if png.is_empty() => "removed your avatar".into(),
        ServerAction::SetAvatar { .. } => "changed your avatar".into(),
        ServerAction::SetWhisperTarget { target_id, .. } => {
            format!("set whisper target {target_id}")
        }
        ServerAction::QueryUsers { .. } => "queried registered users".into(),
    }
}

unsafe extern "C" fn sa_perform(
    host: HostPtr,
    conn: mumble_connection_t,
    json: SwimbleStr,
    out_request: *mut u64,
) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_SERVER_ACTIONS, |inst| {
        let r = (|| -> Result<(), i32> {
            if out_request.is_null() {
                return Err(SWIMBLE_INVALID_ARG);
            }
            out_request.write(0);
            let action = parse_action(arg_str(json)?).map_err(|e| e.to_swimble())?;
            let (cid, c) = visible_synced_conn(inst, conn)?;
            let snap = c.snapshot();
            check_targets(&snap, &action).map_err(|e| e.to_swimble())?;
            let text = summary(&snap, &action);
            let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
            // Known before the result event can possibly be delivered.
            out_request.write(request);
            if let Err(e) = c.perform_server_action(inst.plugin_id, request, action) {
                out_request.write(0);
                return Err(e.to_swimble());
            }
            let key = inst.plugin_key.clone();
            let raw = cid.raw();
            notify_swift(move |d| d.plugin_action_attributed(key, raw, text));
            Ok(())
        })();
        r.map_or_else(|e| e, |()| SWIMBLE_OK)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::{HostConnection, SnapChannel, SnapUser};
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::events::HostEvent;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::manager;
    use crate::plugin_host::testing::{self, FakeCall, FakeConnection, RecordingDelegate};
    use std::sync::Arc;

    fn flush() {
        plugin_main().call_api(|| ()).unwrap();
    }

    #[test]
    fn parse_every_action() {
        use ServerAction::*;
        let ok = |j: &str| parse_action(j).unwrap_or_else(|e| panic!("{j}: {e}"));
        assert_eq!(
            ok(r#"{"action":"move","session":3,"channel":2}"#),
            Move {
                session: 3,
                channel: 2
            }
        );
        assert_eq!(
            ok(r#"{"action":"mute","session":3,"muted":true}"#),
            Mute {
                session: 3,
                muted: true
            }
        );
        assert_eq!(
            ok(r#"{"action":"deafen","session":3,"deafened":false}"#),
            Deafen {
                session: 3,
                deafened: false
            }
        );
        assert_eq!(
            ok(r#"{"action":"kick","session":3,"reason":"spam"}"#),
            Kick {
                session: 3,
                reason: "spam".into()
            }
        );
        assert_eq!(
            ok(r#"{"action":"ban","session":3}"#),
            Ban {
                session: 3,
                reason: String::new()
            }
        );
        assert_eq!(
            ok(r#"{"action":"priority_speaker","session":3,"enabled":true}"#),
            PrioritySpeaker {
                session: 3,
                enabled: true
            }
        );
        assert_eq!(
            ok(r#"{"action":"join","channel":1,"password":"pw"}"#),
            Join {
                channel: 1,
                password: Some("pw".into())
            }
        );
        assert_eq!(
            ok(r#"{"action":"join","channel":0}"#),
            Join {
                channel: 0,
                password: None
            }
        );
        assert_eq!(
            ok(r#"{"action":"listen","channels":[1,2]}"#),
            Listen {
                channels: vec![1, 2]
            }
        );
        assert_eq!(
            ok(r#"{"action":"unlisten","channels":[2]}"#),
            Unlisten { channels: vec![2] }
        );
        assert_eq!(
            ok(r#"{"action":"set_comment","comment":"<b>hi</b>"}"#),
            SetComment {
                html: "<b>hi</b>".into()
            }
        );
        assert_eq!(
            ok(r#"{"action":"set_avatar","png_base64":"iVBORw=="}"#),
            SetAvatar {
                png: vec![0x89, b'P', b'N', b'G']
            }
        );
        assert_eq!(
            ok(r#"{"action":"set_avatar","png_base64":""}"#),
            SetAvatar { png: vec![] }
        );
        assert_eq!(
            ok(
                r#"{"action":"set_whisper_target","target_id":4,"targets":[{"users":[1,2]},{"channel":3,"links":true,"group":"admin"}]}"#
            ),
            SetWhisperTarget {
                target_id: 4,
                targets: vec![
                    WhisperTargetSpec::Users(vec![1, 2]),
                    WhisperTargetSpec::Channel {
                        id: 3,
                        links: true,
                        children: false,
                        group: Some("admin".into())
                    },
                ]
            }
        );
        assert_eq!(
            ok(r#"{"action":"query_users","names":["bob"]}"#),
            QueryUsers {
                ids: vec![],
                names: vec!["bob".into()]
            }
        );
        for bad in [
            "x",
            "[]",
            r#"{"session":1}"#,
            r#"{"action":"fly"}"#,
            r#"{"action":"move","session":-1,"channel":2}"#,
            r#"{"action":"move","session":1,"channel":-2}"#,
            r#"{"action":"move","session":1}"#,
            r#"{"action":"mute","session":1,"muted":"yes"}"#,
            r#"{"action":"kick","session":1,"reason":5}"#,
            r#"{"action":"join","channel":1,"password":5}"#,
            r#"{"action":"listen","channels":[]}"#,
            r#"{"action":"listen","channels":["a"]}"#,
            r#"{"action":"set_comment"}"#,
            r#"{"action":"set_avatar","png_base64":"!!"}"#,
            r#"{"action":"set_whisper_target","target_id":0,"targets":[]}"#,
            r#"{"action":"set_whisper_target","target_id":31,"targets":[]}"#,
            r#"{"action":"set_whisper_target","target_id":1,"targets":[{"users":[]}]}"#,
            r#"{"action":"set_whisper_target","target_id":1,"targets":[{"channel":1,"links":1}]}"#,
            r#"{"action":"query_users"}"#,
            r#"{"action":"query_users","names":[""]}"#,
        ] {
            assert!(
                matches!(parse_action(bad), Err(HostError::InvalidArgument(_))),
                "{bad}"
            );
        }
        let long = format!(
            r#"{{"action":"kick","session":1,"reason":"{}"}}"#,
            "r".repeat(MAX_REASON + 1)
        );
        assert_eq!(parse_action(&long), Err(HostError::TooLarge));
    }

    fn world() -> Arc<FakeConnection> {
        let fake = FakeConnection::new();
        fake.update(|s| {
            s.synchronized = true;
            s.local_session = Some(1);
            s.channels = vec![
                Arc::new(SnapChannel {
                    id: 0,
                    name: "Root".into(),
                    ..Default::default()
                }),
                Arc::new(SnapChannel {
                    id: 2,
                    parent: Some(0),
                    name: "Lobby".into(),
                    ..Default::default()
                }),
            ];
            s.users = vec![
                Arc::new(SnapUser {
                    session: 1,
                    name: "me".into(),
                    ..Default::default()
                }),
                Arc::new(SnapUser {
                    session: 7,
                    name: "bob".into(),
                    channel_id: 2,
                    ..Default::default()
                }),
            ];
        });
        fake
    }

    #[test]
    fn targets_and_summaries() {
        let fake = world();
        let snap = fake.snapshot();
        let mv = ServerAction::Move {
            session: 7,
            channel: 2,
        };
        check_targets(&snap, &mv).unwrap();
        assert_eq!(summary(&snap, &mv), "moved bob to Lobby");
        assert_eq!(
            check_targets(
                &snap,
                &ServerAction::Move {
                    session: 8,
                    channel: 2
                }
            ),
            Err(HostError::UserNotFound)
        );
        assert_eq!(
            check_targets(
                &snap,
                &ServerAction::Listen {
                    channels: vec![2, 9]
                }
            ),
            Err(HostError::ChannelNotFound)
        );
        assert_eq!(
            summary(
                &snap,
                &ServerAction::Mute {
                    session: 7,
                    muted: false
                }
            ),
            "unmuted bob"
        );
    }

    #[test]
    fn perform_through_fake_connection() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let fake = world();
        let conn = fake.clone() as Arc<dyn HostConnection>;
        let c = m.connections.register(&conn, 1);
        m.set_focused_connection(Some(c));
        flush();
        let vt = vtable().unwrap();
        let perform = vt.perform.unwrap();
        let mut req = 99u64;
        let nocap = new_instance(PluginId(9970), "sa-nocap", SWIMBLE_CAP_UI);
        let mv = SwimbleStr::new(r#"{"action":"move","session":7,"channel":2}"#);
        assert_eq!(
            unsafe { perform(nocap.as_host_ptr(), c.raw(), mv, &mut req) },
            SWIMBLE_DENIED
        );

        let plugin = m
            .activate(testing::fake_extension_activation(
                "sa-rt",
                SWIMBLE_CAP_SERVER_ACTIONS,
            ))
            .unwrap();
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        flush();
        d.take();
        testing::fake_log_take();

        assert_eq!(
            unsafe { perform(h, c.raw(), mv, std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { perform(h, c.raw(), SwimbleStr::new("{}"), &mut req) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(req, 0);
        assert_eq!(unsafe { perform(h, 4242, mv, &mut req) }, SWIMBLE_NOT_FOUND);
        assert_eq!(
            unsafe {
                perform(
                    h,
                    c.raw(),
                    SwimbleStr::new(r#"{"action":"kick","session":99}"#),
                    &mut req,
                )
            },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(unsafe { perform(h, c.raw(), mv, &mut req) }, SWIMBLE_OK);
        let request = req;
        assert!(request > 0);
        assert_eq!(
            fake.calls(),
            vec![FakeCall::ServerAction {
                plugin: plugin.id,
                request,
                action: ServerAction::Move {
                    session: 7,
                    channel: 2
                },
            }]
        );
        flush();
        // Only this plugin's entries: unrelated tests may post to the
        // delegate concurrently.
        let mine = |calls: Vec<String>| -> Vec<String> {
            calls
                .into_iter()
                .filter(|c| c.contains(":sa-rt:"))
                .collect()
        };
        assert_eq!(
            mine(d.take()),
            vec![format!(
                "plugin_action_attributed:sa-rt:{}:moved bob to Lobby",
                c.raw()
            )]
        );
        // The connection reports the result; only this plugin sees it.
        m.events.post(HostEvent::ServerActionResult {
            conn: c,
            plugin: plugin.id,
            request,
            status: SWIMBLE_DENIED,
            json: Arc::from(r#"{"error":"permission denied"}"#),
        });
        flush();
        flush();
        assert_eq!(
            testing::fake_log_take(),
            vec![format!(
                r#"ev:{}:{}:{request}:{}:{{"error":"permission denied"}}"#,
                SWIMBLE_EV_SERVER_ACTION_RESULT,
                c.raw(),
                SWIMBLE_DENIED
            )]
        );
        // Connection refuses: error, request 0, no attribution.
        *fake.fail_with.lock() = Some(HostError::Busy);
        assert_eq!(unsafe { perform(h, c.raw(), mv, &mut req) }, SWIMBLE_BUSY);
        assert_eq!(req, 0);
        *fake.fail_with.lock() = None;
        // Unsynchronized connection.
        fake.update(|s| s.synchronized = false);
        assert_eq!(unsafe { perform(h, c.raw(), mv, &mut req) }, SWIMBLE_BUSY);
        flush();
        assert!(mine(d.take()).is_empty());

        m.deactivate(plugin.id).unwrap();
        m.connections.retire(c);
        m.set_focused_connection(None);
        flush();
        m.set_delegate(prev);
    }
}
