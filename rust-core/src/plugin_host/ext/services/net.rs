//! `swimble.net` — Plugin-data transport with Mumble's limits.
//!
//! # Contract
//! * `send_plugin_data` enforces exactly the `sendData` rules (payload ≤ 1000 B
//!   → else `SWIMBLE_TOO_LARGE`; data id ≤ 100 B → else `SWIMBLE_INVALID_ARG`;
//!   unknown receiver → `SWIMBLE_NOT_FOUND`, nothing sent; server < 1.4 →
//!   `SWIMBLE_UNSUPPORTED`) and needs `SWIMBLE_CAP_NET_PLUGIN_DATA`. The
//!   connection must be visible to the plugin (`SWIMBLE_NOT_FOUND`) and
//!   synchronized (`SWIMBLE_BUSY`, retry later). The data id must be UTF-8
//!   without NUL bytes (receivers get it as a C string). Validation is
//!   [`validate_plugin_data`].
//! * A per-connection token bucket (4 msg/s, burst 15, shared by *all*
//!   plugins, also charged by Mumble-API `sendData`) estimates Murmur's
//!   budget; empty bucket → `SWIMBLE_RATE_LIMITED` (nothing sent, no token
//!   taken). [`charge`] is the single accounting entry point; [`rate_budget`]
//!   reports it. Only valid sends are charged.
//!
//! Text messages are sent through `swimble.chat` (`send_message`) and
//! observed as `SWIMBLE_EV_TEXT_MESSAGE`; the plan's `send_text` /
//! `subscribe_text` are not part of `SwimbleNetV1` in the frozen header.

use super::core::loaded_plugin;
use crate::plugin_host::connections::{ConnId, ConnSnapshot};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status, ffi_status_cap};
use crate::plugin_host::{manager, HostError};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_NET;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_NET_VERSION;

static VTABLE: SwimbleNetV1 = SwimbleNetV1 {
    struct_size: struct_size_of::<SwimbleNetV1>(),
    send_plugin_data: Some(net_send_plugin_data),
    rate_budget: Some(net_rate_budget),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleNetV1> {
    Some(&VTABLE)
}

/// Murmur's plugin-data refill rate (messages per second).
pub const RATE_PER_SECOND: f64 = 4.0;
/// Murmur's plugin-data burst.
pub const BURST: f64 = 15.0;
/// Maximum payload (`SWIMBLE_PLUGIN_DATA_MAX`).
pub const MAX_DATA: usize = SWIMBLE_PLUGIN_DATA_MAX;
/// Maximum data id length (`SWIMBLE_PLUGIN_DATA_ID_MAX`).
pub const MAX_DATA_ID: usize = SWIMBLE_PLUGIN_DATA_ID_MAX;
/// Upper bound on `receiver_count` checked before the array is touched
/// (`SWIMBLE_INVALID_ARG`); no server has this many users.
pub const MAX_RECEIVERS: usize = 65536;

// ---------------------------------------------------------------------------
// Token bucket
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn full(now: Instant) -> Self {
        Bucket {
            tokens: BURST,
            at: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens = (self.tokens + dt * RATE_PER_SECOND).min(BURST);
        self.at = now;
    }
}

fn buckets() -> &'static Mutex<HashMap<ConnId, Bucket>> {
    static B: OnceLock<Mutex<HashMap<ConnId, Bucket>>> = OnceLock::new();
    B.get_or_init(Default::default)
}

/// Drop buckets of connections that no longer exist (bounded map size).
fn prune(map: &mut HashMap<ConnId, Bucket>) {
    if map.len() > 64 {
        let reg = &manager().connections;
        map.retain(|id, _| reg.get(*id).is_some());
    }
}

fn charge_at(conn: ConnId, now: Instant) -> bool {
    let mut map = buckets().lock();
    prune(&mut map);
    let b = map.entry(conn).or_insert_with(|| Bucket::full(now));
    b.refill(now);
    if b.tokens >= 1.0 {
        b.tokens -= 1.0;
        true
    } else {
        false
    }
}

fn budget_at(conn: ConnId, now: Instant) -> (f64, f64) {
    let mut map = buckets().lock();
    let available = match map.get_mut(&conn) {
        Some(b) => {
            b.refill(now);
            b.tokens
        }
        None => BURST,
    };
    (RATE_PER_SECOND, available)
}

/// Take one token for `conn`; `false` when the estimated budget is exhausted
/// (no token is taken then).
pub fn charge(conn: ConnId) -> bool {
    charge_at(conn, Instant::now())
}

/// `(tokens_per_second, available)` for `conn`.
pub fn rate_budget(conn: ConnId) -> (f64, f64) {
    budget_at(conn, Instant::now())
}

/// Forget the budget of a retired connection (optional; buckets of dead
/// connections are also pruned lazily).
pub fn forget(conn: ConnId) {
    buckets().lock().remove(&conn);
}

// ---------------------------------------------------------------------------
// Validation and send
// ---------------------------------------------------------------------------

