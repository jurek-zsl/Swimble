//! Deterministic connection-lifecycle tests against an in-process mock Mumble
//! server (TLS + control protocol + UDP), so races and failure modes that a
//! real Murmur cannot be told to produce can be exercised reliably.

use mumble_core::connection::certificate_fingerprint;
use mumble_core::crypt_ocb2::CryptStateOCB2;
use mumble_core::framing::*;
use mumble_core::proto;
use mumble_core::{
    BanEntryInfo, ChannelAcl, ChannelInfo, ChatMessage, ConnectionErrorKind, ConnectionStatus,
    MumbleClient, MumbleEventHandler, RegisteredUser, ServerConnectionInfo,
    ServerIdentityChallenge, TalkingState, UserInfo, UserStatsInfo,
};
use prost::Message;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};
use tokio_rustls::TlsAcceptor;

// ---------------------------------------------------------------- recorder

#[derive(Debug, Clone, PartialEq)]
enum Ev {
    Status(ConnectionStatus),
    Error(ConnectionErrorKind, String),
    Channels(Vec<String>),
    CommandFailed(String, String),
    Server(mumble_core::ServerEvent),
    Operation(mumble_core::OperationResult),
    Actions(Vec<mumble_core::ContextActionInfo>),
    Resolved(Vec<mumble_core::ResolvedUser>),
    Chat(ChatMessage),
    Bans(Vec<BanEntryInfo>),
    Stats(UserStatsInfo),
    Ping(f32, f32),
}

const MIXED: mumble_core::RecordingOptions = mumble_core::RecordingOptions {
    format: mumble_core::RecordingFormat::Wav,
    separate_speakers: false,
};

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<Ev>>>);

impl Recorder {
    fn push(&self, e: Ev) {
        self.0.lock().unwrap().push(e);
    }
    fn all(&self) -> Vec<Ev> {
        self.0.lock().unwrap().clone()
    }
    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    fn last_status(&self) -> Option<ConnectionStatus> {
        self.all().iter().rev().find_map(|e| match e {
            Ev::Status(s) => Some(*s),
            _ => None,
        })
    }
}

impl MumbleEventHandler for Recorder {
    fn on_server_event(&self, e: mumble_core::ServerEvent) {
        self.push(Ev::Server(e));
    }
    fn on_operation_finished(&self, r: mumble_core::OperationResult) {
        self.push(Ev::Operation(r));
    }
    fn on_context_actions_updated(&self, a: Vec<mumble_core::ContextActionInfo>) {
        self.push(Ev::Actions(a));
    }
    fn on_users_resolved(&self, u: Vec<mumble_core::ResolvedUser>) {
        self.push(Ev::Resolved(u));
    }
    fn on_recording_finished(&self, _: mumble_core::RecordingResult) {}
    fn on_server_identity_challenge(&self, c: ServerIdentityChallenge) {
        panic!("unexpected identity challenge: {c:?}");
    }
    fn on_channel_acl_received(&self, _: ChannelAcl) {}
    fn on_connection_status_changed(&self, s: ConnectionStatus) {
        self.push(Ev::Status(s));
    }
    fn on_channels_updated(&self, c: Vec<ChannelInfo>) {
        self.push(Ev::Channels(c.into_iter().map(|c| c.name).collect()));
    }
    fn on_users_updated(&self, _: Vec<UserInfo>) {}
    fn on_user_talking_changed(&self, _: u32, _: bool, _: TalkingState) {}
    fn on_chat_message(&self, m: ChatMessage) {
        self.push(Ev::Chat(m));
    }
    fn on_ping_updated(&self, t: f32, u: f32, _: bool) {
        self.push(Ev::Ping(t, u));
    }
    fn on_server_connection_info_updated(&self, _: ServerConnectionInfo) {}
    fn on_registered_users_updated(&self, _: Vec<RegisteredUser>) {}
    fn on_ban_list_updated(&self, b: Vec<BanEntryInfo>) {
        self.push(Ev::Bans(b));
    }
    fn on_user_stats_received(&self, s: UserStatsInfo) {
        self.push(Ev::Stats(s));
    }
    fn on_connection_error(&self, k: ConnectionErrorKind, m: String) {
        self.push(Ev::Error(k, m));
    }
    fn on_command_failed(&self, c: String, r: String) {
        self.push(Ev::CommandFailed(c, r));
    }
    fn on_user_texture_changed(&self, _: u32) {}
    fn on_user_comment_changed(&self, _: u32) {}
    fn on_channel_description_changed(&self, _: u32) {}
    fn on_local_transmission_changed(&self, _: bool) {}
}

async fn eventually(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for: {what}");
}

// ------------------------------------------------------------- mock server

#[derive(Clone)]
enum Behavior {
    /// Reads Version+Authenticate, then only sends Pings: never ServerSync.
    NeverSync,
    Reject,
    /// Normal login. `spam` re-sends a channel with that name every 20 ms.
    Sync {
        root_name: &'static str,
        spam: Option<&'static str>,
        recording_allowed: Option<bool>,
        crypt: bool,
        /// Send the full CryptSetup once more after this delay (what Murmur
        /// answers to a resync request).
        crypt_again: Option<Duration>,
    },
    /// Normal login with a user (session 1) in two channels, then `send`.
    /// Answers pings, ban list queries (with `bans`, replaced by an update)
    /// and user queries; refuses `RequestBlob`-free actions named "Denied".
    Scripted {
        send: Vec<(u16, Vec<u8>)>,
        bans: Arc<Mutex<Vec<proto::ban_list::BanEntry>>>,
        received: Received,
    },
    /// Completes login and then never reads another byte.
    StallAfterSync,
}

