//! `swimble.prompts` — Rate-limited native prompt sheets.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_PROMPTS`. At most one visible prompt per plugin and at
//!   most [`MAX_PER_MINUTE`] per minute (`SWIMBLE_RATE_LIMITED` for both).
//!   Request ids are per-process unique `u64`s. Without a Swift delegate
//!   `show` is `SWIMBLE_UNSUPPORTED` (nobody could answer).
//! * `show` validates the JSON (`{"title","message"?,"buttons":[{"id","label",
//!   "role"?}],"fields"?:[{"id","type":"text|secure|toggle","label"?,
//!   "value"?}],"conn"?}`; 1–[`MAX_BUTTONS`] buttons with unique ids, at most
//!   [`MAX_FIELDS`] fields with unique ids, `conn` visible to the plugin) and
//!   calls `PluginUiDelegate::show_prompt(plugin_key, request, json)` with the
//!   normalized JSON; Swift titles it "‹Plugin› asks".
//! * Swift answers through `PluginManagerFfi::prompt_result` → [`prompt_result`]
//!   → `SWIMBLE_EV_PROMPT_RESULT` (connection -1, id = request, value = index
//!   of the chosen button, -1 when cancelled; JSON `{"button","fields":{...}}`
//!   or `{"cancelled":true}`). `cancel` → delegate `cancel_prompt` and a
//!   `{"cancelled":true}` result. Unknown/foreign requests are
//!   `SWIMBLE_NOT_FOUND`.
//! * On detach ([`forget_plugin`], via `ui::clear_plugin`) a visible prompt is
//!   withdrawn from Swift; late answers then report `NotFound`.
//!   A visible prompt left behind by an earlier instance of the same plugin
//!   key is withdrawn (`cancel_prompt`) and replaced instead of making `show`
//!   `SWIMBLE_RATE_LIMITED`. Instances already cleaned up get
//!   `SWIMBLE_DETACHED`.

use super::ui::support::{self, arg_str, notify_swift, post_to_plugin, RateWindow};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status_cap, HostInstance, OwnedEvent};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, HostError};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_PROMPTS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_PROMPTS_VERSION;
/// Prompts per plugin per minute.
pub const MAX_PER_MINUTE: usize = 5;
/// Buttons per prompt.
pub const MAX_BUTTONS: usize = 4;
/// Fields per prompt.
pub const MAX_FIELDS: usize = 8;
/// Largest prompt JSON.
pub const MAX_JSON: usize = 64 * 1024;

