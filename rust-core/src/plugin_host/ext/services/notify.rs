//! `swimble.notify` — User notifications.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_NOTIFY`; at most [`MAX_PER_MINUTE`] posts per minute
//!   per plugin (`SWIMBLE_RATE_LIMITED`; withdrawals are not limited).
//! * `post` validates `{"id"?,"title","body"?,"sound"?,"conn"?}` (non-empty
//!   title ≤ 256 B, body ≤ 4 KiB, id ≤ 128 B, `sound` bool, `conn` visible
//!   to the plugin) and calls `PluginUiDelegate::post_notification(
//!   plugin_key, json)` with the normalized JSON (`body` defaults to `""`,
//!   `sound` to false); `withdraw` calls it with `{"id":..,"withdraw":true}`.
//!   Delegate calls are posted to plugin-main in call order.

use super::ui::support::{self, arg_str, notify_swift, RateWindow};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ffi_status_cap;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_NOTIFY;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_NOTIFY_VERSION;
/// Notifications per plugin per minute.
pub const MAX_PER_MINUTE: usize = 10;
/// Longest notification id.
pub const MAX_ID: usize = 128;

static VTABLE: SwimbleNotifyV1 = SwimbleNotifyV1 {
    struct_size: struct_size_of::<SwimbleNotifyV1>(),
    post: Some(notify_post),
    withdraw: Some(notify_withdraw),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleNotifyV1> {
    Some(&VTABLE)
}

fn rates() -> &'static Mutex<HashMap<String, RateWindow>> {
    static R: OnceLock<Mutex<HashMap<String, RateWindow>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Validate and normalize a notification (connection visibility is checked
/// by the caller).
pub(crate) fn normalize(json: &str) -> Result<Map<String, Value>, i32> {
    let obj = support::parse_object(json, 16 * 1024)?;
    let mut out = Map::new();
    if let Some(id) = support::opt_string(&obj, "id", MAX_ID)? {
        if id.is_empty() {
            return Err(SWIMBLE_INVALID_ARG);
        }
        out.insert("id".into(), Value::String(id));
    }
    let title = support::opt_string(&obj, "title", 256)?
        .filter(|t| !t.trim().is_empty())
        .ok_or(SWIMBLE_INVALID_ARG)?;
    out.insert("title".into(), Value::String(title));
    let body = support::opt_string(&obj, "body", 4096)?.unwrap_or_default();
    out.insert("body".into(), Value::String(body));
    out.insert(
        "sound".into(),
        Value::Bool(support::opt_bool(&obj, "sound", false)?),
    );
    if let Some(c) = obj.get("conn").filter(|c| !c.is_null()) {
        out.insert("conn".into(), c.clone());
    }
    Ok(out)
}

unsafe extern "C" fn notify_post(host: HostPtr, json: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_NOTIFY, |inst| {
        let r = (|| -> Result<(), i32> {
            let norm = normalize(arg_str(json)?)?;
            support::optional_conn(inst, &norm)?;
            let now = Instant::now();
            let mut rates = rates().lock();
            let w = rates
                .entry(inst.plugin_key.clone())
                .or_insert_with(|| RateWindow::new(MAX_PER_MINUTE, Duration::from_secs(60)));
            if !w.allows(now) {
                return Err(SWIMBLE_RATE_LIMITED);
            }
            w.hit(now);
            let (key, json) = (inst.plugin_key.clone(), Value::Object(norm).to_string());
            notify_swift(move |d| d.post_notification(key, json));
            Ok(())
        })();
        r.map_or_else(|e| e, |()| SWIMBLE_OK)
    })
}

unsafe extern "C" fn notify_withdraw(host: HostPtr, id: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_NOTIFY, |inst| {
        let id = match arg_str(id) {
            Ok(id) if !id.is_empty() && id.len() <= MAX_ID => id,
            Ok(id) if id.len() > MAX_ID => return SWIMBLE_TOO_LARGE,
            _ => return SWIMBLE_INVALID_ARG,
        };
        // Same lock as `post`, so post/withdraw reach Swift in call order.
        let _order = rates().lock();
        let key = inst.plugin_key.clone();
        let json = serde_json::json!({"id": id, "withdraw": true}).to_string();
        notify_swift(move |d| d.post_notification(key, json));
        SWIMBLE_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::manager;
    use crate::plugin_host::testing::{self, RecordingDelegate};

    #[test]
    fn normalize_rules() {
        let n = normalize(r#"{"title":"Hi","x":1}"#).unwrap();
        assert_eq!(
            Value::Object(n).to_string(),
            r#"{"body":"","sound":false,"title":"Hi"}"#
        );
        for bad in [
            "{",
            "[]",
            r#"{"body":"b"}"#,
            r#"{"title":""}"#,
            r#"{"title":"t","sound":"yes"}"#,
            r#"{"title":"t","id":""}"#,
            r#"{"title":"t","id":5}"#,
        ] {
            assert_eq!(normalize(bad).err(), Some(SWIMBLE_INVALID_ARG), "{bad}");
        }
        let big = format!(r#"{{"title":"t","body":"{}"}}"#, "b".repeat(5000));
        assert_eq!(normalize(&big).err(), Some(SWIMBLE_TOO_LARGE));
    }

    #[test]
    fn post_withdraw_and_rate_limit() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let vt = vtable().unwrap();
        let nocap = new_instance(PluginId(9800), "nt-nocap", SWIMBLE_CAP_UI);
        assert_eq!(
            unsafe { vt.post.unwrap()(nocap.as_host_ptr(), SwimbleStr::new(r#"{"title":"t"}"#)) },
            SWIMBLE_DENIED
        );
        let inst = new_instance(PluginId(9801), "nt-rt", SWIMBLE_CAP_NOTIFY);
        let h = inst.as_host_ptr();
        let post = vt.post.unwrap();
        // Not in the manager: any conn is invisible.
        assert_eq!(
            unsafe { post(h, SwimbleStr::new(r#"{"title":"t","conn":0}"#)) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { post(h, SwimbleStr::new(r#"{"title":"t","conn":"x"}"#)) },
            SWIMBLE_INVALID_ARG
        );
        for i in 0..MAX_PER_MINUTE {
            let j = format!(r#"{{"id":"n{i}","title":"T","body":"B","sound":true}}"#);
            assert_eq!(unsafe { post(h, SwimbleStr::new(&j)) }, SWIMBLE_OK);
        }
        assert_eq!(
            unsafe { post(h, SwimbleStr::new(r#"{"title":"t"}"#)) },
            SWIMBLE_RATE_LIMITED
        );
        assert_eq!(
            unsafe { vt.withdraw.unwrap()(h, SwimbleStr::new("n0")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.withdraw.unwrap()(h, SwimbleStr::EMPTY) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { vt.withdraw.unwrap()(h, SwimbleStr::new(&"i".repeat(MAX_ID + 1))) },
            SWIMBLE_TOO_LARGE
        );
        plugin_main().call_api(|| ()).unwrap();
        let calls = d.take();
        assert_eq!(calls.len(), MAX_PER_MINUTE + 1);
        assert_eq!(
            calls[0],
            r#"post_notification:nt-rt:{"body":"B","id":"n0","sound":true,"title":"T"}"#
        );
        assert_eq!(
            calls[MAX_PER_MINUTE],
            r#"post_notification:nt-rt:{"id":"n0","withdraw":true}"#
        );
        m.set_delegate(prev);
    }
}