struct Mock {
    port: u16,
    fingerprint: String,
    udp_received: Arc<Mutex<Vec<Vec<u8>>>>,
    /// Source address of each datagram in `udp_received`.
    udp_from: Arc<Mutex<Vec<std::net::SocketAddr>>>,
    /// While set the UDP port is closed, so datagrams are refused.
    udp_closed: Arc<std::sync::atomic::AtomicBool>,
}

fn pkt<M: Message>(t: u16, m: &M) -> (u16, Vec<u8>) {
    (t, m.encode_to_vec())
}

async fn start_mock(behavior: Behavior) -> Mock {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let der = ck.cert.der().clone();
    let fingerprint = certificate_fingerprint(der.as_ref());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(ck.key_pair.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // UDP on the same port, IPv4 only: a lookup that picks ::1 would miss it.
    let mut udp = Some(UdpSocket::bind(("127.0.0.1", port)).await.unwrap());
    let udp_closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let udp_received = Arc::new(Mutex::new(Vec::new()));
    let udp_from = Arc::new(Mutex::new(Vec::new()));
    let key16 = [0x42u8; 16];
    let client_nonce = [0x11u8; 16];
    let server_nonce = [0x22u8; 16];

    {
        let closed = Arc::clone(&udp_closed);
        let sink = Arc::clone(&udp_received);
        let from_sink = Arc::clone(&udp_from);
        let crypt_enabled = matches!(behavior, Behavior::Sync { crypt: true, .. });
        tokio::spawn(async move {
            // Server side of the OCB2 pair: encrypt with server nonce, decrypt with client nonce.
            let mut crypt = CryptStateOCB2::new(&key16, &server_nonce, &client_nonce);
            let mut buf = [0u8; 2048];
            loop {
                if closed.load(std::sync::atomic::Ordering::Relaxed) {
                    udp = None;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
                if udp.is_none() {
                    udp = UdpSocket::bind(("127.0.0.1", port)).await.ok();
                }
                let Some(udp) = &udp else { continue };
                let wait = Duration::from_millis(20);
                let Ok(Ok((n, from))) = tokio::time::timeout(wait, udp.recv_from(&mut buf)).await
                else {
                    continue;
                };
                {
                    // Both under one lock order: received, then from.
                    let mut s = sink.lock().unwrap();
                    from_sink.lock().unwrap().push(from);
                    s.push(buf[..n].to_vec());
                }
                if !crypt_enabled {
                    continue;
                }
                let mut plain = [0u8; 2048];
                if let Ok(len) = crypt.decrypt(&buf[..n], &mut plain) {
                    // Echo the ping back (it is also a valid ping reply).
                    let mut out = vec![0u8; len + 4];
                    if let Ok(m) = crypt.encrypt(&plain[..len], &mut out) {
                        let _ = udp.send_to(&out[..m], from).await;
                    }
                }
            }
        });
    }

    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            let behavior = behavior.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let (mut rd, mut wr) = tokio::io::split(tls);
                // Version + Authenticate
                for _ in 0..2 {
                    if read_packet(&mut rd).await.is_err() {
                        return;
                    }
                }
                match behavior {
                    Behavior::Reject => {
                        let r = proto::Reject {
                            r#type: Some(3),
                            reason: Some("nope".into()),
                        };
                        let _ = write_raw_packet(&mut wr, TYPE_REJECT, &r.encode_to_vec()).await;
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    Behavior::NeverSync => loop {
                        let p = proto::Ping {
                            timestamp: Some(1),
                            ..Default::default()
                        };
                        if write_raw_packet(&mut wr, TYPE_PING, &p.encode_to_vec())
                            .await
                            .is_err()
                        {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    },
                    Behavior::Sync {
                        root_name,
                        spam,
                        recording_allowed,
                        crypt,
                        crypt_again,
                    } => {
                        let mut first: Vec<(u16, Vec<u8>)> = vec![pkt(
                            TYPE_CHANNEL_STATE,
                            &proto::ChannelState {
                                channel_id: Some(0),
                                name: Some(root_name.into()),
                                ..Default::default()
                            },
                        )];
                        if crypt {
                            first.push(pkt(
                                TYPE_CRYPT_SETUP,
                                &proto::CryptSetup {
                                    key: Some(key16.to_vec()),
                                    client_nonce: Some(client_nonce.to_vec()),
                                    server_nonce: Some(server_nonce.to_vec()),
                                },
                            ));
                        }
                        first.push(pkt(
                            TYPE_SERVER_SYNC,
                            &proto::ServerSync {
                                session: Some(1),
                                max_bandwidth: Some(72000),
                                ..Default::default()
                            },
                        ));
                        if let Some(allowed) = recording_allowed {
                            first.push(pkt(
                                TYPE_SERVER_CONFIG,
                                &proto::ServerConfig {
                                    recording_allowed: Some(allowed),
                                    ..Default::default()
                                },
                            ));
                        }
                        for (t, p) in first {
                            if write_raw_packet(&mut wr, t, &p).await.is_err() {
                                return;
                            }
                        }
                        if let Some(d) = crypt_again {
                            tokio::time::sleep(d).await;
                            let (t, p) = pkt(
                                TYPE_CRYPT_SETUP,
                                &proto::CryptSetup {
                                    key: Some(key16.to_vec()),
                                    client_nonce: Some(client_nonce.to_vec()),
                                    server_nonce: Some(server_nonce.to_vec()),
                                },
                            );
                            if write_raw_packet(&mut wr, t, &p).await.is_err() {
                                return;
                            }
                        }
                        let mut tick = tokio::time::interval(Duration::from_millis(20));
                        loop {
                            tokio::select! {
                                _ = tick.tick(), if spam.is_some() => {
                                    let c = proto::ChannelState { channel_id: Some(99), name: spam.map(Into::into), ..Default::default() };
                                    if write_raw_packet(&mut wr, TYPE_CHANNEL_STATE, &c.encode_to_vec()).await.is_err() { return; }
                                }
                                r = read_packet(&mut rd) => {
                                    let Ok(p) = r else { return };
                                    if p.type_id == TYPE_PING {
                                        // Echo the timestamp like Murmur does.
                                        if write_raw_packet(&mut wr, TYPE_PING, &p.payload).await.is_err() { return; }
                                    }
                                }
                            }
                        }
                    }
                    Behavior::Scripted {
                        send,
                        bans,
                        received,
                    } => {
                        let channel = |id: u32, name: &str| {
                            pkt(
                                TYPE_CHANNEL_STATE,
                                &proto::ChannelState {
                                    channel_id: Some(id),
                                    parent: (id != 0).then_some(0),
                                    name: Some(name.into()),
                                    ..Default::default()
                                },
                            )
                        };
                        let mut first = vec![
                            channel(0, "Root"),
                            channel(1, "Lobby"),
                            pkt(
                                TYPE_USER_STATE,
                                &proto::UserState {
                                    session: Some(1),
                                    name: Some("me".into()),
                                    channel_id: Some(0),
                                    ..Default::default()
                                },
                            ),
                            pkt(
                                TYPE_SERVER_SYNC,
                                &proto::ServerSync {
                                    session: Some(1),
                                    welcome_text: Some("<b>Hi</b>".into()),
                                    ..Default::default()
                                },
                            ),
                        ];
                        first.extend(send);
                        for (t, p) in first {
                            if write_raw_packet(&mut wr, t, &p).await.is_err() {
                                return;
                            }
                        }
                        while let Ok(p) = read_packet(&mut rd).await {
                            received
                                .lock()
                                .unwrap()
                                .push((p.type_id, p.payload.to_vec()));
                            let mut reply = None;
                            if p.type_id == TYPE_PING {
                                reply = Some((TYPE_PING, p.payload.to_vec()));
                            } else if p.type_id == TYPE_BAN_LIST {
                                let list = proto::BanList::decode(&p.payload[..]).unwrap();
                                if list.query() {
                                    let bans = bans.lock().unwrap().clone();
                                    reply = Some(pkt(
                                        TYPE_BAN_LIST,
                                        &proto::BanList { bans, query: None },
                                    ));
                                } else {
                                    *bans.lock().unwrap() = list.bans;
                                }
                            } else if p.type_id == TYPE_CHANNEL_STATE {
                                let c = proto::ChannelState::decode(&p.payload[..]).unwrap();
                                if c.name() == "Denied" {
                                    reply = Some(pkt(
                                        TYPE_PERMISSION_DENIED,
                                        &proto::PermissionDenied {
                                            permission: Some(0x40),
                                            channel_id: Some(1),
                                            session: Some(1),
                                            r#type: Some(1),
                                            ..Default::default()
                                        },
                                    ));
                                }
                            } else if p.type_id == TYPE_QUERY_USERS {
                                reply = Some(pkt(
                                    TYPE_QUERY_USERS,
                                    &proto::QueryUsers {
                                        ids: vec![7],
                                        names: vec!["Seven".into()],
                                    },
                                ));
                            } else if p.type_id == TYPE_CONTEXT_ACTION {
                                let a = proto::ContextAction::decode(&p.payload[..]).unwrap();
                                if a.action == "hang up" {
                                    return;
                                }
                            }
                            if let Some((t, p)) = reply {
                                if write_raw_packet(&mut wr, t, &p).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Behavior::StallAfterSync => {
                        let s = proto::ServerSync {
                            session: Some(1),
                            max_bandwidth: Some(72000),
                            ..Default::default()
                        };
                        let _ =
                            write_raw_packet(&mut wr, TYPE_SERVER_SYNC, &s.encode_to_vec()).await;
                        // Never read again: the client's writes will eventually block.
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                }
                drop((rd, wr));
            });
        }
    });
    Mock {
        port,
        fingerprint,
        udp_received,
        udp_from,
        udp_closed,
    }
}

fn client() -> (Arc<MumbleClient>, Recorder) {
    let rec = Recorder::default();
    (MumbleClient::new(Box::new(rec.clone())), rec)
}

fn connect(c: &MumbleClient, host: &str, m: &Mock) {
    c.connect(
        host.into(),
        m.port,
        "tester".into(),
        None,
        None,
        None,
        Some(m.fingerprint.clone()),
    );
}

const SYNC: Behavior = Behavior::Sync {
    root_name: "Root",
    spam: None,
    recording_allowed: None,
    crypt: false,
    crypt_again: None,
};

// ------------------------------------------------------------------- tests

/// NET-06: a server that keeps the connection alive with Pings but never
/// completes login must not leave Connect pending forever.
#[tokio::test(flavor = "multi_thread")]
async fn handshake_deadline_ends_connect_even_while_pings_arrive() {
    let m = start_mock(Behavior::NeverSync).await;
    let (c, rec) = client();
    c.set_network_timeouts_ms(600, 10_000);
    connect(&c, "127.0.0.1", &m);
    eventually("handshake timeout error", 5, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Error(ConnectionErrorKind::HandshakeTimeout, _)))
    })
    .await;
    eventually("Failed status", 2, || {
        rec.last_status() == Some(ConnectionStatus::Failed)
    })
    .await;
    assert!(
        !c.disconnect_reason().is_empty(),
        "the user must be told why"
    );
}