static VTABLE: SwimblePromptsV1 = SwimblePromptsV1 {
    struct_size: struct_size_of::<SwimblePromptsV1>(),
    show: Some(prompt_show),
    cancel: Some(prompt_cancel),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimblePromptsV1> {
    Some(&VTABLE)
}

struct Visible {
    request: u64,
    plugin_id: PluginId,
    buttons: Vec<String>,
}

#[derive(Default)]
struct State {
    /// Visible prompt per plugin key.
    visible: HashMap<String, Visible>,
    /// Rate windows per plugin key.
    rate: HashMap<String, RateWindow>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

fn unique_id(v: &Map<String, Value>, seen: &mut Vec<String>) -> Result<String, i32> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .ok_or(SWIMBLE_INVALID_ARG)?;
    if seen.iter().any(|s| s == id) {
        return Err(SWIMBLE_INVALID_ARG);
    }
    seen.push(id.to_string());
    Ok(id.to_string())
}

/// Validate and normalize a prompt description. Returns the JSON forwarded
/// to Swift and the button ids in order. `conn` visibility is checked by
/// the caller.
pub(crate) fn normalize_prompt(json: &str) -> Result<(Map<String, Value>, Vec<String>), i32> {
    let obj = support::parse_object(json, MAX_JSON)?;
    let mut out = Map::new();
    let title = support::opt_string(&obj, "title", 256)?
        .filter(|t| !t.trim().is_empty())
        .ok_or(SWIMBLE_INVALID_ARG)?;
    out.insert("title".into(), Value::String(title));
    if let Some(m) = support::opt_string(&obj, "message", 8192)? {
        out.insert("message".into(), Value::String(m));
    }
    let buttons = obj
        .get("buttons")
        .and_then(Value::as_array)
        .ok_or(SWIMBLE_INVALID_ARG)?;
    if buttons.is_empty() || buttons.len() > MAX_BUTTONS {
        return Err(SWIMBLE_INVALID_ARG);
    }
    let mut ids = Vec::new();
    let mut norm_buttons = Vec::new();
    for b in buttons {
        let b = b.as_object().ok_or(SWIMBLE_INVALID_ARG)?;
        let id = unique_id(b, &mut ids)?;
        let label = support::opt_string(b, "label", 128)?
            .filter(|l| !l.is_empty())
            .ok_or(SWIMBLE_INVALID_ARG)?;
        let role = support::opt_string(b, "role", 32)?.unwrap_or_else(|| "default".into());
        if !matches!(role.as_str(), "default" | "cancel" | "destructive") {
            return Err(SWIMBLE_INVALID_ARG);
        }
        norm_buttons.push(serde_json::json!({"id": id, "label": label, "role": role}));
    }
    out.insert("buttons".into(), Value::Array(norm_buttons));
    match obj.get("fields") {
        None | Some(Value::Null) => {}
        Some(Value::Array(fields)) => {
            if fields.len() > MAX_FIELDS {
                return Err(SWIMBLE_INVALID_ARG);
            }
            let mut seen = Vec::new();
            let mut norm = Vec::new();
            for f in fields {
                let f = f.as_object().ok_or(SWIMBLE_INVALID_ARG)?;
                let id = unique_id(f, &mut seen)?;
                let ty = f
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or(SWIMBLE_INVALID_ARG)?;
                let value = match (ty, f.get("value")) {
                    (_, None | Some(Value::Null)) => Value::Null,
                    ("text" | "secure", Some(Value::String(s))) if s.len() <= 4096 => {
                        Value::String(s.clone())
                    }
                    ("toggle", Some(Value::Bool(b))) => Value::Bool(*b),
                    _ => return Err(SWIMBLE_INVALID_ARG),
                };
                if !matches!(ty, "text" | "secure" | "toggle") {
                    return Err(SWIMBLE_INVALID_ARG);
                }
                let mut nf = Map::new();
                nf.insert("id".into(), Value::String(id));
                nf.insert("type".into(), Value::String(ty.into()));
                if let Some(l) = support::opt_string(f, "label", 128)? {
                    nf.insert("label".into(), Value::String(l));
                }
                if !value.is_null() {
                    nf.insert("value".into(), value);
                }
                norm.push(Value::Object(nf));
            }
            out.insert("fields".into(), Value::Array(norm));
        }
        Some(_) => return Err(SWIMBLE_INVALID_ARG),
    }
    if let Some(c) = obj.get("conn").filter(|c| !c.is_null()) {
        out.insert("conn".into(), c.clone());
    }
    Ok((out, ids))
}

fn result_event(request: u64, value: i64, json: String) -> OwnedEvent {
    OwnedEvent::new(SWIMBLE_EV_PROMPT_RESULT, -1, request, value, json)
}

fn cancelled_event(request: u64) -> OwnedEvent {
    result_event(request, -1, r#"{"cancelled":true}"#.into())
}

unsafe extern "C" fn prompt_show(host: HostPtr, json: SwimbleStr, out: *mut u64) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_PROMPTS, |inst| {
        let r = (|| -> Result<(), i32> {
            if out.is_null() {
                return Err(SWIMBLE_INVALID_ARG);
            }
            let (norm, buttons) = normalize_prompt(arg_str(json)?)?;
            support::optional_conn(inst, &norm)?;
            if manager().delegate().is_none() {
                return Err(SWIMBLE_UNSUPPORTED);
            }
            let now = Instant::now();
            let mut st = state().lock();
            if super::ui::is_retired(inst) {
                return Err(SWIMBLE_DETACHED);
            }
            match st.visible.get(&inst.plugin_key) {
                Some(v) if v.plugin_id == inst.plugin_id => {
                    return Err(SWIMBLE_RATE_LIMITED);
                }
                Some(v) => {
                    // Left behind by an earlier instance of the same plugin
                    // key (whose cleanup did not run): withdraw it.
                    let (key, old) = (inst.plugin_key.clone(), v.request);
                    notify_swift(move |d| d.cancel_prompt(key, old));
                    st.visible.remove(&inst.plugin_key);
                }
                None => {}
            }
            let window = st
                .rate
                .entry(inst.plugin_key.clone())
                .or_insert_with(|| RateWindow::new(MAX_PER_MINUTE, Duration::from_secs(60)));
            if !window.allows(now) {
                return Err(SWIMBLE_RATE_LIMITED);
            }
            window.hit(now);
            let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
            st.visible.insert(
                inst.plugin_key.clone(),
                Visible {
                    request,
                    plugin_id: inst.plugin_id,
                    buttons,
                },
            );
            out.write(request);
            let (key, json) = (inst.plugin_key.clone(), Value::Object(norm).to_string());
            notify_swift(move |d| d.show_prompt(key, request, json));
            Ok(())
        })();
        r.map_or_else(|e| e, |()| SWIMBLE_OK)
    })
}