/// The `sendData` checks, in Mumble's order: payload size, data id length,
/// receivers, server version. Shared with the Mumble API
/// ([`crate::plugin_host::api_v1::validate_plugin_data`]) so both paths give
/// the same verdicts.
pub fn validate_plugin_data(
    snap: &ConnSnapshot,
    receivers: &[u32],
    data_len: usize,
    data_id_len: usize,
) -> Result<(), HostError> {
    crate::plugin_host::api_v1::validate_plugin_data(snap, receivers, data_len, data_id_len)
}

unsafe extern "C" fn net_send_plugin_data(
    host: HostPtr,
    conn: i32,
    receivers: *const u32,
    receiver_count: usize,
    data: *const u8,
    data_len: usize,
    data_id: SwimbleStr,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_NET_PLUGIN_DATA, |inst| {
        let m = manager();
        let Some(plugin) = loaded_plugin(inst) else {
            return SWIMBLE_NOT_FOUND;
        };
        let (cid, c) = match m.resolve_synced_connection(&plugin, conn) {
            Ok(x) => x,
            Err(e) => return e.to_swimble(),
        };
        // Size checks before touching any pointer.
        if data_len > MAX_DATA {
            return SWIMBLE_TOO_LARGE;
        }
        if data_id.len > MAX_DATA_ID {
            return SWIMBLE_INVALID_ARG;
        }
        if receiver_count > MAX_RECEIVERS {
            return SWIMBLE_INVALID_ARG;
        }
        if (data.is_null() && data_len > 0) || (receivers.is_null() && receiver_count > 0) {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(id) = data_id.as_str() else {
            return SWIMBLE_INVALID_ARG;
        };
        if id.contains('\0') {
            return SWIMBLE_INVALID_ARG;
        }
        let recv: &[u32] = if receiver_count == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(receivers, receiver_count)
        };
        let payload: &[u8] = if data_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(data, data_len)
        };
        let snap = c.snapshot();
        if let Err(e) = validate_plugin_data(&snap, recv, data_len, id.len()) {
            return e.to_swimble();
        }
        if !charge(cid) {
            return SWIMBLE_RATE_LIMITED;
        }
        match c.send_plugin_data(recv, payload, id) {
            Ok(()) => SWIMBLE_OK,
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn net_rate_budget(
    host: HostPtr,
    conn: i32,
    out_tokens_per_s: *mut f64,
    out_available: *mut f64,
) -> swimble_status_t {
    ffi_status(host, |inst| {
        let Some(plugin) = loaded_plugin(inst) else {
            return SWIMBLE_NOT_FOUND;
        };
        let cid = match manager().resolve_connection(&plugin, conn) {
            Ok((cid, _)) => cid,
            Err(e) => return e.to_swimble(),
        };
        let (rate, avail) = rate_budget(cid);
        if !out_tokens_per_s.is_null() {
            out_tokens_per_s.write(rate);
        }
        if !out_available.is_null() {
            out_available.write(avail);
        }
        SWIMBLE_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::{HostConnection, SnapUser};
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::testing::{self, FakeCall, FakeConnection};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn bucket_refills_and_caps() {
        let c = ConnId(-1000);
        let t0 = Instant::now();
        forget(c);
        for _ in 0..15 {
            assert!(charge_at(c, t0));
        }
        assert!(!charge_at(c, t0));
        let (rate, avail) = budget_at(c, t0);
        assert_eq!(rate, 4.0);
        assert!(avail < 1.0);
        // 250 ms → one token.
        assert!(charge_at(c, t0 + Duration::from_millis(250)));
        assert!(!charge_at(c, t0 + Duration::from_millis(250)));
        // Long idle → capped at the burst.
        let (_, avail) = budget_at(c, t0 + Duration::from_secs(3600));
        assert_eq!(avail, BURST);
        // Unknown connection reports a full bucket.
        assert_eq!(budget_at(ConnId(-1001), t0).1, BURST);
        forget(c);
    }

    #[test]
    fn validation_order() {
        let mut snap = ConnSnapshot::default();
        snap.users.push(Arc::new(SnapUser {
            session: 5,
            ..Default::default()
        }));
        snap.server_version = Some((1, 5, 0));
        assert_eq!(validate_plugin_data(&snap, &[5], 1000, 100), Ok(()));
        assert_eq!(
            validate_plugin_data(&snap, &[6], 1001, 101),
            Err(HostError::DataTooBig)
        );
        assert_eq!(
            validate_plugin_data(&snap, &[6], 0, 101),
            Err(HostError::DataIdTooLong)
        );
        assert_eq!(
            validate_plugin_data(&snap, &[5, 6], 0, 1),
            Err(HostError::UserNotFound)
        );
        snap.server_version = Some((1, 3, 9));
        assert_eq!(
            validate_plugin_data(&snap, &[5], 0, 1),
            Err(HostError::UnsupportedByServer)
        );
    }

    #[test]
    fn send_plugin_data_through_vtable() {
        let _g = testing::fake_lock();
        let m = manager();
        let a = FakeConnection::new();
        a.update(|s| {
            s.synchronized = true;
            s.server_version = Some((1, 5, 0));
            s.users = vec![
                Arc::new(SnapUser {
                    session: 1,
                    ..Default::default()
                }),
                Arc::new(SnapUser {
                    session: 2,
                    ..Default::default()
                }),
            ];
        });
        let a_dyn: Arc<dyn HostConnection> = a.clone();
        let ia = m.connections.register(&a_dyn, 1);
        let plugin = m
            .activate(testing::fake_extension_activation(
                "net-send",
                SWIMBLE_CAP_NET_PLUGIN_DATA,
            ))
            .unwrap();
        if plugin.binding().bound() != Some(ia) {
            m.bind_to_connection("net-send", ia).unwrap();
            plugin_main().call_api(|| ()).unwrap();
        }
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        let send = vtable().unwrap().send_plugin_data.unwrap();
        let budget = vtable().unwrap().rate_budget.unwrap();
        let id = SwimbleStr::new("swimble.test");
        let recv = [2u32];
        let data = [1u8, 2, 3];
        forget(ia);

        let st = unsafe { send(h, ia.raw(), recv.as_ptr(), 1, data.as_ptr(), 3, id) };
        assert_eq!(st, SWIMBLE_OK);
        assert_eq!(
            a.calls(),
            vec![FakeCall::SendPluginData {
                receivers: vec![2],
                data: vec![1, 2, 3],
                data_id: "swimble.test".into()
            }]
        );
        // Errors, none of which send or charge.
        let big = vec![0u8; 1001];
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, big.as_ptr(), 1001, id) },
            SWIMBLE_TOO_LARGE
        );
        // Oversized length with a NULL pointer is still TOO_LARGE (never read).
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, std::ptr::null(), 5000, id) },
            SWIMBLE_TOO_LARGE
        );
        let long_id = "x".repeat(101);
        assert_eq!(
            unsafe {
                send(
                    h,
                    ia.raw(),
                    recv.as_ptr(),
                    1,
                    data.as_ptr(),
                    3,
                    SwimbleStr::new(&long_id),
                )
            },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                send(
                    h,
                    ia.raw(),
                    recv.as_ptr(),
                    1,
                    data.as_ptr(),
                    3,
                    SwimbleStr::new("a\0b"),
                )
            },
            SWIMBLE_INVALID_ARG
        );
        // A garbage receiver count is rejected before the array is read.
        assert_eq!(
            unsafe {
                send(
                    h,
                    ia.raw(),
                    recv.as_ptr(),
                    usize::MAX / 2,
                    data.as_ptr(),
                    3,
                    id,
                )
            },
            SWIMBLE_INVALID_ARG
        );
        let bad = [2u32, 99];
        assert_eq!(
            unsafe { send(h, ia.raw(), bad.as_ptr(), 2, data.as_ptr(), 3, id) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { send(h, ia.raw(), std::ptr::null(), 1, data.as_ptr(), 3, id) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, std::ptr::null(), 3, id) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { send(h, 424_242, recv.as_ptr(), 1, data.as_ptr(), 3, id) },
            SWIMBLE_NOT_FOUND
        );
        a.update(|s| s.server_version = Some((1, 3, 0)));
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, data.as_ptr(), 3, id) },
            SWIMBLE_UNSUPPORTED
        );
        a.update(|s| s.server_version = Some((1, 5, 0)));
        a.update(|s| s.synchronized = false);
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, data.as_ptr(), 3, id) },
            SWIMBLE_BUSY
        );
        a.update(|s| s.synchronized = true);
        assert_eq!(a.calls().len(), 1);

        let (mut rate, mut avail) = (0.0, 0.0);
        assert_eq!(
            unsafe { budget(h, ia.raw(), &mut rate, &mut avail) },
            SWIMBLE_OK
        );
        assert_eq!(rate, 4.0);
        assert!(avail > 13.0 && avail < 14.5, "{avail}");
        assert_eq!(
            unsafe { budget(h, ia.raw(), std::ptr::null_mut(), std::ptr::null_mut()) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { budget(h, 424_242, &mut rate, &mut avail) },
            SWIMBLE_NOT_FOUND
        );

        // Exhaust the shared bucket (charge() is what api sendData uses too).
        while charge(ia) {}
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, data.as_ptr(), 3, id) },
            SWIMBLE_RATE_LIMITED
        );
        assert_eq!(a.calls().len(), 1);

        // Capability.
        m.set_grants("net-send", 0).unwrap();
        assert_eq!(
            unsafe { send(h, ia.raw(), recv.as_ptr(), 1, data.as_ptr(), 3, id) },
            SWIMBLE_DENIED
        );
        plugin_main().call_api(|| ()).unwrap();
        m.deactivate(plugin.id).unwrap();
        m.connections.retire(ia);
        forget(ia);
        testing::fake_log_take();
    }
}