/// NET-05: a rejection is reported as Rejected, and the session ends as Failed
/// (not silently overwritten by Disconnected).
#[tokio::test(flavor = "multi_thread")]
async fn rejection_is_reported_and_ends_failed() {
    let m = start_mock(Behavior::Reject).await;
    let (c, rec) = client();
    connect(&c, "127.0.0.1", &m);
    eventually("reject error", 5, || {
        rec.all().iter().any(|e| matches!(e, Ev::Error(ConnectionErrorKind::Rejected, msg) if msg.contains("Wrong user password")))
    })
    .await;
    eventually("Failed status", 2, || {
        rec.last_status() == Some(ConnectionStatus::Failed)
    })
    .await;
    assert_eq!(c.get_connection_status(), ConnectionStatus::Failed);
}

/// NET-05: nothing listening -> a structured Unreachable error, not a bare Failed.
#[tokio::test(flavor = "multi_thread")]
async fn unreachable_server_reports_a_reason() {
    let (c, rec) = client();
    // Bind then drop to obtain a port that refuses connections.
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    c.connect("127.0.0.1".into(), port, "t".into(), None, None, None, None);
    eventually("unreachable error", 8, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Error(ConnectionErrorKind::Unreachable, _)))
    })
    .await;
    assert_eq!(rec.last_status(), Some(ConnectionStatus::Failed));
}

