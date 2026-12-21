//! `swimble.permissions` — Capability queries and requests.
//!
//! # Contract
//! * `query` returns `HostInstance::granted_caps()` (no capability needed).
//! * `request` asks Swift via `PluginUiDelegate::request_permissions(plugin_key,
//!   request, caps, reason)`; Swift answers with
//!   `PluginManagerFfi::permission_result(plugin_key, request, granted)`, which
//!   persists the grants (record + `PluginManager::set_grants`) and delivers
//!   [`permission_result`] as `SWIMBLE_EV_PERMISSION`.
//! * Argument rules: `caps` must be non-zero and contain only v1 bits,
//!   `reason` UTF-8 of at most [`MAX_REASON`] bytes, `out_request` non-NULL
//!   (else `SWIMBLE_INVALID_ARG`). At most [`MAX_PENDING`] unanswered
//!   requests per plugin (`SWIMBLE_BUSY`). A request for capabilities that
//!   are all granted already is answered immediately (no sheet). Without a
//!   delegate the call is `SWIMBLE_UNSUPPORTED`.
//! * Event: `SWIMBLE_EV_PERMISSION`, connection -1, id = request, value =
//!   the requested capability bits that are granted after the answer, JSON
//!   `{"granted":[names],"denied":[names]}` (names as in `plugins.json`).
//!
//! Grants are a user-experience feature, not a security boundary.

use super::core::{post_event, str_arg};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status, HostInstance, OwnedEvent};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, HostError};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_PERMISSIONS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_PERMISSIONS_VERSION;
/// Longest `reason` accepted.
pub const MAX_REASON: usize = 1024;
/// Unanswered requests allowed per plugin.
pub const MAX_PENDING: usize = 4;

