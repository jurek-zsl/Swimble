//! `swimble.shortcuts` — Plugin actions bindable in Swimble's Shortcuts settings.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_SHORTCUTS`. `declare` validates
//!   `[{"id","label","hold"?}]` (at most [`MAX_ACTIONS`]; ids
//!   `[A-Za-z0-9_.-]{1,64}`, unique; non-empty label ≤ 128 B; `hold` bool,
//!   default false), replaces the plugin's declared actions and forwards the
//!   normalized list to Swift with `PluginUiDelegate::shortcuts_changed(
//!   plugin_key, json)` — Swift owns the bindings (GlobalPTT); plugins never
//!   see raw keys. Forwarding is posted to plugin-main in call order.
//! * Presses arrive via `PluginManagerFfi::shortcut_pressed` →
//!   [`shortcut_pressed`] → `SWIMBLE_EV_SHORTCUT` (connection -1, id 0,
//!   value 1 press / 0 release, JSON `{"action"}`). Releases of non-`hold`
//!   actions are dropped. Undeclared actions or plugins that are not
//!   attached are `NotFound`; a revoked capability is `Denied`.
//! * Swift pushes the user's current bindings with
//!   `PluginManagerFfi::set_shortcut_bindings` → [`set_bindings`]
//!   (`{"action_id":"⌥F5"|null}`, kept per plugin key across re-enables);
//!   `get_bindings` returns an object with every *declared* action id mapped
//!   to its binding or null.
//! * On detach ([`forget_plugin`]) the declarations are dropped and Swift
//!   gets `shortcuts_changed(key, "[]")`.

use super::ui::support::{self, arg_str, notify_swift, post_to_plugin};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ui_tree::is_valid_window_id;
use crate::plugin_host::ext::{
    ffi_status_buf, ffi_status_cap, write_buf, HostInstance, OwnedEvent,
};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, HostError, PluginState};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_SHORTCUTS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_SHORTCUTS_VERSION;
/// Declared actions per plugin.
pub const MAX_ACTIONS: usize = 64;

static VTABLE: SwimbleShortcutsV1 = SwimbleShortcutsV1 {
    struct_size: struct_size_of::<SwimbleShortcutsV1>(),
    declare: Some(sc_declare),
    get_bindings: Some(sc_get_bindings),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleShortcutsV1> {
    Some(&VTABLE)
}

/// One declared action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub hold: bool,
}

struct Declared {
    plugin_id: PluginId,
    actions: Vec<Action>,
}

#[derive(Default)]
struct State {
    declared: HashMap<String, Declared>,
    /// Bindings pushed by Swift, per plugin key.
    bindings: HashMap<String, Map<String, Value>>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Validate a declaration list.
pub(crate) fn parse_actions(json: &str) -> Result<Vec<Action>, i32> {
    if json.len() > 64 * 1024 {
        return Err(SWIMBLE_TOO_LARGE);
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json) else {
        return Err(SWIMBLE_INVALID_ARG);
    };
    if items.len() > MAX_ACTIONS {
        return Err(SWIMBLE_TOO_LARGE);
    }
    let mut out: Vec<Action> = Vec::with_capacity(items.len());
    for item in &items {
        let o = item.as_object().ok_or(SWIMBLE_INVALID_ARG)?;
        let id = o
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| is_valid_window_id(id))
            .ok_or(SWIMBLE_INVALID_ARG)?;
        if out.iter().any(|a| a.id == id) {
            return Err(SWIMBLE_INVALID_ARG);
        }
        let label = support::opt_string(o, "label", 128)?
            .filter(|l| !l.trim().is_empty())
            .ok_or(SWIMBLE_INVALID_ARG)?;
        let hold = support::opt_bool(o, "hold", false)?;
        out.push(Action {
            id: id.to_string(),
            label,
            hold,
        });
    }
    Ok(out)
}

fn actions_json(actions: &[Action]) -> String {
    Value::Array(
        actions
            .iter()
            .map(|a| serde_json::json!({"id": a.id, "label": a.label, "hold": a.hold}))
            .collect(),
    )
    .to_string()
}

/// The declared actions of a plugin key (empty if none or detached).
pub fn declared(plugin_key: &str) -> Vec<Action> {
    state()
        .lock()
        .declared
        .get(plugin_key)
        .map(|d| d.actions.clone())
        .unwrap_or_default()
}