/// NET-02: after switching A -> B, nothing from A may reach the UI or B's state.
#[tokio::test(flavor = "multi_thread")]
async fn switching_servers_silences_the_old_session() {
    let a = start_mock(Behavior::Sync {
        root_name: "A-root",
        spam: Some("A-late"),
        recording_allowed: None,
        crypt: false,
        crypt_again: None,
    })
    .await;
    let b = start_mock(Behavior::Sync {
        root_name: "B-root",
        spam: None,
        recording_allowed: None,
        crypt: false,
        crypt_again: None,
    })
    .await;
    let (c, rec) = client();
    connect(&c, "127.0.0.1", &a);
    eventually("A connected and chattering", 5, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Channels(n) if n.iter().any(|x| x == "A-late")))
    })
    .await;
    let gen_a = c.connection_generation();
    connect(&c, "127.0.0.1", &b);
    assert!(c.connection_generation() > gen_a);
    let mark = rec.len(); // everything from the A->B switch itself is before this
    eventually("B connected", 5, || {
        rec.last_status() == Some(ConnectionStatus::Connected)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await; // A would have sent ~25 more updates
    let after: Vec<_> = rec.all().into_iter().skip(mark).collect();
    assert!(
        !after.iter().any(
            |e| matches!(e, Ev::Channels(n) if n.iter().any(|x| x == "A-late" || x == "A-root"))
        ),
        "stale events from A reached the client: {after:?}"
    );
    let names: Vec<String> = c.get_channels().into_iter().map(|c| c.name).collect();
    assert_eq!(
        names,
        vec!["B-root".to_string()],
        "B's channel list must contain only B's data"
    );
}

/// NET-02: rapid repeated Connect/Disconnect settles on the last request only.
#[tokio::test(flavor = "multi_thread")]
async fn rapid_reconnect_settles_on_the_last_request() {
    let a = start_mock(SYNC).await;
    let b = start_mock(Behavior::Sync {
        root_name: "B-root",
        spam: None,
        recording_allowed: None,
        crypt: false,
        crypt_again: None,
    })
    .await;
    let (c, rec) = client();
    for _ in 0..5 {
        connect(&c, "127.0.0.1", &a);
        connect(&c, "127.0.0.1", &b);
        c.disconnect();
    }
    connect(&c, "127.0.0.1", &b);
    eventually("connected to B", 5, || {
        c.get_connection_status() == ConnectionStatus::Connected
            && c.get_channels().iter().any(|ch| ch.name == "B-root")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(c.get_connection_status(), ConnectionStatus::Connected);
    assert_eq!(c.get_channels().len(), 1);
    assert_eq!(rec.last_status(), Some(ConnectionStatus::Connected));
}

/// NET-01: session-scoped state does not survive into the next connection.
#[tokio::test(flavor = "multi_thread")]
async fn reconnect_clears_session_scoped_state() {
    let a = start_mock(SYNC).await;
    let (c, _rec) = client();
    connect(&c, "127.0.0.1", &a);
    eventually("connected", 5, || {
        c.get_connection_status() == ConnectionStatus::Connected
    })
    .await;
    c.set_user_local_volume(7, 0.1);
    c.set_voice_target(mumble_core::VoiceTargetConfig {
        id: 3,
        sessions: vec![9],
        channel_id: None,
        group: None,
        links: false,
        children: false,
    });
    c.set_active_voice_target_id(3);
    assert_eq!(c.get_active_voice_target_id(), 3);
    connect(&c, "127.0.0.1", &a);
    assert_eq!(
        c.get_active_voice_target_id(),
        0,
        "a whisper target must not outlive its session"
    );
    eventually("reconnected", 5, || {
        c.get_connection_status() == ConnectionStatus::Connected
    })
    .await;
}

/// Switching networks ends a connection from an address the device lost at
/// once, and leaves every other one alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_address_ends_the_connection() {
    let a = start_mock(SYNC).await;
    let (c, rec) = client();
    assert!(!c.network_changed(), "nothing to end yet");
    for _ in 0..2 {
        connect(&c, "127.0.0.1", &a);
        eventually("connected", 5, || {
            c.get_connection_status() == ConnectionStatus::Connected
        })
        .await;
        assert!(!c.network_changed());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(c.get_connection_status(), ConnectionStatus::Connected);

        c.set_local_address("192.0.2.1:50000".parse().unwrap());
        assert!(c.network_changed());
        assert!(!c.network_changed(), "only once");
        eventually("ended", 5, || {
            rec.last_status() == Some(ConnectionStatus::Disconnected)
        })
        .await;
        assert_eq!(c.disconnect_reason(), "The network changed");
        assert!(c.reconnect_allowed());
    }
}

/// NET-03: UDP must go to the exact peer that accepted TCP. The mock listens on
/// 127.0.0.1 only; connecting through "localhost" (which may resolve to ::1
/// first) must still deliver the UDP datagram there.
#[tokio::test(flavor = "multi_thread")]
async fn udp_uses_the_established_tcp_peer() {
    let m = start_mock(Behavior::Sync {
        root_name: "Root",
        spam: None,
        recording_allowed: None,
        crypt: true,
        crypt_again: None,
    })
    .await;
    let (c, _rec) = client();
    connect(&c, "localhost", &m);
    eventually("UDP datagram at the TCP peer", 8, || {
        !m.udp_received.lock().unwrap().is_empty()
    })
    .await;
}

/// A second full CryptSetup opens a new UDP socket; the tasks of the old one
/// must stop instead of pinging (and receiving) alongside the new pair.
#[tokio::test(flavor = "multi_thread")]
async fn second_crypt_setup_replaces_the_udp_tasks() {
    let m = start_mock(Behavior::Sync {
        root_name: "Root",
        spam: None,
        recording_allowed: None,
        crypt: true,
        crypt_again: Some(Duration::from_millis(500)),
    })
    .await;
    let (c, _rec) = client();
    connect(&c, "127.0.0.1", &m);
    let ports = || {
        let mut v: Vec<u16> = Vec::new();
        for a in m.udp_from.lock().unwrap().iter() {
            if !v.contains(&a.port()) {
                v.push(a.port());
            }
        }
        v
    };
    eventually("pings from the re-keyed socket", 8, || ports().len() >= 2).await;
    let new_port = ports()[1];
    // Each socket pings at once and then every 5 s: wait for the new
    // socket's second ping, by which time the old one would have pinged too.
    eventually("second ping from the new socket", 10, || {
        m.udp_from
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.port() == new_port)
            .count()
            >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let from = m.udp_from.lock().unwrap().clone();
    let first_new = from.iter().position(|a| a.port() == new_port).unwrap();
    let stale: Vec<_> = from[first_new..]
        .iter()
        .filter(|a| a.port() != new_port)
        .collect();
    assert!(stale.is_empty(), "old UDP socket still sending: {from:?}");
    assert_eq!(ports().len(), 2, "{from:?}");
    c.disconnect();
}

/// NET-04: a UDP reply must not reset the TCP latency, and vice versa.
#[tokio::test(flavor = "multi_thread")]
async fn udp_ping_reply_keeps_the_tcp_measurement() {
    let m = start_mock(Behavior::Sync {
        root_name: "Root",
        spam: None,
        recording_allowed: None,
        crypt: true,
        crypt_again: None,
    })
    .await;
    let (c, rec) = client();
    connect(&c, "127.0.0.1", &m);
    // UDP pings go out immediately; the first TCP ping goes out after ~5 s.
    eventually("udp sample", 8, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Ping(_, u) if *u > 0.0))
    })
    .await;
    eventually("tcp sample", 12, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Ping(t, _) if *t > 0.0))
    })
    .await;
    let events = rec.all();
    let first_tcp = events
        .iter()
        .position(|e| matches!(e, Ev::Ping(t, _) if *t > 0.0))
        .unwrap();
    // Wait for another UDP reply after the TCP sample, if one arrives in time.
    tokio::time::sleep(Duration::from_secs(1)).await;
    for e in rec.all().iter().skip(first_tcp) {
        if let Ev::Ping(t, _) = e {
            assert!(
                *t > 0.0,
                "TCP latency was reset to zero by a later event: {e:?}"
            );
        }
    }
    let info = c.get_server_connection_info();
    assert!(
        info.tcp_ping_ms > 0.0 && info.udp_ping_ms > 0.0,
        "both measurements kept: {info:?}"
    );
}

