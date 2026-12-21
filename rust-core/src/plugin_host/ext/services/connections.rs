//! `swimble.connections` — Connection discovery and binding requests.
//!
//! # Contract
//! * Visibility follows the plugin's [`crate::plugin_host::binding::Binding`]:
//!   with `BoundConnection` only the bound id is listed/accessible (others are
//!   `SWIMBLE_NOT_FOUND`); `AllConnections` requires `SWIMBLE_CAP_MULTI_CONNECTION`.
//! * `get_bound` reports the plugin's active connection (the bound one; under
//!   `AllConnections` the focused/first live one, matching
//!   `SWIMBLE_EV_BINDING_CHANGED`). `get_focused` reports
//!   `ConnectionRegistry::focused` even when the plugin cannot see it, so a
//!   plugin can offer `request_bind` for the focused window.
//! * `list`, `title`, `get_user`, `get_channel` render JSON from
//!   `HostConnection::snapshot()` (comment/description omitted unless known).
//! * `request_bind` asks Swift via `PluginUiDelegate::request_bind(plugin_key,
//!   conn)`; if the user accepts, Swift calls
//!   `PluginManagerFfi::bind_to_connection`, and the manager delivers
//!   `SWIMBLE_EV_BINDING_CHANGED`. A declined request produces no event.
//!   Unknown/dead connections are `SWIMBLE_NOT_FOUND`; asking for the
//!   connection the plugin already uses is `SWIMBLE_OK` without a prompt.
//!
//! No capability is needed. Stand-alone host instances (no loaded plugin)
//! see no connections.

use super::core::loaded_plugin;
use crate::plugin_host::connections::{
    BlobState, ConnId, ConnSnapshot, HostConnection, SnapChannel, SnapUser,
};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status, ffi_status_buf, write_buf, HostInstance};
use crate::plugin_host::mumble_ffi::TalkingState;
use crate::plugin_host::{manager, HostError};
use serde_json::{json, Map, Value};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_CONNECTIONS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_CONNECTIONS_VERSION;

static VTABLE: SwimbleConnectionsV1 = SwimbleConnectionsV1 {
    struct_size: struct_size_of::<SwimbleConnectionsV1>(),
    get_bound: Some(conn_get_bound),
    get_focused: Some(conn_get_focused),
    list: Some(conn_list),
    title: Some(conn_title),
    request_bind: Some(conn_request_bind),
    get_user: Some(conn_get_user),
    get_channel: Some(conn_get_channel),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleConnectionsV1> {
    Some(&VTABLE)
}

// ---------------------------------------------------------------------------
// JSON rendering (also used by `ext::to_swimble_event`)
// ---------------------------------------------------------------------------

/// JSON description of one user (see `get_user` in the header).
pub fn user_value(u: &SnapUser) -> Value {
    let mut m = Map::new();
    m.insert("session".into(), json!(u.session));
    m.insert("name".into(), json!(u.name));
    m.insert("user_id".into(), json!(u.user_id));
    m.insert("channel".into(), json!(u.channel_id));
    m.insert("hash".into(), json!(u.cert_hash));
    match &u.comment {
        BlobState::Known(c) => {
            m.insert("comment".into(), json!(&**c));
        }
        // Fetched on demand: `get_user` requests it, a later call has it.
        BlobState::Unsynchronized => {
            m.insert("comment_pending".into(), json!(true));
        }
        BlobState::Absent => {}
    }
    m.insert("mute".into(), json!(u.is_muted));
    m.insert("deaf".into(), json!(u.is_deafened));
    m.insert("self_mute".into(), json!(u.self_mute));
    m.insert("self_deaf".into(), json!(u.self_deaf));
    m.insert("suppressed".into(), json!(u.suppressed));
    m.insert("priority".into(), json!(u.priority));
    m.insert("recording".into(), json!(u.recording));
    let talking = !matches!(
        u.talking,
        TalkingState::PASSIVE | TalkingState::INVALID | TalkingState::TALKING_MUTED
    );
    m.insert("talking".into(), json!(talking));
    m.insert("talking_state".into(), json!(u.talking));
    m.insert("has_texture".into(), json!(u.texture_known));
    m.insert("listening".into(), json!(u.listening));
    Value::Object(m)
}

/// JSON description of one channel (see `get_channel` in the header).
pub fn channel_value(c: &SnapChannel) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(c.id));
    m.insert("parent".into(), json!(c.parent));
    m.insert("name".into(), json!(c.name));
    match &c.description {
        BlobState::Known(d) => {
            m.insert("description".into(), json!(&**d));
        }
        // Fetched on demand: `get_channel` requests it, a later call has it.
        BlobState::Unsynchronized => {
            m.insert("description_pending".into(), json!(true));
        }
        BlobState::Absent => {}
    }
    m.insert("position".into(), json!(c.position));
    m.insert("temporary".into(), json!(c.temporary));
    m.insert("links".into(), json!(c.links));
    m.insert("max_users".into(), json!(c.max_users));
    Value::Object(m)
}

