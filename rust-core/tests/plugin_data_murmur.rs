//! Workstream C integration test: two `MumbleClient`s on the local Murmur
//! (127.0.0.1:64738) exchange plugin data; a fake plugin bound to the first
//! connection must see Mumble's initial-sync order, the data, server-action
//! results and the disconnect. Skipped with a notice when Murmur is not
//! reachable.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mumble_core::plugin_host::connections::{ConnId, ServerAction};
use mumble_core::plugin_host::ext::abi::{
    SWIMBLE_DENIED, SWIMBLE_EV_SERVER_ACTION_RESULT, SWIMBLE_OK,
};
use mumble_core::plugin_host::{manager, testing};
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

/// Collects the fake plugin's log across polls.
struct Log(Vec<String>);

impl Log {
    fn pump(&mut self) {
        self.0.extend(testing::fake_log_take());
    }

    async fn wait_for(&mut self, what: &str, pred: impl Fn(&str) -> bool) -> usize {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if let Some(i) = self.0.iter().position(|l| pred(l)) {
                return i;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; log: {:#?}",
                self.0
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn index(&self, line: &str) -> Option<usize> {
        self.0.iter().position(|l| l == line)
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::await_holding_lock)] // the fake plugin's global state is serialized
async fn plugin_data_between_two_clients_through_murmur() {
    if !murmur_reachable().await {
        eprintln!("NOTICE: Murmur not reachable on {HOST}:{PORT}; skipping plugin_data_murmur");
        return;
    }
    let Some(fingerprint) = server_fingerprint().await else {
        eprintln!(
            "NOTICE: Murmur on {HOST}:{PORT} did not complete a TLS handshake \
             (autoban after many connections?); skipping plugin_data_murmur"
        );
        return;
    };
    let _g = testing::fake_lock();
    let mut log = Log(Vec::new());

    // Extension-capable fake plugin so routed server-action results are logged.
    let plugin = tokio::task::spawn_blocking(|| {
        manager().activate(testing::fake_extension_activation("wsc-plugin-data", 0))
    })
    .await
    .unwrap()
    .expect("activate fake plugin");
    log.pump();

    let suffix = std::process::id();
    let (a, _ha, a_id) = connect(&format!("wsc-a-{suffix}"), &fingerprint).await;
    // The unbound plugin binds to the first connection that connects (A).
    let synced_at = log
        .wait_for("synchronized:A", |l| {
            l == format!("synchronized:{}", a_id.raw())
        })
        .await;
    let a_session = a.get_my_session().unwrap();
    let connected_at = log
        .index(&format!("connected:{}", a_id.raw()))
        .expect("connected:A");
    assert!(connected_at < synced_at);
    // Mumble's initial-sync order: root channel, own user (added + entered)
    // all come before onServerSynchronized.
    let root_added = log
        .index(&format!("channelAdded:{}:0", a_id.raw()))
        .expect("root channel added");
    let self_added = log
        .index(&format!("userAdded:{}:{a_session}", a_id.raw()))
        .expect("own user added");
    let self_entered = log
        .0
        .iter()
        .position(|l| l.starts_with(&format!("channelEntered:{}:{a_session}:-1:", a_id.raw())));
    assert!(connected_at < root_added && root_added < synced_at);
    assert!(self_added < synced_at);
    assert!(self_entered.is_some_and(|i| self_added < i && i < synced_at));
    // Every initial channel/user event precedes the sync.
    let last_initial = log
        .0
        .iter()
        .rposition(|l| {
            l.starts_with(&format!("channelAdded:{}:", a_id.raw()))
                || l.starts_with(&format!("userAdded:{}:", a_id.raw()))
        })
        .unwrap();
    assert!(last_initial < synced_at, "log: {:#?}", log.0);

    // Snapshot details from the TLS/Version steps.
    let conn_a = manager().connections.get(a_id).expect("A registered");
    let snap = conn_a.snapshot();
    assert!(snap.synchronized);
    assert_eq!(snap.local_session, Some(a_session));
    let hash = snap.server_cert_sha1_hex.clone().expect("server cert hash");
    assert_eq!(hash.len(), 40);
    assert!(hash
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert!(
        snap.server_at_least(1, 4),
        "server version {:?}",
        snap.server_version
    );
    assert_eq!(snap.host, HOST);
    assert_eq!(snap.port, PORT);
    assert!(snap.channel(0).is_some_and(|c| c.parent.is_none()));
    assert!(snap.user(a_session).is_some());

    let (b, _hb, b_id) = connect(&format!("wsc-b-{suffix}"), &fingerprint).await;
    assert!(b_id > a_id);
    let b_session = b.get_my_session().unwrap();
    // B appears on A's connection after the sync, added before entering.
    let b_added = log
        .wait_for("B added on A", |l| {
            l == format!("userAdded:{}:{b_session}", a_id.raw())
        })
        .await;
    let b_entered = log
        .wait_for("B entered on A", |l| {
            l.starts_with(&format!("channelEntered:{}:{b_session}:-1:", a_id.raw()))
        })
        .await;
    assert!(synced_at < b_added && b_added < b_entered);
    // The plugin is bound to A: nothing about B's own connection.
    log.pump();
    assert!(
        !log.0
            .iter()
            .any(|l| l == &format!("synchronized:{}", b_id.raw())),
        "bound plugin must not see B's lifecycle: {:#?}",
        log.0
    );

    // Wait until B knows A (plugin data from an unknown sender is dropped).
    let conn_b = manager().connections.get(b_id).expect("B registered");
    let deadline = Instant::now() + Duration::from_secs(5);
    while conn_b.snapshot().user(a_session).is_none() {
        assert!(Instant::now() < deadline, "B never saw A");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // B -> A plugin data, as sendData would do it.
    conn_b
        .send_plugin_data(&[a_session], b"hello", "swimble.wsc")
        .expect("send plugin data");
    log.wait_for("receiveData on A", |l| {
        l == format!("receiveData:{}:{b_session}:swimble.wsc:5", a_id.raw())
    })
    .await;
    // A -> B data is delivered to B's connection, which the plugin does not see.
    conn_a
        .send_plugin_data(&[b_session], b"xyz", "swimble.wsc")
        .expect("send plugin data");
    tokio::time::sleep(Duration::from_millis(300)).await;
    log.pump();
    assert!(!log
        .0
        .iter()
        .any(|l| l.starts_with(&format!("receiveData:{}:", b_id.raw()))));

    // Server actions post exactly one routed result each.
    let ev_prefix =
        |req: u64| format!("ev:{SWIMBLE_EV_SERVER_ACTION_RESULT}:{}:{req}:", a_id.raw());
    // Murmur up to 1.5.5xx answers every authenticated QueryUsers. Newer
    // servers (1.5.9xx / master) answer only users with Write permission on
    // some channel and otherwise send nothing; the barrier ping then resolves
    // the query as DENIED "no reply from server". Either way it resolves
    // exactly once.
    conn_a
        .perform_server_action(
            plugin.id,
            101,
            ServerAction::QueryUsers {
                ids: vec![],
                names: vec!["SuperUser".into()],
            },
        )
        .unwrap();
    let i = log
        .wait_for("query result", |l| l.starts_with(&ev_prefix(101)))
        .await;
    let line = log.0[i].clone();
    let answered = line.starts_with(&format!("{}{SWIMBLE_OK}:", ev_prefix(101)));
    if answered {
        assert!(line.contains("\"users\""), "{line}");
    } else {
        assert!(
            line.starts_with(&format!("{}{SWIMBLE_DENIED}:", ev_prefix(101)))
                && line.contains("no reply from server"),
            "{line}"
        );
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    log.pump();
    assert_eq!(
        log.0
            .iter()
            .filter(|l| l.starts_with(&ev_prefix(101)))
            .count(),
        1,
        "query resolved more than once"
    );
    // Own comment: accepted (resolved by the barrier ping).
    conn_a
        .perform_server_action(
            plugin.id,
            102,
            ServerAction::SetComment {
                html: "wsc comment".into(),
            },
        )
        .unwrap();
    let i = log
        .wait_for("comment result", |l| l.starts_with(&ev_prefix(102)))
        .await;
    assert!(
        log.0[i].starts_with(&format!("{}{SWIMBLE_OK}:", ev_prefix(102))),
        "{}",
        log.0[i]
    );
    // Kicking B as an unprivileged user is denied by Murmur.
    conn_a
        .perform_server_action(
            plugin.id,
            103,
            ServerAction::Kick {
                session: b_session,
                reason: "test".into(),
            },
        )
        .unwrap();
    let i = log
        .wait_for("kick result", |l| l.starts_with(&ev_prefix(103)))
        .await;
    assert!(
        log.0[i].starts_with(&format!("{}{SWIMBLE_DENIED}:", ev_prefix(103))),
        "{}",
        log.0[i]
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    log.pump();
    for req in [101u64, 102, 103] {
        assert_eq!(
            log.0
                .iter()
                .filter(|l| l.starts_with(&ev_prefix(req)))
                .count(),
            1,
            "exactly one result for {req}"
        );
    }

    // Teardown: A disconnects; the plugin sees it, the id is retired and the
    // plugin rebinds to B.
    a.disconnect();
    log.wait_for("disconnected:A", |l| {
        l == format!("disconnected:{}", a_id.raw())
    })
    .await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while manager().connections.get(a_id).is_some() {
        assert!(Instant::now() < deadline, "A not retired");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(a.plugin_connection_id().is_none());
    log.wait_for("rebind to B", |l| l == format!("connected:{}", b_id.raw()))
        .await;

    b.disconnect();
    log.wait_for("disconnected:B", |l| {
        l == format!("disconnected:{}", b_id.raw())
    })
    .await;

    tokio::task::spawn_blocking(move || manager().deactivate(plugin.id))
        .await
        .unwrap()
        .expect("deactivate");
    testing::fake_log_take();
}