/// A refused datagram ("port unreachable") must not end UDP for good.
#[tokio::test(flavor = "multi_thread")]
async fn udp_comes_back_after_the_port_was_closed() {
    use std::sync::atomic::Ordering;
    let m = start_mock(Behavior::Sync {
        root_name: "Root",
        spam: None,
        recording_allowed: None,
        crypt: true,
        crypt_again: None,
    })
    .await;
    let (c, rec) = client();
    connect(&c, "127.0.0.1", &m);
    let replies = || {
        let is_reply = |e: &&Ev| matches!(e, Ev::Ping(_, u) if *u > 0.0);
        rec.all().iter().filter(is_reply).count()
    };
    eventually("first UDP reply", 8, || replies() > 0).await;
    m.udp_closed.store(true, Ordering::Relaxed);
    let asked = m.udp_received.lock().unwrap().len();
    // The next ping, after 5 s, is refused; the ones after it are not.
    tokio::time::sleep(Duration::from_millis(5500)).await;
    assert_eq!(m.udp_received.lock().unwrap().len(), asked);
    m.udp_closed.store(false, Ordering::Relaxed);
    eventually("the server gets pings again", 8, || {
        m.udp_received.lock().unwrap().len() > asked
    })
    .await;
    let before = c.get_server_connection_info().local_good_packets;
    let measured = c.get_server_connection_info().udp_ping_ms;
    eventually("their replies are received", 8, || {
        let info = c.get_server_connection_info();
        info.local_good_packets > before.max(1) || info.udp_ping_ms != measured
    })
    .await;
    c.disconnect();
}

