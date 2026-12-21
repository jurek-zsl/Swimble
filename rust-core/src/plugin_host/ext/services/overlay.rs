//! `swimble.overlay` — Contributions to the floating speaker overlay.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_OVERLAY`. `set_contribution` validates the embedded
//!   `sui/1` document (`ui_tree::validate_document`, same caps as
//!   `swimble.ui`) plus `placement` (`top` | `bottom` | `per_user`, default
//!   `top`) and the optional `conn` (must be visible to the plugin,
//!   `SWIMBLE_NOT_FOUND`), stores it as the plugin's `overlay` slot in the
//!   `swimble.ui` store (so `ui_snapshot` and detach cleanup cover it) and
//!   forwards it through `PluginUiDelegate::ui_tree_changed(key, "overlay",
//!   json)`; `clear_contribution` forwards an empty tree (only if one was
//!   set; clearing nothing is still `SWIMBLE_OK`).
//! * Interaction with overlay nodes arrives as `SWIMBLE_EV_UI` with slot
//!   `overlay` (see `ui::ui_event`).

use super::ui::store_tree;
use super::ui::support::{self, arg_str};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ffi_status_cap;
use crate::plugin_host::ext::ui_tree::{self, UiSlot};
use serde_json::Value;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_OVERLAY;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_OVERLAY_VERSION;

static VTABLE: SwimbleOverlayV1 = SwimbleOverlayV1 {
    struct_size: struct_size_of::<SwimbleOverlayV1>(),
    set_contribution: Some(overlay_set),
    clear_contribution: Some(overlay_clear),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleOverlayV1> {
    Some(&VTABLE)
}

/// Validate a contribution and return the normalized document (with
/// `placement` filled in). Connection visibility is checked by the caller.
pub(crate) fn normalize(json: &str) -> Result<Value, i32> {
    let mut doc = ui_tree::validate_document(json).map_err(|e| e.status())?;
    let obj = doc.as_object_mut().ok_or(SWIMBLE_INVALID_ARG)?;
    let placement = match obj.get("placement") {
        None | Some(Value::Null) => "top".to_string(),
        Some(Value::String(p)) if matches!(p.as_str(), "top" | "bottom" | "per_user") => p.clone(),
        Some(_) => return Err(SWIMBLE_INVALID_ARG),
    };
    obj.insert("placement".into(), Value::String(placement));
    match obj.get("conn") {
        None => {}
        Some(Value::Null) => {
            obj.remove("conn");
        }
        Some(v) if v.as_i64().and_then(|n| i32::try_from(n).ok()).is_some() => {}
        Some(_) => return Err(SWIMBLE_INVALID_ARG),
    }
    Ok(doc)
}

unsafe extern "C" fn overlay_set(host: HostPtr, json: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_OVERLAY, |inst| {
        let r = (|| -> Result<i32, i32> {
            let doc = normalize(arg_str(json)?)?;
            if let Some(obj) = doc.as_object() {
                support::optional_conn(inst, obj)?;
            }
            Ok(store_tree(inst, &UiSlot::Overlay, Some(doc)))
        })();
        r.unwrap_or_else(|e| e)
    })
}

unsafe extern "C" fn overlay_clear(host: HostPtr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_OVERLAY, |inst| {
        store_tree(inst, &UiSlot::Overlay, None)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ext::services::ui;
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::manager;
    use crate::plugin_host::testing::{self, RecordingDelegate};

    const C: &str = r#"{"v":"sui/1","root":{"type":"badge","text":"LIVE"},"placement":"per_user"}"#;

    #[test]
    fn normalize_rules() {
        let v = normalize(r#"{"v":"sui/1","root":{"type":"text","text":"x"}}"#).unwrap();
        assert_eq!(v["placement"], "top");
        assert_eq!(normalize(C).unwrap()["placement"], "per_user");
        let v =
            normalize(r#"{"v":"sui/1","root":{"type":"text","text":"x"},"conn":null}"#).unwrap();
        assert!(v.get("conn").is_none());
        for bad in [
            "{}",
            r#"{"v":"sui/1"}"#,
            r#"{"v":"sui/1","root":{"type":"text","text":"x"},"placement":"left"}"#,
            r#"{"v":"sui/1","root":{"type":"text","text":"x"},"conn":"0"}"#,
        ] {
            assert_eq!(normalize(bad).err(), Some(SWIMBLE_INVALID_ARG), "{bad}");
        }
    }

    #[test]
    fn set_and_clear_contribution() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let vt = vtable().unwrap();
        let nocap = new_instance(PluginId(9900), "ov-nocap", SWIMBLE_CAP_UI);
        assert_eq!(
            unsafe { vt.set_contribution.unwrap()(nocap.as_host_ptr(), SwimbleStr::new(C)) },
            SWIMBLE_DENIED
        );
        let inst = new_instance(PluginId(9901), "ov-rt", SWIMBLE_CAP_OVERLAY);
        let h = inst.as_host_ptr();
        assert_eq!(unsafe { vt.clear_contribution.unwrap()(h) }, SWIMBLE_OK);
        assert_eq!(
            unsafe {
                vt.set_contribution.unwrap()(
                    h,
                    SwimbleStr::new(r#"{"v":"sui/1","root":{"type":"text","text":"x"},"conn":3}"#),
                )
            },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { vt.set_contribution.unwrap()(h, SwimbleStr::new(C)) },
            SWIMBLE_OK
        );
        assert_eq!(ui::snapshot("ov-rt").len(), 1);
        assert_eq!(unsafe { vt.clear_contribution.unwrap()(h) }, SWIMBLE_OK);
        assert!(ui::snapshot("ov-rt").is_empty());
        plugin_main().call_api(|| ()).unwrap();
        let calls = d.take();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].starts_with("ui_tree_changed:ov-rt:overlay:{"));
        assert!(calls[0].contains(r#""placement":"per_user""#));
        assert_eq!(calls[1], "ui_tree_changed:ov-rt:overlay:");
        m.set_delegate(prev);
    }
}