unsafe extern "C" fn sc_declare(host: HostPtr, json: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_SHORTCUTS, |inst| {
        let actions = match arg_str(json).and_then(parse_actions) {
            Ok(a) => a,
            Err(e) => return e,
        };
        let json = actions_json(&actions);
        let mut st = state().lock();
        if super::ui::is_retired(inst) {
            return SWIMBLE_DETACHED;
        }
        st.declared.insert(
            inst.plugin_key.clone(),
            Declared {
                plugin_id: inst.plugin_id,
                actions,
            },
        );
        let key = inst.plugin_key.clone();
        notify_swift(move |d| d.shortcuts_changed(key, json));
        SWIMBLE_OK
    })
}

/// Bindings JSON for `inst`: every declared action → binding or null.
fn bindings_json(inst: &HostInstance) -> String {
    let st = state().lock();
    let mut out = Map::new();
    if let Some(d) = st
        .declared
        .get(&inst.plugin_key)
        .filter(|d| d.plugin_id == inst.plugin_id)
    {
        let b = st.bindings.get(&inst.plugin_key);
        for a in &d.actions {
            let v = b.and_then(|b| b.get(&a.id)).cloned().unwrap_or(Value::Null);
            out.insert(a.id.clone(), v);
        }
    }
    Value::Object(out).to_string()
}

unsafe extern "C" fn sc_get_bindings(host: HostPtr, out: *mut SwimbleBuf) -> i32 {
    ffi_status_buf(host, SWIMBLE_CAP_SHORTCUTS, out, |inst, out| {
        write_buf(out, bindings_json(inst).as_bytes())
    })
}

/// Store the user's bindings for a plugin's actions (from Swift):
/// `{"action_id":"⌥F5"|null}`. Replaces earlier bindings of that key.
pub fn set_bindings(plugin_key: &str, json: &str) -> Result<(), HostError> {
    let bad = || HostError::InvalidArgument("bindings must be {\"action\": string|null}".into());
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(json) else {
        return Err(bad());
    };
    if obj
        .values()
        .any(|v| !matches!(v, Value::String(_) | Value::Null))
    {
        return Err(bad());
    }
    state().lock().bindings.insert(plugin_key.to_string(), obj);
    Ok(())
}

/// Deliver a bound shortcut press/release.
pub fn shortcut_pressed(plugin_key: &str, action: &str, pressed: bool) -> Result<(), HostError> {
    let plugin = manager()
        .plugin_by_key(plugin_key)
        .filter(|p| p.state() == PluginState::Active)
        .ok_or_else(|| HostError::NotFound(format!("plugin {plugin_key}")))?;
    let att = plugin
        .attachment()
        .ok_or_else(|| HostError::NotFound(format!("plugin {plugin_key} is not attached")))?;
    if att.instance.granted_caps() & SWIMBLE_CAP_SHORTCUTS == 0 {
        return Err(HostError::Denied("shortcuts".into()));
    }
    let hold = {
        let st = state().lock();
        st.declared
            .get(plugin_key)
            .filter(|d| d.plugin_id == plugin.id)
            .and_then(|d| d.actions.iter().find(|a| a.id == action))
            .map(|a| a.hold)
            .ok_or_else(|| HostError::NotFound(format!("action {action}")))?
    };
    if !pressed && !hold {
        return Ok(());
    }
    let ev = OwnedEvent::new(
        SWIMBLE_EV_SHORTCUT,
        -1,
        0,
        i64::from(pressed),
        serde_json::json!({ "action": action }).to_string(),
    );
    if post_to_plugin(plugin.id, ev) {
        Ok(())
    } else {
        Err(HostError::Internal("plugin-main stopped".into()))
    }
}