/// NET-06: a peer that stops reading must end the session promptly instead of
/// leaving it half-alive; NET-05: dropped commands are reported.
#[tokio::test(flavor = "multi_thread")]
async fn stalled_writer_wakes_the_session_and_overflow_is_reported() {
    let m = start_mock(Behavior::StallAfterSync).await;
    let (c, rec) = client();
    c.set_network_timeouts_ms(30_000, 400);
    connect(&c, "127.0.0.1", &m);
    eventually("connected", 5, || {
        c.get_connection_status() == ConnectionStatus::Connected
    })
    .await;
    let big = "x".repeat(60_000);
    let end = Instant::now() + Duration::from_secs(20);
    while c.get_connection_status() == ConnectionStatus::Connected && Instant::now() < end {
        for _ in 0..40 {
            c.send_chat_message(0, big.clone());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_ne!(
        c.get_connection_status(),
        ConnectionStatus::Connected,
        "writer stall must end the session"
    );
    assert!(
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Error(ConnectionErrorKind::Io, _))),
        "{:?}",
        rec.all()
            .iter()
            .filter(|e| !matches!(e, Ev::CommandFailed(..)))
            .collect::<Vec<_>>()
    );
    assert!(rec.all().iter().any(|e| matches!(e, Ev::CommandFailed(_, r) if r.contains("full") || r.contains("closed") || r.contains("not connected"))));
}

/// PRO-01: the server's recording policy is honoured.
#[tokio::test(flavor = "multi_thread")]
async fn recording_follows_server_policy() {
    let dir = tempfile::tempdir().unwrap();
    let denied = start_mock(Behavior::Sync {
        root_name: "Root",
        spam: None,
        recording_allowed: Some(false),
        crypt: false,
        crypt_again: None,
    })
    .await;
    let (c, _rec) = client();
    connect(&c, "127.0.0.1", &denied);
    eventually("policy received", 5, || !c.recording_allowed()).await;
    assert!(c
        .start_recording(
            dir.path().join("denied.wav").to_string_lossy().into(),
            MIXED
        )
        .is_err());
    assert!(!c.get_server_connection_info().recording_allowed);

    let allowed = start_mock(Behavior::Sync {
        root_name: "Root",
        spam: None,
        recording_allowed: Some(true),
        crypt: false,
        crypt_again: None,
    })
    .await;
    connect(&c, "127.0.0.1", &allowed);
    eventually("connected", 5, || {
        c.get_connection_status() == ConnectionStatus::Connected
    })
    .await;
    assert!(
        c.recording_allowed(),
        "policy must not leak across connections"
    );
    assert!(c
        .start_recording(dir.path().join("ok.wav").to_string_lossy().into(), MIXED)
        .is_ok());
    c.stop_recording();
}

// ------------------------------------------------- events and operations

type Received = Arc<Mutex<Vec<(u16, Vec<u8>)>>>;

async fn scripted(
    send: Vec<(u16, Vec<u8>)>,
    bans: Vec<proto::ban_list::BanEntry>,
) -> (
    Arc<MumbleClient>,
    Recorder,
    Received,
    Arc<Mutex<Vec<proto::ban_list::BanEntry>>>,
) {
    let received = Received::default();
    let bans = Arc::new(Mutex::new(bans));
    let mock = start_mock(Behavior::Scripted {
        send,
        bans: Arc::clone(&bans),
        received: Arc::clone(&received),
    })
    .await;
    let (c, rec) = client();
    connect(&c, "127.0.0.1", &mock);
    eventually("connected", 5, || {
        c.get_connection_status() == ConnectionStatus::Connected
    })
    .await;
    (c, rec, received, bans)
}

fn finished(rec: &Recorder, id: u64) -> Option<mumble_core::OperationResult> {
    rec.all().into_iter().find_map(|e| match e {
        Ev::Operation(r) if r.id == id => Some(r),
        _ => None,
    })
}

fn server_events(rec: &Recorder) -> Vec<mumble_core::ServerEvent> {
    rec.all()
        .into_iter()
        .filter_map(|e| match e {
            Ev::Server(e) => Some(e),
            _ => None,
        })
        .collect()
}

/// PRO-10: the result of a command is what the server decided, not "sent".
#[tokio::test(flavor = "multi_thread")]
async fn commands_report_what_the_server_decided() {
    use mumble_core::OperationStatus;
    let (c, rec, _, _) = scripted(vec![], vec![]).await;
    let ok = c.create_channel(0, "Fine".into(), String::new(), 0, false);
    let denied = c.create_channel(0, "Denied".into(), String::new(), 0, false);
    let also_ok = c.create_channel(0, "Fine too".into(), String::new(), 0, false);
    assert!(ok != 0 && denied != ok && also_ok != denied);
    eventually("three results", 5, || {
        [ok, denied, also_ok]
            .iter()
            .all(|id| finished(&rec, *id).is_some())
    })
    .await;
    assert_eq!(
        finished(&rec, ok).unwrap().status,
        OperationStatus::Accepted
    );
    assert_eq!(
        finished(&rec, also_ok).unwrap().status,
        OperationStatus::Accepted
    );
    let refusal = finished(&rec, denied).unwrap();
    assert_eq!(refusal.status, OperationStatus::Denied);
    let denial = refusal.denial.expect("why");
    assert_eq!(denial.channel_name.as_deref(), Some("Lobby"));
    assert_eq!(denial.permission, Some(0x40));
    // Once disconnected nothing can be sent, and that is said.
    c.disconnect();
    assert_eq!(c.remove_channel(1), 0);
    assert!(rec.all().iter().any(|e| matches!(e, Ev::CommandFailed(..))));
}

