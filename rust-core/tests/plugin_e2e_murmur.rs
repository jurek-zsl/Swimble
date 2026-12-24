//! End-to-end path through the real plugin host: a C fixture plugin
//! (`tests/fixtures/e2e_plugin.c`, plain Mumble API 1.2) goes through
//! `plugins.json` → trust check → `loader::open`/`classify` →
//! `PluginManager::activate` (`manager().enable`), then two real
//! `MumbleClient`s connect to the local Murmur (127.0.0.1:64738):
//!
//! * plugin A binds to connection A and sees `onServerConnected` and
//!   `onServerSynchronized` (and can use the connection inside them);
//! * plugin B (a second build of the fixture) is bound to connection B;
//! * B's plugin sends data with the Mumble API `sendData` from a foreign
//!   thread; A's plugin receives it in `onReceiveData` and answers with
//!   `sendData` re-entrantly on plugin-main; B's plugin receives the answer;
//! * disconnecting delivers `onServerDisconnected`, disabling runs shutdown.
//!
//! Skipped with a notice when Murmur is unreachable or ignores us.

use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mumble_core::plugin_host::connections::ConnId;
use mumble_core::plugin_host::records::PluginRecord;
use mumble_core::plugin_host::{loader, manager, records, testing};
use mumble_core::{
    BanEntryInfo, ChannelInfo, ChatMessage, ConnectionStatus, MumbleClient, MumbleEventHandler,
    RegisteredUser, ServerConnectionInfo, TalkingState, UserInfo, UserStatsInfo,
};

const HOST: &str = "127.0.0.1";
const PORT: u16 = 64738;

#[derive(Default)]
struct Handler {
    status: Mutex<Vec<ConnectionStatus>>,
}

impl MumbleEventHandler for Handler {
    fn on_server_event(&self, _: mumble_core::ServerEvent) {}
    fn on_operation_finished(&self, _: mumble_core::OperationResult) {}
    fn on_context_actions_updated(&self, _: Vec<mumble_core::ContextActionInfo>) {}
    fn on_users_resolved(&self, _: Vec<mumble_core::ResolvedUser>) {}
    fn on_recording_finished(&self, _: mumble_core::RecordingResult) {}
    fn on_server_identity_challenge(&self, c: mumble_core::ServerIdentityChallenge) {
        panic!("unexpected certificate challenge: {c:?}");
    }
    fn on_channel_acl_received(&self, _acl: mumble_core::ChannelAcl) {}
    fn on_connection_status_changed(&self, status: ConnectionStatus) {
        self.status.lock().unwrap().push(status);
    }
    fn on_channels_updated(&self, _c: Vec<ChannelInfo>) {}
    fn on_users_updated(&self, _u: Vec<UserInfo>) {}
    fn on_user_talking_changed(&self, _s: u32, _t: bool, _ts: TalkingState) {}
    fn on_chat_message(&self, _m: ChatMessage) {}
    fn on_ping_updated(&self, _t: f32, _u: f32, _x: bool) {}
    fn on_server_connection_info_updated(&self, _i: ServerConnectionInfo) {}
    fn on_registered_users_updated(&self, _u: Vec<RegisteredUser>) {}
    fn on_ban_list_updated(&self, _b: Vec<BanEntryInfo>) {}
    fn on_user_stats_received(&self, _s: UserStatsInfo) {}
    fn on_connection_error(&self, kind: mumble_core::ConnectionErrorKind, message: String) {
        println!("connection error {kind:?}: {message}");
    }
    fn on_command_failed(&self, command: String, reason: String) {
        println!("command failed {command}: {reason}");
    }
    fn on_user_texture_changed(&self, _: u32) {}
    fn on_user_comment_changed(&self, _: u32) {}
    fn on_channel_description_changed(&self, _: u32) {}
    fn on_local_transmission_changed(&self, _: bool) {}
}

async fn murmur_reachable() -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_secs(1),
            tokio::net::TcpStream::connect((HOST, PORT))
        )
        .await,
        Ok(Ok(_))
    )
}