static VTABLE: SwimblePermissionsV1 = SwimblePermissionsV1 {
    struct_size: struct_size_of::<SwimblePermissionsV1>(),
    query: Some(perm_query),
    request: Some(perm_request),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimblePermissionsV1> {
    Some(&VTABLE)
}

#[derive(Clone, Debug)]
struct Pending {
    plugin_key: String,
    plugin_id: PluginId,
    caps: u64,
}

fn pending() -> &'static Mutex<HashMap<u64, Pending>> {
    static P: OnceLock<Mutex<HashMap<u64, Pending>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// The `SWIMBLE_EV_PERMISSION` event for `request` asking `requested`, with
/// `granted_now` the plugin's grants after the answer.
pub fn permission_event(request: u64, requested: u64, granted_now: u64) -> OwnedEvent {
    let granted = requested & granted_now;
    let denied = requested & !granted_now;
    let json = serde_json::json!({
        "granted": caps_to_names(granted),
        "denied": caps_to_names(denied),
    });
    OwnedEvent::new(
        SWIMBLE_EV_PERMISSION,
        -1,
        request,
        granted as i64,
        json.to_string(),
    )
}

/// Deliver the outcome of a capability request. `granted` are the
/// capabilities the user granted from this request; they must already be
/// persisted and applied (`PluginManager::set_grants`). Unknown requests are
/// `HostError::NotFound`; a plugin that was disabled meanwhile is ignored.
pub fn permission_result(plugin_key: &str, request: u64, granted: u64) -> Result<(), HostError> {
    let p = {
        let mut map = pending().lock();
        match map.get(&request) {
            Some(p) if p.plugin_key == plugin_key => map.remove(&request),
            _ => None,
        }
    }
    .ok_or_else(|| HostError::NotFound(format!("permission request {request}")))?;
    let Some(plugin) = manager().plugin(p.plugin_id) else {
        return Ok(());
    };
    let now = plugin.granted_caps() | (granted & SWIMBLE_CAP_ALL_V1);
    post_event(p.plugin_id, permission_event(request, p.caps, now))
}

/// Drop unanswered requests of a plugin (detach). Late answers then report
/// `NotFound`.
pub fn forget_plugin(instance: &HostInstance) {
    pending()
        .lock()
        .retain(|_, p| p.plugin_id != instance.plugin_id);
}

unsafe extern "C" fn perm_query(host: HostPtr, out_granted: *mut u64) -> swimble_status_t {
    ffi_status(host, |inst| {
        if out_granted.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        out_granted.write(inst.granted_caps());
        SWIMBLE_OK
    })
}

unsafe extern "C" fn perm_request(
    host: HostPtr,
    caps: u64,
    reason: SwimbleStr,
    out_request: *mut u64,
) -> swimble_status_t {
    ffi_status(host, |inst| {
        if out_request.is_null() || caps == 0 || caps & !SWIMBLE_CAP_ALL_V1 != 0 {
            return SWIMBLE_INVALID_ARG;
        }
        if reason.len > MAX_REASON {
            return SWIMBLE_INVALID_ARG;
        }
        let reason = match str_arg(reason) {
            Ok(r) => r.to_string(),
            Err(e) => return e,
        };
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let granted = inst.granted_caps();
        if caps & !granted == 0 {
            // Nothing to ask: answer right away.
            out_request.write(request);
            return match post_event(inst.plugin_id, permission_event(request, caps, granted)) {
                Ok(()) => SWIMBLE_OK,
                Err(e) => e.to_swimble(),
            };
        }
        let Some(d) = manager().delegate() else {
            return SWIMBLE_UNSUPPORTED;
        };
        {
            let mut map = pending().lock();
            let mine = map
                .values()
                .filter(|p| p.plugin_id == inst.plugin_id)
                .count();
            if mine >= MAX_PENDING {
                return SWIMBLE_BUSY;
            }
            map.insert(
                request,
                Pending {
                    plugin_key: inst.plugin_key.clone(),
                    plugin_id: inst.plugin_id,
                    caps,
                },
            );
        }
        out_request.write(request);
        d.request_permissions(
            inst.plugin_key.clone(),
            request,
            caps_to_names(caps & !granted),
            reason,
        );
        SWIMBLE_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::testing::{self, RecordingDelegate};

    #[test]
    fn event_payload() {
        let ev = permission_event(7, SWIMBLE_CAP_UI | SWIMBLE_CAP_VIDEO, SWIMBLE_CAP_UI);
        assert_eq!(ev.kind, SWIMBLE_EV_PERMISSION);
        assert_eq!(ev.connection, -1);
        assert_eq!(ev.id, 7);
        assert_eq!(ev.value, SWIMBLE_CAP_UI as i64);
        let v: serde_json::Value = serde_json::from_str(ev.json()).unwrap();
        assert_eq!(v["granted"], serde_json::json!(["ui"]));
        assert_eq!(v["denied"], serde_json::json!(["video"]));
    }

    #[test]
    fn query_and_argument_errors() {
        let inst = new_instance(PluginId(9300), "perm-q", SWIMBLE_CAP_UI);
        let h = inst.as_host_ptr();
        let vt = vtable().unwrap();
        let mut g = 0;
        assert_eq!(unsafe { (vt.query.unwrap())(h, &mut g) }, SWIMBLE_OK);
        assert_eq!(g, SWIMBLE_CAP_UI);
        assert_eq!(
            unsafe { (vt.query.unwrap())(h, std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        let req = vt.request.unwrap();
        let mut r = 0;
        let why = SwimbleStr::new("why");
        assert_eq!(unsafe { req(h, 0, why, &mut r) }, SWIMBLE_INVALID_ARG);
        assert_eq!(unsafe { req(h, 1 << 40, why, &mut r) }, SWIMBLE_INVALID_ARG);
        assert_eq!(
            unsafe { req(h, SWIMBLE_CAP_VIDEO, why, std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        let long = "x".repeat(MAX_REASON + 1);
        assert_eq!(
            unsafe { req(h, SWIMBLE_CAP_VIDEO, SwimbleStr::new(&long), &mut r) },
            SWIMBLE_INVALID_ARG
        );
        let bad = [0xffu8, 0xfe];
        let bad = SwimbleStr {
            ptr: bad.as_ptr().cast(),
            len: 2,
        };
        assert_eq!(
            unsafe { req(h, SWIMBLE_CAP_VIDEO, bad, &mut r) },
            SWIMBLE_INVALID_ARG
        );
    }

    #[test]
    fn request_roundtrip_through_delegate() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let plugin = m
            .activate(testing::fake_extension_activation(
                "perm-rt",
                SWIMBLE_CAP_UI,
            ))
            .unwrap();
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        let req = vtable().unwrap().request.unwrap();
        d.take();

        let mut r = 0;
        let st = unsafe {
            req(
                h,
                SWIMBLE_CAP_UI | SWIMBLE_CAP_STORAGE,
                SwimbleStr::new("to save"),
                &mut r,
            )
        };
        assert_eq!(st, SWIMBLE_OK);
        assert!(r > 0);
        let calls: Vec<_> = d
            .take()
            .into_iter()
            .filter(|c| c.starts_with("request_permissions"))
            .collect();
        assert_eq!(
            calls,
            vec![format!("request_permissions:perm-rt:{r}:storage:to save")]
        );

        // Pending limit.
        let mut extra = Vec::new();
        for _ in 1..MAX_PENDING {
            let mut x = 0;
            assert_eq!(
                unsafe { req(h, SWIMBLE_CAP_VIDEO, SwimbleStr::EMPTY, &mut x) },
                SWIMBLE_OK
            );
            extra.push(x);
        }
        let mut x = 0;
        assert_eq!(
            unsafe { req(h, SWIMBLE_CAP_VIDEO, SwimbleStr::EMPTY, &mut x) },
            SWIMBLE_BUSY
        );

        // Answer: wrong key / unknown request.
        assert!(permission_result("other", r, SWIMBLE_CAP_STORAGE).is_err());
        assert!(permission_result("perm-rt", 999_999_999, 0).is_err());
        testing::fake_log_take();
        m.set_grants("perm-rt", SWIMBLE_CAP_UI | SWIMBLE_CAP_STORAGE)
            .unwrap();
        permission_result("perm-rt", r, SWIMBLE_CAP_STORAGE).unwrap();
        // Answered twice → not found.
        assert!(permission_result("perm-rt", r, SWIMBLE_CAP_STORAGE).is_err());
        plugin_main().call_api(|| ()).unwrap();
        let log = testing::fake_log_take();
        let ev = log
            .iter()
            .find(|l| l.starts_with(&format!("ev:{SWIMBLE_EV_PERMISSION}:-1:")))
            .unwrap_or_else(|| panic!("no permission event in {log:?}"));
        assert!(ev.contains(&format!(":-1:{r}:")), "{ev}");
        assert!(ev.contains("\"granted\":[\"ui\",\"storage\"]"), "{ev}");

        // Already granted: immediate answer without a sheet.
        d.take();
        let mut r2 = 0;
        assert_eq!(
            unsafe { req(h, SWIMBLE_CAP_STORAGE, SwimbleStr::EMPTY, &mut r2) },
            SWIMBLE_OK
        );
        plugin_main().call_api(|| ()).unwrap();
        assert!(!d
            .take()
            .iter()
            .any(|c| c.starts_with("request_permissions")));
        let log = testing::fake_log_take();
        assert!(
            log.iter().any(
                |l| l.starts_with(&format!("ev:{SWIMBLE_EV_PERMISSION}:-1:"))
                    && l.contains(&format!(":-1:{r2}:"))
            ),
            "{log:?}"
        );

        m.set_delegate(None);
        let mut r3 = 0;
        forget_plugin(plugin.attachment().unwrap().instance);
        assert_eq!(
            unsafe { req(h, SWIMBLE_CAP_VIDEO, SwimbleStr::EMPTY, &mut r3) },
            SWIMBLE_UNSUPPORTED
        );
        m.set_delegate(prev);
        m.deactivate(plugin.id).unwrap();
        for x in extra {
            let _ = permission_result("perm-rt", x, 0);
        }
        testing::fake_log_take();
    }
}