/// Server activity arrives as typed events, never as English chat text.
#[tokio::test(flavor = "multi_thread")]
async fn server_activity_is_typed() {
    use mumble_core::ServerEventKind as K;
    let other = |f: fn(&mut proto::UserState)| {
        let mut u = proto::UserState {
            session: Some(2),
            ..Default::default()
        };
        f(&mut u);
        pkt(TYPE_USER_STATE, &u)
    };
    let send = vec![
        other(|u| {
            u.name = Some("Bob".into());
            u.channel_id = Some(0);
        }),
        other(|u| u.channel_id = Some(1)),
        // Without a session this names nobody.
        pkt(TYPE_USER_STATE, &proto::UserState::default()),
        pkt(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(1),
                name: Some("Hall".into()),
                ..Default::default()
            },
        ),
        pkt(
            TYPE_USER_REMOVE,
            &proto::UserRemove {
                session: 2,
                actor: Some(1),
                reason: Some("bye".into()),
                ban: Some(false),
                ..Default::default()
            },
        ),
        pkt(
            TYPE_CONTEXT_ACTION_MODIFY,
            &proto::ContextActionModify {
                action: "x".into(),
                text: Some("Do X".into()),
                context: Some(4),
                operation: Some(0),
            },
        ),
    ];
    let (c, rec, received, _) = scripted(send, vec![]).await;
    eventually("menu action", 5, || {
        rec.all().iter().any(|e| matches!(e, Ev::Actions(_)))
    })
    .await;
    let kinds: Vec<K> = server_events(&rec).iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            K::Connected,
            K::UserConnected,
            K::UserMoved,
            K::ChannelRenamed,
            K::UserKicked
        ]
    );
    let kick = server_events(&rec).pop().unwrap();
    assert_eq!(kick.target.unwrap().name, "Bob");
    assert!(kick.actor.unwrap().is_self);
    assert_eq!(kick.text.as_deref(), Some("bye"));
    assert!(!c.get_users().iter().any(|u| u.session_id == 0));
    let chats: Vec<ChatMessage> = rec
        .all()
        .into_iter()
        .filter_map(|e| match e {
            Ev::Chat(m) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(chats.len(), 1, "only the welcome text is chat: {chats:?}");
    assert!(chats[0].from_server && !chats[0].is_private);

    c.trigger_context_action("x".into(), Some(1), None);
    eventually("action sent", 5, || {
        received.lock().unwrap().iter().any(|(t, p)| {
            *t == TYPE_CONTEXT_ACTION
                && proto::ContextAction::decode(&p[..])
                    .is_ok_and(|a| a.action == "x" && a.session == Some(1))
        })
    })
    .await;
    c.query_users(vec![7], vec![]);
    eventually("names resolved", 5, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Resolved(u) if u[0].name == "Seven"))
    })
    .await;
    c.trigger_context_action("hang up".into(), None, None);
    eventually("disconnected event", 5, || {
        server_events(&rec)
            .last()
            .is_some_and(|e| e.kind == K::Disconnected)
    })
    .await;
}