/// Drop the declarations of a detached plugin and tell Swift.
pub fn forget_plugin(instance: &HostInstance) {
    let mut st = state().lock();
    let mine = st
        .declared
        .get(&instance.plugin_key)
        .is_some_and(|d| d.plugin_id == instance.plugin_id);
    if mine {
        st.declared.remove(&instance.plugin_key);
        let key = instance.plugin_key.clone();
        notify_swift(move |d| d.shortcuts_changed(key, "[]".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::testing::{self, RecordingDelegate};

    fn flush() {
        plugin_main().call_api(|| ()).unwrap();
    }

    #[test]
    fn parse_rules() {
        let a = parse_actions(
            r#"[{"id":"air","label":"Airhorn"},{"id":"ptt","label":"Talk","hold":true}]"#,
        )
        .unwrap();
        assert_eq!(a.len(), 2);
        assert!(!a[0].hold && a[1].hold);
        assert_eq!(parse_actions("[]").unwrap(), vec![]);
        for bad in [
            "{}",
            "[1]",
            r#"[{"label":"x"}]"#,
            r#"[{"id":"a b","label":"x"}]"#,
            r#"[{"id":"a","label":""}]"#,
            r#"[{"id":"a","label":"x","hold":1}]"#,
            r#"[{"id":"a","label":"x"},{"id":"a","label":"y"}]"#,
        ] {
            assert_eq!(parse_actions(bad).err(), Some(SWIMBLE_INVALID_ARG), "{bad}");
        }
        let many: Vec<_> = (0..=MAX_ACTIONS)
            .map(|i| serde_json::json!({"id": format!("a{i}"), "label": "x"}))
            .collect();
        assert_eq!(
            parse_actions(&Value::Array(many).to_string()).err(),
            Some(SWIMBLE_TOO_LARGE)
        );
    }

    #[test]
    fn bindings_validation() {
        assert!(set_bindings("sc-b", r#"{"a":"⌥F5","b":null}"#).is_ok());
        assert!(set_bindings("sc-b", r#"{"a":5}"#).is_err());
        assert!(set_bindings("sc-b", "[]").is_err());
        state().lock().bindings.remove("sc-b");
    }

    #[test]
    fn declare_bind_press() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let vt = vtable().unwrap();
        let nocap = new_instance(PluginId(9950), "sc-nocap", SWIMBLE_CAP_UI);
        assert_eq!(
            unsafe { vt.declare.unwrap()(nocap.as_host_ptr(), SwimbleStr::new("[]")) },
            SWIMBLE_DENIED
        );
        let mut buf = SwimbleBuf::ZERO;
        assert_eq!(
            unsafe { vt.get_bindings.unwrap()(nocap.as_host_ptr(), &mut buf) },
            SWIMBLE_DENIED
        );

        let plugin = m
            .activate(testing::fake_extension_activation(
                "sc-rt",
                SWIMBLE_CAP_SHORTCUTS,
            ))
            .unwrap();
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        flush();
        d.take();
        testing::fake_log_take();
        assert_eq!(
            unsafe { vt.declare.unwrap()(h, SwimbleStr::new("nope")) },
            SWIMBLE_INVALID_ARG
        );
        let decl = r#"[{"id":"air","label":"Airhorn"},{"id":"ptt","label":"Talk","hold":true}]"#;
        assert_eq!(
            unsafe { vt.declare.unwrap()(h, SwimbleStr::new(decl)) },
            SWIMBLE_OK
        );
        flush();
        assert_eq!(
            d.take(),
            vec![format!(
                r#"shortcuts_changed:sc-rt:[{{"hold":false,"id":"air","label":"Airhorn"}},{{"hold":true,"id":"ptt","label":"Talk"}}]"#
            )]
        );
        set_bindings("sc-rt", r#"{"air":"⌥F5","gone":"F1"}"#).unwrap();
        assert_eq!(
            unsafe { vt.get_bindings.unwrap()(h, std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(unsafe { vt.get_bindings.unwrap()(h, &mut buf) }, SWIMBLE_OK);
        let s = unsafe { std::str::from_utf8(std::slice::from_raw_parts(buf.ptr, buf.len)) }
            .unwrap()
            .to_string();
        unsafe { crate::plugin_host::ext::release_buf(&mut buf) };
        assert_eq!(s, r#"{"air":"⌥F5","ptt":null}"#);

        shortcut_pressed("sc-rt", "air", true).unwrap();
        shortcut_pressed("sc-rt", "air", false).unwrap(); // dropped (not hold)
        shortcut_pressed("sc-rt", "ptt", true).unwrap();
        shortcut_pressed("sc-rt", "ptt", false).unwrap();
        assert!(matches!(
            shortcut_pressed("sc-rt", "nope", true),
            Err(HostError::NotFound(_))
        ));
        assert!(matches!(
            shortcut_pressed("nobody", "air", true),
            Err(HostError::NotFound(_))
        ));
        flush();
        let k = SWIMBLE_EV_SHORTCUT;
        assert_eq!(
            testing::fake_log_take(),
            vec![
                format!(r#"ev:{k}:-1:0:1:{{"action":"air"}}"#),
                format!(r#"ev:{k}:-1:0:1:{{"action":"ptt"}}"#),
                format!(r#"ev:{k}:-1:0:0:{{"action":"ptt"}}"#),
            ]
        );
        m.set_grants("sc-rt", 0).unwrap();
        flush();
        assert!(matches!(
            shortcut_pressed("sc-rt", "air", true),
            Err(HostError::Denied(_))
        ));
        d.take();
        m.deactivate(plugin.id).unwrap();
        flush();
        assert!(d.take().contains(&"shortcuts_changed:sc-rt:[]".to_string()));
        assert!(declared("sc-rt").is_empty());
        state().lock().bindings.remove("sc-rt");
        m.set_delegate(prev);
    }
}