unsafe extern "C" fn prompt_cancel(host: HostPtr, request: u64) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_PROMPTS, |inst| {
        let mut st = state().lock();
        match st.visible.get(&inst.plugin_key) {
            Some(v) if v.request == request && v.plugin_id == inst.plugin_id => {}
            _ => return SWIMBLE_NOT_FOUND,
        }
        st.visible.remove(&inst.plugin_key);
        let key = inst.plugin_key.clone();
        notify_swift(move |d| d.cancel_prompt(key, request));
        drop(st);
        post_to_plugin(inst.plugin_id, cancelled_event(request));
        SWIMBLE_OK
    })
}

/// Deliver a prompt answer from Swift: `{"button":"id","fields":{...}}` or
/// `{"cancelled":true}`. Unknown requests (answered, cancelled, foreign) are
/// `NotFound`; malformed answers or unknown button ids `InvalidArgument`
/// (the prompt then stays pending).
pub fn prompt_result(plugin_key: &str, request: u64, json: &str) -> Result<(), HostError> {
    let bad = |m: &str| HostError::InvalidArgument(format!("prompt_result: {m}"));
    let mut st = state().lock();
    let v = match st.visible.get(plugin_key) {
        Some(v) if v.request == request => v,
        _ => return Err(HostError::NotFound(format!("prompt {request}"))),
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(json) else {
        return Err(bad("not a JSON object"));
    };
    let (value, payload) = if obj.get("cancelled").and_then(Value::as_bool) == Some(true) {
        (-1, serde_json::json!({"cancelled": true}))
    } else {
        let button = obj
            .get("button")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("missing button"))?;
        let idx = v
            .buttons
            .iter()
            .position(|b| b == button)
            .ok_or_else(|| bad("unknown button"))?;
        let fields = match obj.get("fields") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(f @ Value::Object(_)) => f.clone(),
            Some(_) => return Err(bad("fields must be an object")),
        };
        (
            idx as i64,
            serde_json::json!({"button": button, "fields": fields}),
        )
    };
    let id = v.plugin_id;
    st.visible.remove(plugin_key);
    drop(st);
    post_to_plugin(id, result_event(request, value, payload.to_string()));
    Ok(())
}