/// PRO-09: the ban list is only written when it is still the one edited.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_ban_list_is_not_overwritten() {
    use mumble_core::OperationStatus;
    let entry = |last: u8| proto::ban_list::BanEntry {
        address: vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 10, 0, 0, last],
        mask: 128,
        name: Some(format!("user{last}")),
        ..Default::default()
    };
    let (c, rec, _, stored) = scripted(vec![], vec![entry(1), entry(2)]).await;
    c.request_ban_list();
    let lists = || {
        rec.all()
            .into_iter()
            .filter_map(|e| match e {
                Ev::Bans(b) => Some(b),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    eventually("list", 5, || !lists().is_empty()).await;
    let base = lists()[0].clone();
    assert_eq!(base.len(), 2);

    // Unchanged on the server: written.
    let id = c.update_ban_list(base.clone(), base[1..].to_vec()).unwrap();
    eventually("written", 5, || finished(&rec, id).is_some()).await;
    assert_eq!(
        finished(&rec, id).unwrap().status,
        OperationStatus::Accepted
    );
    assert_eq!(stored.lock().unwrap().len(), 1);
    eventually("new list reported", 5, || {
        lists().last().is_some_and(|l| l.len() == 1)
    })
    .await;

    // Somebody else added a ban since: nothing is written.
    let base = lists().last().unwrap().clone();
    stored.lock().unwrap().push(entry(9));
    let id = c.update_ban_list(base, vec![]).unwrap();
    eventually("conflict", 5, || finished(&rec, id).is_some()).await;
    assert_eq!(
        finished(&rec, id).unwrap().status,
        OperationStatus::Conflict
    );
    assert_eq!(stored.lock().unwrap().len(), 2);

    // A new entry that would ban everybody never leaves the client.
    let mut everybody = lists()[0][0].clone();
    everybody.mask = 0;
    assert!(c.update_ban_list(vec![], vec![everybody]).is_err());
    // Mumble 1.5 (no version given here) knows no partial bans.
    assert!(c.ban_user(1, None, true, false).is_err());
    assert!(c.ban_user(1, None, false, false).is_err());
    c.disconnect();
}

/// A server without Opus cannot be talked to; the user is told, once.
#[tokio::test(flavor = "multi_thread")]
async fn servers_without_opus_are_refused() {
    let send = vec![pkt(
        TYPE_CODEC_VERSION,
        &proto::CodecVersion {
            opus: Some(false),
            ..Default::default()
        },
    )];
    let mock = start_mock(Behavior::Scripted {
        send,
        bans: Default::default(),
        received: Default::default(),
    })
    .await;
    let (c, rec) = client();
    connect(&c, "127.0.0.1", &mock);
    eventually("failed", 5, || {
        rec.last_status() == Some(ConnectionStatus::Failed)
    })
    .await;
    assert!(server_events(&rec)
        .iter()
        .any(|e| e.kind == mumble_core::ServerEventKind::CodecIncompatible));
    assert!(!c.reconnect_allowed());
}

/// Statistics the server left out stay unknown, and a numbers-only reply
/// keeps the details received before.
#[tokio::test(flavor = "multi_thread")]
async fn missing_statistics_stay_unknown() {
    let send = vec![
        pkt(
            TYPE_USER_STATS,
            &proto::UserStats {
                session: Some(1),
                bandwidth: Some(5000),
                udp_ping_avg: Some(20.0),
                udp_ping_var: Some(9.0),
                version: Some(proto::Version {
                    version_v2: Some((1 << 48) | (5 << 32) | (3 << 16)),
                    ..Default::default()
                }),
                address: Some(vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1]),
                ..Default::default()
            },
        ),
        pkt(
            TYPE_USER_STATS,
            &proto::UserStats {
                session: Some(1),
                stats_only: Some(true),
                idlesecs: Some(12),
                ..Default::default()
            },
        ),
    ];
    let (c, rec, _, _) = scripted(send, vec![]).await;
    let stats = || {
        rec.all()
            .into_iter()
            .filter_map(|e| match e {
                Ev::Stats(s) => Some(s),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    eventually("both replies", 5, || stats().len() == 2).await;
    let first = &stats()[0];
    assert_eq!(first.bandwidth_kbps, Some(40.0));
    assert_eq!(first.udp_ping_dev_ms, Some(3.0));
    assert_eq!(first.version.as_deref(), Some("1.5.3"));
    assert_eq!(first.ip_address.as_deref(), Some("127.0.0.1"));
    assert_eq!(first.online_seconds, None);
    assert_eq!(first.from_client, None);
    let second = &stats()[1];
    assert_eq!(second.version.as_deref(), Some("1.5.3"));
    assert_eq!(second.idle_seconds, Some(12));
    c.disconnect();
}

/// NET-07: control messages that are damaged, unknown or out of place are
/// skipped; the connection carries on. Seeded, so a failure repeats.
#[tokio::test(flavor = "multi_thread")]
async fn damaged_control_messages_do_not_end_the_session() {
    use rand::{rngs::StdRng, RngExt, SeedableRng};
    let mut rng = StdRng::seed_from_u64(7);
    let samples: Vec<(u16, Vec<u8>)> = vec![
        pkt(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(2),
                parent: Some(9),
                name: Some("Lost".into()),
                links: vec![2, 77],
                ..Default::default()
            },
        ),
        pkt(
            TYPE_USER_STATE,
            &proto::UserState {
                session: Some(5),
                channel_id: Some(66),
                name: Some("guest".into()),
                listening_channel_add: vec![1, 99],
                ..Default::default()
            },
        ),
        pkt(
            TYPE_BAN_LIST,
            &proto::BanList {
                bans: vec![proto::ban_list::BanEntry {
                    address: vec![1, 2, 3],
                    mask: 900,
                    ..Default::default()
                }],
                query: None,
            },
        ),
        pkt(
            TYPE_TEXT_MESSAGE,
            &proto::TextMessage {
                actor: Some(5),
                session: vec![1],
                message: "hi".into(),
                ..Default::default()
            },
        ),
        pkt(
            TYPE_QUERY_USERS,
            &proto::QueryUsers {
                ids: vec![1, 2, 3],
                names: vec!["one".into()],
            },
        ),
        pkt(
            TYPE_PERMISSION_DENIED,
            &proto::PermissionDenied {
                r#type: Some(42),
                ..Default::default()
            },
        ),
    ];
    let mut send = Vec::new();
    for _ in 0..3_000 {
        let (kind, mut bytes) = if rng.random_bool(0.6) {
            samples[rng.random_range(0..samples.len())].clone()
        } else {
            let mut noise = vec![0u8; rng.random_range(0..40)];
            rng.fill(&mut noise[..]);
            (rng.random_range(0..40), noise)
        };
        if !bytes.is_empty() && rng.random_bool(0.7) {
            let at = rng.random_range(0..bytes.len());
            bytes[at] = rng.random();
        }
        // These do end or restart a session by design: a rejection, a sync, this
        // client's removal, and a server that says it has no Opus.
        if ![
            TYPE_REJECT,
            TYPE_SERVER_SYNC,
            TYPE_USER_REMOVE,
            TYPE_CODEC_VERSION,
        ]
        .contains(&kind)
        {
            send.push((kind, bytes));
        }
    }
    send.push(pkt(
        TYPE_TEXT_MESSAGE,
        &proto::TextMessage {
            session: vec![1],
            message: "still here".into(),
            ..Default::default()
        },
    ));
    let (c, rec, _, _) = scripted(send, vec![]).await;
    eventually("the message after the damage", 10, || {
        rec.all()
            .iter()
            .any(|e| matches!(e, Ev::Chat(m) if m.html_body == "still here"))
    })
    .await;
    assert_eq!(c.get_connection_status(), ConnectionStatus::Connected);
}