fn conn_value(id: ConnId, snap: &ConnSnapshot, focused: bool, bound: bool) -> Value {
    json!({
        "id": id.raw(),
        "title": snap.title,
        "host": snap.host,
        "port": snap.port,
        "synchronized": snap.synchronized,
        "focused": focused,
        "bound": bound,
        "local_session": snap.local_session,
    })
}

/// Snapshot and connection of `raw` if visible to `instance`'s plugin.
fn visible_connection(
    instance: &HostInstance,
    raw: i32,
) -> Result<
    (
        std::sync::Arc<ConnSnapshot>,
        std::sync::Arc<dyn HostConnection>,
    ),
    HostError,
> {
    let plugin = loaded_plugin(instance).ok_or(HostError::ConnectionNotFound)?;
    let (_, conn) = manager().resolve_connection(&plugin, raw)?;
    Ok((conn.snapshot(), conn))
}

/// Snapshot of `raw` if visible to `instance`'s plugin.
fn visible_snapshot(
    instance: &HostInstance,
    raw: i32,
) -> Result<std::sync::Arc<ConnSnapshot>, HostError> {
    let plugin = loaded_plugin(instance).ok_or(HostError::ConnectionNotFound)?;
    let (_, conn) = manager().resolve_connection(&plugin, raw)?;
    Ok(conn.snapshot())
}

