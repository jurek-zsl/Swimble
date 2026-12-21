use prost::Message;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};

use crate::audio_mixer::AudioMixer;
use crate::connection::connect_tls;
use crate::crypt_ocb2::CryptStateOCB2;
use crate::framing::{
    read_packet, write_raw_packet, TYPE_ACL, TYPE_AUTHENTICATE, TYPE_BAN_LIST, TYPE_CHANNEL_REMOVE,
    TYPE_CHANNEL_STATE, TYPE_CRYPT_SETUP, TYPE_PERMISSION_DENIED, TYPE_PERMISSION_QUERY, TYPE_PING,
    TYPE_PLUGIN_DATA, TYPE_QUERY_USERS, TYPE_REJECT, TYPE_REQUEST_BLOB, TYPE_SERVER_CONFIG,
    TYPE_SERVER_SYNC, TYPE_TEXT_MESSAGE, TYPE_UDP_TUNNEL, TYPE_USER_LIST, TYPE_USER_REMOVE,
    TYPE_USER_STATE, TYPE_USER_STATS, TYPE_VERSION, TYPE_VOICE_TARGET,
};
use crate::proto;
use crate::state::ClientState;
use crate::voice_packet::{
    decode_server_voice, decode_udp_ping_reply, encode_client_voice_versioned,
    encode_udp_ping_versioned,
};
use crate::{
    BanEntryInfo, ChannelInfo, ChatMessage, ConnectionErrorKind, ConnectionStatus, GatedHandler,
    MumbleEventHandler, PacketStats, RegisteredUser, ServerConnectionInfo, UserInfo, UserStatsInfo,
    VoiceTargetConfig,
};

fn is_ipv4_mapped(addr: &[u8]) -> bool {
    if addr.len() != 16 {
        return false;
    }
    addr[0..10].iter().all(|&b| b == 0) && addr[10] == 0xff && addr[11] == 0xff
}

fn decode_ban_ip(addr: &[u8]) -> String {
    if addr.len() == 16 {
        if is_ipv4_mapped(addr) {
            format!("{}.{}.{}.{}", addr[12], addr[13], addr[14], addr[15])
        } else {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(addr);
            std::net::Ipv6Addr::from(octets).to_string()
        }
    } else if addr.len() == 4 {
        format!("{}.{}.{}.{}", addr[0], addr[1], addr[2], addr[3])
    } else {
        String::new()
    }
}

fn encode_ban_ip(ip: &str, mask: u32) -> (Vec<u8>, u32) {
    let trimmed = ip.trim();
    if let Ok(ipv4) = trimmed.parse::<std::net::Ipv4Addr>() {
        let octets = ipv4.octets();
        let mut bytes = vec![0u8; 16];
        bytes[10] = 0xff;
        bytes[11] = 0xff;
        bytes[12..16].copy_from_slice(&octets);
        let effective_mask = if mask <= 32 { 96 + mask } else { 128 };
        (bytes, effective_mask)
    } else if let Ok(ipv6) = trimmed.parse::<std::net::Ipv6Addr>() {
        let bytes = ipv6.octets().to_vec();
        let effective_mask = if mask <= 128 { mask } else { 128 };
        (bytes, effective_mask)
    } else {
        (vec![0u8; 16], 128)
    }
}

pub struct TokioRunner {
    handle: tokio::runtime::Handle,
    _runtime: Option<tokio::runtime::Runtime>,
}

impl TokioRunner {
    pub fn new() -> Self {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            Self {
                handle,
                _runtime: None,
            }
        } else {
            Self {
                handle: crate::ping::get_tokio_runtime().handle().clone(),
                _runtime: None,
            }
        }
    }

    pub fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.handle.spawn(future)
    }
}

/// Bounded write: a stalled peer must not wedge the writer (or Connect) forever.
const DEFAULT_WRITE_TIMEOUT_MS: u64 = 10_000;
/// Authentication + initial synchronization must finish within this window,
/// regardless of any Ping traffic the server sends meanwhile.
const DEFAULT_HANDSHAKE_TIMEOUT_MS: u64 = 30_000;

async fn write_packet_bounded<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    type_id: u16,
    payload: &[u8],
    limit: Duration,
) -> std::io::Result<()> {
    tokio::time::timeout(limit, write_raw_packet(writer, type_id, payload))
        .await
        .unwrap_or_else(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "write timed out",
            ))
        })
}

fn classify_connect_error(e: &std::io::Error) -> ConnectionErrorKind {
    use std::io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused | NotFound | AddrNotAvailable | NotConnected | ConnectionReset
        | ConnectionAborted | HostUnreachable | NetworkUnreachable | NetworkDown => {
            ConnectionErrorKind::Unreachable
        }
        _ => ConnectionErrorKind::Tls,
    }
}

/// Records a failure for this connection (only if it is still the current one)
/// and tells the UI why, instead of collapsing everything into `Failed`.
fn report_failure(
    generation: &AtomicU64,
    mine: u64,
    state: &RwLock<ClientState>,
    handler: &Arc<dyn MumbleEventHandler>,
    kind: ConnectionErrorKind,
    message: String,
) {
    if generation.load(Ordering::SeqCst) != mine {
        return;
    }
    eprintln!("Mumble connection failure ({kind:?}): {message}");
    {
        let mut st = state.write().unwrap();
        st.connection_status = ConnectionStatus::Failed;
        st.disconnect_reason = message.clone();
    }
    handler.on_connection_error(kind, message);
    handler.on_connection_status_changed(ConnectionStatus::Failed);
}

fn command_name(type_id: u16) -> String {
    match type_id {
        x if x == TYPE_USER_STATE => "user state change".into(),
        x if x == TYPE_TEXT_MESSAGE => "text message".into(),
        x if x == TYPE_CHANNEL_STATE => "channel change".into(),
        x if x == TYPE_CHANNEL_REMOVE => "channel removal".into(),
        x if x == TYPE_USER_REMOVE => "kick/ban".into(),
        x if x == TYPE_ACL => "ACL update".into(),
        x if x == TYPE_BAN_LIST => "ban list update".into(),
        x if x == TYPE_USER_LIST => "registered-user update".into(),
        x if x == TYPE_VOICE_TARGET => "voice target".into(),
        other => format!("request (type {other})"),
    }
}

pub enum OutgoingCommand {
    Proto(u16, Vec<u8>),
    Disconnect,
    Flush(tokio::sync::oneshot::Sender<()>),
}

#[derive(uniffi::Object)]
pub struct MumbleClient {
    handler: Arc<dyn MumbleEventHandler>,
    state: Arc<RwLock<ClientState>>,
    command_tx: Arc<RwLock<Option<mpsc::Sender<OutgoingCommand>>>>,
    voice_tx: Arc<RwLock<Option<mpsc::Sender<Vec<u8>>>>>,
    shutdown_tx: Arc<RwLock<Option<watch::Sender<bool>>>>,
    pub(crate) runner: Arc<TokioRunner>,
    pub(crate) audio_mixer: Arc<Mutex<AudioMixer>>,
    last_udp_ping_received: Arc<RwLock<Instant>>,
    crypt_state: Arc<Mutex<Option<CryptStateOCB2>>>,
    tokens: Arc<RwLock<Vec<String>>>,
    active_voice_target_id: Arc<RwLock<u8>>,
    tcp_packets_sent: Arc<AtomicU32>,
    udp_packets_sent: Arc<AtomicU32>,
    self_priority_transmitting: Arc<AtomicBool>,
    modern_voice: Arc<AtomicBool>,
    force_tcp: Arc<AtomicBool>,
    hide_os: AtomicBool,
    os_version: RwLock<String>,
    pub(crate) audio_port: Arc<crate::audio_io::AudioPort>,
    audio_worker_started: AtomicBool,
    /// Incremented on every connect/disconnect. Tasks and callbacks of an older
    /// connection compare against it and go silent once it no longer matches.
    generation: Arc<AtomicU64>,
    handshake_timeout_ms: AtomicU64,
    write_timeout_ms: AtomicU64,
    /// Plugin-host handle of the current connection (see `ClientHostConn`).
    host_conn: RwLock<Option<Arc<ClientHostConn>>>,
    /// User-composed chat queue (runs the outgoing plugin filters in order).
    chat_tx: RwLock<Option<mpsc::UnboundedSender<proto::TextMessage>>>,
    /// Window title reported to plugins (defaults to the host name).
    plugin_title: Arc<RwLock<String>>,
}

#[uniffi::export]
impl MumbleClient {
    #[uniffi::constructor]
    pub fn new(handler: Box<dyn MumbleEventHandler>) -> Arc<Self> {
        let audio_mixer = AudioMixer::new().expect("Failed to initialize AudioMixer");

        Arc::new(Self {
            handler: handler.into(),
            state: Arc::new(RwLock::new(ClientState::new())),
            command_tx: Arc::new(RwLock::new(None)),
            voice_tx: Arc::new(RwLock::new(None)),
            shutdown_tx: Arc::new(RwLock::new(None)),
            runner: Arc::new(TokioRunner::new()),
            audio_mixer: Arc::new(Mutex::new(audio_mixer)),
            last_udp_ping_received: Arc::new(RwLock::new(
                Instant::now()
                    .checked_sub(Duration::from_secs(60))
                    .unwrap_or_else(Instant::now),
            )),
            crypt_state: Arc::new(Mutex::new(None)),
            tokens: Arc::new(RwLock::new(Vec::new())),
            active_voice_target_id: Arc::new(RwLock::new(0)),
            tcp_packets_sent: Arc::new(AtomicU32::new(0)),
            udp_packets_sent: Arc::new(AtomicU32::new(0)),
            self_priority_transmitting: Arc::new(AtomicBool::new(false)),
            modern_voice: Arc::new(AtomicBool::new(true)),
            force_tcp: Arc::new(AtomicBool::new(false)),
            hide_os: AtomicBool::new(false),
            os_version: RwLock::new(String::new()),
            audio_port: crate::audio_io::AudioPort::new(),
            audio_worker_started: AtomicBool::new(false),
            generation: Arc::new(AtomicU64::new(0)),
            handshake_timeout_ms: AtomicU64::new(DEFAULT_HANDSHAKE_TIMEOUT_MS),
            write_timeout_ms: AtomicU64::new(DEFAULT_WRITE_TIMEOUT_MS),
            host_conn: RwLock::new(None),
            chat_tx: RwLock::new(None),
            plugin_title: Arc::new(RwLock::new(String::new())),
        })
    }

    pub fn connect(
        &self,
        host: String,
        port: u16,
        username: String,
        password: Option<String>,
        client_cert_pem: Option<String>,
        client_key_pem: Option<String>,
        trusted_fingerprint: Option<String>,
    ) {
        self.disconnect();
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self.active_voice_target_id.write().unwrap() = 0;

        {
            let mut state = self.state.write().unwrap();
            state.reset();
            state.connection_status = ConnectionStatus::Connecting;
        }
        self.handler
            .on_connection_status_changed(ConnectionStatus::Connecting);

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<OutgoingCommand>(128);
        let (voice_tx, mut voice_rx) = mpsc::channel::<Vec<u8>>(128);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        *self.command_tx.write().unwrap() = Some(cmd_tx.clone());
        *self.voice_tx.write().unwrap() = Some(voice_tx);
        *self.shutdown_tx.write().unwrap() = Some(shutdown_tx.clone());
        let connection_shutdown = shutdown_tx;
        *self.crypt_state.lock().unwrap() = None;
        *self.last_udp_ping_received.write().unwrap() = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        self.tcp_packets_sent.store(0, Ordering::Relaxed);
        self.udp_packets_sent.store(0, Ordering::Relaxed);
        self.self_priority_transmitting
            .store(false, Ordering::Relaxed);

        let state_arc = Arc::clone(&self.state);
        let handler_arc: Arc<dyn MumbleEventHandler> = Arc::new(GatedHandler {
            inner: Arc::clone(&self.handler),
            current: Arc::clone(&self.generation),
            mine: my_gen,
        });
        let generation_arc = Arc::clone(&self.generation);
        let handshake_timeout =
            Duration::from_millis(self.handshake_timeout_ms.load(Ordering::Relaxed));
        let write_timeout = Duration::from_millis(self.write_timeout_ms.load(Ordering::Relaxed));
        let audio_port_arc = Arc::clone(&self.audio_port);
        let ping_stats = Arc::new(Mutex::new(crate::ping::PingStats::default()));
        let clock = Instant::now();
        let runner_arc = Arc::clone(&self.runner);
        let mixer_arc = Arc::clone(&self.audio_mixer);
        let crypt_arc = Arc::clone(&self.crypt_state);
        let last_udp_ping_arc = Arc::clone(&self.last_udp_ping_received);
        let tcp_sent_arc = Arc::clone(&self.tcp_packets_sent);
        let udp_sent_arc = Arc::clone(&self.udp_packets_sent);
        let self_priority_for_udp = Arc::clone(&self.self_priority_transmitting);
        let self_priority_for_tcp = Arc::clone(&self.self_priority_transmitting);

        let modern_voice = Arc::clone(&self.modern_voice);
        modern_voice.store(true, Ordering::Relaxed);

        let initial_tokens = self.tokens.read().unwrap().clone();
        let force_tcp = Arc::clone(&self.force_tcp);
        let hide_os = self.hide_os.load(Ordering::Relaxed);
        let os_version = self.os_version.read().unwrap().clone();

        // Plugin host handle for this connection; registered once the
        // handshake was sent, retired on teardown.
        let host_conn = ClientHostConn::new(
            Arc::clone(&self.generation),
            my_gen,
            Arc::clone(&self.state),
            cmd_tx.clone(),
            Arc::clone(&self.tokens),
            Arc::clone(&self.plugin_title),
            host.clone(),
            port,
            clock,
        );
        *self.host_conn.write().unwrap() = Some(Arc::clone(&host_conn));
        // User-composed chat goes through the outgoing plugin filters, in order.
        let (chat_tx, mut chat_rx) = mpsc::unbounded_channel::<proto::TextMessage>();
        *self.chat_tx.write().unwrap() = Some(chat_tx);
        {
            let hc_chat = Arc::clone(&host_conn);
            let handler_chat = Arc::clone(&handler_arc);
            let mut chat_shutdown = shutdown_rx.clone();
            self.runner.spawn(async move {
                loop {
                    tokio::select! {
                        msg = chat_rx.recv() => match msg {
                            Some(msg) => match hc_chat.send_user_text(msg).await {
                                // Echo what was actually sent (after the filters) so the
                                // UI shows the filtered text; nothing when a filter dropped it.
                                Ok(Some(sent)) => handler_chat.on_chat_message(hc_chat.sent_chat_message(&sent)),
                                Ok(None) => {}
                                Err(reason) => {
                                    handler_chat.on_command_failed(command_name(TYPE_TEXT_MESSAGE), reason);
                                }
                            },
                            None => break,
                        },
                        _ = chat_shutdown.changed() => break,
                    }
                }
            });
        }
        let hc_task = host_conn;

        self.runner.spawn(async move {
            let endpoints = tokio::select! {
                _ = shutdown_rx.changed() => return,
                endpoints = crate::dns::resolve_mumble_endpoints(&host, port) => endpoints,
            };
            if endpoints.is_empty() {
                report_failure(&generation_arc, my_gen, &state_arc, &handler_arc, ConnectionErrorKind::Unreachable,
                    format!("Could not resolve {host}"));
                return;
            }
            let mut last_tls_error = None;
            let mut connected_stream = None;
            let mut connected_host = host.clone();
            let mut connected_port = port;

            let identity_failure = Arc::new(Mutex::new(None));
            for ep in endpoints {
                if ep.is_srv {
                    println!("[Swimble] Connecting via DNS SRV target: {}:{}", ep.host, ep.port);
                }
                let attempt = tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    result = tokio::time::timeout(Duration::from_secs(12), connect_tls(
                    &ep.host,
                    ep.port,
                    client_cert_pem.as_deref(),
                    client_key_pem.as_deref(),
                    &host, port, trusted_fingerprint.clone(), Arc::clone(&identity_failure),
                )) => result.unwrap_or_else(|_| Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "TLS connection timed out"))),
                };
                if *shutdown_rx.borrow() { return; }
                match attempt {
                    Ok(s) => {
                        connected_host = ep.host;
                        connected_port = ep.port;
                        connected_stream = Some(s);
                        break;
                    }
                    Err(e) => {
                        let challenge = identity_failure.lock().unwrap().take();
                        if let Some(challenge) = challenge {
                            handler_arc.on_server_identity_challenge(challenge);
                            state_arc.write().unwrap().connection_status = ConnectionStatus::Failed;
                            handler_arc.on_connection_status_changed(ConnectionStatus::Failed);
                            return;
                        }
                        last_tls_error = Some(e);
                    }
                }
            }