/// The server certificate's pin, or `None` when Murmur ignores us (e.g. its
/// autoban after many test connections from 127.0.0.1).
async fn server_fingerprint() -> Option<String> {
    let failure = Arc::new(Mutex::new(None));
    let _ = mumble_core::connection::connect_tls(
        HOST,
        PORT,
        None,
        None,
        HOST,
        PORT,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await;
    let challenge = failure.lock().unwrap().take();
    challenge.map(|c| c.fingerprint)
}

async fn connect(name: &str, fingerprint: &str) -> (Arc<MumbleClient>, Arc<Handler>, ConnId) {
    struct Fwd(Arc<Handler>);
    impl MumbleEventHandler for Fwd {
        fn on_server_event(&self, v: mumble_core::ServerEvent) {
            self.0.on_server_event(v)
        }
        fn on_operation_finished(&self, v: mumble_core::OperationResult) {
            self.0.on_operation_finished(v)
        }
        fn on_context_actions_updated(&self, v: Vec<mumble_core::ContextActionInfo>) {
            self.0.on_context_actions_updated(v)
        }
        fn on_users_resolved(&self, v: Vec<mumble_core::ResolvedUser>) {
            self.0.on_users_resolved(v)
        }
        fn on_recording_finished(&self, v: mumble_core::RecordingResult) {
            self.0.on_recording_finished(v)
        }
        fn on_server_identity_challenge(&self, c: mumble_core::ServerIdentityChallenge) {
            self.0.on_server_identity_challenge(c)
        }
        fn on_channel_acl_received(&self, a: mumble_core::ChannelAcl) {
            self.0.on_channel_acl_received(a)
        }
        fn on_connection_status_changed(&self, s: ConnectionStatus) {
            self.0.on_connection_status_changed(s)
        }
        fn on_channels_updated(&self, c: Vec<ChannelInfo>) {
            self.0.on_channels_updated(c)
        }
        fn on_users_updated(&self, u: Vec<UserInfo>) {
            self.0.on_users_updated(u)
        }
        fn on_user_talking_changed(&self, s: u32, t: bool, ts: TalkingState) {
            self.0.on_user_talking_changed(s, t, ts)
        }
        fn on_chat_message(&self, m: ChatMessage) {
            self.0.on_chat_message(m)
        }
        fn on_ping_updated(&self, t: f32, u: f32, x: bool) {
            self.0.on_ping_updated(t, u, x)
        }
        fn on_server_connection_info_updated(&self, i: ServerConnectionInfo) {
            self.0.on_server_connection_info_updated(i)
        }
        fn on_registered_users_updated(&self, u: Vec<RegisteredUser>) {
            self.0.on_registered_users_updated(u)
        }
        fn on_ban_list_updated(&self, b: Vec<BanEntryInfo>) {
            self.0.on_ban_list_updated(b)
        }
        fn on_user_stats_received(&self, s: UserStatsInfo) {
            self.0.on_user_stats_received(s)
        }
        fn on_connection_error(&self, k: mumble_core::ConnectionErrorKind, m: String) {
            self.0.on_connection_error(k, m)
        }
        fn on_command_failed(&self, c: String, r: String) {
            self.0.on_command_failed(c, r)
        }
        fn on_user_texture_changed(&self, _: u32) {}
        fn on_user_comment_changed(&self, _: u32) {}
        fn on_channel_description_changed(&self, _: u32) {}
        fn on_local_transmission_changed(&self, _: bool) {}
    }
    let handler = Arc::new(Handler::default());
    let client = MumbleClient::new(Box::new(Fwd(Arc::clone(&handler))));
    let identity = mumble_core::generate_client_identity(name.to_string());
    client.connect(
        HOST.into(),
        PORT,
        name.into(),
        None,
        Some(identity.cert_pem),
        Some(identity.key_pem),
        Some(fingerprint.to_string()),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while client.get_connection_status() != ConnectionStatus::Connected {
        assert!(Instant::now() < deadline, "{name} did not connect");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let id = ConnId(
        client
            .plugin_connection_id()
            .expect("registered connection id"),
    );
    (client, handler, id)
}

fn build_fixture(dir: &Path, variant: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let out = dir.join(format!("libe2e_{variant}.{ext}"));
    let mut cmd = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cmd.args(["-std=c11", "-D_POSIX_C_SOURCE=200809L", "-Wall", "-fPIC"]);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.arg("-shared");
    }
    let status = cmd
        .arg(format!("-DE2E_NAME=\"E2E {variant}\""))
        .arg("-I")
        .arg(root.join("native"))
        .arg(root.join("tests/fixtures/e2e_plugin.c"))
        .arg("-o")
        .arg(&out)
        .arg("-lpthread")
        .status()
        .expect("run cc");
    assert!(status.success(), "compiling e2e_plugin.c failed");
    out
}

/// Test-only exports of an enabled fixture, resolved from the same image the
/// loader opened (`loader::open` returns the cached library).
type LogFn = unsafe extern "C" fn(*mut c_char, usize) -> usize;
type SendFn = unsafe extern "C" fn(c_int, c_uint, *const c_char, *const c_char) -> c_int;

struct Fixture {
    key: String,
    log_fn: LogFn,
    send_fn: SendFn,
}

impl Fixture {
    fn new(key: &str, path: &Path) -> Self {
        let lib = loader::open(path).expect("loader::open");
        let sym = |name: &str| {
            let c = CString::new(name).unwrap();
            // SAFETY: valid dlopen handle from the loader (never closed).
            let p = unsafe { libc::dlsym(lib.handle as *mut c_void, c.as_ptr()) };
            assert!(!p.is_null(), "missing {name}");
            p
        };
        // SAFETY: the fixture exports these with exactly these signatures.
        unsafe {
            Self {
                key: key.to_string(),
                log_fn: std::mem::transmute::<*mut c_void, LogFn>(sym("e2e_log")),
                send_fn: std::mem::transmute::<*mut c_void, SendFn>(sym("e2e_send")),
            }
        }
    }

    fn log(&self) -> Vec<String> {
        let mut buf = vec![0u8; 1 << 16];
        // SAFETY: buffer of the given capacity.
        unsafe { (self.log_fn)(buf.as_mut_ptr().cast(), buf.len()) };
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end])
            .lines()
            .map(str::to_string)
            .collect()
    }

    async fn wait_for(&self, what: &str, pred: impl Fn(&str) -> bool) -> usize {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let log = self.log();
            if let Some(i) = log.iter().position(|l| pred(l)) {
                return i;
            }
            assert!(
                Instant::now() < deadline,
                "{}: timed out waiting for {what}; log: {log:#?}",
                self.key
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Mumble API `sendData` called from a foreign (blocking-pool) thread.
    async fn send(&self, conn: ConnId, user: u32, data: &str, id: &str) -> i32 {
        let f = self.send_fn;
        let (data, id) = (CString::new(data).unwrap(), CString::new(id).unwrap());
        tokio::task::spawn_blocking(move || unsafe {
            f(conn.raw(), user, data.as_ptr(), id.as_ptr())
        })
        .await
        .unwrap()
    }
}

/// Add a trusted, enabled record for `path` that does not follow focus.
fn add_record(path: &Path) -> String {
    let mut rec = PluginRecord::for_path(path);
    rec.trusted_sha256 = Some(records::sha256_file(path).unwrap());
    rec.follow_focus = false;
    let key = rec.key.clone();
    manager()
        .with_records(|s| {
            s.upsert(rec);
            s.save()
        })
        .unwrap()
        .unwrap();
    key
}

async fn enable(key: &str) {
    let k = key.to_string();
    tokio::task::spawn_blocking(move || manager().enable(&k))
        .await
        .unwrap()
        .unwrap_or_else(|e| panic!("enable {key}: {e}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::await_holding_lock)] // global plugin host state is serialized
async fn c_plugin_through_loader_and_manager_exchanges_data_via_murmur() {
    if !murmur_reachable().await {
        eprintln!("NOTICE: Murmur not reachable on {HOST}:{PORT}; skipping plugin_e2e_murmur");
        return;
    }
    let Some(fingerprint) = server_fingerprint().await else {
        eprintln!(
            "NOTICE: Murmur on {HOST}:{PORT} did not complete a TLS handshake \
             (autoban after many connections?); skipping plugin_e2e_murmur"
        );
        return;
    };
    let _g = testing::fake_lock();
    let work = tempfile::tempdir().unwrap();
    manager()
        .load_records(work.path().join("plugins.json"))
        .unwrap();
    let lib_a = build_fixture(work.path(), "a");
    let lib_b = build_fixture(work.path(), "b");

    // Untrusted libraries do not load.
    let untrusted = PluginRecord::for_path(&lib_a);
    let key_a = untrusted.key.clone();
    manager().with_records(|s| s.upsert(untrusted)).unwrap();
    let k = key_a.clone();
    let r = tokio::task::spawn_blocking(move || manager().enable(&k))
        .await
        .unwrap();
    assert!(
        matches!(
            r,
            Err(mumble_core::plugin_host::HostError::TrustRequired { .. })
        ),
        "{r:?}"
    );

    // Plugin A: enabled before any connection exists.
    assert_eq!(add_record(&lib_a), key_a);
    enable(&key_a).await;
    let a_plugin = Fixture::new(&key_a, &lib_a);
    assert_eq!(
        a_plugin.log(),
        vec!["init:2:-1".to_string()],
        "MUMBLE_EC_NO_ACTIVE_CONNECTION at init"
    );
    let loaded_a = manager().plugin_by_key(&key_a).expect("A loaded");
    assert_eq!(loaded_a.name, "E2E a");

    let suffix = std::process::id();
    let (a, _ha, a_id) = connect(&format!("e2e-a-{suffix}"), &fingerprint).await;
    let a_session = a.get_my_session().unwrap();
    let connected = a_plugin
        .wait_for("connected:A", |l| l == format!("connected:{}", a_id.raw()))
        .await;
    let synced = a_plugin
        .wait_for("synchronized:A", |l| {
            l == format!("synchronized:{}:0:{a_session}", a_id.raw())
        })
        .await;
    assert!(connected < synced);

    let (b, _hb, b_id) = connect(&format!("e2e-b-{suffix}"), &fingerprint).await;
    let b_session = b.get_my_session().unwrap();

    // Plugin B: enabled while both connections exist, then bound to B.
    let key_b = add_record(&lib_b);
    enable(&key_b).await;
    let b_plugin = Fixture::new(&key_b, &lib_b);
    manager().bind_to_connection(&key_b, b_id).unwrap();
    b_plugin
        .wait_for("synchronized:B", |l| {
            l == format!("synchronized:{}:0:{b_session}", b_id.raw())
        })
        .await;
    // A stays on A (no follow-focus, no rebinding).
    assert!(!a_plugin
        .log()
        .iter()
        .any(|l| l.contains(&format!(":{}", b_id.raw())) && l.starts_with("connected")));

    // Each side must know the other before plugin data can be addressed.
    let conn_a = manager().connections.get(a_id).unwrap();
    let conn_b = manager().connections.get(b_id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while conn_b.snapshot().user(a_session).is_none() || conn_a.snapshot().user(b_session).is_none()
    {
        assert!(Instant::now() < deadline, "clients never saw each other");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // B's plugin: sendData from a foreign thread → Murmur → A's plugin,
    // which answers re-entrantly → Murmur → B's plugin.
    assert_eq!(b_plugin.send(b_id, a_session, "hello", "e2e.ping").await, 0);
    a_plugin
        .wait_for("ping on A", |l| {
            l == format!("data:{}:{b_session}:e2e.ping:hello", a_id.raw())
        })
        .await;
    a_plugin.wait_for("reply sent", |l| l == "replied:0").await;
    b_plugin
        .wait_for("pong on B", |l| {
            l == format!("data:{}:{a_session}:e2e.pong:pong:hello", b_id.raw())
        })
        .await;
    // Bound plugins never see the other connection's data.
    assert!(!a_plugin.log().iter().any(|l| l.contains("e2e.pong")));

    // Mumble error codes on the real connection: unknown receiver (3),
    // connection not visible to this plugin (5), oversized id (18).
    assert_eq!(b_plugin.send(b_id, 999_999, "x", "e2e.x").await, 3);
    assert_eq!(b_plugin.send(a_id, a_session, "x", "e2e.x").await, 5);
    assert_eq!(
        b_plugin.send(b_id, a_session, "x", &"i".repeat(101)).await,
        18
    );

    // Teardown: disconnect delivers onServerDisconnected, disable shuts down.
    a.disconnect();
    a_plugin
        .wait_for("disconnected:A", |l| {
            l == format!("disconnected:{}", a_id.raw())
        })
        .await;
    b.disconnect();
    b_plugin
        .wait_for("disconnected:B", |l| {
            l == format!("disconnected:{}", b_id.raw())
        })
        .await;
    for key in [key_a.clone(), key_b.clone()] {
        tokio::task::spawn_blocking(move || manager().disable(&key))
            .await
            .unwrap()
            .unwrap();
    }
    assert!(a_plugin.log().last().is_some_and(|l| l == "shutdown"));
    assert!(b_plugin.log().last().is_some_and(|l| l == "shutdown"));
    assert!(manager().plugin_by_key(&key_a).is_none());
}