/// JSON array for `list` as seen by `instance`.
pub fn list_json(instance: &HostInstance) -> Result<String, HostError> {
    let m = manager();
    let Some(plugin) = loaded_plugin(instance) else {
        return Ok("[]".into());
    };
    let focused = m.connections.focused();
    let active = plugin.active_connection(m);
    let items: Vec<Value> = m
        .connections
        .list()
        .into_iter()
        .filter(|id| plugin.admits(*id))
        .filter_map(|id| {
            let c = m.connections.get(id)?;
            Some(conn_value(
                id,
                &c.snapshot(),
                focused == Some(id),
                active == Some(id),
            ))
        })
        .collect();
    Ok(Value::Array(items).to_string())
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

unsafe extern "C" fn conn_get_bound(host: HostPtr, out_conn: *mut i32) -> swimble_status_t {
    ffi_status(host, |inst| {
        if out_conn.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        let m = manager();
        let active = loaded_plugin(inst)
            .and_then(|p| p.active_connection(m))
            .filter(|c| m.connections.get(*c).is_some());
        match active {
            Some(c) => {
                out_conn.write(c.raw());
                SWIMBLE_OK
            }
            None => SWIMBLE_NOT_FOUND,
        }
    })
}

unsafe extern "C" fn conn_get_focused(host: HostPtr, out_conn: *mut i32) -> swimble_status_t {
    ffi_status(host, |_| {
        if out_conn.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        let m = manager();
        match m
            .connections
            .focused()
            .filter(|c| m.connections.get(*c).is_some())
        {
            Some(c) => {
                out_conn.write(c.raw());
                SWIMBLE_OK
            }
            None => SWIMBLE_NOT_FOUND,
        }
    })
}

unsafe extern "C" fn conn_list(host: HostPtr, out_json: *mut SwimbleBuf) -> swimble_status_t {
    ffi_status_buf(host, 0, out_json, |inst, out| match list_json(inst) {
        Ok(s) => write_buf(out, s.as_bytes()),
        Err(e) => e.to_swimble(),
    })
}

unsafe extern "C" fn conn_title(
    host: HostPtr,
    conn: i32,
    out_text: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, 0, out_text, |inst, out| {
        match visible_snapshot(inst, conn) {
            Ok(s) => write_buf(out, s.title.as_bytes()),
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn conn_request_bind(host: HostPtr, conn: i32) -> swimble_status_t {
    ffi_status(host, |inst| {
        let m = manager();
        let Some(plugin) = loaded_plugin(inst) else {
            return SWIMBLE_NOT_FOUND;
        };
        if m.connections.get(ConnId(conn)).is_none() {
            return SWIMBLE_NOT_FOUND;
        }
        if plugin.binding().bound() == Some(ConnId(conn)) {
            return SWIMBLE_OK;
        }
        let Some(d) = m.delegate() else {
            return SWIMBLE_UNSUPPORTED;
        };
        d.request_bind(inst.plugin_key.clone(), conn);
        SWIMBLE_OK
    })
}

unsafe extern "C" fn conn_get_user(
    host: HostPtr,
    conn: i32,
    session: u32,
    out_json: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, 0, out_json, |inst, out| {
        let (snap, host_conn) = match visible_connection(inst, conn) {
            Ok(s) => s,
            Err(e) => return e.to_swimble(),
        };
        match snap.user(session) {
            Some(u) => {
                if u.comment == BlobState::Unsynchronized {
                    host_conn.request_blobs(&[session], &[]);
                }
                write_buf(out, user_value(u).to_string().as_bytes())
            }
            None => SWIMBLE_NOT_FOUND,
        }
    })
}

unsafe extern "C" fn conn_get_channel(
    host: HostPtr,
    conn: i32,
    channel: i32,
    out_json: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, 0, out_json, |inst, out| {
        let (snap, host_conn) = match visible_connection(inst, conn) {
            Ok(s) => s,
            Err(e) => return e.to_swimble(),
        };
        match snap.channel(channel) {
            Some(c) => {
                if c.description == BlobState::Unsynchronized {
                    host_conn.request_blobs(&[], &[c.id as u32]);
                }
                write_buf(out, channel_value(c).to_string().as_bytes())
            }
            None => SWIMBLE_NOT_FOUND,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::{BlobState, HostConnection};
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ext::services::core::tests::buf_string;
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::testing::{self, FakeConnection, RecordingDelegate};
    use std::sync::Arc;

    #[test]
    fn user_and_channel_json() {
        let u = SnapUser {
            session: 4,
            name: "Al".into(),
            channel_id: 2,
            user_id: Some(9),
            comment: BlobState::Known("hi".into()),
            talking: TalkingState::SHOUTING,
            ..Default::default()
        };
        let v = user_value(&u);
        assert_eq!(v["session"], 4);
        assert_eq!(v["user_id"], 9);
        assert_eq!(v["comment"], "hi");
        assert_eq!(v["talking"], true);
        let u2 = SnapUser {
            comment: BlobState::Unsynchronized,
            ..Default::default()
        };
        let v2 = user_value(&u2);
        assert!(v2.get("comment").is_none());
        assert_eq!(v2["user_id"], Value::Null);
        assert_eq!(v2["talking"], false);
        let c = SnapChannel {
            id: 0,
            parent: None,
            name: "Root".into(),
            links: vec![3],
            ..Default::default()
        };
        let v = channel_value(&c);
        assert_eq!(v["parent"], Value::Null);
        assert_eq!(v["links"], json!([3]));
        assert!(v.get("description").is_none());
    }

    #[test]
    fn standalone_instance_sees_nothing() {
        let inst = new_instance(PluginId(9200), "conn-standalone", 0);
        let vt = vtable().unwrap();
        let h = inst.as_host_ptr();
        let mut c = 77;
        assert_eq!(
            unsafe { (vt.get_bound.unwrap())(h, &mut c) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(c, 77);
        assert_eq!(
            unsafe { (vt.get_bound.unwrap())(h, std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        let mut b = SwimbleBuf::ZERO;
        assert_eq!(unsafe { (vt.list.unwrap())(h, &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), "[]");
        assert_eq!(
            unsafe { (vt.title.unwrap())(h, 0, &mut b) },
            SWIMBLE_NOT_FOUND
        );
        assert!(b.ptr.is_null());
        assert_eq!(
            unsafe { (vt.request_bind.unwrap())(h, 0) },
            SWIMBLE_NOT_FOUND
        );
    }

    #[test]
    fn bound_plugin_view() {
        let _g = testing::fake_lock();
        let m = manager();
        let a = FakeConnection::new();
        a.update(|s| {
            s.synchronized = true;
            s.title = "Server A".into();
            s.host = "a.example".into();
            s.port = 64738;
            s.local_session = Some(1);
            s.users = vec![Arc::new(SnapUser {
                session: 1,
                name: "me".into(),
                ..Default::default()
            })];
            s.channels = vec![Arc::new(SnapChannel {
                id: 0,
                name: "Root".into(),
                ..Default::default()
            })];
        });
        let a_dyn: Arc<dyn HostConnection> = a.clone();
        let ia = m.connections.register(&a_dyn, 1);
        let b = FakeConnection::new();
        b.update(|s| s.title = "Server B".into());
        let b_dyn: Arc<dyn HostConnection> = b.clone();
        let ib = m.connections.register(&b_dyn, 1);

        let plugin = m
            .activate(testing::fake_extension_activation("conn-bound", 0))
            .unwrap();
        if plugin.binding().bound() != Some(ia) {
            m.bind_to_connection("conn-bound", ia).unwrap();
            plugin_main().call_api(|| ()).unwrap();
        }
        let inst = plugin.attachment().unwrap().instance;
        let h = inst.as_host_ptr();
        let vt = vtable().unwrap();

        let mut c = -5;
        assert_eq!(unsafe { (vt.get_bound.unwrap())(h, &mut c) }, SWIMBLE_OK);
        assert_eq!(c, ia.raw());

        let prev_focus = m.connections.set_focused(Some(ib));
        assert_eq!(unsafe { (vt.get_focused.unwrap())(h, &mut c) }, SWIMBLE_OK);
        assert_eq!(c, ib.raw());

        let mut buf = SwimbleBuf::ZERO;
        assert_eq!(unsafe { (vt.list.unwrap())(h, &mut buf) }, SWIMBLE_OK);
        let list: Value = serde_json::from_str(&buf_string(&mut buf)).unwrap();
        let arr = list.as_array().unwrap();
        assert_eq!(arr.len(), 1, "{list}");
        assert_eq!(arr[0]["id"], ia.raw());
        assert_eq!(arr[0]["title"], "Server A");
        assert_eq!(arr[0]["bound"], true);
        assert_eq!(arr[0]["focused"], false);
        assert_eq!(arr[0]["local_session"], 1);
        assert_eq!(arr[0]["port"], 64738);

        assert_eq!(
            unsafe { (vt.title.unwrap())(h, ia.raw(), &mut buf) },
            SWIMBLE_OK
        );
        assert_eq!(buf_string(&mut buf), "Server A");
        assert_eq!(
            unsafe { (vt.title.unwrap())(h, ib.raw(), &mut buf) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt.get_user.unwrap())(h, ia.raw(), 1, &mut buf) },
            SWIMBLE_OK
        );
        let u: Value = serde_json::from_str(&buf_string(&mut buf)).unwrap();
        assert_eq!(u["name"], "me");
        assert_eq!(
            unsafe { (vt.get_user.unwrap())(h, ia.raw(), 99, &mut buf) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt.get_user.unwrap())(h, ib.raw(), 1, &mut buf) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt.get_channel.unwrap())(h, ia.raw(), 0, &mut buf) },
            SWIMBLE_OK
        );
        let ch: Value = serde_json::from_str(&buf_string(&mut buf)).unwrap();
        assert_eq!(ch["name"], "Root");
        assert_eq!(
            unsafe { (vt.get_channel.unwrap())(h, ia.raw(), 5, &mut buf) },
            SWIMBLE_NOT_FOUND
        );

        // request_bind
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        assert_eq!(
            unsafe { (vt.request_bind.unwrap())(h, ia.raw()) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { (vt.request_bind.unwrap())(h, ib.raw()) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { (vt.request_bind.unwrap())(h, 999_999) },
            SWIMBLE_NOT_FOUND
        );
        let calls: Vec<_> = d
            .take()
            .into_iter()
            .filter(|c| c.starts_with("request_bind"))
            .collect();
        assert_eq!(calls, vec![format!("request_bind:conn-bound:{}", ib.raw())]);
        m.set_delegate(None);
        assert_eq!(
            unsafe { (vt.request_bind.unwrap())(h, ib.raw()) },
            SWIMBLE_UNSUPPORTED
        );
        m.set_delegate(prev);

        m.connections.set_focused(prev_focus);
        m.deactivate(plugin.id).unwrap();
        assert_eq!(
            unsafe { (vt.get_bound.unwrap())(h, &mut c) },
            SWIMBLE_DETACHED
        );
        m.connections.retire(ia);
        m.connections.retire(ib);
        testing::fake_log_take();
    }
}