            let tls_stream = match connected_stream {
                Some(s) => s,
                None => {
                    let err = last_tls_error.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "No reachable endpoint"));
                    report_failure(&generation_arc, my_gen, &state_arc, &handler_arc, classify_connect_error(&err),
                        format!("Could not connect to {host}:{port}: {err}"));
                    return;
                }
            };
            let _ = (connected_host, connected_port);

            let cipher_name = tls_stream
                .get_ref()
                .1
                .negotiated_cipher_suite()
                .map(|cs| format!("{:?}", cs.suite()))
                .unwrap_or_else(|| "TLS_AES_256_GCM_SHA384".to_string());
            let server_cert_sha1 = tls_stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| cert_sha1_hex(cert.as_ref()));
            {
                let mut st = state_arc.write().unwrap();
                st.server_info.tls_cipher = cipher_name;
                st.server_cert_sha1_hex = server_cert_sha1;
            }

            // UDP must go to the exact peer that accepted TCP (not a fresh DNS lookup,
            // which may pick a different address or family).
            let udp_peer = tls_stream.get_ref().0.peer_addr().ok();
            let (mut reader, mut writer) = tokio::io::split(tls_stream);

            // Send Version (packet type 0)
            let version = proto::Version {
                version_v1: Some((1 << 16) | (5 << 8) | 0), // 1.5.0
                version_v2: Some((1 << 48) | (5 << 32) | 0),
                release: Some(format!("Swimble {}", env!("CARGO_PKG_VERSION"))),
                os: (!hide_os).then(|| "macOS".to_string()),
                os_version: (!hide_os).then_some(os_version),
            };
            if let Err(e) =
                write_packet_bounded(&mut writer, TYPE_VERSION, &version.encode_to_vec(), write_timeout).await
            {
                report_failure(&generation_arc, my_gen, &state_arc, &handler_arc, ConnectionErrorKind::Io,
                    format!("Failed to send version to server: {e}"));
                return;
            }

            // Send Authenticate (packet type 2)
            let auth = proto::Authenticate {
                username: Some(username),
                password,
                tokens: initial_tokens,
                celt_versions: vec![],
                opus: Some(true),
                client_type: Some(0),
            };
            if let Err(e) =
                write_packet_bounded(&mut writer, TYPE_AUTHENTICATE, &auth.encode_to_vec(), write_timeout).await
            {
                report_failure(&generation_arc, my_gen, &state_arc, &handler_arc, ConnectionErrorKind::Io,
                    format!("Failed to send authentication to server: {e}"));
                return;
            }

            // Plugin host: the connection exists from here on. The guard
            // still reports `ServerDisconnected` if this task ends abnormally.
            let _host_guard = HostConnGuard(Arc::clone(&hc_task));
            if generation_arc.load(Ordering::SeqCst) == my_gen && !*shutdown_rx.borrow() {
                let conn = hc_task.register();
                hc_task.refresh();
                hc_task.post_all(vec![HostEvent::ServerConnected { conn }]);
            }

            // TCP Heartbeat task: sends TCP Ping every 5 seconds
            let cmd_tx_heartbeat = cmd_tx.clone();
            let heartbeat_stats = Arc::clone(&ping_stats);
            let heartbeat_crypt = Arc::clone(&crypt_arc);
            let heartbeat_tcp_sent = Arc::clone(&tcp_sent_arc);
            let heartbeat_udp_sent = Arc::clone(&udp_sent_arc);
            let heartbeat_clock = clock;
            let mut heartbeat_shutdown_rx = shutdown_rx.clone();
            runner_arc.spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(5));
                interval.tick().await;

                loop {
                    tokio::select! {
                        _ = interval.tick() => {
                            let now_timestamp = heartbeat_clock.elapsed().as_micros() as u64;
                            let (tcp_avg, tcp_var, udp_avg, udp_var) = {
                                let st = heartbeat_stats.lock().unwrap();
                                (st.tcp.mean(), st.tcp.variance(), st.udp.mean(), st.udp.variance())
                            };
                            let (good, late, lost, resync) = match heartbeat_crypt.lock().unwrap().as_ref() {
                                Some(c) => (c.good, c.late, c.lost, c.resync),
                                None => (0, 0, 0, 0),
                            };
                            let ping = proto::Ping {
                                timestamp: Some(now_timestamp),
                                good: Some(good),
                                late: Some(late),
                                lost: Some(lost),
                                resync: Some(resync),
                                udp_packets: Some(heartbeat_udp_sent.load(Ordering::Relaxed)),
                                tcp_packets: Some(heartbeat_tcp_sent.load(Ordering::Relaxed)),
                                udp_ping_avg: Some(udp_avg),
                                udp_ping_var: Some(udp_var),
                                tcp_ping_avg: Some(tcp_avg),
                                tcp_ping_var: Some(tcp_var),
                            };
                            let _ = cmd_tx_heartbeat.send(OutgoingCommand::Proto(TYPE_PING, ping.encode_to_vec())).await;
                        }
                        _ = heartbeat_shutdown_rx.changed() => {
                            break;
                        }
                    }
                }
            });

            // Talking ticker: every 100 ms while needed, else parked.
            runner_arc.spawn(run_talking_ticker(
                Arc::clone(&mixer_arc),
                cmd_tx.clone(),
                Arc::clone(&handler_arc),
                Arc::clone(&state_arc),
                Arc::clone(&hc_task),
                shutdown_rx.clone(),
                TICKER_IDLE_BACKSTOP,
            ));

            // TLS Writer task
            let mut writer_shutdown_rx = shutdown_rx.clone();
            let (writer_fail_tx, mut writer_fail_rx) = watch::channel::<Option<String>>(None);
            let tcp_sent_writer = Arc::clone(&tcp_sent_arc);
            let writer_handle = runner_arc.spawn(async move {
                loop {
                    tokio::select! {
                        cmd = cmd_rx.recv() => {
                            match cmd {
                                Some(OutgoingCommand::Proto(type_id, payload)) => {
                                    tcp_sent_writer.fetch_add(1, Ordering::Relaxed);
                                    if let Err(e) = write_packet_bounded(&mut writer, type_id, &payload, write_timeout).await {
                                        // Wake the session immediately instead of leaving the reader
                                        // waiting on a connection that can no longer send.
                                        let _ = writer_fail_tx.send(Some(format!("Connection write failed: {e}")));
                                        break;
                                    }
                                }
                                Some(OutgoingCommand::Flush(reply)) => {
                                    let _ = writer.flush().await; let _ = reply.send(());
                                }
                                Some(OutgoingCommand::Disconnect) | None => {
                                    let _ = writer.shutdown().await;
                                    break;
                                }
                            }
                        }
                        _ = writer_shutdown_rx.changed() => {
                            let _ = writer.shutdown().await;
                            break;
                        }
                    }
                }
            });

            // UDP socket instance shared between UDP senders and receiver
            let udp_socket_holder: Arc<RwLock<Option<Arc<UdpSocket>>>> =
                Arc::new(RwLock::new(None));
            let udp_holder_clone = Arc::clone(&udp_socket_holder);

            // Outgoing Voice Routing Task:
            // Checks if UDP is responsive (UDP ping received within 15 seconds).
            // If responsive, encrypts via OCB2 and sends over UDP socket.
            // Otherwise, falls back to sending raw voice packet inside TCP UDPTunnel (type 1) frames.
            let cmd_tx_voice = cmd_tx.clone();
            let last_ping_voice = Arc::clone(&last_udp_ping_arc);
            let crypt_voice = Arc::clone(&crypt_arc);
            let udp_sent_voice = Arc::clone(&udp_sent_arc);
            let mut voice_shutdown_rx = shutdown_rx.clone();
            let force_tcp_voice = Arc::clone(&force_tcp);

            runner_arc.spawn(async move {
                loop {
                    tokio::select! {
                        voice_data = voice_rx.recv() => {
                            let raw_voice = match voice_data {
                                Some(v) => v,
                                None => break,
                            };

                            let is_udp_active = last_ping_voice.read().unwrap().elapsed() < Duration::from_secs(15);
                            let maybe_udp = udp_holder_clone.read().unwrap().clone();

                            let mut sent_via_udp = false;
                            if is_udp_active && !force_tcp_voice.load(Ordering::Relaxed) {
                                if let Some(ref udp) = maybe_udp {
                                    let crypted_opt = {
                                        if let Some(ref mut crypt) = *crypt_voice.lock().unwrap() {
                                            let mut encrypted = vec![0u8; raw_voice.len() + 4];
                                            crypt.encrypt(&raw_voice, &mut encrypted).ok().map(|len| (encrypted, len))
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some((encrypted, crypted_len)) = crypted_opt {
                                        if udp.send(&encrypted[..crypted_len]).await.is_ok() {
                                            udp_sent_voice.fetch_add(1, Ordering::Relaxed);
                                            sent_via_udp = true;
                                        }
                                    }
                                }
                            }

                            if !sent_via_udp {
                                // Fallback: Route voice packet inside TCP UDPTunnel frame
                                let _ = cmd_tx_voice.send(OutgoingCommand::Proto(TYPE_UDP_TUNNEL, raw_voice)).await;
                            }
                        }
                        _ = voice_shutdown_rx.changed() => {
                            break;
                        }
                    }
                }
            });

            // UDP ping and receive tasks of the current UDP socket. A later
            // full CryptSetup (the server's answer to a resync request)
            // opens a new socket; the old pair is aborted then, so it does
            // not keep pinging (sharing the crypt state's nonce) or
            // receiving on the stale socket.
            let mut udp_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();

            // TLS Reader loop
            let mut ended_failed = false;
            let mut handshake_done = false;
            let handshake_deadline = tokio::time::sleep(handshake_timeout);
            tokio::pin!(handshake_deadline);
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        break;
                    }
                    _ = writer_fail_rx.changed() => {
                        let msg = writer_fail_rx.borrow().clone().unwrap_or_else(|| "Connection write failed".to_string());
                        if generation_arc.load(Ordering::SeqCst) == my_gen {
                            { let mut st = state_arc.write().unwrap(); st.disconnect_reason = msg.clone(); }
                            handler_arc.on_connection_error(ConnectionErrorKind::Io, msg);
                            ended_failed = !handshake_done;
                        }
                        break;
                    }
                    _ = &mut handshake_deadline, if !handshake_done => {
                        if generation_arc.load(Ordering::SeqCst) == my_gen {
                            let msg = format!("The server did not finish the login within {} s.", handshake_timeout.as_secs_f32().round());
                            { let mut st = state_arc.write().unwrap(); st.disconnect_reason = msg.clone(); }
                            handler_arc.on_connection_error(ConnectionErrorKind::HandshakeTimeout, msg);
                            ended_failed = true;
                        }
                        break;
                    }
                    packet_res = read_packet(&mut reader) => {
                        // A packet that raced with replacement/disconnect belongs to an old session.
                        if *shutdown_rx.borrow() || generation_arc.load(Ordering::SeqCst) != my_gen { break; }
                        let packet = match packet_res {
                            Ok(p) => p,
                            Err(e) => {
                                { let mut state = state_arc.write().unwrap(); if state.reconnect_allowed { state.disconnect_reason = format!("Connection closed: {e}"); } }
                                eprintln!("Mumble read error or disconnect: {:?}", e);
                                break;
                            }
                        };

                        match packet.type_id {
                            TYPE_SERVER_SYNC => {
                                if let Ok(sync) = proto::ServerSync::decode(&packet.payload[..]) {
                                    handshake_done = true;
                                    let (info, welcome_opt, channels, users) = {
                                        let mut state = state_arc.write().unwrap();
                                        state.my_session = sync.session;
                                        state.connection_status = ConnectionStatus::Connected;
                                        state.is_synced = true;
                                        if let Some(max_band) = sync.max_bandwidth {
                                            state.server_info.max_bandwidth_kbps = max_band / 1000;
                                            state.max_bandwidth_bps = max_band;
                                            mixer_arc.lock().unwrap().set_server_bandwidth(max_band);
                                        }
                                        if let Some(ref welcome) = sync.welcome_text {
                                            if !welcome.is_empty() {
                                                state.server_info.welcome_text = welcome.clone();
                                            }
                                        }
                                        (state.server_info.clone(), sync.welcome_text, state.channels_list(), state.users_list())
                                    };
                                    // Initial state (UserAdded/ChannelAdded/ChannelEntered)
                                    // was posted as it arrived, before this.
                                    hc_task.refresh();
                                    if let Some(conn) = hc_task.id() {
                                        hc_task.post_all(vec![HostEvent::ServerSynchronized { conn }]);
                                    }
                                    // The initial state is sent once here (channels before users, both
                                    // before Connected), not per packet during the sync.
                                    handler_arc.on_channels_updated(channels);
                                    handler_arc.on_users_updated(users);
                                    handler_arc.on_connection_status_changed(ConnectionStatus::Connected);
                                    handler_arc.on_server_connection_info_updated(info);

                                    let timestamp = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_millis() as u64;
                                    let connect_msg = ChatMessage {
                                        sender_session: 0,
                                        sender_name: "System".to_string(),
                                        channel_id: None,
                                        recipient_session: None,
                                        html_body: "Connected to server.".to_string(),
                                        timestamp,
                                    };
                                    handler_arc.on_chat_message(connect_msg);

                                    if let Some(welcome) = welcome_opt {
                                        let trimmed = welcome.trim();
                                        if !trimmed.is_empty() {
                                            let chat = ChatMessage {
                                                sender_session: 0,
                                                sender_name: "Server".to_string(),
                                                channel_id: None,
                                                recipient_session: None,
                                                html_body: welcome,
                                                timestamp,
                                            };
                                            handler_arc.on_chat_message(chat);
                                        }
                                    }
                                }
                            }
                            TYPE_CHANNEL_STATE => {
                                if let Ok(cstate) = proto::ChannelState::decode(&packet.payload[..]) {
                                    let (ch_event_msg, channels, host_events, description_arrived) = {
                                        let mut state = state_arc.write().unwrap();
                                        let before = cstate.channel_id.and_then(|cid| state.channels.get(&cid).cloned());
                                        let is_new = cstate.channel_id.map(|cid| !state.channels.contains_key(&cid)).unwrap_or(false);
                                        let prev_name = cstate.channel_id.and_then(|cid| state.channels.get(&cid).map(|c| c.name.clone()));
                                        let prev = cstate.channel_id.filter(|_| crate::plugin_host::has_plugins()).and_then(|cid| state.channels.get(&cid).cloned()
                                            .map(|c| (c, state.channel_blobs.get(&cid).cloned().unwrap_or_default())));
                                        let description = state.update_channel(cstate.clone());
                                        let host_events = match (hc_task.id().filter(|_| crate::plugin_host::has_plugins()), cstate.channel_id) {
                                            (Some(conn), Some(cid)) => match state.channels.get(&cid) {
                                                Some(now) => {
                                                    let blobs = state.channel_blobs.get(&cid).cloned().unwrap_or_default();
                                                    channel_state_events(conn, prev.as_ref().map(|(c, b)| (c, b)), (now, &blobs))
                                                }
                                                None => Vec::new(),
                                            },
                                            _ => Vec::new(),
                                        };
                                        let current_name = cstate.channel_id.and_then(|cid| state.channels.get(&cid).map(|c| c.name.clone())).unwrap_or_default();

                                        let msg = if state.is_synced {
                                            if is_new && !current_name.is_empty() {
                                                Some(format!("Channel '{}' created.", current_name))
                                            } else if let (Some(prev), Some(_cid)) = (prev_name, cstate.channel_id) {
                                                if let Some(ref new_n) = cstate.name {
                                                    if &prev != new_n {
                                                        Some(format!("Channel '{}' renamed to '{}'.", prev, new_n))
                                                    } else {
                                                        None
                                                    }
                                                } else {
                                                    None
                                                }
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        };
                                        // A description blob reply only fills the cache: no list resend.
                                        // Link edits also change the other channels' links.
                                        let links_edited = !cstate.links.is_empty() || !cstate.links_add.is_empty() || !cstate.links_remove.is_empty();
                                        let changed = links_edited || before.as_ref() != cstate.channel_id.and_then(|cid| state.channels.get(&cid));
                                        let arrived = (state.is_synced && description.content_changed).then_some(cstate.channel_id).flatten();
                                        (msg, (state.is_synced && changed).then(|| state.channels_list()), host_events, arrived)
                                    };
                                    hc_task.refresh_if_synced();
                                    hc_task.post_all(host_events);
                                    if let Some(msg) = ch_event_msg {
                                        let timestamp = SystemTime::now()
                                            .duration_since(UNIX_EPOCH)
                                            .unwrap_or_default()
                                            .as_millis() as u64;
                                        let chat = ChatMessage {
                                            sender_session: 0,
                                            sender_name: "System".to_string(),
                                            channel_id: None,
                                            recipient_session: None,
                                            html_body: msg,
                                            timestamp,
                                        };
                                        handler_arc.on_chat_message(chat);
                                    }
                                    // Before ServerSync the whole list is sent once, at sync.
                                    if let Some(channels) = channels {
                                        handler_arc.on_channels_updated(channels);
                                    }

                                    // Descriptions are not requested here: like Mumble, only when
                                    // shown (`MumbleClient::channel_description`).
                                    if let Some(cid) = description_arrived {
                                        handler_arc.on_channel_description_changed(cid);
                                    }
                                }
                            }
                            TYPE_CHANNEL_REMOVE => {
                                if let Ok(cremove) = proto::ChannelRemove::decode(&packet.payload[..]) {
                                    let (ch_event_msg, channels, removed) = {
                                        let mut state = state_arc.write().unwrap();
                                        let ch_name = state.channels.get(&cremove.channel_id).map(|c| c.name.clone());
                                        let removed = state.remove_channel(cremove.channel_id).is_some();
                                        let msg = if state.is_synced {
                                            ch_name.map(|name| format!("Channel '{}' removed.", name))
                                        } else {
                                            None
                                        };
                                        (msg, state.is_synced.then(|| state.channels_list()), removed)
                                    };
                                    hc_task.refresh_if_synced();
                                    if let (true, Some(conn)) = (removed, hc_task.id()) {
                                        hc_task.post_all(vec![HostEvent::ChannelRemoved { conn, channel: cremove.channel_id as i32 }]);
                                    }
                                    if let Some(msg) = ch_event_msg {
                                        let timestamp = SystemTime::now()
                                            .duration_since(UNIX_EPOCH)
                                            .unwrap_or_default()
                                            .as_millis() as u64;
                                        let chat = ChatMessage {
                                            sender_session: 0,
                                            sender_name: "System".to_string(),
                                            channel_id: None,
                                            recipient_session: None,
                                            html_body: msg,
                                            timestamp,
                                        };
                                        handler_arc.on_chat_message(chat);
                                    }
                                    if let Some(channels) = channels {
                                        handler_arc.on_channels_updated(channels);
                                    }
                                }
                            }
                            TYPE_USER_STATE => {
                                if let Ok(ustate) = proto::UserState::decode(&packet.payload[..]) {
                                    // Comment and avatar blobs are not requested here: like Mumble, only
                                    // when shown (`MumbleClient::user_comment` / `user_texture`).
                                    let (user_event_msg, users, host_events, blobs_arrived) = {
                                        let mut state = state_arc.write().unwrap();
                                        let my_session = state.my_session;
                                        let session = ustate.session.unwrap_or(0);
                                        // Copy for the diff (comment and avatar content live in the blob cache).
                                        // The blob changes are filled in after the update.
                                        let prev = state.users.get(&session).map(|u| (u.clone(), (false, false)));
                                        let prev_user = prev.as_ref().map(|(u, _)| u);
                                        let prev_blobs = if crate::plugin_host::has_plugins() {
                                            state.user_blobs.get(&session).cloned().unwrap_or_default()
                                        } else {
                                            Default::default()
                                        };
                                        let is_synced = state.is_synced;
                                        let target_name = prev_user.map(|u| u.name.clone())
                                            .or_else(|| ustate.name.clone())
                                            .unwrap_or_else(|| format!("User #{}", session));
                                        let actor_name = ustate.actor.and_then(|a| state.users.get(&a).map(|u| u.name.clone()));

                                        let mut msg: Option<String> = None;

                                        if is_synced {
                                            if let Some(prev) = prev_user {
                                                // Check admin action
                                                if let Some(actor) = &actor_name {
                                                    if ustate.actor != Some(session) {
                                                        if let Some(cid) = ustate.channel_id {
                                                            if cid != prev.channel_id {
                                                                let ch_name = state.channels.get(&cid).map(|c| c.name.clone()).unwrap_or_else(|| format!("Channel #{}", cid));
                                                                 if Some(session) == my_session {
                                                                    msg = Some(format!("You were moved to {} by {}.", ch_name, actor));
                                                                } else if ustate.actor == my_session {
                                                                    msg = Some(format!("You moved {} to {}.", target_name, ch_name));
                                                                } else {
                                                                    msg = Some(format!("{} moved {} to {}.", actor, target_name, ch_name));
                                                                }
                                                            }
                                                        }
                                                        if let Some(mute) = ustate.mute {
                                                            if mute != prev.is_muted {
                                                                if Some(session) == my_session {
                                                                    msg = Some(format!("You were {} by {}.", if mute { "muted" } else { "unmuted" }, actor));
                                                                } else if ustate.actor == my_session {
                                                                    msg = Some(format!("You {} {}.", if mute { "muted" } else { "unmuted" }, target_name));
                                                                } else {
                                                                    msg = Some(format!("{} was {} by {}.", target_name, if mute { "muted" } else { "unmuted" }, actor));
                                                                }
                                                            }
                                                        }
                                                        if let Some(deaf) = ustate.deaf {
                                                            if deaf != prev.is_deafened {
                                                                if Some(session) == my_session {
                                                                    msg = Some(format!("You were {} by {}.", if deaf { "deafened" } else { "undeafened" }, actor));
                                                                } else if ustate.actor == my_session {
                                                                    msg = Some(format!("You {} {}.", if deaf { "deafened" } else { "undeafened" }, target_name));
                                                                } else {
                                                                    msg = Some(format!("{} was {} by {}.", target_name, if deaf { "deafened" } else { "undeafened" }, actor));
                                                                }
                                                            }
                                                        }
                                                    }
                                                }

                                                // Registration
                                                if msg.is_none() && prev.user_id.is_none() && ustate.user_id.is_some() {
                                                    if Some(session) == my_session {
                                                        msg = Some("You registered on the server.".to_string());
                                                    } else {
                                                        msg = Some(format!("{} registered on the server.", target_name));
                                                    }
                                                }

                                                // Recording
                                                if msg.is_none() {
                                                    if let Some(rec) = ustate.recording {
                                                        if rec != prev.is_recording {
                                                            if Some(session) == my_session {
                                                                msg = Some(if rec { "Recording started.".to_string() } else { "Recording stopped.".to_string() });
                                                            } else {
                                                                msg = Some(format!("{} is {} recording.", target_name, if rec { "now" } else { "no longer" }));
                                                            }
                                                        }
                                                    }
                                                }

                                                // Priority Speaker
                                                if msg.is_none() {
                                                    if let Some(prio) = ustate.priority_speaker {
                                                        if prio != prev.is_priority_speaker && prio {
                                                            if Some(session) == my_session {
                                                                msg = Some("You are now priority speaker.".to_string());
                                                            } else {
                                                                msg = Some(format!("{} is now priority speaker.", target_name));
                                                            }
                                                        }
                                                    }
                                                }

                                            } else if !target_name.is_empty() {
                                                // New user connected
                                                if Some(session) != my_session {
                                                    msg = Some(format!("{} connected.", target_name));
                                                }
                                            }
                                        }

                                        let blobs = state.update_user(ustate);
                                        // Comment/avatar: only a new or removed one counts, not the
                                        // content of a known one arriving after `RequestBlob`.
                                        if msg.is_none() && is_synced && prev.is_some() {
                                            let mine = Some(session) == my_session;
                                            if blobs.comment.changed {
                                                msg = Some(if mine { "You changed comment.".to_string() } else { format!("{} changed comment.", target_name) });
                                            } else if blobs.texture.changed {
                                                msg = Some(if mine { "You changed avatar.".to_string() } else { format!("{} changed avatar.", target_name) });
                                            }
                                        }
                                        let prev = prev.map(|(u, _)| (u, (blobs.comment.changed, blobs.texture.changed)));
                                        // Skip the full list when nothing in it changed (e.g. a blob
                                        // reply, which only fills the content cache).
                                        let user_changed = match (&prev, state.users.get(&session)) {
                                            (Some((old, _)), Some(now)) => old != now,
                                            _ => true,
                                        };
                                        let host_events = match (hc_task.id().filter(|_| crate::plugin_host::has_plugins()), state.users.get(&session)) {
                                            (Some(conn), Some(now_user)) => {
                                                let blobs = state.user_blobs.get(&session).cloned().unwrap_or_default();
                                                let prev = prev.as_ref().map(|(u, changes)| (u, &prev_blobs, *changes));
                                                user_state_events_light(conn, prev, (now_user, &blobs))
                                            }
                                            _ => Vec::new(),
                                        };
                                        let users = (is_synced && user_changed).then(|| state.users_list());
                                        let arrived = (is_synced && blobs.comment.content_changed, is_synced && blobs.texture.content_changed);
                                        (msg, users, host_events, (session, arrived))
                                    };
                                    hc_task.refresh_if_synced();
                                    hc_task.post_all(host_events);
                                    if let Some(msg) = user_event_msg {
                                        let timestamp = SystemTime::now()
                                            .duration_since(UNIX_EPOCH)
                                            .unwrap_or_default()
                                            .as_millis() as u64;
                                        let chat = ChatMessage {
                                            sender_session: 0,
                                            sender_name: "System".to_string(),
                                            channel_id: None,
                                            recipient_session: None,
                                            html_body: msg,
                                            timestamp,
                                        };
                                        handler_arc.on_chat_message(chat);
                                    }
                                    // Before ServerSync the whole list is sent once, at sync.
                                    if let Some(users) = users {
                                        handler_arc.on_users_updated(users);
                                    }
                                    let (session, (comment_arrived, texture_arrived)) = blobs_arrived;
                                    if comment_arrived {
                                        handler_arc.on_user_comment_changed(session);
                                    }
                                    if texture_arrived {
                                        handler_arc.on_user_texture_changed(session);
                                    }
                                }
                            }
                            TYPE_USER_REMOVE => {
                                if let Ok(uremove) = proto::UserRemove::decode(&packet.payload[..]) {
                                    { let mut state = state_arc.write().unwrap();
                                      if state.my_session == Some(uremove.session) {
                                        state.reconnect_allowed = false;
                                        state.disconnect_reason = format!("{}: {}", if uremove.ban.unwrap_or(false) { "Banned" } else { "Kicked" }, uremove.reason.clone().unwrap_or_default());
                                      }
                                    }
                                    let (removed_user_name, is_self, is_actor_self) = {
                                        let state = state_arc.read().unwrap();
                                        let name = state.users.get(&uremove.session).map(|u| u.name.clone()).unwrap_or_else(|| "User".to_string());
                                        let is_me = state.my_session == Some(uremove.session);
                                        let is_actor_me = uremove.actor.is_some() && state.my_session == uremove.actor;
                                        (name, is_me, is_actor_me)
                                    };
                                    let actor_name = if let Some(actor_sess) = uremove.actor {
                                        let state = state_arc.read().unwrap();
                                        state.users.get(&actor_sess).map(|u| u.name.clone())
                                    } else {
                                        None
                                    };
                                    let reason_text = uremove.reason.as_deref().unwrap_or("").trim();
                                    let reason_suffix = if !reason_text.is_empty() {
                                        format!(": {}", reason_text)
                                    } else {
                                        ".".to_string()
                                    };

                                    let is_ban = uremove.ban.unwrap_or(false);
                                    let remove_msg = if is_ban {
                                        if is_self {
                                            if let Some(actor) = actor_name {
                                                format!("You were banned by {}{}", actor, reason_suffix)
                                            } else {
                                                format!("You were banned from the server{}", reason_suffix)
                                            }
                                        } else if is_actor_self {
                                            format!("You banned {}{}", removed_user_name, reason_suffix)
                                        } else {
                                            if let Some(actor) = actor_name {
                                                format!("{} was banned by {}{}", removed_user_name, actor, reason_suffix)
                                            } else {
                                                format!("{} was banned from the server{}", removed_user_name, reason_suffix)
                                            }
                                        }
                                    } else if let Some(actor) = actor_name {
                                        if uremove.actor != Some(uremove.session) {
                                            if is_self {
                                                format!("You were kicked by {}{}", actor, reason_suffix)
                                            } else if is_actor_self {
                                                format!("You kicked {}{}", removed_user_name, reason_suffix)
                                            } else {
                                                format!("{} was kicked by {}{}", removed_user_name, actor, reason_suffix)
                                            }
                                        } else {
                                            if is_self {
                                                "You disconnected.".to_string()
                                            } else {
                                                format!("{} disconnected.", removed_user_name)
                                            }
                                        }
                                    } else {
                                        if is_self {
                                            "You disconnected.".to_string()
                                        } else {
                                            format!("{} disconnected.", removed_user_name)
                                        }
                                    };

                                    let timestamp = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_millis() as u64;
                                    let chat = ChatMessage {
                                        sender_session: 0,
                                        sender_name: "System".to_string(),
                                        channel_id: None,
                                        recipient_session: None,
                                        html_body: remove_msg,
                                        timestamp,
                                    };
                                    handler_arc.on_chat_message(chat);

                                    let (users, removed) = {
                                        let mut state = state_arc.write().unwrap();
                                        let removed = state.remove_user(uremove.session).is_some();
                                        (state.is_synced.then(|| state.users_list()), removed)
                                    };
                                    hc_task.refresh_if_synced();
                                    if let (true, Some(conn)) = (removed, hc_task.id()) {
                                        hc_task.post_all(vec![HostEvent::UserRemoved { conn, user: uremove.session }]);
                                    }
                                    if let Some(users) = users {
                                        handler_arc.on_users_updated(users);
                                    }
                                }
                            }
                            TYPE_TEXT_MESSAGE => {
                                if let Ok(mut tmsg) = proto::TextMessage::decode(&packet.payload[..]) {
                                    // Plugin filters may rewrite or drop it; awaited with a
                                    // short bound inside this task (never blocking a worker).
                                    if let Some(conn) = hc_task.id() {
                                        let rx = crate::plugin_host::ext::services::chat::filter_incoming(conn, tmsg.actor, &tmsg.message);
                                        match await_filter(rx, CHAT_FILTER_TIMEOUT).await {
                                            FilterOutcome::Pass => {}
                                            FilterOutcome::Replace(html) => tmsg.message = html,
                                            FilterOutcome::Drop => continue,
                                        }
                                        hc_task.post_all(vec![HostEvent::TextMessage {
                                            conn,
                                            actor: tmsg.actor,
                                            channels: tmsg.channel_id.iter().map(|c| *c as i32).collect(),
                                            trees: tmsg.tree_id.iter().map(|c| *c as i32).collect(),
                                            users: tmsg.session.clone(),
                                            html: Arc::from(tmsg.message.as_str()),
                                            outgoing: false,
                                        }]);
                                    }
                                    let sender_session = tmsg.actor.unwrap_or(0);
                                    let sender_name = {
                                        let state = state_arc.read().unwrap();
                                        state.users.get(&sender_session)
                                            .map(|u| u.name.clone())
                                            .unwrap_or_else(|| "Server".to_string())
                                    };
                                    let channel_id = tmsg.channel_id.first().copied();
                                    let recipient_session = tmsg.session.first().copied();
                                    let timestamp = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_millis() as u64;

                                    let chat = ChatMessage {
                                        sender_session,
                                        sender_name,
                                        channel_id,
                                        recipient_session,
                                        html_body: tmsg.message,
                                        timestamp,
                                    };
                                    handler_arc.on_chat_message(chat);
                                }
                            }
                            TYPE_VERSION => {
                                if let Ok(ver) = proto::Version::decode(&packet.payload[..]) {
                                    let supports_modern = ver.version_v2.map(|v| v >= (1u64<<48 | 5u64<<32))
                                        .unwrap_or_else(|| ver.version_v1.is_some_and(|v| v >= 0x10500));
                                    modern_voice.store(supports_modern, Ordering::Relaxed);
                                    let info = {
                                        let mut state = state_arc.write().unwrap();
                                        state.server_version_num = crate::state::version_triple(ver.version_v1, ver.version_v2);
                                        if let Some(rel) = ver.release {
                                            state.server_info.server_version = rel;
                                        } else if let Some(v1) = ver.version_v1 {
                                            state.server_info.server_version = format!("{}.{}.{}", (v1 >> 16) & 0xFF, (v1 >> 8) & 0xFF, v1 & 0xFF);
                                        }
                                        if let Some(os) = ver.os {
                                            state.server_info.server_os = os;
                                        }
                                        if let Some(os_ver) = ver.os_version {
                                            state.server_info.server_os_version = os_ver;
                                        }
                                        state.server_info.clone()
                                    };
                                    hc_task.refresh();
                                    handler_arc.on_server_connection_info_updated(info);
                                }
                            }
                            TYPE_SERVER_CONFIG => {
                                if let Ok(cfg) = proto::ServerConfig::decode(&packet.payload[..]) {
                                    let (info, new_welcome) = {
                                        let mut state = state_arc.write().unwrap();
                                        if let Some(max_band) = cfg.max_bandwidth {
                                            state.server_info.max_bandwidth_kbps = max_band / 1000;
                                            state.max_bandwidth_bps = max_band;
                                            mixer_arc.lock().unwrap().set_server_bandwidth(max_band);
                                        }
                                        if let Some(len) = cfg.message_length { state.max_message_length = len; }
                                        if let Some(len) = cfg.image_message_length { state.max_image_length = len; }
                                        if let Some(html) = cfg.allow_html { state.allow_html = Some(html); }
                                        let new_welcome = if let Some(ref welcome) = cfg.welcome_text {
                                            let trimmed = welcome.trim();
                                            if !trimmed.is_empty() && trimmed != state.server_info.welcome_text.trim() {
                                                state.server_info.welcome_text = welcome.clone();
                                                Some(welcome.clone())
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        };
                                        if let Some(max_users) = cfg.max_users {
                                            state.server_info.max_users = max_users;
                                        }
                                        if let Some(allowed) = cfg.recording_allowed {
                                            state.server_info.recording_allowed = allowed;
                                            if !allowed {
                                                // Policy changed to "forbidden": stop any recording in progress.
                                                audio_port_arc.stop_recording();
                                                if let Some(me) = state.my_session {
                                                    let off = proto::UserState { session: Some(me), recording: Some(false), ..Default::default() };
                                                    let _ = cmd_tx.try_send(OutgoingCommand::Proto(TYPE_USER_STATE, off.encode_to_vec()));
                                                }
                                            }
                                        }
                                        (state.server_info.clone(), new_welcome)
                                    };
                                    hc_task.refresh();
                                    handler_arc.on_server_connection_info_updated(info);

                                    if let Some(welcome) = new_welcome {
                                        let timestamp = SystemTime::now()
                                            .duration_since(UNIX_EPOCH)
                                            .unwrap_or_default()
                                            .as_millis() as u64;
                                        let chat = ChatMessage {
                                            sender_session: 0,
                                            sender_name: "Server".to_string(),
                                            channel_id: None,
                                            recipient_session: None,
                                            html_body: welcome,
                                            timestamp,
                                        };
                                        handler_arc.on_chat_message(chat);
                                    }
                                }
                            }
                            TYPE_PING => {
                                if let Ok(ping) = proto::Ping::decode(&packet.payload[..]) {
                                    let using_udp = !force_tcp.load(Ordering::Relaxed) && last_udp_ping_arc.read().unwrap().elapsed() < Duration::from_secs(15);
                                    // Our own TCP round-trip (monotonic). The server's echo of our timestamp is the
                                    // only source; never fall back to numbers describing a different measurement.
                                    let tcp_sample = ping.timestamp.and_then(|sent| {
                                        let now = clock.elapsed().as_micros() as u64;
                                        (now >= sent).then(|| ((now - sent) as f32) / 1000.0)
                                    });
                                    if let Some(ms) = tcp_sample {
                                        ping_stats.lock().unwrap().tcp.push(ms);
                                    }
                                    let local = match crypt_arc.lock().unwrap().as_ref() {
                                        Some(c) => (c.good, c.late, c.lost, c.resync),
                                        None => (0, 0, 0, 0),
                                    };
                                    let (info, tcp_ms, udp_ms) = {
                                        let mut state = state_arc.write().unwrap();
                                        if let Some(ms) = tcp_sample { state.server_info.tcp_ping_ms = ms; }
                                        state.server_info.using_udp_tunnel = !using_udp;
                                        // Server-reported: what the server received from us.
                                        if let Some(good) = ping.good { state.server_info.good_packets = good; }
                                        if let Some(late) = ping.late { state.server_info.late_packets = late; }
                                        if let Some(lost) = ping.lost { state.server_info.lost_packets = lost; }
                                        if let Some(resync) = ping.resync { state.server_info.resync_packets = resync; }
                                        // Local: what we received from the server.
                                        state.server_info.local_good_packets = local.0;
                                        state.server_info.local_late_packets = local.1;
                                        state.server_info.local_lost_packets = local.2;
                                        state.server_info.local_resync_packets = local.3;
                                        state.server_info.tcp_packets_sent = tcp_sent_arc.load(Ordering::Relaxed);
                                        state.server_info.udp_packets_sent = udp_sent_arc.load(Ordering::Relaxed);
                                        (state.server_info.clone(), state.server_info.tcp_ping_ms, state.server_info.udp_ping_ms)
                                    };
                                    handler_arc.on_ping_updated(tcp_ms, udp_ms, !using_udp);
                                    handler_arc.on_server_connection_info_updated(info);
                                    // Resolves plugin server actions queued before this ping.
                                    hc_task.on_ping(ping.timestamp);
                                }
                            }
                            TYPE_CRYPT_SETUP => {
                                if let Ok(setup) = proto::CryptSetup::decode(&packet.payload[..]) {
                                    if setup.key.is_none() {
                                        let reply = {
                                            let mut guard = crypt_arc.lock().unwrap();
                                            guard.as_mut().and_then(|crypt| {
                                                if let Some(nonce) = setup.server_nonce.as_ref() {
                                                    crypt.set_decrypt_nonce(nonce); None
                                                } else { Some(proto::CryptSetup { client_nonce: Some(crypt.encrypt_nonce().to_vec()), ..Default::default() }) }
                                            })
                                        };
                                        if let Some(reply) = reply { let _ = cmd_tx.send(OutgoingCommand::Proto(TYPE_CRYPT_SETUP, reply.encode_to_vec())).await; }
                                    }
                                    if let (Some(key), Some(client_nonce), Some(server_nonce)) =
                                        (setup.key, setup.client_nonce, setup.server_nonce)
                                    {
                                        if key.len() == 16 && client_nonce.len() == 16 && server_nonce.len() == 16 {
                                            let crypt = CryptStateOCB2::new(&key, &client_nonce, &server_nonce);
                                            *crypt_arc.lock().unwrap() = Some(crypt);

                                            // Setup non-blocking UDP socket connected to Murmur server
                                            if let Some(peer) = udp_peer {
                                              if let Ok(udp) = UdpSocket::bind(if peer.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).await {
                                                if udp.connect(peer).await.is_ok() {
                                                    let udp_shared = Arc::new(udp);
                                                    *udp_socket_holder.write().unwrap() = Some(Arc::clone(&udp_shared));
                                                    for old in udp_tasks.drain(..) {
                                                        old.abort();
                                                    }

                                                    // UDP Ping heartbeat task (sends UDP Ping every 5s)
                                                    let udp_ping_sock = Arc::clone(&udp_shared);
                                                    let crypt_ping = Arc::clone(&crypt_arc);
                                                    let udp_sent_ping = Arc::clone(&udp_sent_arc);
                                                    let mut udp_shutdown_rx = shutdown_rx.clone();
                                                    let modern_ping = modern_voice.load(Ordering::Relaxed);
                                                    let force_tcp_ping = Arc::clone(&force_tcp);
                                                    let udp_ping_clock = clock;

                                                    udp_tasks.push(runner_arc.spawn(async move {
                                                        let mut interval = tokio::time::interval(Duration::from_secs(5));
                                                        loop {
                                                            tokio::select! {
                                                                _ = interval.tick() => {
                                                                    if force_tcp_ping.load(Ordering::Relaxed) { continue; }
                                                                    let ts = udp_ping_clock.elapsed().as_micros() as u64;
                                                                    let ping_bytes = encode_udp_ping_versioned(ts, modern_ping);
                                                                    let mut encrypted = vec![0u8; ping_bytes.len() + 4];
                                                                    let crypted = {
                                                                        if let Some(ref mut c) = *crypt_ping.lock().unwrap() {
                                                                            c.encrypt(&ping_bytes, &mut encrypted).ok()
                                                                        } else {
                                                                            None
                                                                        }
                                                                    };
                                                                    if let Some(len) = crypted {
                                                                        if udp_ping_sock.send(&encrypted[..len]).await.is_ok() {
                                                                            udp_sent_ping.fetch_add(1, Ordering::Relaxed);
                                                                        }
                                                                    }
                                                                }
                                                                _ = udp_shutdown_rx.changed() => {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    }));

                                                    // UDP Receive loop
                                                    let udp_recv_sock = Arc::clone(&udp_shared);
                                                    let crypt_recv = Arc::clone(&crypt_arc);
                                                    let last_ping_recv = Arc::clone(&last_udp_ping_arc);
                                                    let mixer_recv = Arc::clone(&mixer_arc);
                                                    let port_recv = Arc::clone(&audio_port_arc);
                                                    let state_recv = Arc::clone(&state_arc);
                                                    let handler_recv = Arc::clone(&handler_arc);
                                                    let self_priority_recv = Arc::clone(&self_priority_for_udp);
                                                    let mut udp_recv_shutdown_rx = shutdown_rx.clone();
                                                    let cmd_tx_resync = cmd_tx.clone();
                                                    let udp_stats = Arc::clone(&ping_stats);
                                                    let udp_clock = clock;
                                                    let udp_gen = Arc::clone(&generation_arc);
                                                    let udp_force_tcp = Arc::clone(&force_tcp);
                                                    let hc_udp = Arc::clone(&hc_task);

                                                    udp_tasks.push(runner_arc.spawn(async move {
                                                        let mut buf = [0u8; 2048];
                                                        let mut plain = [0u8; 2048];
                                                        let mut last_resync = Instant::now();
                                                        let mut last_good = Instant::now();
                                                        loop {
                                                            tokio::select! {
                                                                recv_res = udp_recv_sock.recv(&mut buf) => {
                                                                    let n = match recv_res {
                                                                        Ok(n) => n,
                                                                        Err(_) => break,
                                                                    };
                                                                    if udp_gen.load(Ordering::SeqCst) != my_gen { break; }
                                                                    let decrypted = {
                                                                        if let Some(ref mut c) = *crypt_recv.lock().unwrap() {
                                                                            c.decrypt(&buf[..n], &mut plain).ok()
                                                                        } else {
                                                                            None
                                                                        }
                                                                    };
                                                                    if decrypted.is_none() && last_good.elapsed() > Duration::from_secs(5) && last_resync.elapsed() > Duration::from_secs(5) {
                                                                        let _ = cmd_tx_resync.send(OutgoingCommand::Proto(TYPE_CRYPT_SETUP, proto::CryptSetup::default().encode_to_vec())).await;
                                                                        last_resync = Instant::now();
                                                                    }
                                                                    if let Some(plain_len) = decrypted {
                                                                        last_good = Instant::now();
                                                                        let packet_data = &plain[..plain_len];
                                                                        if packet_data.is_empty() {
                                                                            continue;
                                                                        }
                                                                        let packet_type = (packet_data[0] >> 5) & 0x07;
                                                                        if packet_data[0] == 1 || packet_type == 1 {
                                                                            // UDP Ping reply
                                                                            if let Ok(reply) = decode_udp_ping_reply(packet_data) {
                                                                                *last_ping_recv.write().unwrap() = Instant::now();
                                                                                let now = udp_clock.elapsed().as_micros() as u64;
                                                                                // Monotonic clock: a reply can never be from the future; ignore garbage.
                                                                                if now >= reply.timestamp {
                                                                                    let udp_ms = ((now - reply.timestamp) as f32) / 1000.0;
                                                                                    udp_stats.lock().unwrap().udp.push(udp_ms);
                                                                                    // Update only the UDP measurement; keep the TCP value.
                                                                                    let (tcp_ms, tunnel) = {
                                                                                        let mut st = state_recv.write().unwrap();
                                                                                        st.server_info.udp_ping_ms = udp_ms;
                                                                                        st.server_info.using_udp_tunnel = udp_force_tcp.load(Ordering::Relaxed);
                                                                                        (st.server_info.tcp_ping_ms, st.server_info.using_udp_tunnel)
                                                                                    };
                                                                                    handler_recv.on_ping_updated(tcp_ms, udp_ms, tunnel);
                                                                                }
                                                                            }
                                                                        } else if packet_data[0] == 0 || packet_type == 4 {
                                                                            // Opus Voice packet over UDP
                                                                            if let Ok(voice_pkt) = decode_server_voice(packet_data) {
                                                                                let (volume, priority) = { let state = state_recv.read().unwrap(); (state.user_volumes.get(&voice_pkt.session_id).copied().unwrap_or(1.0), state.users.get(&voice_pkt.session_id).is_some_and(|u| u.is_priority_speaker)) };
                                                                                let self_priority_talking = self_priority_recv.load(Ordering::Relaxed);
                                                                                let talking_change = {
                                                                                    if let Ok(mut mixer) = mixer_recv.lock() {
                                                                                        mixer.process_incoming_voice(voice_pkt, volume, priority, self_priority_talking)
                                                                                    } else {
                                                                                        None
                                                                                    }
                                                                                };
                                                                                // After the mixer lock is released (see `voice_arrived`).
                                                                                port_recv.voice_arrived();
                                                                                if let Some((sess, talking, talking_state)) = talking_change {
                                                                                    if talking {
                                                                                        // The ticker detects the stop.
                                                                                        hc_udp.wake_ticker();
                                                                                    }
                                                                                    state_recv.write().unwrap().set_user_talking(sess, talking, talking_state);
                                                                                    hc_udp.talking_changed(sess, talking_state);
                                                                                    handler_recv.on_user_talking_changed(sess, talking, talking_state);
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                _ = udp_recv_shutdown_rx.changed() => {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    }));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            }
                            TYPE_UDP_TUNNEL => {
                                // Raw voice packet tunneled through TCP
                                if let Ok(voice_pkt) = decode_server_voice(&packet.payload) {
                                    let (volume, priority) = { let state = state_arc.read().unwrap(); (state.user_volumes.get(&voice_pkt.session_id).copied().unwrap_or(1.0), state.users.get(&voice_pkt.session_id).is_some_and(|u| u.is_priority_speaker)) };
                                    let self_priority_talking = self_priority_for_tcp.load(Ordering::Relaxed);
                                    let talking_change = {
                                        if let Ok(mut mixer) = mixer_arc.lock() {
                                            mixer.process_incoming_voice(voice_pkt, volume, priority, self_priority_talking)
                                        } else {
                                            None
                                        }
                                    };
                                    // After the mixer lock is released (see `voice_arrived`).
                                    audio_port_arc.voice_arrived();
                                    if let Some((sess, talking, talking_state)) = talking_change {
                                        if talking {
                                            // The ticker detects the stop.
                                            hc_task.wake_ticker();
                                        }
                                        state_arc.write().unwrap().set_user_talking(sess, talking, talking_state);
                                        hc_task.talking_changed(sess, talking_state);
                                        handler_arc.on_user_talking_changed(sess, talking, talking_state);
                                    }
                                }
                            }
                            TYPE_PERMISSION_DENIED => {
                                if let Ok(denied) = proto::PermissionDenied::decode(&packet.payload[..]) {
                                    hc_task.on_permission_denied(&denied);
                                    let (ch_name, target_user_name, is_self) = {
                                        let state = state_arc.read().unwrap();
                                        let ch = denied.channel_id.and_then(|cid| state.channels.get(&cid).map(|c| c.name.clone()))
                                            .unwrap_or_else(|| {
                                                if let Some(cid) = denied.channel_id {
                                                    format!("Channel #{}", cid)
                                                } else {
                                                    "Root".to_string()
                                                }
                                            });
                                        let is_me = denied.session.is_none() || denied.session == state.my_session;
                                        let user = denied.session.and_then(|s| state.users.get(&s).map(|u| u.name.clone()))
                                            .unwrap_or_else(|| "User".to_string());
                                        (ch, user, is_me)
                                    };

                                    let perm_name = match denied.permission.unwrap_or(0) {
                                        0x1 => "Write",
                                        0x2 => "Traverse",
                                        0x4 => "Enter",
                                        0x8 => "Speak",
                                        0x10 => "Mute/Deafen",
                                        0x20 => "Move",
                                        0x40 => "Make channel",
                                        0x80 => "Link channel",
                                        0x100 => "Whisper",
                                        0x200 => "Text message",
                                        0x400 => "Temporary channel",
                                        0x800 => "Listen",
                                        _ => "requested",
                                    };

                                    let is_enter_perm = denied.permission == Some(0x4) || (denied.permission.unwrap_or(0) & 0x4 != 0);

                                    let msg = match denied.r#type {
                                        Some(1) | None if denied.permission.is_some() || denied.r#type == Some(1) => {
                                            if is_enter_perm {
                                                format!("Unable to Enter into {} - Adding the respective access (password) token might grant you access.", ch_name)
                                            } else if is_self {
                                                format!("You were denied {} privileges in {}.", perm_name, ch_name)
                                            } else {
                                                format!("{} was denied {} privileges in {}.", target_user_name, perm_name, ch_name)
                                            }
                                        }
                                        Some(2) => "Cannot modify SuperUser.".to_string(),
                                        Some(3) => "According to the server's configuration, the channel name is considered invalid.".to_string(),
                                        Some(4) => "Text message too long.".to_string(),
                                        Some(5) => "The flux capacitor was spelled wrong.".to_string(),
                                        Some(6) => "Operation not permitted in temporary channel.".to_string(),
                                        Some(7) => "Operation requires certificate.".to_string(),
                                        Some(8) => {
                                            if let Some(ref bad_name) = denied.name {
                                                format!("According to the server's configuration, the name '{}' is considered invalid.", bad_name)
                                            } else {
                                                "According to the server's configuration, the name is considered invalid.".to_string()
                                            }
                                        }
                                        Some(9) => "Channel is full.".to_string(),
                                        Some(10) => "Channel nesting limit reached.".to_string(),
                                        Some(11) => "Maximum channel count reached.".to_string(),
                                        Some(12) => "Amount of listener objects for this channel has been reached.".to_string(),
                                        Some(13) => "Amount of listener proxies for the user has been reached.".to_string(),
                                        _ => {
                                            if let Some(ref r) = denied.reason {
                                                r.clone()
                                            } else if is_enter_perm {
                                                format!("Unable to Enter into {} - Adding the respective access (password) token might grant you access.", ch_name)
                                            } else {
                                                "Permission denied.".to_string()
                                            }
                                        }
                                    };

                                    let formatted_msg = if msg.starts_with("Unable to") || msg.starts_with("You were denied") || msg.contains("was denied") || msg.starts_with("Denied:") {
                                        msg
                                    } else if let Some(ref r) = denied.reason {
                                        if !r.is_empty() && r != &msg {
                                            format!("Denied: {} ({})", msg, r)
                                        } else {
                                            format!("Denied: {}", msg)
                                        }
                                    } else {
                                        format!("Denied: {}", msg)
                                    };

                                    eprintln!("PermissionDenied from server: {}", formatted_msg);
                                    let timestamp = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_millis() as u64;
                                    let chat = ChatMessage {
                                        sender_session: 0,
                                        sender_name: "System".to_string(),
                                        channel_id: None,
                                        recipient_session: None,
                                        html_body: formatted_msg,
                                        timestamp,
                                    };
                                    handler_arc.on_chat_message(chat);
                                    let users = state_arc.read().unwrap().users_list();
                                    handler_arc.on_users_updated(users);

                                    // Only denied Enter permission means that the channel is locked.
                                    if let Some(cid) = denied.channel_id.filter(|_| is_enter_perm) {
                                        let mut updated = false;
                                        {
                                            let mut state = state_arc.write().unwrap();
                                            if let Some(ch) = state.channels.get_mut(&cid) {
                                                ch.is_enter_restricted = true;
                                                ch.can_enter = false;
                                                updated = true;
                                            }
                                        }
                                        if updated {
                                            let channels = state_arc.read().unwrap().channels_list();
                                            handler_arc.on_channels_updated(channels);
                                        }
                                    }
                                }
                            }
                            TYPE_ACL => {
                                if let Ok(acl) = proto::Acl::decode(&packet.payload[..]) {
                                    handler_arc.on_channel_acl_received(crate::ChannelAcl {
                                        channel_id: acl.channel_id, inherit_acls: acl.inherit_acls.unwrap_or(true),
                                        groups: acl.groups.into_iter().map(|g| crate::ChannelAclGroup {
                                            name: g.name, inherited: g.inherited.unwrap_or(true),
                                            inherit: g.inherit.unwrap_or(true), inheritable: g.inheritable.unwrap_or(true),
                                            add: g.add, remove: g.remove, inherited_members: g.inherited_members,
                                        }).collect(),
                                        entries: acl.acls.into_iter().map(|a| crate::ChannelAclEntry {
                                            apply_here: a.apply_here.unwrap_or(true), apply_subs: a.apply_subs.unwrap_or(true),
                                            inherited: a.inherited.unwrap_or(true), user_id: a.user_id, group: a.group,
                                            grant: a.grant.unwrap_or(0), deny: a.deny.unwrap_or(0),
                                        }).collect(),
                                    });
                                }
                            }
                            TYPE_PERMISSION_QUERY => {
                                if let Ok(pq) = proto::PermissionQuery::decode(&packet.payload[..]) {
                                    let flush = pq.flush.unwrap_or(false);
                                    let target = pq.channel_id.zip(pq.permissions);
                                    let (perm_changes, changed) = {
                                        let mut state = state_arc.write().unwrap();
                                        let target_before = target.and_then(|(cid, _)| state.channels.get(&cid).map(|c| (c.permissions, c.can_enter)));
                                        let mut perm_changes: Vec<i32> = Vec::new();
                                        if flush {
                                            for (id, ch) in state.channels.iter_mut() {
                                                if ch.permissions.take().is_some() { perm_changes.push(*id as i32); }
                                            }
                                        }
                                        let mut changed = false;
                                        if let (Some((cid, perms)), Some((old_perms, old_can_enter))) = (target, target_before) {
                                            if let Some(ch) = state.channels.get_mut(&cid) {
                                                ch.permissions = Some(perms);
                                                ch.can_enter = perms & (0x4 | 0x1) != 0;
                                                // `can_enter` counts too: PermissionDenied may have cleared it.
                                                changed = ch.can_enter != old_can_enter;
                                                perm_changes.retain(|id| *id != cid as i32);
                                                if ch.permissions != old_perms { perm_changes.push(cid as i32); }
                                            }
                                        }
                                        changed |= !perm_changes.is_empty();
                                        perm_changes.sort_unstable();
                                        (perm_changes, changed)
                                    };
                                    hc_task.refresh_if_synced();
                                    if let Some(conn) = hc_task.id() {
                                        hc_task.post_all(perm_changes.into_iter().map(|channel| HostEvent::ChannelStateChanged {
                                            conn, channel, fields: vec![ChannelField::Permissions],
                                        }).collect());
                                    }
                                    // Unchanged replies (the common case after a flush) skip the full list.
                                    if flush || changed {
                                        let channels = state_arc.read().unwrap().channels_list();
                                        if flush {
                                            for channel in &channels {
                                                let query = proto::PermissionQuery { channel_id: Some(channel.id), ..Default::default() };
                                                let _ = cmd_tx.try_send(OutgoingCommand::Proto(TYPE_PERMISSION_QUERY, query.encode_to_vec()));
                                            }
                                        }
                                        handler_arc.on_channels_updated(channels);
                                    }
                                }
                            }
                            TYPE_REJECT => {
                                if let Ok(reject) = proto::Reject::decode(&packet.payload[..]) {
                                    let reason_str = match reject.r#type {
                                        Some(1) => "Incompatible version.".to_string(),
                                        Some(2) => "Invalid username.".to_string(),
                                        Some(3) => "Wrong user password.".to_string(),
                                        Some(4) => "Wrong server password.".to_string(),
                                        Some(5) => "Username already in use.".to_string(),
                                        Some(6) => "Server is full.".to_string(),
                                        Some(7) => "A certificate is required to connect to this server.".to_string(),
                                        Some(8) => "Authenticator failed.".to_string(),
                                        Some(9) => "The server is currently not accepting new connections.".to_string(),
                                        _ => reject.reason.clone().unwrap_or_else(|| "Connection rejected.".to_string()),
                                    };
                                    let full_reason = if let Some(ref r) = reject.reason {
                                        if !r.is_empty() && r != &reason_str {
                                            format!("{} ({})", reason_str, r)
                                        } else {
                                            reason_str
                                        }
                                    } else {
                                        reason_str
                                    };
                                    { let mut state = state_arc.write().unwrap(); state.disconnect_reason = full_reason.clone(); state.reconnect_allowed = matches!(reject.r#type, Some(6) | Some(9)); }
                                    eprintln!("Mumble connection rejected: {}", full_reason);
                                    let timestamp = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_millis() as u64;
                                    let chat = ChatMessage {
                                        sender_session: 0,
                                        sender_name: "System".to_string(),
                                        channel_id: None,
                                        recipient_session: None,
                                        html_body: format!("Connection rejected: {}", full_reason),
                                        timestamp,
                                    };
                                    handler_arc.on_chat_message(chat);
                                    handler_arc.on_connection_error(ConnectionErrorKind::Rejected, full_reason.clone());
                                    ended_failed = true;
                                    break;
                                }
                            }
                            TYPE_USER_LIST => {
                                if let Ok(ul) = proto::UserList::decode(&packet.payload[..]) {
                                    let users: Vec<RegisteredUser> = ul
                                        .users
                                        .into_iter()
                                        .map(|u| RegisteredUser {
                                            user_id: u.user_id,
                                            name: u.name.unwrap_or_default(),
                                            last_seen: u.last_seen,
                                            last_channel_id: u.last_channel,
                                        })
                                        .collect();
                                    {
                                        let mut state = state_arc.write().unwrap();
                                        state.registered_users = users.clone();
                                    }
                                    handler_arc.on_registered_users_updated(users);
                                }
                            }
                            TYPE_BAN_LIST => {
                                if let Ok(bl) = proto::BanList::decode(&packet.payload[..]) {
                                    let bans: Vec<BanEntryInfo> = bl
                                        .bans
                                        .into_iter()
                                        .map(|b| {
                                            let ip_str = decode_ban_ip(&b.address);
                                            let effective_mask = if b.mask >= 96
                                                && b.address.len() == 16
                                                && is_ipv4_mapped(&b.address)
                                            {
                                                b.mask - 96
                                            } else {
                                                b.mask
                                            };
                                            BanEntryInfo {
                                                ip: ip_str,
                                                mask: effective_mask,
                                                name: b.name.unwrap_or_default(),
                                                hash: b.hash.unwrap_or_default(),
                                                reason: b.reason.unwrap_or_default(),
                                                start: b.start.unwrap_or_default(),
                                                duration: b.duration.unwrap_or(0),
                                            }
                                        })
                                        .collect();
                                    {
                                        let mut state = state_arc.write().unwrap();
                                        state.ban_list = bans.clone();
                                    }
                                    handler_arc.on_ban_list_updated(bans);
                                }
                            }
                            TYPE_USER_STATS => {
                                if let Ok(us) = proto::UserStats::decode(&packet.payload[..]) {
                                    let session_id = us.session.unwrap_or(0);
                                    let user_name = state_arc
                                        .read()
                                        .unwrap()
                                        .users
                                        .get(&session_id)
                                        .map(|u| u.name.clone())
                                        .unwrap_or_else(|| format!("User #{}", session_id));

                                    let prev = {
                                        let state = state_arc.read().unwrap();
                                        state.user_stats.get(&session_id).cloned()
                                    };

                                    let (ver_v, ver_rel, ver_os, ver_os_v) = if let Some(v) = us.version {
                                        let v_int = v.version_v1.unwrap_or(0);
                                        let v_str = if v_int > 0 {
                                            format!("{}.{}.{}", (v_int >> 16) & 0xff, (v_int >> 8) & 0xff, v_int & 0xff)
                                        } else if let Some(v2) = v.version_v2 {
                                            format!("{}.{}.{}", (v2 >> 48) & 0xffff, (v2 >> 32) & 0xffff, (v2 >> 16) & 0xffff)
                                        } else {
                                            String::new()
                                        };
                                        (v_str, v.release.unwrap_or_default(), v.os.unwrap_or_default(), v.os_version.unwrap_or_default())
                                    } else if let Some(ref p) = prev {
                                        (p.version_v.clone(), p.version_release.clone(), p.version_os.clone(), p.version_os_version.clone())
                                    } else {
                                        (String::new(), String::new(), String::new(), String::new())
                                    };

                                    let ip_address = if let Some(addr) = us.address.as_deref().map(decode_ban_ip) {
                                        if !addr.is_empty() { addr } else { prev.as_ref().map(|p| p.ip_address.clone()).unwrap_or_default() }
                                    } else {
                                        prev.as_ref().map(|p| p.ip_address.clone()).unwrap_or_default()
                                    };

                                    let cert_der = if !us.certificates.is_empty() {
                                        us.certificates.first().cloned()
                                    } else {
                                        prev.as_ref().and_then(|p| p.certificate_der.clone())
                                    };

                                    let cert_name = if cert_der.is_some() {
                                        "Swimble User".to_string()
                                    } else if let Some(ref p) = prev {
                                        p.certificate_name.clone()
                                    } else {
                                        "None".to_string()
                                    };

                                    let cert_details = if let Some(ref der) = cert_der {
                                        format!("Certificate ({} bytes DER)", der.len())
                                    } else if let Some(ref p) = prev {
                                        p.certificate_details.clone()
                                    } else {
                                        "No certificate".to_string()
                                    };

                                    let from_client = us.from_client.map(|s| PacketStats {
                                        good: s.good.unwrap_or(0),
                                        late: s.late.unwrap_or(0),
                                        lost: s.lost.unwrap_or(0),
                                        resync: s.resync.unwrap_or(0),
                                    }).unwrap_or_else(|| prev.as_ref().map(|p| p.from_client.clone()).unwrap_or_default());

                                    let from_server = us.from_server.map(|s| PacketStats {
                                        good: s.good.unwrap_or(0),
                                        late: s.late.unwrap_or(0),
                                        lost: s.lost.unwrap_or(0),
                                        resync: s.resync.unwrap_or(0),
                                    }).unwrap_or_else(|| prev.as_ref().map(|p| p.from_server.clone()).unwrap_or_default());

                                    let stats_info = UserStatsInfo {
                                        session_id,
                                        user_name,
                                        version_v: ver_v,
                                        version_os: ver_os,
                                        version_os_version: ver_os_v,
                                        version_release: ver_rel,
                                        ip_address,
                                        certificate_name: cert_name,
                                        certificate_details: cert_details,
                                        certificate_der: cert_der,
                                        strong_certificate: us.strong_certificate.unwrap_or_else(|| prev.as_ref().map(|p| p.strong_certificate).unwrap_or(false)),
                                        opus_supported: us.opus.unwrap_or_else(|| prev.as_ref().map(|p| p.opus_supported).unwrap_or(true)),
                                        tcp_ping_avg: us.tcp_ping_avg.unwrap_or_else(|| prev.as_ref().map(|p| p.tcp_ping_avg).unwrap_or(0.0)),
                                        tcp_ping_var: us.tcp_ping_var.unwrap_or_else(|| prev.as_ref().map(|p| p.tcp_ping_var).unwrap_or(0.0)),
                                        udp_ping_avg: us.udp_ping_avg.unwrap_or_else(|| prev.as_ref().map(|p| p.udp_ping_avg).unwrap_or(0.0)),
                                        udp_ping_var: us.udp_ping_var.unwrap_or_else(|| prev.as_ref().map(|p| p.udp_ping_var).unwrap_or(0.0)),
                                        tcp_packets: us.tcp_packets.unwrap_or_else(|| prev.as_ref().map(|p| p.tcp_packets).unwrap_or(0)),
                                        udp_packets: us.udp_packets.unwrap_or_else(|| prev.as_ref().map(|p| p.udp_packets).unwrap_or(0)),
                                        from_client,
                                        from_server,
                                        bandwidth: us.bandwidth.unwrap_or_else(|| prev.as_ref().map(|p| p.bandwidth).unwrap_or(0)),
                                        onlinesecs: us.onlinesecs.unwrap_or_else(|| prev.as_ref().map(|p| p.onlinesecs).unwrap_or(0)),
                                        idlesecs: us.idlesecs.unwrap_or_else(|| prev.as_ref().map(|p| p.idlesecs).unwrap_or(0)),
                                    };

                                    {
                                        let mut state = state_arc.write().unwrap();
                                        state.user_stats.insert(session_id, stats_info.clone());
                                    }

                                    handler_arc.on_user_stats_received(stats_info);
                                }
                            }
                            TYPE_PLUGIN_DATA => {
                                if let Ok(msg) = proto::PluginDataTransmission::decode(&packet.payload[..]) {
                                    if let Some(conn) = hc_task.id() {
                                        let ev = {
                                            let state = state_arc.read().unwrap();
                                            plugin_data_event(conn, msg, |s| state.users.contains_key(&s))
                                        };
                                        // Plugins' return values are ignored (as upstream).
                                        hc_task.post_all(ev.into_iter().collect());
                                    }
                                }
                            }
                            TYPE_QUERY_USERS => {
                                if let Ok(reply) = proto::QueryUsers::decode(&packet.payload[..]) {
                                    hc_task.on_query_users(&reply);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }

            let was_cancelled = *shutdown_rx.borrow();
            let _ = connection_shutdown.send(true);
            writer_handle.abort();
            let _ = writer_handle.await;
            // Plugins see `ServerDisconnected` (bounded wait) before the id is retired.
            hc_task.teardown().await;
            if was_cancelled { return; }
            // The ticker has stopped: nothing else ends streams cut off
            // mid-talk, which would keep the mixer (and the audio worker)
            // from ever going idle.
            if let Ok(mut mixer) = mixer_arc.lock() {
                mixer.end_all_talking();
            }
            let was_synced = {
                let mut state = state_arc.write().unwrap();
                let synced = state.is_synced;
                state.is_synced = false;
                state.connection_status = if ended_failed { ConnectionStatus::Failed } else { ConnectionStatus::Disconnected };
                synced
            };
            if was_synced && !ended_failed {
                let timestamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                let chat = ChatMessage {
                    sender_session: 0,
                    sender_name: "System".to_string(),
                    channel_id: None,
                    recipient_session: None,
                    html_body: "Server connection closed.".to_string(),
                    timestamp,
                };
                handler_arc.on_chat_message(chat);
            }
            handler_arc.on_connection_status_changed(if ended_failed { ConnectionStatus::Failed } else { ConnectionStatus::Disconnected });
        });
    }

    pub fn clear_comment_and_disconnect(&self) {
        let command = self.command_tx.read().unwrap().clone();
        let shutdown = self.shutdown_tx.read().unwrap().clone();
        if let Some(command) = command {
            self.runner.spawn(async move {
                let packet = proto::UserState {
                    comment: Some(String::new()),
                    ..Default::default()
                };
                let (tx, rx) = tokio::sync::oneshot::channel();
                let flush = async {
                    command
                        .send(OutgoingCommand::Proto(
                            TYPE_USER_STATE,
                            packet.encode_to_vec(),
                        ))
                        .await
                        .ok();
                    command.send(OutgoingCommand::Flush(tx)).await.ok();
                    let _ = rx.await;
                };
                let _ = tokio::time::timeout(Duration::from_secs(2), flush).await;
                if let Some(shutdown) = shutdown {
                    let _ = shutdown.send(true);
                }
            });
        }
    }

    pub fn disconnect(&self) {
        // Silence every task/callback of the connection being closed.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.self_priority_transmitting
            .store(false, Ordering::Relaxed);
        self.audio_mixer.lock().unwrap().reset();
        if let Some(tx) = self.shutdown_tx.write().unwrap().take() {
            let _ = tx.send(true);
        }
        if let Some(cmd_tx) = self.command_tx.write().unwrap().take() {
            let _ = cmd_tx.try_send(OutgoingCommand::Disconnect);
        }
        let _ = self.voice_tx.write().unwrap().take();
        let _ = self.chat_tx.write().unwrap().take();
        // The connection task posts `ServerDisconnected` and retires the id.
        let _ = self.host_conn.write().unwrap().take();
        *self.crypt_state.lock().unwrap() = None;
        {
            let mut state = self.state.write().unwrap();
            state.connection_status = ConnectionStatus::Disconnected;
        }
        self.handler
            .on_connection_status_changed(ConnectionStatus::Disconnected);
    }

    pub fn configure_network(&self, force_tcp: bool, hide_os: bool, os_version: String) {
        self.force_tcp.store(force_tcp, Ordering::Relaxed);
        self.hide_os.store(hide_os, Ordering::Relaxed);
        *self.os_version.write().unwrap() = os_version;
    }
    pub fn disconnect_reason(&self) -> String {
        self.state.read().unwrap().disconnect_reason.clone()
    }
    pub fn reconnect_allowed(&self) -> bool {
        self.state.read().unwrap().reconnect_allowed
    }
    pub fn configure_positioning(
        &self,
        minimum_distance: f32,
        maximum_distance: f32,
        far_volume: f32,
        bloom: f32,
        manual: bool,
        x: f32,
        y: f32,
        z: f32,
        heading: f32,
        context: String,
    ) {
        if ![
            minimum_distance,
            maximum_distance,
            far_volume,
            bloom,
            x,
            y,
            z,
            heading,
        ]
        .iter()
        .all(|x| x.is_finite())
        {
            return;
        }
        let mut mixer = self.audio_mixer.lock().unwrap();
        mixer.distance_settings = [
            minimum_distance.clamp(0.01, 10000.0),
            maximum_distance.clamp(minimum_distance.max(0.01) + 0.01, 100000.0),
            far_volume.clamp(0.0, 1.0),
            bloom.clamp(0.0, 1.0),
        ];
        mixer.manual_listener = manual.then(|| crate::positional::LinkFrame {
            avatar: [x, y, z],
            camera: [x, y, z],
            front: [heading.to_radians().sin(), 0.0, heading.to_radians().cos()],
            top: [0.0, 1.0, 0.0],
            context: format!("Manual placement\0{}", context).into_bytes(),
            identity: String::new(),
        });
        drop(mixer);
        self.wake_ticker();
    }
    pub fn load_positional_plugin(&self, path: String) -> String {
        // Hosted by plugin_host (loaded once, polled on plugin-main); every
        // window's mixer reads the published frame lock-free.
        crate::plugins::load(&path).unwrap_or_else(|error| error)
    }
    pub fn unload_positional_plugin(&self) {
        crate::plugins::unload();
    }
    pub fn positioning_diagnostics(&self) -> String {
        self.audio_mixer.lock().unwrap().positioning_diagnostics()
    }
    pub fn configure_audio_quality(&self, bitrate: u32, packet_ms: u32, fec: bool) {
        self.audio_mixer
            .lock()
            .unwrap()
            .configure_quality(bitrate, packet_ms, fec);
    }
    pub fn audio_metrics(&self) -> crate::AudioMetrics {
        let mut metrics = self.audio_port.metrics.lock().unwrap().clone();
        // Level and frame count live in atomics: closed-gate capture updates
        // them in the hardware callback without waking the worker.
        metrics.mic_db = f32::from_bits(self.audio_port.mic_db_bits.load(Ordering::Relaxed));
        metrics.mic_frames_processed = self.audio_port.mic_frames.load(Ordering::Relaxed);
        metrics.capture_overruns = self.audio_port.overruns.load(Ordering::Relaxed);
        metrics.playback_underruns = self.audio_port.underruns.load(Ordering::Relaxed);
        metrics
    }
    pub fn set_audio_diagnostics(&self, enabled: bool) {
        self.audio_port
            .diagnostics
            .store(enabled, Ordering::Relaxed);
        // Diagnostics keep the worker rendering and capturing.
        self.audio_port.wake();
        if !enabled {
            // Stale sample vectors would otherwise be cloned by every
            // `audio_metrics()` call for the rest of the session.
            let mut metrics = self.audio_port.metrics.lock().unwrap();
            metrics.mic_samples = Vec::new();
            metrics.speaker_samples = Vec::new();
        }
    }
    pub fn set_loopback_mode(&self, mode: u32) {
        self.audio_port
            .loopback
            .store(mode.min(2), Ordering::Relaxed);
        // Local preview keeps the worker rendering and capturing.
        self.audio_port.wake();
    }
    pub fn audio_bitrate(&self) -> u32 {
        self.audio_mixer.lock().unwrap().bitrate()
    }
    pub fn set_channel_listening(&self, channel_id: u32, listening: bool) {
        self.send_proto(
            TYPE_USER_STATE,
            &proto::UserState {
                listening_channel_add: if listening { vec![channel_id] } else { vec![] },
                listening_channel_remove: if listening { vec![] } else { vec![channel_id] },
                ..Default::default()
            },
        );
    }
    pub fn set_channel_link(&self, channel_id: u32, other_id: u32, linked: bool) {
        self.send_proto(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(channel_id),
                links_add: if linked { vec![other_id] } else { vec![] },
                links_remove: if linked { vec![] } else { vec![other_id] },
                ..Default::default()
            },
        );
    }
    pub fn edit_channel(
        &self,
        channel_id: u32,
        name: String,
        parent: Option<u32>,
        position: i32,
        max_users: u32,
    ) {
        let (name, parent) = {
            let state = self.state.read().unwrap();
            let old = state.channels.get(&channel_id);
            (
                if channel_id == 0 || old.is_some_and(|c| c.name == name) {
                    None
                } else {
                    Some(name)
                },
                parent.filter(|id| old.is_none_or(|c| c.parent_id != Some(*id))),
            )
        };
        self.send_proto(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(channel_id),
                name,
                parent,
                position: Some(position),
                max_users: Some(max_users),
                ..Default::default()
            },
        );
    }
    pub fn audio_port_handle(self: Arc<Self>) -> u64 {
        if !self.audio_worker_started.swap(true, Ordering::AcqRel) {
            crate::audio_io::start_worker(Arc::downgrade(&self));
        }
        Arc::into_raw(Arc::clone(&self.audio_port)) as u64
    }
    /// Whether the server currently allows clients to record.
    pub fn recording_allowed(&self) -> bool {
        self.state.read().unwrap().server_info.recording_allowed
    }
    pub fn start_recording(&self, path: String) -> bool {
        if !self.recording_allowed() {
            return false;
        }
        self.audio_port.start_recording(path).is_ok()
    }
    pub fn stop_recording(&self) {
        self.audio_port.stop_recording();
    }

    pub fn join_channel(&self, channel_id: u32) {
        let msg = proto::UserState {
            channel_id: Some(channel_id),
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATE, &msg);
    }

    pub fn send_chat_message(&self, channel_id: u32, message: String) {
        let msg = proto::TextMessage {
            channel_id: vec![channel_id],
            message,
            ..Default::default()
        };
        self.send_user_text(msg);
    }

    pub fn set_self_mute(&self, muted: bool) {
        // Un-muting while deafened also un-deafens (Mumble client
        // convention). Murmur does not do this itself.
        let change = apply_self_flags(&self.state, Some(muted), (!muted).then_some(false));
        let undeafen = change
            .as_ref()
            .is_some_and(|(_, fields)| fields.contains(&UserField::SelfDeaf));
        let msg = proto::UserState {
            self_mute: Some(muted),
            self_deaf: undeafen.then_some(false),
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATE, &msg);
        let hc = self.host_conn.read().ok().and_then(|g| g.clone());
        post_self_flags(hc, change);
    }

    pub fn set_self_deaf(&self, deafened: bool) {
        let change = apply_self_flags(&self.state, deafened.then_some(true), Some(deafened));
        let msg = proto::UserState {
            self_deaf: Some(deafened),
            self_mute: if deafened { Some(true) } else { None },
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATE, &msg);
        let hc = self.host_conn.read().ok().and_then(|g| g.clone());
        post_self_flags(hc, change);
    }

    pub fn set_user_local_volume(&self, session_id: u32, volume_multiplier: f32) {
        {
            let mut state = self.state.write().unwrap();
            state.user_volumes.insert(session_id, volume_multiplier);
        }
        // Apply to audio that is already buffered, so a mute/volume change is
        // heard at the next rendered block rather than at the next packet.
        if let Ok(mut mixer) = self.audio_mixer.lock() {
            mixer.set_user_local_volume(session_id, volume_multiplier);
        }
    }

    /// Increments each time a connection starts or ends (for diagnostics/tests).
    pub fn connection_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// The plugin host's id of the current connection (once the handshake
    /// was sent), for focus tracking and tests.
    pub fn plugin_connection_id(&self) -> Option<i32> {
        self.host_conn
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(|hc| hc.id()))
            .map(|c| c.raw())
    }

    /// Set the window title plugins see for this client's connections.
    pub fn set_plugin_connection_title(&self, title: String) {
        if let Ok(mut t) = self.plugin_title.write() {
            *t = title;
        }
        let hc = self.host_conn.read().ok().and_then(|g| g.clone());
        if let Some(hc) = hc {
            hc.refresh();
        }
    }

    pub fn push_mic_pcm(&self, samples: Vec<f32>, target: Option<u8>) {
        self.push_mic_pcm_slice(&samples, target);
    }

    pub fn finish_mic_stream(&self, target: Option<u8>) {
        self.self_priority_transmitting
            .store(false, Ordering::Relaxed);

        let effective_target =
            target.unwrap_or_else(|| *self.active_voice_target_id.read().unwrap());
        let maybe_pkt = {
            if let Ok(mut mixer) = self.audio_mixer.lock() {
                mixer.finish_mic_stream(effective_target)
            } else {
                None
            }
        };

        if let Some(pkt) = maybe_pkt {
            let encoded =
                encode_client_voice_versioned(pkt, self.modern_voice.load(Ordering::Relaxed));
            if let Ok(guard) = self.voice_tx.read() {
                if let Some(ref tx) = *guard {
                    // The terminator ends the speaker's stream on everyone else's
                    // jitter buffer: if the queue is momentarily full, wait for room
                    // instead of dropping it (ordinary audio frames may be dropped).
                    if let Err(mpsc::error::TrySendError::Full(packet)) = tx.try_send(encoded) {
                        let tx = tx.clone();
                        self.runner.spawn(async move {
                            let _ = tx.send(packet).await;
                        });
                    }
                }
            }
        }
    }

    pub fn set_voice_target(&self, config: VoiceTargetConfig) {
        let target = proto::voice_target::Target {
            session: config.sessions,
            channel_id: config.channel_id,
            group: config.group,
            links: Some(config.links),
            children: Some(config.children),
        };
        let vt = proto::VoiceTarget {
            id: Some(config.id),
            targets: vec![target],
        };
        self.send_proto(TYPE_VOICE_TARGET, &vt);
    }

    pub fn set_active_voice_target_id(&self, target_id: u8) {
        *self.active_voice_target_id.write().unwrap() = target_id;
    }

    pub fn get_active_voice_target_id(&self) -> u8 {
        *self.active_voice_target_id.read().unwrap()
    }

    pub fn get_server_connection_info(&self) -> ServerConnectionInfo {
        self.state.read().unwrap().server_info.clone()
    }

    pub fn create_channel(
        &self,
        parent_id: u32,
        name: String,
        description: String,
        position: i32,
        is_temporary: bool,
    ) {
        let cstate = proto::ChannelState {
            parent: Some(parent_id),
            name: Some(name),
            description: Some(description),
            position: Some(position),
            temporary: Some(is_temporary),
            ..Default::default()
        };
        self.send_proto(TYPE_CHANNEL_STATE, &cstate);
    }

    pub fn set_channel_description(&self, channel_id: u32, description: String) {
        let cstate = proto::ChannelState {
            channel_id: Some(channel_id),
            description: Some(description),
            ..Default::default()
        };
        self.send_proto(TYPE_CHANNEL_STATE, &cstate);
    }

    pub fn remove_channel(&self, channel_id: u32) {
        let cremove = proto::ChannelRemove { channel_id };
        self.send_proto(TYPE_CHANNEL_REMOVE, &cremove);
    }

    pub fn register_user(&self, session_id: Option<u32>) {
        let target_session = session_id.or_else(|| self.state.read().unwrap().my_session);
        if let Some(session) = target_session {
            let ustate = proto::UserState {
                session: Some(session),
                user_id: Some(0),
                ..Default::default()
            };
            self.send_proto(TYPE_USER_STATE, &ustate);
        }
    }

    pub fn set_comment(&self, comment: String) {
        if let Some(session) = self.state.read().unwrap().my_session {
            let ustate = proto::UserState {
                session: Some(session),
                comment: Some(comment),
                ..Default::default()
            };
            self.send_proto(TYPE_USER_STATE, &ustate);
        }
    }

    pub fn set_avatar(&self, texture: Vec<u8>) {
        if let Some(session) = self.state.read().unwrap().my_session {
            let ustate = proto::UserState {
                session: Some(session),
                texture: Some(texture),
                ..Default::default()
            };
            self.send_proto(TYPE_USER_STATE, &ustate);
        }
    }

    pub fn request_blob(
        &self,
        session_textures: Vec<u32>,
        session_comments: Vec<u32>,
        channel_descriptions: Vec<u32>,
    ) {
        let req = proto::RequestBlob {
            session_texture: session_textures,
            session_comment: session_comments,
            channel_description: channel_descriptions,
        };
        self.send_proto(TYPE_REQUEST_BLOB, &req);
    }

    /// Avatar bytes of `session_id`. When they are not cached yet but the
    /// user has an avatar, requests them once from the server (`RequestBlob`)
    /// and returns `None`; `on_user_texture_changed` fires when they arrive.
    /// Like Mumble, blobs are only fetched for what is actually shown.
    pub fn user_texture(&self, session_id: u32) -> Option<Vec<u8>> {
        self.fetch_blob(
            |st| st.user_blobs.get_mut(&session_id).map(|b| &mut b.texture),
            |t| t.to_vec(),
            || (vec![session_id], vec![], vec![]),
        )
    }

    /// Comment HTML of `session_id`, fetched on demand like
    /// [`Self::user_texture`]; `on_user_comment_changed` fires when it arrives.
    pub fn user_comment(&self, session_id: u32) -> Option<String> {
        self.fetch_blob(
            |st| st.user_blobs.get_mut(&session_id).map(|b| &mut b.comment),
            |c| c.to_string(),
            || (vec![], vec![session_id], vec![]),
        )
    }

    /// Description HTML of `channel_id`, fetched on demand like
    /// [`Self::user_texture`]; `on_channel_description_changed` fires when it
    /// arrives.
    pub fn channel_description(&self, channel_id: u32) -> Option<String> {
        self.fetch_blob(
            |st| {
                st.channel_blobs
                    .get_mut(&channel_id)
                    .map(|b| &mut b.description)
            },
            |d| d.to_string(),
            || (vec![], vec![], vec![channel_id]),
        )
    }

    pub fn remove_avatar(&self) {
        if let Some(session) = self.state.read().unwrap().my_session {
            let ustate = proto::UserState {
                session: Some(session),
                texture: Some(vec![]),
                ..Default::default()
            };
            self.send_proto(TYPE_USER_STATE, &ustate);
        }
    }

    pub fn set_recording_state(&self, recording: bool) {
        if recording && !self.recording_allowed() {
            return;
        }
        if let Some(session) = self.state.read().unwrap().my_session {
            let ustate = proto::UserState {
                session: Some(session),
                recording: Some(recording),
                ..Default::default()
            };
            self.send_proto(TYPE_USER_STATE, &ustate);
        }
    }

    pub fn send_user_message(&self, session_id: u32, message: String) {
        let msg = proto::TextMessage {
            session: vec![session_id],
            message,
            ..Default::default()
        };
        self.send_user_text(msg);
    }

    pub fn set_user_priority_speaker(&self, session_id: u32, priority: bool) {
        let is_self = self.state.read().unwrap().my_session == Some(session_id);
        let ustate = proto::UserState {
            session: if is_self { None } else { Some(session_id) },
            priority_speaker: Some(priority),
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATE, &ustate);
    }

    pub fn set_user_server_mute_deaf(&self, session_id: u32, mute: bool, deaf: bool) {
        let ustate = proto::UserState {
            session: Some(session_id),
            mute: Some(mute),
            deaf: Some(deaf),
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATE, &ustate);
    }

    pub fn move_user(&self, session_id: u32, channel_id: u32) {
        let ustate = proto::UserState {
            session: Some(session_id),
            channel_id: Some(channel_id),
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATE, &ustate);
    }

    pub fn kick_user(&self, session_id: u32, reason: Option<String>) {
        let uremove = proto::UserRemove {
            session: session_id,
            reason,
            ban: Some(false),
            actor: self.state.read().unwrap().my_session,
            ..Default::default()
        };
        self.send_proto(TYPE_USER_REMOVE, &uremove);
    }

    pub fn ban_user(&self, session_id: u32, reason: Option<String>) {
        let uremove = proto::UserRemove {
            session: session_id,
            reason,
            ban: Some(true),
            actor: self.state.read().unwrap().my_session,
            ..Default::default()
        };
        self.send_proto(TYPE_USER_REMOVE, &uremove);
    }

    pub fn request_channel_permissions(&self, channel_id: u32) {
        self.send_proto(
            TYPE_PERMISSION_QUERY,
            &proto::PermissionQuery {
                channel_id: Some(channel_id),
                ..Default::default()
            },
        );
    }

    pub fn request_channel_acl(&self, channel_id: u32) {
        self.send_proto(
            TYPE_ACL,
            &proto::Acl {
                channel_id,
                query: Some(true),
                ..Default::default()
            },
        );
    }

    pub fn set_channel_acl(&self, acl: crate::ChannelAcl) {
        let message = proto::Acl {
            channel_id: acl.channel_id,
            inherit_acls: Some(acl.inherit_acls),
            query: Some(false),
            groups: acl
                .groups
                .into_iter()
                .map(|g| proto::acl::ChanGroup {
                    name: g.name,
                    inherited: None,
                    inherit: Some(g.inherit),
                    inheritable: Some(g.inheritable),
                    add: g.add,
                    remove: g.remove,
                    inherited_members: vec![],
                })
                .collect(),
            acls: acl
                .entries
                .into_iter()
                .filter(|a| !a.inherited)
                .map(|a| proto::acl::ChanAcl {
                    apply_here: Some(a.apply_here),
                    apply_subs: Some(a.apply_subs),
                    inherited: None,
                    user_id: a.user_id,
                    group: a.group,
                    grant: Some(a.grant),
                    deny: Some(a.deny),
                })
                .collect(),
        };
        self.send_proto(TYPE_ACL, &message);
        self.request_channel_permissions(acl.channel_id);
        self.request_channel_acl(acl.channel_id);
    }

    pub fn configure_spatial_audio(&self, spatial: bool, mumble_link: bool, jitter_ms: u32) {
        self.audio_mixer
            .lock()
            .unwrap()
            .configure_spatial(spatial, mumble_link, jitter_ms);
        self.wake_ticker();
    }

    /// Returns frame_count stereo frames as L,R interleaved samples.
    pub fn pull_speaker_pcm(&self, frame_count: u32) -> Vec<f32> {
        let frames = (frame_count as usize).min(8192);
        let mut out = vec![0.0; frames * 2];
        self.render_into(frames, &mut out);
        out
    }

    pub fn get_channels(&self) -> Vec<ChannelInfo> {
        self.state.read().unwrap().channels_list()
    }

    pub fn get_users(&self) -> Vec<UserInfo> {
        self.state.read().unwrap().users_list()
    }

    pub fn get_connection_status(&self) -> ConnectionStatus {
        self.state.read().unwrap().connection_status
    }

    pub fn get_my_session(&self) -> Option<u32> {
        self.state.read().unwrap().my_session
    }

    pub fn set_tokens(&self, tokens: Vec<String>) {
        *self.tokens.write().unwrap() = tokens.clone();
        let auth = proto::Authenticate {
            tokens,
            ..Default::default()
        };
        self.send_proto(TYPE_AUTHENTICATE, &auth);
    }

    pub fn get_tokens(&self) -> Vec<String> {
        self.tokens.read().unwrap().clone()
    }

    pub fn request_registered_users(&self) {
        let ul = proto::UserList { users: vec![] };
        self.send_proto(TYPE_USER_LIST, &ul);
    }

    pub fn remove_registered_user(&self, user_id: u32) {
        let ul = proto::UserList {
            users: vec![proto::user_list::User {
                user_id,
                name: None,
                last_seen: None,
                last_channel: None,
            }],
        };
        self.send_proto(TYPE_USER_LIST, &ul);
        self.request_registered_users();
    }

    pub fn rename_registered_user(&self, user_id: u32, new_name: String) {
        let ul = proto::UserList {
            users: vec![proto::user_list::User {
                user_id,
                name: Some(new_name),
                last_seen: None,
                last_channel: None,
            }],
        };
        self.send_proto(TYPE_USER_LIST, &ul);
        self.request_registered_users();
    }

    pub fn request_ban_list(&self) {
        let bl = proto::BanList {
            bans: vec![],
            query: Some(true),
        };
        self.send_proto(TYPE_BAN_LIST, &bl);
    }

    pub fn set_ban_list(&self, bans: Vec<BanEntryInfo>) {
        let proto_bans: Vec<proto::ban_list::BanEntry> = bans
            .iter()
            .map(|b| {
                let (addr_bytes, proto_mask) = encode_ban_ip(&b.ip, b.mask);
                proto::ban_list::BanEntry {
                    address: addr_bytes,
                    mask: proto_mask,
                    name: if b.name.is_empty() {
                        None
                    } else {
                        Some(b.name.clone())
                    },
                    hash: if b.hash.is_empty() {
                        None
                    } else {
                        Some(b.hash.clone())
                    },
                    reason: if b.reason.is_empty() {
                        None
                    } else {
                        Some(b.reason.clone())
                    },
                    start: if b.start.is_empty() {
                        None
                    } else {
                        Some(b.start.clone())
                    },
                    duration: Some(b.duration),
                }
            })
            .collect();

        let bl = proto::BanList {
            bans: proto_bans,
            query: Some(false),
        };
        self.send_proto(TYPE_BAN_LIST, &bl);

        {
            let mut state = self.state.write().unwrap();
            state.ban_list = bans.clone();
        }
        self.handler.on_ban_list_updated(bans);
    }

    pub fn add_ban(&self, ip: String, mask: u32, reason: String, duration_seconds: u32) {
        let mut bans = self.state.read().unwrap().ban_list.clone();
        bans.push(BanEntryInfo {
            ip,
            mask,
            name: String::new(),
            hash: String::new(),
            reason,
            start: String::new(),
            duration: duration_seconds,
        });
        self.set_ban_list(bans);
    }

    pub fn remove_ban(&self, ip: String, mask: u32) {
        let mut bans = self.state.read().unwrap().ban_list.clone();
        bans.retain(|b| !(b.ip == ip && b.mask == mask));
        self.set_ban_list(bans);
    }

    pub fn get_registered_users(&self) -> Vec<RegisteredUser> {
        self.state.read().unwrap().registered_users.clone()
    }

    pub fn get_ban_list(&self) -> Vec<BanEntryInfo> {
        self.state.read().unwrap().ban_list.clone()
    }

    pub fn request_user_stats(&self, session_id: u32, stats_only: bool) {
        let msg = proto::UserStats {
            session: Some(session_id),
            stats_only: Some(stats_only),
            ..Default::default()
        };
        self.send_proto(TYPE_USER_STATS, &msg);
    }
}

impl Drop for MumbleClient {
    fn drop(&mut self) {
        // The parked audio worker only holds a `Weak`: wake it so it sees
        // the client is gone and exits.
        self.audio_port.wake();
    }
}

impl MumbleClient {
    /// Wake the current connection's talking ticker (listener configuration
    /// changed).
    fn wake_ticker(&self) {
        if let Some(hc) = self.host_conn.read().unwrap().as_ref() {
            hc.wake_ticker();
        }
    }

    /// Cached blob content, or `None` after sending one `RequestBlob`
    /// (`(textures, comments, descriptions)`) for an announced blob.
    fn fetch_blob<T: ?Sized + AsRef<[u8]>, R>(
        &self,
        pick: impl FnOnce(&mut ClientState) -> Option<&mut crate::state::Blob<T>>,
        convert: impl FnOnce(&T) -> R,
        request: impl FnOnce() -> (Vec<u32>, Vec<u32>, Vec<u32>),
    ) -> Option<R> {
        {
            let mut state = self.state.write().unwrap();
            let blob = pick(&mut state)?;
            if let Some(content) = &blob.content {
                return Some(convert(content));
            }
            if !blob.begin_request() {
                return None;
            }
        }
        let (textures, comments, descriptions) = request();
        self.request_blob(textures, comments, descriptions);
        None
    }

    /// Mic PCM from the audio worker (see the exported `push_mic_pcm`).
    pub(crate) fn push_mic_pcm_slice(&self, samples: &[f32], target: Option<u8>) {
        {
            let state = self.state.read().unwrap();
            if state.connection_status != ConnectionStatus::Connected {
                return;
            }
            if state
                .my_session
                .and_then(|id| state.users.get(&id))
                .is_some_and(|u| {
                    u.is_muted
                        || u.is_suppressed
                        || u.is_deafened
                        || u.is_self_muted
                        || u.is_self_deafened
                })
            {
                return;
            }
        }
        let is_priority = {
            let state = self.state.read().unwrap();
            state
                .my_session
                .and_then(|sid| state.users.get(&sid))
                .map(|u| u.is_priority_speaker)
                .unwrap_or(false)
        };
        self.self_priority_transmitting
            .store(is_priority, Ordering::Relaxed);

        let effective_target =
            target.unwrap_or_else(|| *self.active_voice_target_id.read().unwrap());
        let packets = {
            if let Ok(mut mixer) = self.audio_mixer.lock() {
                mixer.push_mic_pcm(samples, effective_target)
            } else {
                vec![]
            }
        };

        for pkt in packets {
            let encoded =
                encode_client_voice_versioned(pkt, self.modern_voice.load(Ordering::Relaxed));
            if let Ok(guard) = self.voice_tx.read() {
                if let Some(ref tx) = *guard {
                    let _ = tx.try_send(encoded);
                }
            }
        }
    }

    /// Render `frames` stereo frames (L,R interleaved) of speaker audio into
    /// the front of `out`; samples the mixer did not produce are zeroed.
    pub(crate) fn render_into(&self, frames: usize, out: &mut [f32]) {
        let deafened = {
            let state = self.state.read().unwrap();
            state
                .my_session
                .and_then(|id| state.users.get(&id))
                .is_some_and(|u| u.is_deafened || u.is_self_deafened)
        };
        // Three-phase render: plugin audio hooks run outside the mixer lock.
        let conn = self
            .plugin_connection_id()
            .map(crate::plugin_host::connections::ConnId);
        let out = &mut out[..frames * 2];
        let n = crate::audio_mixer::render_shared(&self.audio_mixer, frames, deafened, conn, out);
        out[n..].fill(0.0);
    }

    /// Whether the mixer has nothing to play (see [`AudioMixer::is_idle`]).
    pub(crate) fn mixer_is_idle(&self) -> bool {
        self.audio_mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_idle()
    }

    /// Feed a server voice packet as the receive paths do (tests).
    #[cfg(test)]
    pub(crate) fn inject_voice_for_test(&self, packet: crate::voice_packet::ServerVoicePacket) {
        let _ = self
            .audio_mixer
            .lock()
            .unwrap()
            .process_incoming_voice(packet, 1.0, false, false);
        self.audio_port.voice_arrived();
    }

    /// The local capture gate opened or closed (called from the audio
    /// worker thread on every edge): record the local user's talking state
    /// and post `UserTalkingStateChanged` for our own session plus
    /// `TransmissionChanged` to plugins, as Mumble does for the local user.
    /// The app hears every edge through `on_local_transmission_changed`
    /// (connected or not), so it never polls `AudioMetrics::transmitting`.
    /// Never blocks (locks are short and released before posting).
    pub(crate) fn local_transmission_changed(&self, talking: bool) {
        self.handler.on_local_transmission_changed(talking);
        let hc = self.host_conn.read().ok().and_then(|g| g.clone());
        if let Some(hc) = hc {
            post_local_transmission(&hc, &self.state, talking);
        }
    }

    /// Shortens the handshake and write deadlines (used by tests; takes effect on the next connect).
    #[doc(hidden)]
    pub fn set_network_timeouts_ms(&self, handshake_ms: u64, write_ms: u64) {
        self.handshake_timeout_ms
            .store(handshake_ms, Ordering::Relaxed);
        self.write_timeout_ms.store(write_ms, Ordering::Relaxed);
    }

    /// Queue a user-composed text message: it passes the outgoing plugin
    /// filters (asynchronously, in order) before it is sent.
    fn send_user_text(&self, msg: proto::TextMessage) {
        let failure = match self.chat_tx.read() {
            Ok(guard) => match *guard {
                Some(ref tx) => tx.send(msg).err().map(|_| "the connection is closed"),
                None => Some("not connected"),
            },
            Err(_) => Some("internal error"),
        };
        if let Some(reason) = failure {
            self.handler
                .on_command_failed(command_name(TYPE_TEXT_MESSAGE), reason.to_string());
        }
    }

    fn send_proto<M: Message>(&self, type_id: u16, msg: &M) {
        let payload = msg.encode_to_vec();
        let failure = match self.command_tx.read() {
            Ok(guard) => match *guard {
                Some(ref tx) => match tx.try_send(OutgoingCommand::Proto(type_id, payload)) {
                    Ok(()) => None,
                    Err(mpsc::error::TrySendError::Full(_)) => Some("the send queue is full"),
                    Err(mpsc::error::TrySendError::Closed(_)) => Some("the connection is closed"),
                },
                None => Some("not connected"),
            },
            Err(_) => Some("internal error"),
        };
        if let Some(reason) = failure {
            self.handler
                .on_command_failed(command_name(type_id), reason.to_string());
        }
    }
}

// ---------------------------------------------------------------------------
// Plugin host integration
// ---------------------------------------------------------------------------

use crate::plugin_host::connections::{
    ConnId, ConnSnapshot, HostConnection, ServerAction, SnapUser, TextTarget, WhisperTargetSpec,
};
use crate::plugin_host::events::{ChannelField, HostEvent, UserField};
use crate::plugin_host::ext::abi::{SWIMBLE_DENIED, SWIMBLE_OK};
use crate::plugin_host::ext::services::chat::FilterOutcome;
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::HostError;
use crate::state::{ChannelBlobs, UserBlobs};

/// How long a connection waits for plugins to see `ServerDisconnected`.
pub(crate) const DISCONNECT_FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// How long incoming/outgoing chat waits for the plugin filter chain before
/// passing the message unchanged.
pub(crate) const CHAT_FILTER_TIMEOUT: Duration = Duration::from_millis(500);
/// A server action whose barrier ping never came back is resolved after this.
pub(crate) const SERVER_ACTION_TIMEOUT: Duration = Duration::from_secs(10);

/// Post a host event (never blocks; call with no lock held).
fn post_host_event(ev: HostEvent) {
    if !crate::plugin_host::has_plugins() {
        return;
    }
    crate::plugin_host::manager().events.post(ev);
}

/// Await a chat filter outcome for at most `limit`; a timeout or a dropped
/// sender counts as `Pass`. Never blocks a runtime worker.
pub(crate) async fn await_filter(
    rx: tokio::sync::oneshot::Receiver<FilterOutcome>,
    limit: Duration,
) -> FilterOutcome {
    match tokio::time::timeout(limit, rx).await {
        Ok(Ok(outcome)) => outcome,
        _ => FilterOutcome::Pass,
    }
}

/// SHA-1 of a DER certificate as lower-case hex (Mumble's `getServerHash`).
pub(crate) fn cert_sha1_hex(der: &[u8]) -> String {
    use sha1::Digest;
    crate::state::hex_lower(&sha1::Sha1::digest(der))
}

/// `HostEvent::ReceiveData` for a decoded `PluginDataTransmission`, or `None`
/// when Mumble would drop it (no sender, data or dataID; unknown sender).
pub(crate) fn plugin_data_event(
    conn: ConnId,
    msg: proto::PluginDataTransmission,
    sender_known: impl Fn(u32) -> bool,
) -> Option<HostEvent> {
    let sender = msg.sender_session?;
    let data = msg.data?;
    let data_id = msg.data_id?;
    if !sender_known(sender) {
        return None;
    }
    Some(HostEvent::ReceiveData {
        conn,
        sender,
        data: Arc::from(data),
        data_id: Arc::from(data_id),
    })
}

/// Tell plugins about an optimistic self mute/deaf change (Murmur's echo
/// then shows no difference, so the reader would post nothing).
/// See [`MumbleClient::local_transmission_changed`].
pub(crate) fn post_local_transmission(
    hc: &ClientHostConn,
    state: &RwLock<ClientState>,
    talking: bool,
) {
    let Some(conn) = hc.id() else { return };
    let ts = if talking {
        crate::TalkingState::Talking
    } else {
        crate::TalkingState::Passive
    };
    let me = {
        let mut st = write_lock(state);
        let me = st.my_session;
        if let Some(me) = me {
            st.set_user_talking(me, talking, ts);
        }
        me
    };
    if let Some(me) = me {
        hc.talking_changed(me, ts);
    }
    hc.post_all(vec![HostEvent::TransmissionChanged {
        conn,
        talking,
        mode: crate::plugin_host::manager().mirror.transmission_mode(),
    }]);
}

fn post_self_flags(hc: Option<Arc<ClientHostConn>>, change: Option<(u32, Vec<UserField>)>) {
    if let Some(hc) = hc {
        hc.self_flags_changed(change);
    }
}

/// Optimistically apply the local user's self mute/deaf flags (`None`
/// leaves a flag as is). Returns the local session and the fields that
/// actually changed (in `user_state_events` order), or `None` when there is
/// no local user yet. The state lock is released on return.
pub(crate) fn apply_self_flags(
    state: &RwLock<ClientState>,
    mute: Option<bool>,
    deaf: Option<bool>,
) -> Option<(u32, Vec<UserField>)> {
    let mut st = write_lock(state);
    let me = st.my_session?;
    let u = st.users.get_mut(&me)?;
    let mut fields = Vec::new();
    if let Some(m) = mute {
        if u.is_self_muted != m {
            u.is_self_muted = m;
            fields.push(UserField::SelfMute);
        }
    }
    if let Some(d) = deaf {
        if u.is_self_deafened != d {
            u.is_self_deafened = d;
            fields.push(UserField::SelfDeaf);
        }
    }
    Some((me, fields))
}

/// Events for one processed `UserState`, in Mumble's order: a new user yields
/// `UserAdded` then `ChannelEntered(prev = None)`; a move yields
/// `ChannelExited` then `ChannelEntered`; other changes a `UserStateChanged`.
#[cfg(test)]
pub(crate) fn user_state_events(
    conn: ConnId,
    prev: Option<(&UserInfo, &UserBlobs)>,
    new: (&UserInfo, &UserBlobs),
) -> Vec<HostEvent> {
    let prev = prev.map(|(old, old_blobs)| {
        let changes = (
            old.comment_hash != new.0.comment_hash,
            old.texture_hash != new.0.texture_hash,
        );
        (old, old_blobs, changes)
    });
    user_state_events_light(conn, prev, new)
}

/// [`user_state_events`] with the comment and texture changes reported by
/// the caller (`(comment_changed, texture_changed)`, from the blob update).
pub(crate) fn user_state_events_light(
    conn: ConnId,
    prev: Option<(&UserInfo, &UserBlobs, (bool, bool))>,
    new: (&UserInfo, &UserBlobs),
) -> Vec<HostEvent> {
    let (user, blobs) = new;
    let session = user.session_id;
    let Some((old, old_blobs, (comment_changed, texture_changed))) = prev else {
        return vec![
            HostEvent::UserAdded {
                conn,
                user: session,
            },
            HostEvent::ChannelEntered {
                conn,
                user: session,
                prev: None,
                new: user.channel_id as i32,
            },
        ];
    };
    let mut events = Vec::new();
    let mut fields = Vec::new();
    if old.channel_id != user.channel_id {
        events.push(HostEvent::ChannelExited {
            conn,
            user: session,
            channel: old.channel_id as i32,
        });
        events.push(HostEvent::ChannelEntered {
            conn,
            user: session,
            prev: Some(old.channel_id as i32),
            new: user.channel_id as i32,
        });
        fields.push(UserField::Channel);
    }
    let mut check = |changed: bool, f: UserField| {
        if changed {
            fields.push(f);
        }
    };
    check(old.name != user.name, UserField::Name);
    check(old.is_muted != user.is_muted, UserField::Mute);
    check(old.is_deafened != user.is_deafened, UserField::Deaf);
    check(old.is_self_muted != user.is_self_muted, UserField::SelfMute);
    check(
        old.is_self_deafened != user.is_self_deafened,
        UserField::SelfDeaf,
    );
    check(
        old.is_suppressed != user.is_suppressed,
        UserField::Suppressed,
    );
    check(
        old.is_priority_speaker != user.is_priority_speaker,
        UserField::PrioritySpeaker,
    );
    check(old.is_recording != user.is_recording, UserField::Recording);
    check(
        comment_changed
            || old_blobs.comment.hash != blobs.comment.hash
            || old_blobs.comment.content.is_some() != blobs.comment.content.is_some(),
        UserField::Comment,
    );
    check(
        texture_changed || old_blobs.texture.hash != blobs.texture.hash,
        UserField::Texture,
    );
    check(
        old.listening_channels != user.listening_channels,
        UserField::ListeningChannels,
    );
    if !fields.is_empty() {
        events.push(HostEvent::UserStateChanged {
            conn,
            user: session,
            fields,
        });
    }
    events
}

/// Events for one processed `ChannelState`: `ChannelAdded` for a new
/// channel, else `ChannelRenamed` (on a name change) and `ChannelStateChanged`.
pub(crate) fn channel_state_events(
    conn: ConnId,
    prev: Option<(&ChannelInfo, &ChannelBlobs)>,
    new: (&ChannelInfo, &ChannelBlobs),
) -> Vec<HostEvent> {
    let (ch, blobs) = new;
    let id = ch.id as i32;
    let Some((old, old_blobs)) = prev else {
        return vec![HostEvent::ChannelAdded { conn, channel: id }];
    };
    let mut events = Vec::new();
    let mut fields = Vec::new();
    if old.name != ch.name {
        events.push(HostEvent::ChannelRenamed { conn, channel: id });
        fields.push(ChannelField::Name);
    }
    let mut check = |changed: bool, f: ChannelField| {
        if changed {
            fields.push(f);
        }
    };
    check(old.parent_id != ch.parent_id, ChannelField::Parent);
    check(
        old.description_hash != ch.description_hash
            || old_blobs.description.hash != blobs.description.hash
            || old_blobs.description.content.is_some() != blobs.description.content.is_some(),
        ChannelField::Description,
    );
    check(old.position != ch.position, ChannelField::Position);
    check(old.links != ch.links, ChannelField::Links);
    check(old.max_users != ch.max_users, ChannelField::MaxUsers);
    check(old.permissions != ch.permissions, ChannelField::Permissions);
    if !fields.is_empty() {
        events.push(HostEvent::ChannelStateChanged {
            conn,
            channel: id,
            fields,
        });
    }
    events
}

fn channel_u32(id: i32) -> Result<u32, HostError> {
    u32::try_from(id).map_err(|_| HostError::ChannelNotFound)
}

/// The protocol messages that carry out `action` for the local user `me`.
pub(crate) fn server_action_messages(
    action: &ServerAction,
    me: Option<u32>,
) -> Result<Vec<(u16, Vec<u8>)>, HostError> {
    let me_or = || me.ok_or(HostError::NotSynchronized);
    let user_state = |s: proto::UserState| Ok(vec![(TYPE_USER_STATE, s.encode_to_vec())]);
    match action {
        ServerAction::Move { session, channel } => user_state(proto::UserState {
            session: Some(*session),
            channel_id: Some(channel_u32(*channel)?),
            ..Default::default()
        }),
        ServerAction::Mute { session, muted } => user_state(proto::UserState {
            session: Some(*session),
            mute: Some(*muted),
            ..Default::default()
        }),
        ServerAction::Deafen { session, deafened } => user_state(proto::UserState {
            session: Some(*session),
            deaf: Some(*deafened),
            ..Default::default()
        }),
        ServerAction::PrioritySpeaker { session, enabled } => user_state(proto::UserState {
            session: Some(*session),
            priority_speaker: Some(*enabled),
            ..Default::default()
        }),
        ServerAction::Kick { session, reason } | ServerAction::Ban { session, reason } => {
            let msg = proto::UserRemove {
                session: *session,
                actor: me,
                reason: (!reason.is_empty()).then(|| reason.clone()),
                ban: Some(matches!(action, ServerAction::Ban { .. })),
                ..Default::default()
            };
            Ok(vec![(TYPE_USER_REMOVE, msg.encode_to_vec())])
        }
        ServerAction::Join { channel, password } => user_state(proto::UserState {
            session: Some(me_or()?),
            channel_id: Some(channel_u32(*channel)?),
            temporary_access_tokens: password.iter().cloned().collect(),
            ..Default::default()
        }),
        ServerAction::Listen { channels } | ServerAction::Unlisten { channels } => {
            let ids = channels
                .iter()
                .map(|c| channel_u32(*c))
                .collect::<Result<Vec<_>, _>>()?;
            if ids.is_empty() {
                return Err(HostError::InvalidArgument("no channels".into()));
            }
            let listen = matches!(action, ServerAction::Listen { .. });
            user_state(proto::UserState {
                session: Some(me_or()?),
                listening_channel_add: if listen { ids.clone() } else { vec![] },
                listening_channel_remove: if listen { vec![] } else { ids },
                ..Default::default()
            })
        }
        ServerAction::SetComment { html } => user_state(proto::UserState {
            session: Some(me_or()?),
            comment: Some(html.clone()),
            ..Default::default()
        }),
        ServerAction::SetAvatar { png } => user_state(proto::UserState {
            session: Some(me_or()?),
            texture: Some(png.clone()),
            ..Default::default()
        }),
        ServerAction::SetWhisperTarget { target_id, targets } => {
            if !(1..=30).contains(target_id) {
                return Err(HostError::InvalidArgument(format!(
                    "whisper target id {target_id} not in 1..=30"
                )));
            }
            let targets = targets
                .iter()
                .map(|t| match t {
                    WhisperTargetSpec::Users(users) => Ok(proto::voice_target::Target {
                        session: users.clone(),
                        ..Default::default()
                    }),
                    WhisperTargetSpec::Channel {
                        id,
                        links,
                        children,
                        group,
                    } => Ok(proto::voice_target::Target {
                        session: vec![],
                        channel_id: Some(channel_u32(*id)?),
                        group: group.clone(),
                        links: Some(*links),
                        children: Some(*children),
                    }),
                })
                .collect::<Result<Vec<_>, HostError>>()?;
            let msg = proto::VoiceTarget {
                id: Some(*target_id),
                targets,
            };
            Ok(vec![(TYPE_VOICE_TARGET, msg.encode_to_vec())])
        }
        ServerAction::QueryUsers { ids, names } => {
            if ids.is_empty() && names.is_empty() {
                return Err(HostError::InvalidArgument("empty query".into()));
            }
            let msg = proto::QueryUsers {
                ids: ids.clone(),
                names: names.clone(),
            };
            Ok(vec![(TYPE_QUERY_USERS, msg.encode_to_vec())])
        }
    }
}

/// Sessions a `PermissionDenied` for `action` may name: Murmur names the
/// user lacking the permission, usually the actor (us), sometimes the target
/// (e.g. `Enter` for a moved user).
fn action_sessions(action: &ServerAction, me: Option<u32>) -> Vec<u32> {
    let mut v: Vec<u32> = me.into_iter().collect();
    if let ServerAction::Move { session, .. }
    | ServerAction::Mute { session, .. }
    | ServerAction::Deafen { session, .. }
    | ServerAction::Kick { session, .. }
    | ServerAction::Ban { session, .. }
    | ServerAction::PrioritySpeaker { session, .. } = action
    {
        if !v.contains(session) {
            v.push(*session);
        }
    }
    v
}

/// One server action waiting for its outcome.
#[derive(Clone, Debug)]
struct PendingAction {
    plugin: PluginId,
    request: u64,
    /// The timestamp of the barrier `Ping` sent right after the action: a
    /// `Ping` reply with a timestamp at least this large proves Murmur
    /// processed the action (it handles a connection's messages in order).
    barrier: u64,
    /// Sessions a `PermissionDenied` for it may name (empty: any).
    sessions: Vec<u32>,
    query: bool,
    deadline: Instant,
}

/// Outcome to post as `HostEvent::ServerActionResult`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActionResult {
    pub plugin: PluginId,
    pub request: u64,
    pub status: i32,
    pub json: String,
}

impl ActionResult {
    fn new(p: &PendingAction, status: i32, json: String) -> Self {
        Self {
            plugin: p.plugin,
            request: p.request,
            status,
            json,
        }
    }

    fn into_event(self, conn: ConnId) -> HostEvent {
        HostEvent::ServerActionResult {
            conn,
            plugin: self.plugin,
            request: self.request,
            status: self.status,
            json: Arc::from(self.json),
        }
    }
}

fn error_json(msg: &str) -> String {
    serde_json::json!({ "error": msg }).to_string()
}

/// Cadence of the talking ticker while it is active.
const TICKER_INTERVAL: Duration = Duration::from_millis(100);
/// Longest idle wait of the talking ticker: still runs the body (talking
/// timeouts, the 60 s user retention in the mixer, the action sweep) as a
/// backstop for a missed wake.
pub(crate) const TICKER_IDLE_BACKSTOP: Duration = Duration::from_secs(60);

/// Per-connection ticker: refreshes the positional listener (and advertises
/// its context), detects talking stops (350 ms timeout) and sweeps overdue
/// plugin server actions.
///
/// It runs on the 100 ms grid only while there is work: someone talking, a
/// listener source to poll, a non-empty advertised context still to clear,
/// or pending server actions. Otherwise it waits for
/// [`ClientHostConn::wake_ticker`] (talking start, listener configuration,
/// server action, positional source registration) or `idle_backstop`. A
/// wake restarts the grid immediately, so the cadence while active (and
/// with it the talking-stop timing) is the same as an always-on 100 ms
/// interval.
pub(crate) async fn run_talking_ticker(
    mixer: Arc<Mutex<AudioMixer>>,
    cmd_tx: mpsc::Sender<OutgoingCommand>,
    handler: Arc<dyn MumbleEventHandler>,
    state: Arc<RwLock<ClientState>>,
    hc: Arc<ClientHostConn>,
    mut shutdown_rx: watch::Receiver<bool>,
    idle_backstop: Duration,
) {
    let mut interval = tokio::time::interval(TICKER_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let wake = Arc::clone(&hc.ticker_wake);
    let mut last_context: (Vec<u8>, String) = (Vec::new(), String::new());
    loop {
        let active = mixer.lock().map(|m| m.needs_tick()).unwrap_or(true)
            || !last_context.0.is_empty()
            || !last_context.1.is_empty()
            || hc.has_pending();
        if active {
            tokio::select! {
                _ = interval.tick() => {}
                _ = shutdown_rx.changed() => break,
            }
        } else {
            tokio::select! {
                _ = wake.notified() => {
                    // Re-evaluate; when active, the first tick is immediate.
                    interval.reset_immediately();
                    continue;
                }
                _ = tokio::time::sleep(idle_backstop) => {}
                _ = shutdown_rx.changed() => break,
            }
        }
        hc.ticker_passes.fetch_add(1, Ordering::Relaxed);
        let link_data = mixer.lock().unwrap().poll_link().unwrap_or_default();
        if link_data != last_context {
            let update = proto::UserState {
                plugin_context: Some(link_data.0.clone()),
                plugin_identity: Some(link_data.1.clone()),
                ..Default::default()
            };
            let _ = cmd_tx
                .send(OutgoingCommand::Proto(
                    TYPE_USER_STATE,
                    update.encode_to_vec(),
                ))
                .await;
            last_context = link_data;
        }
        let events = {
            if let Ok(mut mixer) = mixer.lock() {
                mixer.check_talking_timeouts()
            } else {
                vec![]
            }
        };
        for (session_id, is_talking, talking_state) in events {
            state
                .write()
                .unwrap()
                .set_user_talking(session_id, is_talking, talking_state);
            hc.talking_changed(session_id, talking_state);
            handler.on_user_talking_changed(session_id, is_talking, talking_state);
        }
        hc.sweep();
    }
}

/// Correlates plugin server actions with Murmur's replies. Every pending
/// action resolves exactly once (reply, denial, barrier, deadline or close).
#[derive(Default)]
pub(crate) struct PendingActions {
    items: Vec<PendingAction>,
}

impl PendingActions {
    fn push(&mut self, p: PendingAction) {
        self.items.push(p);
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// A `PermissionDenied` arrived: it belongs to the oldest in-flight
    /// non-query action whose sessions include the named one (or any, when
    /// the denial names no session). Denials matching nothing were caused by
    /// the user's own commands.
    pub fn on_denied(&mut self, denied: &proto::PermissionDenied) -> Option<ActionResult> {
        let idx = self.items.iter().position(|p| {
            !p.query
                && match denied.session {
                    Some(d) => p.sessions.is_empty() || p.sessions.contains(&d),
                    None => true,
                }
        })?;
        let p = self.items.remove(idx);
        let reason = denied
            .reason
            .clone()
            .unwrap_or_else(|| "permission denied".to_string());
        Some(ActionResult::new(&p, SWIMBLE_DENIED, error_json(&reason)))
    }

    /// A `QueryUsers` reply: resolves the oldest pending query.
    pub fn on_query_reply(&mut self, reply: &proto::QueryUsers) -> Option<ActionResult> {
        let idx = self.items.iter().position(|p| p.query)?;
        let p = self.items.remove(idx);
        let users: Vec<_> = reply
            .ids
            .iter()
            .zip(reply.names.iter())
            .map(|(id, name)| serde_json::json!({ "id": id, "name": name }))
            .collect();
        Some(ActionResult::new(
            &p,
            SWIMBLE_OK,
            serde_json::json!({ "users": users }).to_string(),
        ))
    }

    /// A `Ping` reply with `timestamp`: every action sent before that ping
    /// was processed. Fire-and-forget actions without a denial succeeded; a
    /// query without a reply failed.
    pub fn on_ping(&mut self, timestamp: u64) -> Vec<ActionResult> {
        let mut out = Vec::new();
        self.items.retain(|p| {
            if timestamp < p.barrier {
                return true;
            }
            out.push(if p.query {
                ActionResult::new(p, SWIMBLE_DENIED, error_json("no reply from server"))
            } else {
                ActionResult::new(p, SWIMBLE_OK, "{}".into())
            });
            false
        });
        out
    }

    /// Resolve actions whose deadline passed (no barrier reply came back).
    pub fn expire(&mut self, now: Instant) -> Vec<ActionResult> {
        let mut out = Vec::new();
        self.items.retain(|p| {
            if now < p.deadline {
                return true;
            }
            out.push(if p.query {
                ActionResult::new(
                    p,
                    crate::plugin_host::ext::abi::SWIMBLE_TIMEOUT,
                    error_json("timed out"),
                )
            } else {
                ActionResult::new(p, SWIMBLE_OK, "{}".into())
            });
            false
        });
        out
    }

    /// The connection closed: everything pending failed.
    pub fn close(&mut self) -> Vec<ActionResult> {
        self.items
            .drain(..)
            .map(|p| {
                ActionResult::new(
                    &p,
                    HostError::ConnectionNotFound.to_swimble(),
                    error_json("disconnected"),
                )
            })
            .collect()
    }
}

/// The plugin host's handle on one `MumbleClient::connect` (implements
/// [`HostConnection`]). Created per connect, registered with the global
/// [`ConnectionRegistry`](crate::plugin_host::connections::ConnectionRegistry)
/// once authentication was sent, retired on teardown.
pub(crate) struct ClientHostConn {
    id: std::sync::OnceLock<ConnId>,
    generation: Arc<AtomicU64>,
    mine: u64,
    closed: AtomicBool,
    state: Arc<RwLock<ClientState>>,
    cmd_tx: mpsc::Sender<OutgoingCommand>,
    tokens: Arc<RwLock<Vec<String>>>,
    snapshot: arc_swap::ArcSwap<ConnSnapshot>,
    title: Arc<RwLock<String>>,
    host: String,
    port: u16,
    clock: Instant,
    actions: parking_lot::Mutex<PendingActions>,
    /// Serializes snapshot production (`refresh` / `patch_talking`) so an
    /// older rebuild never overwrites a newer one.
    snapshot_lock: parking_lot::Mutex<()>,
    /// Wakes this connection's talking ticker out of its idle wait (see
    /// [`run_talking_ticker`]). Registered in [`ticker_wakes`].
    ticker_wake: Arc<tokio::sync::Notify>,
    /// Ticker passes that ran the body (tests and diagnostics).
    ticker_passes: AtomicU64,
}

/// Wake handles of every live connection's talking ticker.
fn ticker_wakes() -> &'static std::sync::Mutex<Vec<std::sync::Weak<tokio::sync::Notify>>> {
    static WAKES: std::sync::OnceLock<std::sync::Mutex<Vec<std::sync::Weak<tokio::sync::Notify>>>> =
        std::sync::OnceLock::new();
    WAKES.get_or_init(Default::default)
}

/// Wake every connection's talking ticker so it re-evaluates whether it must
/// run (a positional plugin published its first frame). Cheap; not real-time
/// safe.
pub(crate) fn wake_all_tickers() {
    let mut list = ticker_wakes().lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|w| match w.upgrade() {
        Some(n) => {
            n.notify_one();
            true
        }
        None => false,
    });
}

fn read_lock<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}

fn write_lock<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

impl ClientHostConn {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        generation: Arc<AtomicU64>,
        mine: u64,
        state: Arc<RwLock<ClientState>>,
        cmd_tx: mpsc::Sender<OutgoingCommand>,
        tokens: Arc<RwLock<Vec<String>>>,
        title: Arc<RwLock<String>>,
        host: String,
        port: u16,
        clock: Instant,
    ) -> Arc<Self> {
        let hc = Arc::new(Self {
            id: std::sync::OnceLock::new(),
            generation,
            mine,
            closed: AtomicBool::new(false),
            state,
            cmd_tx,
            tokens,
            snapshot: arc_swap::ArcSwap::from_pointee(ConnSnapshot::default()),
            title,
            host,
            port,
            clock,
            actions: parking_lot::Mutex::new(PendingActions::default()),
            snapshot_lock: parking_lot::Mutex::new(()),
            ticker_wake: Arc::new(tokio::sync::Notify::new()),
            ticker_passes: AtomicU64::new(0),
        });
        {
            let mut list = ticker_wakes().lock().unwrap_or_else(|e| e.into_inner());
            list.retain(|w| w.strong_count() > 0);
            list.push(Arc::downgrade(&hc.ticker_wake));
        }
        hc.refresh();
        hc
    }

    /// Wake the talking ticker (someone started talking, a listener source
    /// or a pending server action appeared). A wake before the ticker waits
    /// is kept (Notify permit), so none is lost.
    pub(crate) fn wake_ticker(&self) {
        self.ticker_wake.notify_one();
    }

    /// Whether plugin server actions await resolution (swept by the ticker).
    pub(crate) fn has_pending(&self) -> bool {
        !self.actions.lock().is_empty()
    }

    /// The registry id, once registered.
    pub(crate) fn id(&self) -> Option<ConnId> {
        self.id.get().copied()
    }

    /// Register with the global registry (once). Returns the id.
    pub(crate) fn register(self: &Arc<Self>) -> ConnId {
        *self.id.get_or_init(|| {
            let dyn_conn: Arc<dyn HostConnection> = Arc::clone(self) as Arc<dyn HostConnection>;
            let id = crate::plugin_host::manager()
                .connections
                .register(&dyn_conn, self.mine);
            // Audio hooks bound to this id need an idle worker running.
            crate::audio_io::wake_all_workers();
            id
        })
    }

    fn live(&self) -> Result<(), HostError> {
        if self.closed.load(Ordering::Acquire)
            || self.generation.load(Ordering::SeqCst) != self.mine
        {
            return Err(HostError::ConnectionNotFound);
        }
        Ok(())
    }

    /// Rebuild the snapshot from the client state (no-op once closed or
    /// replaced, so a newer connection's state never leaks into this one).
    pub(crate) fn refresh(&self) {
        self.rebuild_snapshot(false);
    }

    /// Like [`refresh`](Self::refresh), but skipped before `ServerSync`:
    /// plugins see an unsynced connection as code 11 anyway, and rebuilding
    /// per initial-state packet would make the sync O(n^2). `ServerSync`
    /// does a full refresh.
    pub(crate) fn refresh_if_synced(&self) {
        self.rebuild_snapshot(true);
    }

    fn rebuild_snapshot(&self, only_if_synced: bool) {
        if self.live().is_err() {
            return;
        }
        // Held across the state read and the store (lock order:
        // snapshot_lock, then state).
        let _serial = self.snapshot_lock.lock();
        let mut snap = {
            let st = read_lock(&self.state);
            if only_if_synced && !st.is_synced {
                return;
            }
            st.to_conn_snapshot()
        };
        snap.title = read_lock(&self.title).clone();
        if snap.title.is_empty() {
            snap.title = self.host.clone();
        }
        snap.host = self.host.clone();
        snap.port = self.port;
        self.snapshot.store(Arc::new(snap));
    }

    /// Patch one user's talking state without a full rebuild.
    pub(crate) fn patch_talking(&self, session: u32, mumble_ts: i32) {
        if self.live().is_err() {
            return;
        }
        let _serial = self.snapshot_lock.lock();
        let cur = self.snapshot.load();
        // Users are sorted by session; only the patched entry is copied.
        let Ok(i) = cur.users.binary_search_by_key(&session, |u| u.session) else {
            return;
        };
        if cur.users[i].talking == mumble_ts {
            return;
        }
        let mut next = ConnSnapshot::clone(&cur);
        next.users[i] = Arc::new(SnapUser {
            talking: mumble_ts,
            ..SnapUser::clone(&cur.users[i])
        });
        self.snapshot.store(Arc::new(next));
    }

    /// Post a talking change (after refreshing the snapshot).
    pub(crate) fn talking_changed(&self, session: u32, state: crate::TalkingState) {
        let ts = crate::state::talking_to_mumble(state);
        self.patch_talking(session, ts);
        if let (Some(conn), Ok(())) = (self.id(), self.live()) {
            post_host_event(HostEvent::UserTalkingStateChanged {
                conn,
                user: session,
                state: ts,
            });
        }
    }

    /// Post events (if registered and live).
    /// Refresh after an optimistic self mute/deaf write and post the
    /// matching `UserStateChanged` (no lock held while posting).
    pub(crate) fn self_flags_changed(&self, change: Option<(u32, Vec<UserField>)>) {
        self.refresh();
        if let (Some((user, fields)), Some(conn)) = (change, self.id()) {
            if !fields.is_empty() {
                self.post_all(vec![HostEvent::UserStateChanged { conn, user, fields }]);
            }
        }
    }

    pub(crate) fn post_all(&self, events: Vec<HostEvent>) {
        if !crate::plugin_host::has_plugins() || self.id().is_none() || self.live().is_err() {
            return;
        }
        for ev in events {
            post_host_event(ev);
        }
    }

    fn enqueue(&self, type_id: u16, payload: Vec<u8>) -> Result<(), HostError> {
        self.live()?;
        match self
            .cmd_tx
            .try_send(OutgoingCommand::Proto(type_id, payload))
        {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => Err(HostError::Busy),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(HostError::ConnectionNotFound),
        }
    }

    fn my_session(&self) -> Option<u32> {
        read_lock(&self.state).my_session
    }

    fn post_results(&self, results: Vec<ActionResult>) {
        let Some(conn) = self.id() else { return };
        for r in results {
            post_host_event(r.into_event(conn));
        }
    }

    /// Reader hook: `PermissionDenied`.
    pub(crate) fn on_permission_denied(&self, denied: &proto::PermissionDenied) {
        let r = self.actions.lock().on_denied(denied);
        self.post_results(r.into_iter().collect());
    }

    /// Reader hook: `QueryUsers` reply.
    pub(crate) fn on_query_users(&self, reply: &proto::QueryUsers) {
        let r = self.actions.lock().on_query_reply(reply);
        self.post_results(r.into_iter().collect());
    }

    /// Reader hook: `Ping` reply.
    pub(crate) fn on_ping(&self, timestamp: Option<u64>) {
        let mut results = match timestamp {
            Some(ts) => self.actions.lock().on_ping(ts),
            None => Vec::new(),
        };
        results.extend(self.actions.lock().expire(Instant::now()));
        self.post_results(results);
    }

    /// Periodic hook: resolve overdue actions.
    pub(crate) fn sweep(&self) {
        let results = self.actions.lock().expire(Instant::now());
        self.post_results(results);
    }

    /// Mark closed and fail pending actions. Returns the id if this call
    /// closed a registered connection (the caller then posts
    /// `ServerDisconnected` and retires it).
    fn close(&self) -> Option<ConnId> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return None;
        }
        let results = self.actions.lock().close();
        self.post_results(results);
        self.id()
    }

    /// Teardown: post `ServerDisconnected` and wait (bounded) until plugins
    /// saw it, then retire the id. Safe to call more than once.
    pub(crate) async fn teardown(&self) {
        if let Some(conn) = self.close() {
            let m = crate::plugin_host::manager();
            let rx = m.post_and_flush(HostEvent::ServerDisconnected { conn });
            let _ = tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT, rx).await;
            m.connections.retire(conn);
        }
    }

    /// Non-async fallback teardown (drop guard): post without waiting.
    pub(crate) fn teardown_now(&self) {
        if let Some(conn) = self.close() {
            let m = crate::plugin_host::manager();
            m.events.post(HostEvent::ServerDisconnected { conn });
            m.connections.retire(conn);
        }
    }

    /// Run a user-composed message through the outgoing chat filters and
    /// send it. Returns the message as sent (`None` when a filter dropped
    /// it), or the reason on failure.
    pub(crate) async fn send_user_text(
        &self,
        mut msg: proto::TextMessage,
    ) -> Result<Option<proto::TextMessage>, String> {
        if let Some(conn) = self.id() {
            let rx = crate::plugin_host::ext::services::chat::filter_outgoing(conn, &msg.message);
            match await_filter(rx, CHAT_FILTER_TIMEOUT).await {
                FilterOutcome::Pass => {}
                FilterOutcome::Replace(html) => msg.message = html,
                FilterOutcome::Drop => return Ok(None),
            }
        }
        let event = self.id().map(|conn| HostEvent::TextMessage {
            conn,
            actor: self.my_session(),
            channels: msg.channel_id.iter().map(|c| *c as i32).collect(),
            trees: msg.tree_id.iter().map(|c| *c as i32).collect(),
            users: msg.session.clone(),
            html: Arc::from(msg.message.as_str()),
            outgoing: true,
        });
        match self.cmd_tx.try_send(OutgoingCommand::Proto(
            TYPE_TEXT_MESSAGE,
            msg.encode_to_vec(),
        )) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => return Err("the send queue is full".into()),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return Err("the connection is closed".into())
            }
        }
        self.post_all(event.into_iter().collect());
        Ok(Some(msg))
    }

    /// The local echo of a message this client sent, as the UI receives
    /// chat (sender = our own session).
    pub(crate) fn sent_chat_message(&self, msg: &proto::TextMessage) -> ChatMessage {
        let (sender_session, sender_name) = {
            let state = read_lock(&self.state);
            let me = state.my_session.unwrap_or(0);
            let name = state
                .users
                .get(&me)
                .map(|u| u.name.clone())
                .unwrap_or_else(|| "Me".to_string());
            (me, name)
        };
        ChatMessage {
            sender_session,
            sender_name,
            channel_id: msg.channel_id.first().copied(),
            recipient_session: msg.session.first().copied(),
            html_body: msg.message.clone(),
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        }
    }
}

/// Drop guard held by a connection task: if the task ends without the
/// regular teardown (abort, panic), plugins still get `ServerDisconnected`.
pub(crate) struct HostConnGuard(pub Arc<ClientHostConn>);

impl Drop for HostConnGuard {
    fn drop(&mut self) {
        self.0.teardown_now();
    }
}

impl HostConnection for ClientHostConn {
    fn snapshot(&self) -> Arc<ConnSnapshot> {
        self.snapshot.load_full()
    }

    fn send_plugin_data(
        &self,
        receivers: &[u32],
        data: &[u8],
        data_id: &str,
    ) -> Result<(), HostError> {
        self.live()?;
        let me = self.my_session().ok_or(HostError::NotSynchronized)?;
        let msg = proto::PluginDataTransmission {
            sender_session: Some(me),
            receiver_sessions: receivers.to_vec(),
            data: Some(data.to_vec()),
            data_id: Some(data_id.to_string()),
        };
        self.enqueue(TYPE_PLUGIN_DATA, msg.encode_to_vec())
    }

    fn send_text_message(&self, target: &TextTarget, html: &str) -> Result<(), HostError> {
        let to_u32 = |v: &[i32]| -> Result<Vec<u32>, HostError> {
            v.iter().map(|c| channel_u32(*c)).collect()
        };
        if target.channels.is_empty() && target.trees.is_empty() && target.users.is_empty() {
            return Err(HostError::InvalidArgument("no recipients".into()));
        }
        let msg = proto::TextMessage {
            actor: None,
            session: target.users.clone(),
            channel_id: to_u32(&target.channels)?,
            tree_id: to_u32(&target.trees)?,
            message: html.to_string(),
        };
        self.enqueue(TYPE_TEXT_MESSAGE, msg.encode_to_vec())
    }

    fn request_user_move(
        &self,
        session: u32,
        channel: i32,
        password: Option<&str>,
    ) -> Result<(), HostError> {
        let msg = proto::UserState {
            session: Some(session),
            channel_id: Some(channel_u32(channel)?),
            temporary_access_tokens: password.map(|p| vec![p.to_string()]).unwrap_or_default(),
            ..Default::default()
        };
        self.enqueue(TYPE_USER_STATE, msg.encode_to_vec())
    }

    fn set_self_mute(&self, muted: bool) -> Result<(), HostError> {
        let msg = proto::UserState {
            self_mute: Some(muted),
            ..Default::default()
        };
        self.enqueue(TYPE_USER_STATE, msg.encode_to_vec())?;
        let change = apply_self_flags(&self.state, Some(muted), None);
        self.self_flags_changed(change);
        Ok(())
    }

    fn set_self_deaf(&self, deafened: bool) -> Result<(), HostError> {
        let msg = proto::UserState {
            self_deaf: Some(deafened),
            self_mute: deafened.then_some(true),
            ..Default::default()
        };
        self.enqueue(TYPE_USER_STATE, msg.encode_to_vec())?;
        let change = apply_self_flags(&self.state, deafened.then_some(true), Some(deafened));
        self.self_flags_changed(change);
        Ok(())
    }

    fn request_blobs(&self, sessions: &[u32], channels: &[u32]) {
        if self.live().is_err() {
            return;
        }
        let (session_comment, channel_description) = {
            let mut state = self.state.write().unwrap();
            let sessions: Vec<u32> = sessions
                .iter()
                .copied()
                .filter(|s| {
                    state
                        .user_blobs
                        .get_mut(s)
                        .is_some_and(|b| b.comment.begin_request())
                })
                .collect();
            let channels: Vec<u32> = channels
                .iter()
                .copied()
                .filter(|c| {
                    state
                        .channel_blobs
                        .get_mut(c)
                        .is_some_and(|b| b.description.begin_request())
                })
                .collect();
            (sessions, channels)
        };
        if session_comment.is_empty() && channel_description.is_empty() {
            return;
        }
        let req = proto::RequestBlob {
            session_texture: vec![],
            session_comment,
            channel_description,
        };
        let _ = self.enqueue(TYPE_REQUEST_BLOB, req.encode_to_vec());
    }

    fn set_comment(&self, html: String) -> Result<(), HostError> {
        self.live()?;
        let me = self.my_session().ok_or(HostError::NotSynchronized)?;
        let msg = proto::UserState {
            session: Some(me),
            comment: Some(html),
            ..Default::default()
        };
        self.enqueue(TYPE_USER_STATE, msg.encode_to_vec())
    }

    fn perform_server_action(
        &self,
        plugin: PluginId,
        request: u64,
        action: ServerAction,
    ) -> Result<(), HostError> {
        self.live()?;
        let me = self.my_session();
        let messages = server_action_messages(&action, me)?;
        let query = matches!(action, ServerAction::QueryUsers { .. });
        let mut pending = self.actions.lock();
        for (type_id, payload) in messages {
            self.enqueue(type_id, payload)?;
        }
        // Barrier: read the clock after the action is queued, so any ping
        // carrying a timestamp >= barrier was queued after it.
        let barrier = self.clock.elapsed().as_micros() as u64;
        let ping = proto::Ping {
            timestamp: Some(barrier),
            ..Default::default()
        };
        // If the barrier cannot be queued, the heartbeat ping or the deadline
        // resolves the action instead.
        let _ = self.enqueue(TYPE_PING, ping.encode_to_vec());
        pending.push(PendingAction {
            plugin,
            request,
            barrier,
            sessions: action_sessions(&action, me),
            query,
            deadline: Instant::now() + SERVER_ACTION_TIMEOUT,
        });
        drop(pending);
        // The ticker resolves the action at its deadline.
        self.wake_ticker();
        Ok(())
    }

    fn set_tokens(&self, tokens: Vec<String>) -> Result<(), HostError> {
        self.live()?;
        *write_lock(&self.tokens) = tokens.clone();
        let auth = proto::Authenticate {
            tokens,
            ..Default::default()
        };
        self.enqueue(TYPE_AUTHENTICATE, auth.encode_to_vec())
    }

    fn set_plugin_context(&self, context: Vec<u8>, identity: String) -> Result<(), HostError> {
        let msg = proto::UserState {
            plugin_context: Some(context),
            plugin_identity: Some(identity),
            ..Default::default()
        };
        self.enqueue(TYPE_USER_STATE, msg.encode_to_vec())
    }
}

#[cfg(test)]
mod plugin_host_tests {
    use super::*;
    use crate::plugin_host::connections::BlobState;
    use crate::plugin_host::ext::abi::{SWIMBLE_NOT_FOUND, SWIMBLE_TIMEOUT};
    use crate::plugin_host::testing;
    use crate::TalkingState;

    fn user(session: u32, channel: u32) -> UserInfo {
        UserInfo {
            session_id: session,
            channel_id: channel,
            name: format!("u{session}"),
            is_muted: false,
            is_suppressed: false,
            is_deafened: false,
            is_self_muted: false,
            is_self_deafened: false,
            is_priority_speaker: false,
            is_recording: false,
            comment_hash: None,
            user_id: None,
            is_talking: false,
            talking_state: TalkingState::Passive,
            cert_hash: None,
            texture_hash: None,
            listening_channels: vec![],
        }
    }

    fn channel(id: u32) -> ChannelInfo {
        ChannelInfo {
            id,
            parent_id: (id != 0).then_some(0),
            name: format!("c{id}"),
            description_hash: None,
            position: 0,
            is_temporary: false,
            is_enter_restricted: false,
            can_enter: true,
            permissions: None,
            links: vec![],
            max_users: 0,
        }
    }

    const C: ConnId = ConnId(7);

    // -- plugin data --------------------------------------------------------

    fn pdt(
        sender: Option<u32>,
        data: Option<&[u8]>,
        id: Option<&str>,
    ) -> proto::PluginDataTransmission {
        proto::PluginDataTransmission {
            sender_session: sender,
            receiver_sessions: vec![1],
            data: data.map(<[u8]>::to_vec),
            data_id: id.map(str::to_string),
        }
    }

    #[test]
    fn plugin_data_requires_sender_data_and_id() {
        let known = |s: u32| s == 3;
        assert_eq!(
            plugin_data_event(C, pdt(Some(3), Some(b"ab"), Some("x")), known),
            Some(HostEvent::ReceiveData {
                conn: C,
                sender: 3,
                data: Arc::from(&b"ab"[..]),
                data_id: Arc::from("x"),
            })
        );
        assert!(plugin_data_event(C, pdt(None, Some(b"ab"), Some("x")), known).is_none());
        assert!(plugin_data_event(C, pdt(Some(3), None, Some("x")), known).is_none());
        assert!(plugin_data_event(C, pdt(Some(3), Some(b"ab"), None), known).is_none());
        // Unknown sender (Mumble looks it up and drops the message).
        assert!(plugin_data_event(C, pdt(Some(4), Some(b"ab"), Some("x")), known).is_none());
        // Empty data/id are present fields and pass.
        assert!(plugin_data_event(C, pdt(Some(3), Some(b""), Some("")), known).is_some());
    }

    // -- event derivation -----------------------------------------------------

    #[test]
    fn new_user_is_added_then_enters_from_nowhere() {
        let u = user(5, 2);
        let ev = user_state_events(C, None, (&u, &UserBlobs::default()));
        assert_eq!(
            ev,
            vec![
                HostEvent::UserAdded { conn: C, user: 5 },
                HostEvent::ChannelEntered {
                    conn: C,
                    user: 5,
                    prev: None,
                    new: 2
                },
            ]
        );
    }

    #[test]
    fn moved_user_exits_then_enters() {
        let b = UserBlobs::default();
        let old = user(5, 2);
        let new = user(5, 3);
        let ev = user_state_events(C, Some((&old, &b)), (&new, &b));
        assert_eq!(
            ev,
            vec![
                HostEvent::ChannelExited {
                    conn: C,
                    user: 5,
                    channel: 2
                },
                HostEvent::ChannelEntered {
                    conn: C,
                    user: 5,
                    prev: Some(2),
                    new: 3
                },
                HostEvent::UserStateChanged {
                    conn: C,
                    user: 5,
                    fields: vec![UserField::Channel]
                },
            ]
        );
    }

    #[test]
    fn user_field_changes_are_reported() {
        let b = UserBlobs::default();
        let old = user(5, 2);
        assert!(user_state_events(C, Some((&old, &b)), (&old, &b)).is_empty());
        let mut new = old.clone();
        new.is_muted = true;
        new.is_self_deafened = true;
        new.name = "renamed".into();
        new.listening_channels = vec![4];
        new.comment_hash = Some("c0".into());
        let ev = user_state_events(C, Some((&old, &b)), (&new, &b));
        let HostEvent::UserStateChanged { fields, .. } = &ev[0] else {
            panic!("{ev:?}")
        };
        for f in [
            UserField::Name,
            UserField::Mute,
            UserField::SelfDeaf,
            UserField::ListeningChannels,
            UserField::Comment,
        ] {
            assert!(fields.contains(&f), "{f:?} missing in {fields:?}");
        }
        assert!(!fields.contains(&UserField::Deaf));
        // A newly announced comment hash / avatar hash is a change too.
        let nb = UserBlobs {
            comment: crate::state::Blob {
                hash: Some("aa".into()),
                ..Default::default()
            },
            texture: crate::state::Blob {
                hash: Some("bb".into()),
                ..Default::default()
            },
        };
        let ev = user_state_events(C, Some((&old, &b)), (&old, &nb));
        assert_eq!(
            ev,
            vec![HostEvent::UserStateChanged {
                conn: C,
                user: 5,
                fields: vec![UserField::Comment, UserField::Texture]
            }]
        );
    }

    #[test]
    fn channel_events() {
        let b = ChannelBlobs::default();
        let c = channel(4);
        assert_eq!(
            channel_state_events(C, None, (&c, &b)),
            vec![HostEvent::ChannelAdded {
                conn: C,
                channel: 4
            }]
        );
        assert!(channel_state_events(C, Some((&c, &b)), (&c, &b)).is_empty());
        let mut renamed = c.clone();
        renamed.name = "new".into();
        renamed.links = vec![1];
        assert_eq!(
            channel_state_events(C, Some((&c, &b)), (&renamed, &b)),
            vec![
                HostEvent::ChannelRenamed {
                    conn: C,
                    channel: 4
                },
                HostEvent::ChannelStateChanged {
                    conn: C,
                    channel: 4,
                    fields: vec![ChannelField::Name, ChannelField::Links]
                },
            ]
        );
        // Description blob fetched (hash known before, content now).
        let before = ChannelBlobs {
            description: crate::state::Blob {
                hash: Some("ab".into()),
                ..Default::default()
            },
        };
        let after = ChannelBlobs {
            description: crate::state::Blob {
                hash: Some("ab".into()),
                content: Some(std::sync::Arc::from("long text")),
                requested: None,
            },
        };
        let mut described = c.clone();
        described.description_hash = Some("ab".into());
        let mut c = c.clone();
        c.description_hash = Some("ab".into());
        assert_eq!(
            channel_state_events(C, Some((&c, &before)), (&described, &after)),
            vec![HostEvent::ChannelStateChanged {
                conn: C,
                channel: 4,
                fields: vec![ChannelField::Description]
            }]
        );
    }

    // -- server actions -------------------------------------------------------

    fn one(action: ServerAction, me: Option<u32>) -> (u16, Vec<u8>) {
        let mut v = server_action_messages(&action, me).unwrap();
        assert_eq!(v.len(), 1);
        v.remove(0)
    }

    fn us(payload: &[u8]) -> proto::UserState {
        proto::UserState::decode(payload).unwrap()
    }

    #[test]
    fn server_action_message_mapping() {
        let (t, p) = one(
            ServerAction::Move {
                session: 4,
                channel: 9,
            },
            Some(1),
        );
        assert_eq!(t, TYPE_USER_STATE);
        let m = us(&p);
        assert_eq!((m.session, m.channel_id), (Some(4), Some(9)));

        let (_, p) = one(
            ServerAction::Mute {
                session: 4,
                muted: true,
            },
            None,
        );
        assert_eq!((us(&p).session, us(&p).mute), (Some(4), Some(true)));
        let (_, p) = one(
            ServerAction::Deafen {
                session: 4,
                deafened: false,
            },
            None,
        );
        assert_eq!(us(&p).deaf, Some(false));
        let (_, p) = one(
            ServerAction::PrioritySpeaker {
                session: 4,
                enabled: true,
            },
            None,
        );
        assert_eq!(us(&p).priority_speaker, Some(true));

        let (t, p) = one(
            ServerAction::Kick {
                session: 4,
                reason: "r".into(),
            },
            Some(1),
        );
        assert_eq!(t, TYPE_USER_REMOVE);
        let m = proto::UserRemove::decode(&p[..]).unwrap();
        assert_eq!(
            (m.session, m.actor, m.ban, m.reason.as_deref()),
            (4, Some(1), Some(false), Some("r"))
        );
        let (_, p) = one(
            ServerAction::Ban {
                session: 4,
                reason: String::new(),
            },
            Some(1),
        );
        let m = proto::UserRemove::decode(&p[..]).unwrap();
        assert_eq!((m.ban, m.reason), (Some(true), None));

        let (_, p) = one(
            ServerAction::Join {
                channel: 3,
                password: Some("pw".into()),
            },
            Some(1),
        );
        let m = us(&p);
        assert_eq!((m.session, m.channel_id), (Some(1), Some(3)));
        assert_eq!(m.temporary_access_tokens, vec!["pw".to_string()]);
        let (_, p) = one(
            ServerAction::Join {
                channel: 3,
                password: None,
            },
            Some(1),
        );
        assert!(us(&p).temporary_access_tokens.is_empty());

        let (_, p) = one(
            ServerAction::Listen {
                channels: vec![2, 3],
            },
            Some(1),
        );
        assert_eq!(us(&p).listening_channel_add, vec![2, 3]);
        let (_, p) = one(ServerAction::Unlisten { channels: vec![2] }, Some(1));
        assert_eq!(us(&p).listening_channel_remove, vec![2]);

        let (_, p) = one(ServerAction::SetComment { html: "c".into() }, Some(1));
        assert_eq!(us(&p).comment.as_deref(), Some("c"));
        let (_, p) = one(ServerAction::SetAvatar { png: vec![] }, Some(1));
        assert_eq!(us(&p).texture, Some(vec![]));

        let (t, p) = one(
            ServerAction::SetWhisperTarget {
                target_id: 30,
                targets: vec![
                    WhisperTargetSpec::Users(vec![4, 5]),
                    WhisperTargetSpec::Channel {
                        id: 2,
                        links: true,
                        children: false,
                        group: Some("admin".into()),
                    },
                ],
            },
            Some(1),
        );
        assert_eq!(t, TYPE_VOICE_TARGET);
        let vt = proto::VoiceTarget::decode(&p[..]).unwrap();
        assert_eq!(vt.id, Some(30));
        assert_eq!(vt.targets[0].session, vec![4, 5]);
        assert_eq!(vt.targets[1].channel_id, Some(2));
        assert_eq!(vt.targets[1].links, Some(true));
        assert_eq!(vt.targets[1].group.as_deref(), Some("admin"));

        let (t, p) = one(
            ServerAction::QueryUsers {
                ids: vec![1],
                names: vec!["a".into()],
            },
            None,
        );
        assert_eq!(t, TYPE_QUERY_USERS);
        let q = proto::QueryUsers::decode(&p[..]).unwrap();
        assert_eq!((q.ids, q.names), (vec![1], vec!["a".to_string()]));
    }

    #[test]
    fn server_action_errors() {
        let err = |a: ServerAction, me| server_action_messages(&a, me).unwrap_err();
        assert_eq!(
            err(
                ServerAction::Move {
                    session: 1,
                    channel: -1
                },
                Some(1)
            ),
            HostError::ChannelNotFound
        );
        assert_eq!(
            err(
                ServerAction::Join {
                    channel: 1,
                    password: None
                },
                None
            ),
            HostError::NotSynchronized
        );
        assert_eq!(
            err(
                ServerAction::SetComment {
                    html: String::new()
                },
                None
            ),
            HostError::NotSynchronized
        );
        assert!(matches!(
            err(
                ServerAction::SetWhisperTarget {
                    target_id: 0,
                    targets: vec![]
                },
                Some(1)
            ),
            HostError::InvalidArgument(_)
        ));
        assert!(matches!(
            err(
                ServerAction::SetWhisperTarget {
                    target_id: 31,
                    targets: vec![]
                },
                Some(1)
            ),
            HostError::InvalidArgument(_)
        ));
        assert!(matches!(
            err(
                ServerAction::QueryUsers {
                    ids: vec![],
                    names: vec![]
                },
                None
            ),
            HostError::InvalidArgument(_)
        ));
        assert!(matches!(
            err(ServerAction::Listen { channels: vec![] }, Some(1)),
            HostError::InvalidArgument(_)
        ));
        assert_eq!(
            err(
                ServerAction::Listen {
                    channels: vec![1, -2]
                },
                Some(1)
            ),
            HostError::ChannelNotFound
        );
    }

    fn pending(request: u64, barrier: u64, sessions: Vec<u32>, query: bool) -> PendingAction {
        PendingAction {
            plugin: PluginId(1),
            request,
            barrier,
            sessions,
            query,
            deadline: Instant::now() + SERVER_ACTION_TIMEOUT,
        }
    }

    fn denied(session: Option<u32>) -> proto::PermissionDenied {
        proto::PermissionDenied {
            session,
            reason: Some("nope".into()),
            ..Default::default()
        }
    }

    #[test]
    fn pending_actions_denial_matching() {
        let mut p = PendingActions::default();
        p.push(pending(1, 10, vec![1, 4], false));
        p.push(pending(2, 20, vec![1, 5], false));
        p.push(pending(3, 30, vec![1], true));
        // A denial naming the second action's target goes to it, not the first.
        let r = p.on_denied(&denied(Some(5))).unwrap();
        assert_eq!((r.request, r.status), (2, SWIMBLE_DENIED));
        assert!(r.json.contains("nope"));
        // Naming nobody we know: the user's own command.
        assert!(p.on_denied(&denied(Some(99))).is_none());
        // No session: oldest non-query.
        assert_eq!(p.on_denied(&denied(None)).unwrap().request, 1);
        // Queries are never denied this way.
        assert!(p.on_denied(&denied(None)).is_none());
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn pending_actions_barrier_query_expire_close() {
        let mut p = PendingActions::default();
        p.push(pending(1, 10, vec![1], false));
        p.push(pending(2, 20, vec![1], true));
        p.push(pending(3, 30, vec![1], false));
        // An older ping resolves nothing.
        assert!(p.on_ping(9).is_empty());
        let r = p.on_ping(10);
        assert_eq!(r.len(), 1);
        assert_eq!(
            (r[0].request, r[0].status, r[0].json.as_str()),
            (1, SWIMBLE_OK, "{}")
        );
        // Query reply resolves the oldest query with the user list.
        let r = p
            .on_query_reply(&proto::QueryUsers {
                ids: vec![7, 8],
                names: vec!["a".into(), "b\"q".into()],
            })
            .unwrap();
        assert_eq!((r.request, r.status), (2, SWIMBLE_OK));
        let v: serde_json::Value = serde_json::from_str(&r.json).unwrap();
        assert_eq!(v["users"][0]["id"], 7);
        assert_eq!(v["users"][1]["name"], "b\"q");
        assert!(p.on_query_reply(&proto::QueryUsers::default()).is_none());
        // A query whose barrier passes without a reply fails.
        p.push(pending(4, 40, vec![], true));
        let r = p.on_ping(50);
        let mut got: Vec<_> = r.iter().map(|r| (r.request, r.status)).collect();
        got.sort();
        assert_eq!(got, vec![(3, SWIMBLE_OK), (4, SWIMBLE_DENIED)]);
        // Deadlines.
        p.push(pending(5, 100, vec![], false));
        p.push(pending(6, 100, vec![], true));
        assert!(p.expire(Instant::now()).is_empty());
        let later = Instant::now() + SERVER_ACTION_TIMEOUT + Duration::from_secs(1);
        let mut got: Vec<_> = p
            .expire(later)
            .iter()
            .map(|r| (r.request, r.status))
            .collect();
        got.sort();
        assert_eq!(got, vec![(5, SWIMBLE_OK), (6, SWIMBLE_TIMEOUT)]);
        // Close fails everything once.
        p.push(pending(7, 100, vec![], false));
        let r = p.close();
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].request, r[0].status), (7, SWIMBLE_NOT_FOUND));
        assert!(p.close().is_empty());
    }

    // -- ClientHostConn -----------------------------------------------------

    struct Rig {
        hc: Arc<ClientHostConn>,
        rx: mpsc::Receiver<OutgoingCommand>,
        state: Arc<RwLock<ClientState>>,
        generation: Arc<AtomicU64>,
        tokens: Arc<RwLock<Vec<String>>>,
        title: Arc<RwLock<String>>,
    }

    fn rig(capacity: usize) -> Rig {
        let (tx, rx) = mpsc::channel(capacity);
        let state = Arc::new(RwLock::new(ClientState::new()));
        let generation = Arc::new(AtomicU64::new(1));
        let tokens = Arc::new(RwLock::new(vec![]));
        let title = Arc::new(RwLock::new(String::new()));
        let hc = ClientHostConn::new(
            Arc::clone(&generation),
            1,
            Arc::clone(&state),
            tx,
            Arc::clone(&tokens),
            Arc::clone(&title),
            "example.org".into(),
            1234,
            Instant::now(),
        );
        Rig {
            hc,
            rx,
            state,
            generation,
            tokens,
            title,
        }
    }

    fn sync(r: &Rig, me: u32) {
        {
            let mut st = r.state.write().unwrap();
            st.my_session = Some(me);
            st.is_synced = true;
            st.update_channel(proto::ChannelState {
                channel_id: Some(0),
                name: Some("Root".into()),
                ..Default::default()
            });
            st.update_user(proto::UserState {
                session: Some(me),
                name: Some("me".into()),
                channel_id: Some(0),
                ..Default::default()
            });
        }
        r.hc.refresh();
    }

    fn next(r: &mut Rig) -> (u16, Vec<u8>) {
        match r.rx.try_recv() {
            Ok(OutgoingCommand::Proto(t, p)) => (t, p),
            other => panic!("expected a Proto command, got {:?}", other.is_ok()),
        }
    }

    #[test]
    fn snapshot_reflects_state_and_title() {
        let r = rig(8);
        let s = r.hc.snapshot();
        assert!(!s.synchronized);
        assert_eq!(
            (s.title.as_str(), s.host.as_str(), s.port),
            ("example.org", "example.org", 1234)
        );
        r.state.write().unwrap().server_cert_sha1_hex = Some("ab".into());
        r.state.write().unwrap().server_version_num = Some((1, 5, 735));
        sync(&r, 3);
        *r.title.write().unwrap() = "My Server".into();
        r.hc.refresh();
        let s = r.hc.snapshot();
        assert!(s.synchronized);
        assert_eq!(s.local_session, Some(3));
        assert_eq!(s.title, "My Server");
        assert_eq!(s.server_cert_sha1_hex.as_deref(), Some("ab"));
        assert!(s.server_at_least(1, 4));
        assert_eq!(s.user(3).unwrap().name, "me");
        assert_eq!(s.channel(0).unwrap().parent, None);
        // Talking patch without a rebuild.
        r.hc.patch_talking(3, 2);
        assert_eq!(r.hc.snapshot().user(3).unwrap().talking, 2);
        // A replaced connection never picks up the new connection's state.
        r.generation.store(2, Ordering::SeqCst);
        r.state.write().unwrap().reset();
        r.hc.refresh();
        assert!(r.hc.snapshot().synchronized);
    }

    #[test]
    fn send_plugin_data_encodes_type_26() {
        let mut r = rig(8);
        assert_eq!(
            r.hc.send_plugin_data(&[4], b"x", "id"),
            Err(HostError::NotSynchronized)
        );
        sync(&r, 3);
        r.hc.send_plugin_data(&[4, 5], b"data", "swimble.id")
            .unwrap();
        let (t, p) = next(&mut r);
        assert_eq!(t, TYPE_PLUGIN_DATA);
        let m = proto::PluginDataTransmission::decode(&p[..]).unwrap();
        assert_eq!(m.sender_session, Some(3));
        assert_eq!(m.receiver_sessions, vec![4, 5]);
        assert_eq!(m.data.as_deref(), Some(&b"data"[..]));
        assert_eq!(m.data_id.as_deref(), Some("swimble.id"));
    }

    #[test]
    fn host_connection_errors() {
        let r = rig(1);
        sync(&r, 3);
        r.hc.set_self_mute(true).unwrap();
        // Queue full.
        assert_eq!(r.hc.set_self_mute(false), Err(HostError::Busy));
        // Invalid targets.
        assert_eq!(
            r.hc.request_user_move(3, -1, None),
            Err(HostError::ChannelNotFound)
        );
        assert!(matches!(
            r.hc.send_text_message(&TextTarget::default(), "x"),
            Err(HostError::InvalidArgument(_))
        ));
        // Replaced connection.
        r.generation.store(9, Ordering::SeqCst);
        assert_eq!(
            r.hc.send_plugin_data(&[1], b"", "x"),
            Err(HostError::ConnectionNotFound)
        );
        assert_eq!(
            r.hc.set_comment("c".into()),
            Err(HostError::ConnectionNotFound)
        );
        // Closed channel.
        let r2 = rig(4);
        sync(&r2, 3);
        drop(r2.rx);
        assert_eq!(
            r2.hc.set_plugin_context(vec![1], "id".into()),
            Err(HostError::ConnectionNotFound)
        );
    }

    #[test]
    fn host_connection_messages() {
        let mut r = rig(16);
        sync(&r, 3);
        r.hc.send_text_message(
            &TextTarget {
                channels: vec![1],
                trees: vec![2],
                users: vec![5],
            },
            "<b>hi</b>",
        )
        .unwrap();
        let (t, p) = next(&mut r);
        assert_eq!(t, TYPE_TEXT_MESSAGE);
        let m = proto::TextMessage::decode(&p[..]).unwrap();
        assert_eq!(
            (m.channel_id, m.tree_id, m.session),
            (vec![1], vec![2], vec![5])
        );
        assert_eq!(m.message, "<b>hi</b>");

        r.hc.request_user_move(4, 2, Some("secret")).unwrap();
        let m = us(&next(&mut r).1);
        assert_eq!((m.session, m.channel_id), (Some(4), Some(2)));
        assert_eq!(m.temporary_access_tokens, vec!["secret".to_string()]);

        r.hc.set_self_deaf(true).unwrap();
        let m = us(&next(&mut r).1);
        assert_eq!((m.self_deaf, m.self_mute), (Some(true), Some(true)));
        let snap = r.hc.snapshot();
        let me = snap.user(3).unwrap();
        assert!(me.self_deaf && me.self_mute);

        r.hc.set_comment("note".into()).unwrap();
        let m = us(&next(&mut r).1);
        assert_eq!((m.session, m.comment.as_deref()), (Some(3), Some("note")));

        r.hc.set_tokens(vec!["a".into()]).unwrap();
        let (t, p) = next(&mut r);
        assert_eq!(t, TYPE_AUTHENTICATE);
        assert_eq!(
            proto::Authenticate::decode(&p[..]).unwrap().tokens,
            vec!["a".to_string()]
        );
        assert_eq!(*r.tokens.read().unwrap(), vec!["a".to_string()]);

        r.hc.set_plugin_context(b"ctx".to_vec(), "ident".into())
            .unwrap();
        let m = us(&next(&mut r).1);
        assert_eq!(m.plugin_context.as_deref(), Some(&b"ctx"[..]));
        assert_eq!(m.plugin_identity.as_deref(), Some("ident"));
    }

    #[test]
    fn server_action_sends_action_then_barrier_ping() {
        let mut r = rig(16);
        sync(&r, 3);
        r.hc.perform_server_action(
            PluginId(2),
            11,
            ServerAction::Mute {
                session: 4,
                muted: true,
            },
        )
        .unwrap();
        assert_eq!(next(&mut r).0, TYPE_USER_STATE);
        let (t, p) = next(&mut r);
        assert_eq!(t, TYPE_PING);
        let barrier = proto::Ping::decode(&p[..]).unwrap().timestamp.unwrap();
        assert_eq!(r.hc.actions.lock().len(), 1);
        // The reply to that ping resolves it.
        let results = r.hc.actions.lock().on_ping(barrier);
        assert_eq!(results.len(), 1);
        assert_eq!((results[0].plugin, results[0].request), (PluginId(2), 11));
        // Invalid actions are rejected without anything pending or sent.
        assert!(r
            .hc
            .perform_server_action(
                PluginId(2),
                12,
                ServerAction::Move {
                    session: 1,
                    channel: -5
                }
            )
            .is_err());
        assert!(r.rx.try_recv().is_err());
        assert_eq!(r.hc.actions.lock().len(), 0);
    }

    #[test]
    fn server_action_wakes_the_ticker() {
        let mut r = rig(16);
        sync(&r, 3);
        assert!(!r.hc.has_pending());
        r.hc.perform_server_action(
            PluginId(2),
            1,
            ServerAction::SetComment { html: "x".into() },
        )
        .unwrap();
        assert!(r.hc.has_pending());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        // The wake is kept as a permit until the ticker waits.
        let woke = rt.block_on(async {
            tokio::time::timeout(Duration::from_millis(50), r.hc.ticker_wake.notified())
                .await
                .is_ok()
        });
        assert!(woke);
        while r.rx.try_recv().is_ok() {}
    }

    #[test]
    fn wake_all_tickers_reaches_every_connection() {
        let (a, b) = (rig(4), rig(4));
        wake_all_tickers();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        for r in [&a, &b] {
            let woke = rt.block_on(async {
                tokio::time::timeout(Duration::from_millis(50), r.hc.ticker_wake.notified())
                    .await
                    .is_ok()
            });
            assert!(woke);
        }
    }

    /// An unlinked positional source gives the tickers nothing to poll;
    /// the first published frame wakes them, later frames do not.
    #[test]
    fn first_positional_frame_wakes_tickers() {
        use crate::plugin_host::positional::{
            Poller, PositionalFrame, ProcessList, Source, SourceKey,
        };
        struct Linked;
        impl Source for Linked {
            fn key(&self) -> SourceKey {
                SourceKey::Legacy(u64::MAX - 7)
            }
            fn name(&self) -> String {
                "linked".into()
            }
            fn try_link(&self, _: &ProcessList) -> u8 {
                0 // MUMBLE_PDEC_OK
            }
            fn fetch(&self) -> Option<PositionalFrame> {
                Some(PositionalFrame::default())
            }
            fn unlink(&self) {}
            fn context_connection(&self) -> Option<crate::plugin_host::connections::ConnId> {
                None
            }
        }
        let r = rig(4);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let woke = |r: &Rig| {
            rt.block_on(async {
                tokio::time::timeout(Duration::from_millis(50), r.hc.ticker_wake.notified())
                    .await
                    .is_ok()
            })
        };
        while woke(&r) {}
        let p = Poller::new(|_, _, _| true, ProcessList::default);
        p.add(Arc::new(Linked));
        let t0 = Instant::now();
        p.tick(t0);
        assert!(p.frame().is_some());
        assert!(woke(&r), "the first frame must wake the tickers");
    }

    /// Records talking changes with their time.
    #[derive(Default)]
    struct TalkLog(std::sync::Mutex<Vec<(u32, bool, Instant)>>);
    impl MumbleEventHandler for TalkLog {
        fn on_server_identity_challenge(&self, _: crate::ServerIdentityChallenge) {}
        fn on_channel_acl_received(&self, _: crate::ChannelAcl) {}
        fn on_connection_status_changed(&self, _: ConnectionStatus) {}
        fn on_channels_updated(&self, _: Vec<ChannelInfo>) {}
        fn on_users_updated(&self, _: Vec<UserInfo>) {}
        fn on_user_talking_changed(&self, session: u32, talking: bool, _: TalkingState) {
            self.0
                .lock()
                .unwrap()
                .push((session, talking, Instant::now()));
        }
        fn on_chat_message(&self, _: ChatMessage) {}
        fn on_ping_updated(&self, _: f32, _: f32, _: bool) {}
        fn on_server_connection_info_updated(&self, _: ServerConnectionInfo) {}
        fn on_registered_users_updated(&self, _: Vec<RegisteredUser>) {}
        fn on_ban_list_updated(&self, _: Vec<BanEntryInfo>) {}
        fn on_user_stats_received(&self, _: UserStatsInfo) {}
        fn on_connection_error(&self, _: ConnectionErrorKind, _: String) {}
        fn on_command_failed(&self, _: String, _: String) {}
        fn on_user_texture_changed(&self, _: u32) {}
        fn on_user_comment_changed(&self, _: u32) {}
        fn on_channel_description_changed(&self, _: u32) {}
        fn on_local_transmission_changed(&self, _: bool) {}
    }

    fn talk_packet(session: u32) -> crate::voice_packet::ServerVoicePacket {
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buffer = [0u8; 1024];
        let size = encoder.encode_float(&[0.2; 960], &mut buffer).unwrap();
        crate::voice_packet::ServerVoicePacket {
            volume_adjustment: 1.0,
            codec: 4,
            target: 0,
            session_id: session,
            sequence: 0,
            is_terminator: false,
            opus_payload: buffer[..size].to_vec(),
            positional_data: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn talking_ticker_parks_while_idle_and_runs_while_needed() {
        // A positional frame published on the global poller by another
        // test keeps every ticker active; the idle checks then do not apply.
        let no_sources = || crate::plugin_host::positional::current().is_none();
        let mut r = rig(64);
        sync(&r, 3);
        let mixer = Arc::new(Mutex::new(AudioMixer::new().unwrap()));
        let log = Arc::new(TalkLog::default());
        let handler: Arc<dyn MumbleEventHandler> = log.clone();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (tx, mut rx) = mpsc::channel(64);
        let passes = || r.hc.ticker_passes.load(Ordering::SeqCst);
        let task = tokio::spawn(run_talking_ticker(
            Arc::clone(&mixer),
            tx,
            handler,
            Arc::clone(&r.state),
            Arc::clone(&r.hc),
            shutdown_rx,
            Duration::from_secs(60),
        ));

        // Idle: the body does not run at all. Retried: a positional source
        // registered for a moment by a parallel test legitimately runs it.
        async fn stays_idle(passes: impl Fn() -> u64, no_sources: impl Fn() -> bool) -> bool {
            for _ in 0..8 {
                let (clean, before) = (no_sources(), passes());
                tokio::time::sleep(Duration::from_millis(300)).await;
                if !(clean && no_sources()) {
                    continue;
                }
                if passes() == before {
                    return true;
                }
            }
            // Sources were registered throughout: nothing to check.
            !no_sources()
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            stays_idle(passes, no_sources).await,
            "an idle ticker must not run"
        );

        // Someone starts talking (as the voice receive paths do).
        let start = mixer
            .lock()
            .unwrap()
            .process_incoming_voice(talk_packet(9), 1.0, false, false);
        assert_eq!(start, Some((9, true, TalkingState::Talking)));
        let t0 = Instant::now();
        r.hc.wake_ticker();
        let deadline = Instant::now() + Duration::from_secs(3);
        let stopped_at = loop {
            if let Some(&(_, _, at)) = log.0.lock().unwrap().iter().find(|e| e.0 == 9 && !e.1) {
                break at;
            }
            assert!(Instant::now() < deadline, "talking stop never detected");
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        let after = stopped_at.duration_since(t0);
        // 350 ms timeout on a 100 ms grid, same as the always-on interval.
        assert!(
            after >= Duration::from_millis(350) && after < Duration::from_millis(700),
            "stop after {after:?}"
        );
        assert!(passes() >= 4, "ran on the 100 ms grid while talking");

        // Back to idle once nobody talks.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            stays_idle(passes, no_sources).await,
            "idle again after the stop"
        );

        // A pending server action keeps it running until it resolves.
        r.hc.perform_server_action(
            PluginId(2),
            1,
            ServerAction::SetComment { html: "x".into() },
        )
        .unwrap();
        let before = passes();
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(
            passes() >= before + 2,
            "sweeps run while an action is pending"
        );
        r.hc.actions.lock().close();

        // Manual listener: polled, its context advertised, then cleared.
        // (A plugin frame published by a parallel test may have been
        // advertised before: wait for the expected context.)
        async fn context_sent(rx: &mut mpsc::Receiver<OutgoingCommand>, want: &[u8]) -> bool {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while let Ok(Some(cmd)) = tokio::time::timeout_at(deadline, rx.recv()).await {
                if let OutgoingCommand::Proto(TYPE_USER_STATE, p) = cmd {
                    let us = proto::UserState::decode(&p[..]).unwrap();
                    if us.plugin_context.as_deref() == Some(want) {
                        return true;
                    }
                }
            }
            false
        }
        mixer.lock().unwrap().manual_listener = Some(crate::positional::LinkFrame {
            avatar: [0.0; 3],
            camera: [0.0; 3],
            front: [0.0, 0.0, 1.0],
            top: [0.0, 1.0, 0.0],
            context: b"Manual placement\0ctx".to_vec(),
            identity: String::new(),
        });
        r.hc.wake_ticker();
        assert!(context_sent(&mut rx, b"Manual placement\0ctx").await);
        mixer.lock().unwrap().manual_listener = None;
        if no_sources() && crate::plugin_host::positional::current().is_none() {
            // No wake needed: it stays active until the empty context is sent.
            assert!(context_sent(&mut rx, b"").await, "context cleared");
        }
        shutdown_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("ticker exits on shutdown")
            .unwrap();
        while r.rx.try_recv().is_ok() {}
    }

    #[tokio::test]
    async fn talking_ticker_backstop_runs_the_body() {
        let r = rig(8);
        let mixer = Arc::new(Mutex::new(AudioMixer::new().unwrap()));
        let handler: Arc<dyn MumbleEventHandler> = Arc::new(TalkLog::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (tx, _rx) = mpsc::channel(8);
        let task = tokio::spawn(run_talking_ticker(
            mixer,
            tx,
            handler,
            Arc::clone(&r.state),
            Arc::clone(&r.hc),
            shutdown_rx,
            Duration::from_millis(50),
        ));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(r.hc.ticker_passes.load(Ordering::SeqCst) >= 2);
        drop(shutdown_tx);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("ticker exits when the shutdown sender is gone")
            .unwrap();
    }

    #[tokio::test]
    async fn await_filter_bounds_and_defaults() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(FilterOutcome::Replace("x".into())).unwrap();
        assert_eq!(
            await_filter(rx, CHAT_FILTER_TIMEOUT).await,
            FilterOutcome::Replace("x".into())
        );
        let (tx, rx) = tokio::sync::oneshot::channel::<FilterOutcome>();
        drop(tx);
        assert_eq!(
            await_filter(rx, CHAT_FILTER_TIMEOUT).await,
            FilterOutcome::Pass
        );
        let (_tx, rx) = tokio::sync::oneshot::channel::<FilterOutcome>();
        let t = Instant::now();
        assert_eq!(
            await_filter(rx, Duration::from_millis(30)).await,
            FilterOutcome::Pass
        );
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn user_text_passes_filter_and_is_sent() {
        let mut r = rig(4);
        sync(&r, 3);
        let msg = proto::TextMessage {
            channel_id: vec![0],
            message: "hello".into(),
            ..Default::default()
        };
        let sent =
            r.hc.send_user_text(msg)
                .await
                .unwrap()
                .expect("not dropped");
        assert_eq!(sent.message, "hello");
        assert_eq!(r.hc.sent_chat_message(&sent).channel_id, Some(0));
        let (t, p) = next(&mut r);
        assert_eq!(t, TYPE_TEXT_MESSAGE);
        assert_eq!(proto::TextMessage::decode(&p[..]).unwrap().message, "hello");
    }

    #[test]
    fn cert_hash_is_lowercase_sha1_hex() {
        assert_eq!(
            cert_sha1_hex(b"abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)] // serializes use of the global manager
    async fn register_teardown_posts_results_and_retires() {
        let _g = testing::fake_lock();
        let mut r = rig(16);
        sync(&r, 3);
        let id = r.hc.register();
        assert_eq!(r.hc.register(), id, "registration happens once");
        let m = crate::plugin_host::manager();
        assert_eq!(m.connections.generation(id), Some(1));
        let conn = m.connections.get(id).expect("registered");
        assert!(conn.snapshot().synchronized);
        // An extension plugin bound to this connection observes the events.
        let key = "fake-client-teardown";
        let plugin = m
            .activate(testing::fake_extension_activation(key, 0))
            .unwrap();
        if plugin.binding().bound() != Some(id) {
            m.bind_to_connection(key, id).unwrap();
        }
        crate::plugin_host::dispatcher::plugin_main()
            .call_api(|| ())
            .unwrap();
        testing::fake_log_take();
        conn.perform_server_action(plugin.id, 1, ServerAction::SetComment { html: "x".into() })
            .unwrap();
        let _ = next(&mut r);
        r.hc.teardown().await;
        // teardown awaited the flush, so delivery happened before the retire.
        let log = testing::fake_log_take();
        let result = format!(
            "ev:{}:{}:1:{}:{}",
            crate::plugin_host::ext::abi::SWIMBLE_EV_SERVER_ACTION_RESULT,
            id.raw(),
            SWIMBLE_NOT_FOUND,
            r#"{"error":"disconnected"}"#
        );
        let results: Vec<_> = log
            .iter()
            .filter(|l| {
                l.starts_with(&format!(
                    "ev:{}:",
                    crate::plugin_host::ext::abi::SWIMBLE_EV_SERVER_ACTION_RESULT
                ))
            })
            .collect();
        assert_eq!(results, vec![&result], "exactly one result: {log:?}");
        let disc = format!("disconnected:{}", id.raw());
        let pos_res = log.iter().position(|l| *l == result).unwrap();
        let pos_disc = log
            .iter()
            .position(|l| *l == disc)
            .unwrap_or_else(|| panic!("ServerDisconnected delivered before retire: {log:?}"));
        assert!(pos_res < pos_disc, "{log:?}");
        assert!(m.connections.get(id).is_none());
        assert_eq!(r.hc.actions.lock().len(), 0);
        assert_eq!(
            conn.send_plugin_data(&[1], b"", "x"),
            Err(HostError::ConnectionNotFound)
        );
        // Idempotent, also through the drop guard: nothing is posted again.
        r.hc.teardown().await;
        drop(HostConnGuard(Arc::clone(&r.hc)));
        m.post_and_flush(HostEvent::AppState { foreground: true })
            .await
            .unwrap();
        let log = testing::fake_log_take();
        assert!(!log.iter().any(|l| *l == disc || *l == result), "{log:?}");
        m.deactivate(plugin.id).unwrap();
        testing::fake_log_take();
    }

    #[test]
    fn apply_self_flags_reports_only_real_changes() {
        let r = rig(4);
        assert_eq!(
            apply_self_flags(&r.state, Some(true), None),
            None,
            "no local user yet"
        );
        sync(&r, 3);
        assert_eq!(
            apply_self_flags(&r.state, Some(true), None),
            Some((3, vec![UserField::SelfMute]))
        );
        assert_eq!(
            apply_self_flags(&r.state, Some(true), None),
            Some((3, vec![]))
        );
        // Deafening while muted only changes SelfDeaf.
        assert_eq!(
            apply_self_flags(&r.state, Some(true), Some(true)),
            Some((3, vec![UserField::SelfDeaf]))
        );
        // Undeafen leaves self-mute alone.
        assert_eq!(
            apply_self_flags(&r.state, None, Some(false)),
            Some((3, vec![UserField::SelfDeaf]))
        );
        let st = r.state.read().unwrap();
        let u = &st.users[&3];
        assert!(u.is_self_muted && !u.is_self_deafened);
    }

    #[test]
    fn self_mute_echo_reports_exactly_one_change() {
        let mut r = rig(8);
        sync(&r, 3);
        let conn = ConnId(77);
        // Optimistic write (as set_self_mute does) reports the change...
        let change = apply_self_flags(&r.state, Some(true), None);
        assert_eq!(change, Some((3, vec![UserField::SelfMute])));
        // ...and Murmur's echo, processed like the reader does, adds nothing.
        let echo = proto::UserState {
            session: Some(3),
            self_mute: Some(true),
            ..Default::default()
        };
        let mut st = r.state.write().unwrap();
        let prev = st.users.get(&3).cloned().unwrap();
        let prev_blobs = st.user_blobs.get(&3).cloned().unwrap_or_default();
        st.update_user(echo);
        let now = st.users[&3].clone();
        let blobs = st.user_blobs.get(&3).cloned().unwrap_or_default();
        assert!(user_state_events(conn, Some((&prev, &prev_blobs)), (&now, &blobs)).is_empty());
        drop(st);
        let _ = r.rx.try_recv();
    }

    #[test]
    fn local_transmission_posts_own_talking_and_transmission() {
        let _g = testing::fake_lock();
        let r = rig(8);
        sync(&r, 3);
        let id = r.hc.register();
        let m = crate::plugin_host::manager();
        let key = "fake-client-transmission";
        let plugin = m
            .activate(testing::fake_extension_activation(key, 0))
            .unwrap();
        if plugin.binding().bound() != Some(id) {
            m.bind_to_connection(key, id).unwrap();
        }
        let pm = crate::plugin_host::dispatcher::plugin_main();
        pm.call_api(|| ()).unwrap();
        m.mirror.set_transmission_mode(2);
        testing::fake_log_take();
        post_local_transmission(&r.hc, &r.state, true);
        assert_eq!(
            r.hc.snapshot().user(3).unwrap().talking,
            crate::plugin_host::mumble_ffi::TalkingState::TALKING
        );
        assert!(r.state.read().unwrap().users[&3].is_talking);
        post_local_transmission(&r.hc, &r.state, false);
        m.post_and_flush(HostEvent::AppState { foreground: true })
            .blocking_recv()
            .unwrap();
        let log = testing::fake_log_take();
        assert_eq!(
            r.hc.snapshot().user(3).unwrap().talking,
            crate::plugin_host::mumble_ffi::TalkingState::PASSIVE
        );
        let tx_prefix = format!(
            "ev:{}:{}:",
            crate::plugin_host::ext::abi::SWIMBLE_EV_TRANSMISSION,
            id.raw()
        );
        let tx: Vec<_> = log.iter().filter(|l| l.starts_with(&tx_prefix)).collect();
        assert_eq!(tx.len(), 2, "{log:#?}");
        assert!(
            tx[0].contains(r#""mode":"push_to_talk""#) && tx[0].contains(r#""talking":true"#),
            "{tx:?}"
        );
        assert!(tx[1].contains(r#""talking":false"#), "{tx:?}");
        m.mirror.set_transmission_mode(0);
        m.deactivate(plugin.id).unwrap();
        r.hc.teardown_now();
        testing::fake_log_take();
    }

    #[test]
    fn host_conn_self_mute_posts_user_state_to_plugins() {
        let _g = testing::fake_lock();
        let mut r = rig(8);
        sync(&r, 3);
        let id = r.hc.register();
        let m = crate::plugin_host::manager();
        let key = "fake-client-selfmute";
        let plugin = m
            .activate(testing::fake_extension_activation(key, 0))
            .unwrap();
        if plugin.binding().bound() != Some(id) {
            m.bind_to_connection(key, id).unwrap();
        }
        let pm = crate::plugin_host::dispatcher::plugin_main();
        pm.call_api(|| ()).unwrap();
        testing::fake_log_take();
        let conn = m.connections.get(id).unwrap();
        conn.set_self_mute(true).unwrap();
        let (t, _) = next(&mut r);
        assert_eq!(t, TYPE_USER_STATE);
        assert!(r.hc.snapshot().user(3).unwrap().self_mute);
        conn.set_self_mute(true).unwrap(); // no change: no event
        let _ = next(&mut r);
        conn.set_self_deaf(true).unwrap();
        let _ = next(&mut r);
        m.post_and_flush(HostEvent::AppState { foreground: true })
            .blocking_recv()
            .unwrap();
        let prefix = format!(
            "ev:{}:{}:3:",
            crate::plugin_host::ext::abi::SWIMBLE_EV_USER_STATE,
            id.raw()
        );
        let user_events: Vec<_> = testing::fake_log_take()
            .into_iter()
            .filter(|l| l.starts_with(&prefix))
            .collect();
        assert_eq!(user_events.len(), 2, "{user_events:?}");
        assert!(
            user_events[0].contains(r#""changed":["self_mute"]"#),
            "{user_events:?}"
        );
        assert!(
            user_events[1].contains(r#""changed":["self_deaf"]"#),
            "{user_events:?}"
        );
        m.deactivate(plugin.id).unwrap();
        r.hc.teardown_now();
        testing::fake_log_take();
    }

    #[test]
    fn refresh_if_synced_skips_before_server_sync() {
        let r = rig(4);
        r.state.write().unwrap().update_user(proto::UserState {
            session: Some(5),
            name: Some("early".into()),
            channel_id: Some(0),
            ..Default::default()
        });
        r.hc.refresh_if_synced();
        assert!(r.hc.snapshot().user(5).is_none(), "no rebuild before sync");
        r.state.write().unwrap().is_synced = true;
        r.hc.refresh_if_synced();
        assert_eq!(r.hc.snapshot().user(5).unwrap().name, "early");
    }

    #[test]
    fn concurrent_refresh_and_talking_patch_keep_latest() {
        let r = rig(4);
        sync(&r, 3);
        let hc = Arc::clone(&r.hc);
        let state = Arc::clone(&r.state);
        let t = std::thread::spawn(move || {
            for i in 0..500 {
                let ts = if i % 2 == 0 {
                    TalkingState::Talking
                } else {
                    TalkingState::Shout
                };
                state.write().unwrap().set_user_talking(3, true, ts);
                hc.talking_changed(3, ts);
            }
        });
        for _ in 0..500 {
            r.hc.refresh();
        }
        t.join().unwrap();
        // Last write was Shout (i = 499); every rebuild after it reads it too.
        assert_eq!(r.hc.snapshot().user(3).unwrap().talking, 3);
    }

    #[test]
    fn drop_guard_retires_without_regular_teardown() {
        let _g = testing::fake_lock();
        let r = rig(4);
        let id = r.hc.register();
        let m = crate::plugin_host::manager();
        assert!(m.connections.get(id).is_some());
        drop(HostConnGuard(Arc::clone(&r.hc)));
        assert!(m.connections.get(id).is_none());
    }

    #[test]
    fn blob_states_flow_into_snapshot() {
        let r = rig(4);
        sync(&r, 3);
        r.state.write().unwrap().update_user(proto::UserState {
            session: Some(3),
            comment_hash: Some(vec![0xab; 20]),
            ..Default::default()
        });
        r.hc.refresh();
        assert_eq!(
            r.hc.snapshot().user(3).unwrap().comment,
            BlobState::Unsynchronized
        );
        r.state.write().unwrap().update_user(proto::UserState {
            session: Some(3),
            comment: Some("long".into()),
            ..Default::default()
        });
        r.hc.refresh();
        assert_eq!(
            r.hc.snapshot().user(3).unwrap().comment,
            BlobState::Known("long".into())
        );
    }
}