/// Withdraw the visible prompt of a detached plugin from Swift.
pub fn forget_plugin(instance: &HostInstance) {
    let mut st = state().lock();
    let mine = st
        .visible
        .get(&instance.plugin_key)
        .is_some_and(|v| v.plugin_id == instance.plugin_id);
    if mine {
        if let Some(v) = st.visible.remove(&instance.plugin_key) {
            let key = instance.plugin_key.clone();
            notify_swift(move |d| d.cancel_prompt(key, v.request));
        }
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

    const P: &str = r#"{"title":"Allow?","message":"Peer wants to connect","buttons":[{"id":"yes","label":"Allow","role":"default"},{"id":"no","label":"Deny","role":"cancel"}],"fields":[{"id":"remember","type":"toggle","label":"Remember","value":true}],"extra":1}"#;

    #[test]
    fn normalization_and_validation() {
        let (n, ids) = normalize_prompt(P).unwrap();
        assert_eq!(ids, vec!["yes", "no"]);
        assert!(!n.contains_key("extra"));
        assert_eq!(n["fields"][0]["value"], true);
        let (n, _) =
            normalize_prompt(r#"{"title":"T","buttons":[{"id":"ok","label":"OK"}]}"#).unwrap();
        assert_eq!(n["buttons"][0]["role"], "default");
        for bad in [
            "x",
            "[]",
            r#"{"buttons":[{"id":"ok","label":"OK"}]}"#,
            r#"{"title":" ","buttons":[{"id":"ok","label":"OK"}]}"#,
            r#"{"title":"T"}"#,
            r#"{"title":"T","buttons":[]}"#,
            r#"{"title":"T","buttons":[{"id":"a","label":"A"},{"id":"a","label":"B"}]}"#,
            r#"{"title":"T","buttons":[{"id":"a"}]}"#,
            r#"{"title":"T","buttons":[{"id":"a","label":"A","role":"weird"}]}"#,
            r#"{"title":"T","buttons":[{"id":"a","label":"A"},{"id":"b","label":"A"},{"id":"c","label":"A"},{"id":"d","label":"A"},{"id":"e","label":"A"}]}"#,
            r#"{"title":"T","buttons":[{"id":"a","label":"A"}],"fields":[{"id":"f","type":"slider"}]}"#,
            r#"{"title":"T","buttons":[{"id":"a","label":"A"}],"fields":[{"id":"f","type":"toggle","value":"yes"}]}"#,
            r#"{"title":"T","buttons":[{"id":"a","label":"A"}],"fields":{}}"#,
        ] {
            assert_eq!(
                normalize_prompt(bad).err(),
                Some(SWIMBLE_INVALID_ARG),
                "{bad}"
            );
        }
        let long = format!(r#"{{"title":"{}","buttons":[]}}"#, "t".repeat(300));
        assert_eq!(normalize_prompt(&long).err(), Some(SWIMBLE_TOO_LARGE));
    }

    #[test]
    fn show_answer_cancel_and_rate_limit() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let vt = vtable().unwrap();
        let show = vt.show.unwrap();
        let cancel = vt.cancel.unwrap();
        let nocap = new_instance(PluginId(9700), "pr-nocap", 0);
        let mut r = 0u64;
        assert_eq!(
            unsafe { show(nocap.as_host_ptr(), SwimbleStr::new(P), &mut r) },
            SWIMBLE_DENIED
        );

        m.set_delegate(None);
        let plugin = m
            .activate(testing::fake_extension_activation(
                "pr-rt",
                SWIMBLE_CAP_PROMPTS,
            ))
            .unwrap();
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        assert_eq!(
            unsafe { show(h, SwimbleStr::new(P), &mut r) },
            SWIMBLE_UNSUPPORTED
        );
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        flush();
        d.take();
        testing::fake_log_take();

        assert_eq!(
            unsafe { show(h, SwimbleStr::new(P), std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                show(
                    h,
                    SwimbleStr::new(
                        r#"{"title":"T","buttons":[{"id":"a","label":"A"}],"conn":77}"#,
                    ),
                    &mut r,
                )
            },
            SWIMBLE_NOT_FOUND
        );
        // 1: answered with a button.
        assert_eq!(unsafe { show(h, SwimbleStr::new(P), &mut r) }, SWIMBLE_OK);
        let first = r;
        let mut r2 = 0;
        assert_eq!(
            unsafe { show(h, SwimbleStr::new(P), &mut r2) },
            SWIMBLE_RATE_LIMITED
        );
        assert!(matches!(
            prompt_result("pr-rt", first, r#"{"button":"maybe"}"#),
            Err(HostError::InvalidArgument(_))
        ));
        assert!(matches!(
            prompt_result("other", first, r#"{"button":"yes"}"#),
            Err(HostError::NotFound(_))
        ));
        prompt_result(
            "pr-rt",
            first,
            r#"{"button":"no","fields":{"remember":false}}"#,
        )
        .unwrap();
        assert!(matches!(
            prompt_result("pr-rt", first, r#"{"button":"no"}"#),
            Err(HostError::NotFound(_))
        ));
        // 2: cancelled by Swift.
        assert_eq!(unsafe { show(h, SwimbleStr::new(P), &mut r) }, SWIMBLE_OK);
        let second = r;
        prompt_result("pr-rt", second, r#"{"cancelled":true}"#).unwrap();
        // 3: cancelled by the plugin.
        assert_eq!(unsafe { show(h, SwimbleStr::new(P), &mut r) }, SWIMBLE_OK);
        let third = r;
        assert_eq!(unsafe { cancel(h, third + 1000) }, SWIMBLE_NOT_FOUND);
        assert_eq!(unsafe { cancel(h, third) }, SWIMBLE_OK);
        assert_eq!(unsafe { cancel(h, third) }, SWIMBLE_NOT_FOUND);
        flush();
        let calls = d.take();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert!(calls[0].starts_with(&format!("show_prompt:pr-rt:{first}:{{")));
        assert!(!calls[0].contains("extra"));
        assert_eq!(calls[3], format!("cancel_prompt:pr-rt:{third}"));
        let log = testing::fake_log_take();
        let k = SWIMBLE_EV_PROMPT_RESULT;
        assert_eq!(
            log,
            vec![
                format!(r#"ev:{k}:-1:{first}:1:{{"button":"no","fields":{{"remember":false}}}}"#),
                format!(r#"ev:{k}:-1:{second}:-1:{{"cancelled":true}}"#),
                format!(r#"ev:{k}:-1:{third}:-1:{{"cancelled":true}}"#),
            ]
        );
        // 4 and 5 still allowed, then the minute is used up.
        for _ in 0..2 {
            assert_eq!(unsafe { show(h, SwimbleStr::new(P), &mut r) }, SWIMBLE_OK);
            prompt_result("pr-rt", r, r#"{"cancelled":true}"#).unwrap();
        }
        assert_eq!(
            unsafe { show(h, SwimbleStr::new(P), &mut r) },
            SWIMBLE_RATE_LIMITED
        );
        state().lock().rate.remove("pr-rt");
        // A visible prompt is withdrawn on disable.
        assert_eq!(unsafe { show(h, SwimbleStr::new(P), &mut r) }, SWIMBLE_OK);
        flush();
        d.take();
        m.deactivate(plugin.id).unwrap();
        flush();
        assert!(d.take().contains(&format!("cancel_prompt:pr-rt:{r}")));
        assert!(matches!(
            prompt_result("pr-rt", r, r#"{"cancelled":true}"#),
            Err(HostError::NotFound(_))
        ));
        state().lock().rate.remove("pr-rt");
        m.set_delegate(prev);
    }

    #[test]
    fn stale_prompt_of_earlier_instance_is_replaced() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let show = vtable().unwrap().show.unwrap();
        // An earlier instance whose cleanup never ran left a visible prompt.
        let old = new_instance(PluginId(9710), "pr-stale", SWIMBLE_CAP_PROMPTS);
        let mut r1 = 0u64;
        assert_eq!(
            unsafe { show(old.as_host_ptr(), SwimbleStr::new(P), &mut r1) },
            SWIMBLE_OK
        );
        let new = new_instance(PluginId(9711), "pr-stale", SWIMBLE_CAP_PROMPTS);
        let mut r2 = 0u64;
        assert_eq!(
            unsafe { show(new.as_host_ptr(), SwimbleStr::new(P), &mut r2) },
            SWIMBLE_OK
        );
        assert_ne!(r1, r2);
        // The new instance's own visible prompt still limits it.
        let mut r3 = 0u64;
        assert_eq!(
            unsafe { show(new.as_host_ptr(), SwimbleStr::new(P), &mut r3) },
            SWIMBLE_RATE_LIMITED
        );
        flush();
        let calls = d.take();
        let pos = |p: &str| calls.iter().position(|c| c.starts_with(p));
        let cancel = pos(&format!("cancel_prompt:pr-stale:{r1}")).expect("cancel");
        let shown = pos(&format!("show_prompt:pr-stale:{r2}:")).expect("show");
        assert!(cancel < shown, "{calls:?}");
        // The ghost's answer is gone; the new one is answerable.
        assert!(matches!(
            prompt_result("pr-stale", r1, r#"{"cancelled":true}"#),
            Err(HostError::NotFound(_))
        ));
        prompt_result("pr-stale", r2, r#"{"cancelled":true}"#).unwrap();

        // Cleaned-up instances cannot show prompts any more.
        super::super::ui::clear_plugin(new);
        assert_eq!(
            unsafe { show(new.as_host_ptr(), SwimbleStr::new(P), &mut r3) },
            SWIMBLE_DETACHED
        );
        flush();
        state().lock().rate.remove("pr-stale");
        m.set_delegate(prev);
    }
}
