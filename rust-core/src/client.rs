use prost::Message;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};

use crate::audio_mixer::AudioMixer;
use crate::connection::connect_tls;
use crate::connection::ProxyConfig;
use crate::crypt_ocb2::CryptStateOCB2;
use crate::events::{self, ServerEvent, ServerEventKind};
use crate::framing::{
    read_packet, write_raw_packet, TYPE_ACL, TYPE_AUTHENTICATE, TYPE_BAN_LIST, TYPE_CHANNEL_REMOVE,
    TYPE_CHANNEL_STATE, TYPE_CODEC_VERSION, TYPE_CONTEXT_ACTION, TYPE_CONTEXT_ACTION_MODIFY,
    TYPE_CRYPT_SETUP, TYPE_PERMISSION_DENIED, TYPE_PERMISSION_QUERY, TYPE_PING, TYPE_PLUGIN_DATA,
    TYPE_QUERY_USERS, TYPE_REJECT, TYPE_REQUEST_BLOB, TYPE_SERVER_CONFIG, TYPE_SERVER_SYNC,
    TYPE_SUGGEST_CONFIG, TYPE_TEXT_MESSAGE, TYPE_UDP_TUNNEL, TYPE_USER_LIST, TYPE_USER_REMOVE,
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
    MumbleError, MumbleEventHandler, OperationResult, OperationStatus, PacketStats, RegisteredUser,
    ServerConnectionInfo, UserInfo, UserStatsInfo, VoiceTargetConfig,
};

/// The protocol version this client announces and implements (1.5.0).
const PROTOCOL_VERSION: u64 = (1 << 48) | (5 << 32);
/// First server version with separate certificate and address bans.
const SELECTIVE_BANS_SINCE: (u32, u32, u32) = (1, 6, 0);
/// Since this version a rule for a group that doesn't exist ends the whole
/// server process ("Required ID of non-existing group"); before, it had no effect.
const GROUPS_MUST_EXIST_SINCE: (u32, u32, u32) = (1, 6, 0);

fn server_text(html: String) -> ChatMessage {
    ChatMessage {
        sender_session: 0,
        sender_name: "Server".to_string(),
        channel_id: None,
        recipient_session: None,
        html_body: html,
        timestamp: events::now_ms(),
        channel_ids: vec![],
        tree_ids: vec![],
        recipient_sessions: vec![],
        is_private: false,
        from_server: true,
    }
}

/// `msg` as the UI receives chat, written by `sender` (session and name).
fn chat_message(msg: proto::TextMessage, sender: Option<(u32, String)>) -> ChatMessage {
    let is_private = msg.channel_id.is_empty() && msg.tree_id.is_empty() && !msg.session.is_empty();
    ChatMessage {
        channel_id: msg.channel_id.first().or(msg.tree_id.first()).copied(),
        recipient_session: msg.session.first().copied(),
        channel_ids: msg.channel_id,
        tree_ids: msg.tree_id,
        recipient_sessions: msg.session,
        is_private: is_private && sender.is_some(),
        from_server: sender.is_none(),
        sender_session: sender.as_ref().map_or(0, |s| s.0),
        sender_name: sender.map_or_else(|| "Server".to_string(), |s| s.1),
        html_body: msg.message,
        timestamp: events::now_ms(),
    }
}

fn packet_stats(s: proto::user_stats::Stats) -> PacketStats {
    PacketStats {
        good: s.good.unwrap_or(0),
        late: s.late.unwrap_or(0),
        lost: s.lost.unwrap_or(0),
        resync: s.resync.unwrap_or(0),
    }
}

/// The statistics after a `UserStats` reply. A reply with only the changing
/// numbers keeps the details received before; nothing is ever made up.
fn merge_user_stats(
    prev: Option<UserStatsInfo>,
    msg: proto::UserStats,
    session_id: u32,
    user_name: String,
) -> UserStatsInfo {
    let mut out = prev.unwrap_or_default();
    out.session_id = session_id;
    out.user_name = user_name;
    let non_empty = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
    if let Some(v) = msg.version {
        out.version = crate::state::version_triple(v.version_v1, v.version_v2)
            .map(|(a, b, c)| format!("{a}.{b}.{c}"));
        out.release = non_empty(v.release);
        out.os = non_empty(v.os);
        out.os_version = non_empty(v.os_version);
    }
    if let Some(ip) = msg.address.as_deref().and_then(crate::bans::address_text) {
        out.ip_address = Some(ip);
    }
    if !msg.certificates.is_empty() {
        out.certificates = crate::certinfo::parse_chain(&msg.certificates);
        out.strong_certificate = msg.strong_certificate.unwrap_or(false);
    }
    if msg.opus.is_some() {
        out.opus_supported = msg.opus;
    }
    let number = |v: Option<f32>| v.filter(|v| v.is_finite() && *v >= 0.0);
    // The server sends variances.
    let deviation = |v: Option<f32>| number(v).map(f32::sqrt);
    let keep = |new: Option<f32>, old: Option<f32>| new.or(old);
    out.tcp_ping_avg_ms = keep(number(msg.tcp_ping_avg), out.tcp_ping_avg_ms);
    out.udp_ping_avg_ms = keep(number(msg.udp_ping_avg), out.udp_ping_avg_ms);
    out.tcp_ping_dev_ms = keep(deviation(msg.tcp_ping_var), out.tcp_ping_dev_ms);
    out.udp_ping_dev_ms = keep(deviation(msg.udp_ping_var), out.udp_ping_dev_ms);
    out.tcp_packets = msg.tcp_packets.or(out.tcp_packets);
    out.udp_packets = msg.udp_packets.or(out.udp_packets);
    out.from_client = msg.from_client.map(packet_stats).or(out.from_client);
    out.from_server = msg.from_server.map(packet_stats).or(out.from_server);
    out.rolling = msg
        .rolling_stats
        .map(|r| crate::RollingStats {
            window_seconds: r.time_window,
            from_client: r.from_client.map(packet_stats),
            from_server: r.from_server.map(packet_stats),
        })
        .or(out.rolling);
    // Bytes per second.
    out.bandwidth_kbps = msg
        .bandwidth
        .map(|b| b as f32 / 125.0)
        .or(out.bandwidth_kbps);
    out.online_seconds = msg.onlinesecs.or(out.online_seconds);
    out.idle_seconds = msg.idlesecs.or(out.idle_seconds);
    out
}

pub struct TokioRunner {
    handle: tokio::runtime::Handle,
    _runtime: Option<tokio::runtime::Runtime>,
}

impl Default for TokioRunner {
    fn default() -> Self {
        Self::new()
    }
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
    crate::log::protocol('→', type_id, payload.len());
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
    if e.to_string().starts_with("Proxy: ") {
        return ConnectionErrorKind::Proxy;
    }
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
    crate::log!("Mumble connection failure ({kind:?}): {message}");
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
        x if x == TYPE_CONTEXT_ACTION => "server action".into(),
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
    prioritize_voice: Arc<AtomicBool>,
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
    proxy: RwLock<ProxyConfig>,
    next_operation: AtomicU64,
    /// Our end of the current connection, and the generation of the last one
    /// whose address the Mac no longer has (see `network_changed`).
    local_address: Arc<Mutex<Option<SocketAddr>>>,
    address_lost: watch::Sender<u64>,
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
            prioritize_voice: Arc::new(AtomicBool::new(true)),
            os_version: RwLock::new(String::new()),
            audio_port: crate::audio_io::AudioPort::new(),
            audio_worker_started: AtomicBool::new(false),
            generation: Arc::new(AtomicU64::new(0)),
            handshake_timeout_ms: AtomicU64::new(DEFAULT_HANDSHAKE_TIMEOUT_MS),
            write_timeout_ms: AtomicU64::new(DEFAULT_WRITE_TIMEOUT_MS),
            host_conn: RwLock::new(None),
            chat_tx: RwLock::new(None),
            plugin_title: Arc::new(RwLock::new(String::new())),
            proxy: RwLock::new(ProxyConfig::default()),
            next_operation: AtomicU64::new(1),
            local_address: Arc::new(Mutex::new(None)),
            address_lost: watch::Sender::new(0),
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

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<OutgoingCommand>(256);
        let (voice_tx, mut voice_rx) = mpsc::channel::<Vec<u8>>(128);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        *self.command_tx.write().unwrap() = Some(cmd_tx.clone());
        *self.voice_tx.write().unwrap() = Some(voice_tx);
        *self.shutdown_tx.write().unwrap() = Some(shutdown_tx.clone());
        let connection_shutdown = shutdown_tx;
        *self.local_address.lock().unwrap() = None;
        let local_address = Arc::clone(&self.local_address);
        let mut address_lost_rx = self.address_lost.subscribe();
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
        let proxy = self.proxy.read().unwrap().clone();
        let hide_os = self.hide_os.load(Ordering::Relaxed);
        let prioritize_voice = Arc::clone(&self.prioritize_voice);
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
        let _ = host_conn.handler.set(Arc::clone(&handler_arc));
        {
            // Every Ping carries the full statistics: Murmur replaces what it
            // tells others about us with each one.
            let stats = Arc::clone(&ping_stats);
            let crypt = Arc::clone(&crypt_arc);
            let tcp_sent = Arc::clone(&tcp_sent_arc);
            let udp_sent = Arc::clone(&udp_sent_arc);
            let _ = host_conn.ping_builder.set(Box::new(move |timestamp| {
                let (tcp_avg, tcp_var, udp_avg, udp_var) = {
                    let st = stats.lock().unwrap();
                    (
                        st.tcp.mean(),
                        st.tcp.variance(),
                        st.udp.mean(),
                        st.udp.variance(),
                    )
                };
                let (good, late, lost, resync) = match crypt.lock().unwrap().as_ref() {
                    Some(c) => (c.good, c.late, c.lost, c.resync),
                    None => (0, 0, 0, 0),
                };
                proto::Ping {
                    timestamp: Some(timestamp),
                    good: Some(good),
                    late: Some(late),
                    lost: Some(lost),
                    resync: Some(resync),
                    udp_packets: Some(udp_sent.load(Ordering::Relaxed)),
                    tcp_packets: Some(tcp_sent.load(Ordering::Relaxed)),
                    udp_ping_avg: Some(udp_avg),
                    udp_ping_var: Some(udp_var),
                    tcp_ping_avg: Some(tcp_avg),
                    tcp_ping_var: Some(tcp_var),
                }
            }));
        }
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
                endpoints = async {
                    if proxy.is_active() {
                        // The proxy resolves names: look nothing up here.
                        vec![crate::dns::ResolvedEndpoint {
                            host: host.trim().to_string(),
                            port: if port == 0 { 64738 } else { port },
                            is_srv: false,
                        }]
                    } else {
                        crate::dns::resolve_mumble_endpoints(&host, port).await
                    }
                } => endpoints,
            };
            if endpoints.is_empty() {
                report_failure(&generation_arc, my_gen, &state_arc, &handler_arc, ConnectionErrorKind::Unreachable,
                    format!("Could not resolve {host}"));
                return;
            }
            let mut last_tls_error = None;
            let mut connected_stream = None;

            let identity_failure = Arc::new(Mutex::new(None));
            for ep in endpoints {
                if ep.is_srv {
                    crate::log!("[Swimble] Connecting via DNS SRV target: {}:{}", ep.host, ep.port);
                }
                let attempt = tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    result = tokio::time::timeout(Duration::from_secs(12), connect_tls(
                    &ep.host,
                    ep.port,
                    client_cert_pem.as_deref(),
                    client_key_pem.as_deref(),
                    &host, port, trusted_fingerprint.clone(), Arc::clone(&identity_failure),
                    &proxy,
                )) => result.unwrap_or_else(|_| Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "TLS connection timed out"))),
                };
                if *shutdown_rx.borrow() { return; }
                match attempt {
                    Ok(s) => {
                        if prioritize_voice.load(Ordering::Relaxed) {
                            crate::connection::prioritize(s.get_ref().0, peer_is_ipv6(s.get_ref().0));
                        }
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

            let cipher_name = tls_stream
                .get_ref()
                .1
                .negotiated_cipher_suite()
                .map(|cs| format!("{:?}", cs.suite()))
                .unwrap_or_else(|| "TLS_AES_256_GCM_SHA384".to_string());
            crate::log!("[connection] connected to {host}:{port} with {cipher_name}");
            let server_chain: Vec<Vec<u8>> = tls_stream
                .get_ref()
                .1
                .peer_certificates()
                .map(|certs| certs.iter().map(|c| c.to_vec()).collect())
                .unwrap_or_default();
            {
                let mut st = state_arc.write().unwrap();
                st.server_info.tls_cipher = cipher_name;
                st.server_cert_sha1_hex = server_chain.first().map(|c| cert_sha1_hex(c));
                st.server_certificates = server_chain;
            }

            // UDP must go to the exact peer that accepted TCP (not a fresh DNS lookup,
            // which may pick a different address or family).
            // Neither proxy kind carries it: voice then stays in the tunnel.
            let udp_peer = (!proxy.is_active())
                .then(|| tls_stream.get_ref().0.peer_addr().ok())
                .flatten();
            if generation_arc.load(Ordering::SeqCst) == my_gen {
                *local_address.lock().unwrap() = tls_stream.get_ref().0.local_addr().ok();
            }
            let (mut reader, mut writer) = tokio::io::split(tls_stream);

            // Send Version (packet type 0)
            let version = proto::Version {
                version_v1: Some((1 << 16) | (5 << 8)),
                version_v2: Some(PROTOCOL_VERSION),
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
            let heartbeat_conn = Arc::clone(&hc_task);
            let heartbeat_clock = clock;
            let mut heartbeat_shutdown_rx = shutdown_rx.clone();
            runner_arc.spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(5));
                interval.tick().await;

                loop {
                    tokio::select! {
                        _ = interval.tick() => {
                            let now_timestamp = heartbeat_clock.elapsed().as_micros() as u64;
                            let ping = heartbeat_conn.ping(now_timestamp);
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
            // Checks if UDP is responsive (a ping answered within UDP_SILENCE_LIMIT).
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

                            let is_udp_active = last_ping_voice.read().unwrap().elapsed() < UDP_SILENCE_LIMIT;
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
                    Ok(()) = address_lost_rx.changed() => {
                        if *address_lost_rx.borrow_and_update() != my_gen { continue; }
                        let msg = "The network changed".to_string();
                        { let mut st = state_arc.write().unwrap(); st.disconnect_reason = msg.clone(); }
                        handler_arc.on_connection_error(ConnectionErrorKind::Io, msg);
                        ended_failed = !handshake_done;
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
                                crate::log!("Mumble read error or disconnect: {:?}", e);
                                break;
                            }
                        };

                        crate::log::protocol('←', packet.type_id, packet.payload.len());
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

                                    handler_arc.on_server_event(ServerEvent::new(ServerEventKind::Connected));
                                    if let Some(welcome) = welcome_opt.filter(|w| !w.trim().is_empty()) {
                                        handler_arc.on_chat_message(server_text(welcome));
                                    }
                                }
                            }
                            TYPE_CHANNEL_STATE => {
                                if let Ok(cstate) = proto::ChannelState::decode(&packet.payload[..]) {
                                    let (ch_event, channels, host_events, description_arrived) = {
                                        let mut state = state_arc.write().unwrap();
                                        let before = cstate.channel_id.and_then(|cid| state.channels.get(&cid).cloned());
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
                                        let now = cstate.channel_id.and_then(|cid| state.channels.get(&cid)).filter(|_| state.is_synced);
                                        let event = match (&before, now) {
                                            (None, Some(now)) => Some(ServerEvent::channel(ServerEventKind::ChannelCreated, now.id, &now.name)),
                                            (Some(old), Some(now)) if old.name != now.name => Some(ServerEvent {
                                                previous_name: Some(old.name.clone()),
                                                ..ServerEvent::channel(ServerEventKind::ChannelRenamed, now.id, &now.name)
                                            }),
                                            _ => None,
                                        };
                                        // A description blob reply only fills the cache: no list resend.
                                        // Link edits also change the other channels' links.
                                        let links_edited = !cstate.links.is_empty() || !cstate.links_add.is_empty() || !cstate.links_remove.is_empty();
                                        let changed = links_edited || before.as_ref() != cstate.channel_id.and_then(|cid| state.channels.get(&cid));
                                        let arrived = (state.is_synced && description.content_changed).then_some(cstate.channel_id).flatten();
                                        (event, (state.is_synced && changed).then(|| state.channels_list()), host_events, arrived)
                                    };
                                    hc_task.refresh_if_synced();
                                    hc_task.post_all(host_events);
                                    if let Some(event) = ch_event {
                                        handler_arc.on_server_event(event);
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
                                    let (ch_event, channels, removed) = {
                                        let mut state = state_arc.write().unwrap();
                                        let old = state.remove_channel(cremove.channel_id);
                                        let event = old.as_ref().filter(|_| state.is_synced)
                                            .map(|c| ServerEvent::channel(ServerEventKind::ChannelRemoved, c.id, &c.name));
                                        (event, state.is_synced.then(|| state.channels_list()), old.is_some())
                                    };
                                    hc_task.refresh_if_synced();
                                    if let (true, Some(conn)) = (removed, hc_task.id()) {
                                        hc_task.post_all(vec![HostEvent::ChannelRemoved { conn, channel: cremove.channel_id as i32 }]);
                                    }
                                    if let Some(event) = ch_event {
                                        handler_arc.on_server_event(event);
                                    }
                                    if let Some(channels) = channels {
                                        handler_arc.on_channels_updated(channels);
                                    }
                                }
                            }
                            TYPE_USER_STATE => {
                                if let Some(ustate) = proto::UserState::decode(&packet.payload[..]).ok().filter(|u| u.session.is_some()) {
                                    // Comment and avatar blobs are not requested here: like Mumble, only
                                    // when shown (`MumbleClient::user_comment` / `user_texture`).
                                    let (user_events, users, host_events, blobs_arrived) = {
                                        let mut state = state_arc.write().unwrap();
                                        let session = ustate.session.unwrap_or(0);
                                        // Copy for the diff (comment and avatar content live in the blob cache).
                                        // The blob changes are filled in after the update.
                                        let prev = state.users.get(&session).map(|u| (u.clone(), (false, false)));
                                        let prev_blobs = if crate::plugin_host::has_plugins() {
                                            state.user_blobs.get(&session).cloned().unwrap_or_default()
                                        } else {
                                            Default::default()
                                        };
                                        let is_synced = state.is_synced;
                                        let blobs = state.update_user(ustate.clone());
                                        // Comment/avatar: only a new or removed one counts, not the
                                        // content of a known one arriving after `RequestBlob`.
                                        let events = if is_synced {
                                            events::user_state_server_events(
                                                &state,
                                                prev.as_ref().map(|(u, _)| u),
                                                &ustate,
                                                (blobs.comment.changed, blobs.texture.changed),
                                            )
                                        } else {
                                            Vec::new()
                                        };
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
                                        (events, users, host_events, (session, arrived))
                                    };
                                    hc_task.refresh_if_synced();
                                    hc_task.post_all(host_events);
                                    // Before ServerSync the whole list is sent once, at sync.
                                    if let Some(users) = users {
                                        handler_arc.on_users_updated(users);
                                    }
                                    // After the list, so the UI knows who is meant.
                                    for event in user_events {
                                        handler_arc.on_server_event(event);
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
                                    let (event, users, removed) = {
                                        let mut state = state_arc.write().unwrap();
                                        let is_me = state.my_session == Some(uremove.session);
                                        let known = state.users.contains_key(&uremove.session);
                                        let event = (known || is_me).then(|| events::user_remove_server_event(&state, &uremove));
                                        if is_me {
                                            state.reconnect_allowed = false;
                                            state.disconnect_reason = uremove.reason.clone().unwrap_or_default();
                                        }
                                        let removed = state.remove_user(uremove.session).is_some();
                                        (event, state.is_synced.then(|| state.users_list()), removed)
                                    };
                                    if let Ok(mut mixer) = mixer_arc.lock() {
                                        // Its session number may be given to somebody else.
                                        mixer.remove_user(uremove.session);
                                    }
                                    if let Some(event) = event {
                                        handler_arc.on_server_event(event);
                                    }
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
                                    let sender = tmsg.actor.and_then(|actor| {
                                        let state = state_arc.read().unwrap();
                                        state.users.get(&actor).map(|u| (actor, u.name.clone()))
                                    });
                                    handler_arc.on_chat_message(chat_message(tmsg, sender));
                                }
                            }
                            TYPE_VERSION => {
                                if let Ok(ver) = proto::Version::decode(&packet.payload[..]) {
                                    let supports_modern = ver.version_v2.map(|v| v >= (1u64<<48 | 5u64<<32))
                                        .unwrap_or_else(|| ver.version_v1.is_some_and(|v| v >= 0x10500));
                                    modern_voice.store(supports_modern, Ordering::Relaxed);
                                    mixer_arc.lock().unwrap().set_modern_framing(supports_modern);
                                    let info = {
                                        let mut state = state_arc.write().unwrap();
                                        state.server_version_num = crate::state::version_triple(ver.version_v1, ver.version_v2);
                                        state.server_info.selective_bans = state.server_version_num.is_some_and(|v| v >= SELECTIVE_BANS_SINCE);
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
                                    let mut stop_recording_for = None;
                                    let (info, new_welcome) = {
                                        let mut state = state_arc.write().unwrap();
                                        if let Some(max_band) = cfg.max_bandwidth {
                                            state.server_info.max_bandwidth_kbps = max_band / 1000;
                                            state.max_bandwidth_bps = max_band;
                                            mixer_arc.lock().unwrap().set_server_bandwidth(max_band);
                                        }
                                        if let Some(len) = cfg.message_length { state.max_message_length = len; state.server_info.max_message_length = len; }
                                        if let Some(len) = cfg.image_message_length { state.max_image_length = len; state.server_info.max_image_message_length = len; }
                                        if let Some(html) = cfg.allow_html { state.allow_html = Some(html); state.server_info.allow_html = Some(html); }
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
                                                stop_recording_for = Some(state.my_session);
                                            }
                                        }
                                        (state.server_info.clone(), new_welcome)
                                    };
                                    hc_task.refresh();
                                    handler_arc.on_server_connection_info_updated(info);

                                    if let Some(me) = stop_recording_for {
                                        // Policy says "forbidden": stop any recording in progress.
                                        // Completing the file may take a moment.
                                        let port = Arc::clone(&audio_port_arc);
                                        runner_arc.spawn(async move {
                                            let _ = tokio::task::spawn_blocking(move || port.stop_recording()).await;
                                        });
                                        if let Some(me) = me {
                                            let off = proto::UserState { session: Some(me), recording: Some(false), ..Default::default() };
                                            let _ = cmd_tx.try_send(OutgoingCommand::Proto(TYPE_USER_STATE, off.encode_to_vec()));
                                        }
                                    }
                                    if let Some(welcome) = new_welcome {
                                        handler_arc.on_chat_message(server_text(welcome));
                                    }
                                }
                            }
                            TYPE_PING => {
                                if let Ok(ping) = proto::Ping::decode(&packet.payload[..]) {
                                    let using_udp = !force_tcp.load(Ordering::Relaxed) && last_udp_ping_arc.read().unwrap().elapsed() < UDP_SILENCE_LIMIT;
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
                                                if prioritize_voice.load(Ordering::Relaxed) {
                                                    crate::connection::prioritize(&udp, peer.is_ipv6());
                                                }
                                                if udp.connect(peer).await.is_ok() {
                                                    let udp_shared = Arc::new(udp);
                                                    *udp_socket_holder.write().unwrap() = Some(Arc::clone(&udp_shared));
                                                    for old in udp_tasks.drain(..) {
                                                        old.abort();
                                                    }

                                                    // UDP Ping heartbeat task
                                                    let udp_ping_sock = Arc::clone(&udp_shared);
                                                    let crypt_ping = Arc::clone(&crypt_arc);
                                                    let udp_sent_ping = Arc::clone(&udp_sent_arc);
                                                    let mut udp_shutdown_rx = shutdown_rx.clone();
                                                    let modern_ping = modern_voice.load(Ordering::Relaxed);
                                                    let force_tcp_ping = Arc::clone(&force_tcp);
                                                    let udp_ping_clock = clock;
                                                    let last_reply_ping = Arc::clone(&last_udp_ping_arc);

                                                    udp_tasks.push(runner_arc.spawn(async move {
                                                        let mut interval = tokio::time::interval(Duration::from_secs(1));
                                                        let mut last_sent: Option<Instant> = None;
                                                        loop {
                                                            tokio::select! {
                                                                _ = interval.tick() => {
                                                                    if force_tcp_ping.load(Ordering::Relaxed) { continue; }
                                                                    let last_reply = *last_reply_ping.read().unwrap();
                                                                    if !udp_ping_due(last_sent, last_reply, Instant::now()) { continue; }
                                                                    last_sent = Some(Instant::now());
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
                                                                        // "Port unreachable" or a network change; it can pass.
                                                                        Err(_) => {
                                                                            tokio::time::sleep(Duration::from_millis(200)).await;
                                                                            continue;
                                                                        }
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
                                                                                receive_voice(voice_pkt, &state_recv, &mixer_recv, &port_recv, &hc_udp, handler_recv.as_ref(), self_priority_recv.load(Ordering::Relaxed));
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
                                    receive_voice(voice_pkt, &state_arc, &mixer_arc, &audio_port_arc, &hc_task, handler_arc.as_ref(), self_priority_for_tcp.load(Ordering::Relaxed));
                                }
                            }
                            TYPE_PERMISSION_DENIED => {
                                if let Ok(denied) = proto::PermissionDenied::decode(&packet.payload[..]) {
                                    hc_task.on_permission_denied(&denied);
                                    let denial = events::denial(&state_arc.read().unwrap(), &denied);
                                    let is_enter_perm = denial.kind == crate::DenialKind::Permission
                                        && denied.permission.unwrap_or(0) & 0x4 != 0
                                        && (denied.session.is_none() || denial.user.as_ref().is_some_and(|u| u.is_self));
                                    handler_arc.on_server_event(ServerEvent {
                                        denial: Some(denial),
                                        ..ServerEvent::new(ServerEventKind::PermissionDenied)
                                    });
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
                                    let acl = crate::ChannelAcl {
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
                                    };
                                    state_arc.write().unwrap().last_acl = Some(acl.clone());
                                    handler_arc.on_channel_acl_received(acl);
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
                                    {
                                        let mut state = state_arc.write().unwrap();
                                        state.disconnect_reason = full_reason.clone();
                                        state.reconnect_allowed = matches!(reject.r#type, Some(6) | Some(9));
                                        state.reject_type = reject.r#type.and_then(|t| u32::try_from(t).ok());
                                    }
                                    handler_arc.on_server_event(ServerEvent::with_text(
                                        ServerEventKind::ConnectionRejected,
                                        Some(full_reason.clone()),
                                    ));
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
                                    let bans: Vec<BanEntryInfo> = bl.bans.into_iter().map(crate::bans::decode).collect();
                                    {
                                        let mut state = state_arc.write().unwrap();
                                        state.ban_list = bans.clone();
                                    }
                                    hc_task.on_ban_list(&bans);
                                    handler_arc.on_ban_list_updated(bans);
                                }
                            }
                            TYPE_USER_STATS => {
                                if let Ok(us) = proto::UserStats::decode(&packet.payload[..]) {
                                    let session_id = us.session.unwrap_or(0);
                                    let stats_info = {
                                        let mut state = state_arc.write().unwrap();
                                        let Some(name) = state.users.get(&session_id).map(|u| u.name.clone()) else { continue };
                                        let prev = state.user_stats.remove(&session_id);
                                        let merged = merge_user_stats(prev, us, session_id, name);
                                        state.user_stats.insert(session_id, merged.clone());
                                        merged
                                    };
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
                            TYPE_CONTEXT_ACTION_MODIFY => {
                                if let Ok(msg) = proto::ContextActionModify::decode(&packet.payload[..]) {
                                    let actions = {
                                        let mut state = state_arc.write().unwrap();
                                        state.update_context_action(msg).then(|| state.context_actions.clone())
                                    };
                                    if let Some(actions) = actions {
                                        handler_arc.on_context_actions_updated(actions);
                                    }
                                }
                            }
                            TYPE_SUGGEST_CONFIG => {
                                if let Ok(msg) = proto::SuggestConfig::decode(&packet.payload[..]) {
                                    for event in events::suggestion_events(&msg, PROTOCOL_VERSION) {
                                        handler_arc.on_server_event(event);
                                    }
                                }
                            }
                            TYPE_CODEC_VERSION => {
                                if let Ok(codec) = proto::CodecVersion::decode(&packet.payload[..]) {
                                    if !codec.opus.unwrap_or(false) {
                                        // Swimble speaks Opus only. Without this, the user would sit
                                        // in a channel where nobody can hear anybody.
                                        let reason = "The server requires an audio codec other than Opus.".to_string();
                                        {
                                            let mut state = state_arc.write().unwrap();
                                            state.reconnect_allowed = false;
                                            state.disconnect_reason = reason.clone();
                                        }
                                        handler_arc.on_server_event(ServerEvent::new(ServerEventKind::CodecIncompatible));
                                        handler_arc.on_connection_error(ConnectionErrorKind::Rejected, reason);
                                        ended_failed = true;
                                        break;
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
                let reason = state_arc.read().unwrap().disconnect_reason.clone();
                handler_arc.on_server_event(ServerEvent::with_text(ServerEventKind::Disconnected, Some(reason)));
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

    /// Call when the device switched networks. A connection from an address
    /// the device no longer has can't work anymore; it ends at once instead of
    /// after its timeout. Returns whether it did.
    pub fn network_changed(&self) -> bool {
        let address = *self.local_address.lock().unwrap();
        let lost = address.is_some_and(|a| !crate::connection::is_local(a));
        if lost {
            *self.local_address.lock().unwrap() = None;
            self.address_lost
                .send_replace(self.generation.load(Ordering::SeqCst));
        }
        lost
    }

    /// Hears what each other person says, for captions; `None` stops it.
    pub fn set_speech_listener(&self, listener: Option<Box<dyn crate::SpeechListener>>) {
        self.audio_port.set_speech_listener(listener);
    }

    /// `prioritize_voice` asks the network to deliver our packets before
    /// others, from the next connection on.
    pub fn configure_network(
        &self,
        force_tcp: bool,
        hide_os: bool,
        os_version: String,
        prioritize_voice: bool,
    ) {
        self.prioritize_voice
            .store(prioritize_voice, Ordering::Relaxed);
        self.force_tcp.store(force_tcp, Ordering::Relaxed);
        self.hide_os.store(hide_os, Ordering::Relaxed);
        *self.os_version.write().unwrap() = os_version;
    }
    /// Use a proxy from the next connection on. Voice then goes through the
    /// TCP connection.
    pub fn configure_proxy(&self, proxy: ProxyConfig) {
        *self.proxy.write().unwrap() = proxy;
    }
    /// `Reject.RejectType` of the last refused login (3: wrong user password,
    /// 4: wrong server password, 5: name in use, ...).
    pub fn reject_type(&self) -> Option<u32> {
        self.state.read().unwrap().reject_type
    }
    /// The certificates the connected server presented, its own first.
    pub fn server_certificates(&self) -> Vec<crate::CertificateInfo> {
        let chain = self.state.read().unwrap().server_certificates.clone();
        crate::certinfo::parse_chain(&chain)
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
    /// The outgoing voice settings in effect after adapting to the server's
    /// bandwidth limit.
    pub fn audio_quality(&self) -> crate::AudioQuality {
        self.audio_mixer.lock().unwrap().quality()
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
    pub fn set_channel_listening(&self, channel_id: u32, listening: bool) -> u64 {
        self.send_tracked(
            TYPE_USER_STATE,
            &proto::UserState {
                listening_channel_add: if listening { vec![channel_id] } else { vec![] },
                listening_channel_remove: if listening { vec![] } else { vec![channel_id] },
                ..Default::default()
            },
            &[],
        )
    }
    /// Volume factor of what is heard through the listener in `channel_id`
    /// (applied by the server).
    pub fn set_channel_listening_volume(&self, channel_id: u32, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        self.send_proto(
            TYPE_USER_STATE,
            &proto::UserState {
                listening_volume_adjustment: vec![proto::user_state::VolumeAdjustment {
                    listening_channel: Some(channel_id),
                    volume_adjustment: Some(volume.clamp(0.0, 8.0)),
                }],
                ..Default::default()
            },
        );
    }
    pub fn set_channel_link(&self, channel_id: u32, other_id: u32, linked: bool) -> u64 {
        self.send_tracked(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(channel_id),
                links_add: if linked { vec![other_id] } else { vec![] },
                links_remove: if linked { vec![] } else { vec![other_id] },
                ..Default::default()
            },
            &[],
        )
    }
    /// Remove every link of a channel.
    pub fn unlink_channel(&self, channel_id: u32) -> u64 {
        let links = {
            let state = self.state.read().unwrap();
            let channel = state.channels.get(&channel_id);
            channel.map(|c| c.links.clone()).unwrap_or_default()
        };
        self.send_tracked(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(channel_id),
                links_remove: links,
                ..Default::default()
            },
            &[],
        )
    }
    pub fn edit_channel(
        &self,
        channel_id: u32,
        name: String,
        parent: Option<u32>,
        position: i32,
        max_users: u32,
    ) -> u64 {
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
        self.send_tracked(
            TYPE_CHANNEL_STATE,
            &proto::ChannelState {
                channel_id: Some(channel_id),
                name,
                parent,
                position: Some(position),
                max_users: Some(max_users),
                ..Default::default()
            },
            &[],
        )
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
    /// Record to `path`: a new file, or a new folder for separate speakers.
    /// `on_recording_finished` reports the result.
    pub fn start_recording(
        &self,
        path: String,
        options: crate::RecordingOptions,
    ) -> Result<(), MumbleError> {
        if !self.recording_allowed() {
            return Err(MumbleError::RecordingForbidden);
        }
        let handler = Arc::clone(&self.handler);
        let command_tx = Arc::clone(&self.command_tx);
        let state = Arc::clone(&self.state);
        let name_of = move |session: u32| {
            let state = state.read().unwrap_or_else(|e| e.into_inner());
            state.users.get(&session).map(|u| u.name.clone())
        };
        let me = self.state.read().unwrap().my_session;
        let own_name = me.and_then(&name_of).unwrap_or_default();
        self.audio_port
            .start_recording(
                &path,
                &options,
                &own_name,
                Box::new(name_of),
                Box::new(move |result| {
                    if result.error.is_some() {
                        // Others must not go on seeing us as recording.
                        let off = proto::UserState {
                            recording: Some(false),
                            ..Default::default()
                        };
                        if let Some(tx) = command_tx.read().unwrap().as_ref() {
                            let _ = tx.try_send(OutgoingCommand::Proto(
                                TYPE_USER_STATE,
                                off.encode_to_vec(),
                            ));
                        }
                    }
                    handler.on_recording_finished(result);
                }),
            )
            .map_err(MumbleError::RecordingFailed)
    }
    /// Complete the recording in progress.
    pub fn stop_recording(&self) {
        self.audio_port.stop_recording();
    }

    pub fn join_channel(&self, channel_id: u32) -> u64 {
        let msg = proto::UserState {
            channel_id: Some(channel_id),
            ..Default::default()
        };
        self.send_tracked(TYPE_USER_STATE, &msg, &[])
    }

    pub fn send_chat_message(&self, channel_id: u32, message: String) {
        self.send_message_to(vec![channel_id], vec![], vec![], message);
    }

    /// Send one message to channels, to channels with everything below them
    /// (`tree_ids`) and to users.
    pub fn send_message_to(
        &self,
        channel_ids: Vec<u32>,
        tree_ids: Vec<u32>,
        sessions: Vec<u32>,
        message: String,
    ) {
        if channel_ids.is_empty() && tree_ids.is_empty() && sessions.is_empty() {
            return;
        }
        self.send_user_text(proto::TextMessage {
            actor: None,
            session: sessions,
            channel_id: channel_ids,
            tree_id: tree_ids,
            message,
        });
    }

    /// Whether the server would accept `message` (also a comment or a channel
    /// description).
    pub fn check_message(&self, message: String) -> crate::MessageCheck {
        let limits = self.state.read().unwrap().text_limits();
        crate::message_check::check_message(&message, limits)
    }

    /// The server's menu actions.
    pub fn context_actions(&self) -> Vec<crate::ContextActionInfo> {
        self.state.read().unwrap().context_actions.clone()
    }

    /// Run a server action on a user, a channel or (neither) the server.
    pub fn trigger_context_action(
        &self,
        action: String,
        session_id: Option<u32>,
        channel_id: Option<u32>,
    ) -> u64 {
        self.send_tracked(
            TYPE_CONTEXT_ACTION,
            &proto::ContextAction {
                session: session_id,
                channel_id,
                action,
            },
            &[],
        )
    }

    /// Look up registered users by id and by name; answered through
    /// `on_users_resolved`.
    pub fn query_users(&self, ids: Vec<u32>, names: Vec<String>) {
        if ids.is_empty() && names.is_empty() {
            return;
        }
        let hc = self.host_conn.read().ok().and_then(|g| g.clone());
        if let Some(hc) = hc {
            let msg = proto::QueryUsers { ids, names };
            let _ = hc.queue_tracked(
                PendingAction::app(0, vec![]).query(),
                vec![(TYPE_QUERY_USERS, msg.encode_to_vec())],
            );
        }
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

    /// Play whispers only from people with these certificates; `None`: from
    /// everyone. Shouts to a channel are always played.
    pub fn accept_whispers_only_from(&self, certificates: Option<Vec<String>>) {
        self.state.write().unwrap().whisperers = certificates.map(|c| c.into_iter().collect());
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

    pub fn finish_mic_stream(&self) {
        self.self_priority_transmitting
            .store(false, Ordering::Relaxed);

        let maybe_pkt = {
            if let Ok(mut mixer) = self.audio_mixer.lock() {
                mixer.finish_mic_stream()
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
    ) -> u64 {
        let cstate = proto::ChannelState {
            parent: Some(parent_id),
            name: Some(name),
            description: Some(description),
            position: Some(position),
            temporary: Some(is_temporary),
            ..Default::default()
        };
        self.send_tracked(TYPE_CHANNEL_STATE, &cstate, &[])
    }

    pub fn set_channel_description(&self, channel_id: u32, description: String) -> u64 {
        let cstate = proto::ChannelState {
            channel_id: Some(channel_id),
            description: Some(description),
            ..Default::default()
        };
        self.send_tracked(TYPE_CHANNEL_STATE, &cstate, &[])
    }

    pub fn remove_channel(&self, channel_id: u32) -> u64 {
        let cremove = proto::ChannelRemove { channel_id };
        self.send_tracked(TYPE_CHANNEL_REMOVE, &cremove, &[])
    }

    /// Register a user (`None`: ourselves) with their certificate.
    pub fn register_user(&self, session_id: Option<u32>) -> u64 {
        let session = session_id.or_else(|| self.get_my_session());
        self.send_tracked(
            TYPE_USER_STATE,
            &proto::UserState {
                session,
                user_id: Some(0),
                ..Default::default()
            },
            session.as_slice(),
        )
    }

    pub fn set_comment(&self, comment: String) -> u64 {
        self.change_blobs(None, Some(comment), None)
    }

    pub fn set_avatar(&self, texture: Vec<u8>) -> u64 {
        self.change_blobs(None, None, Some(texture))
    }

    /// Remove another user's comment (needs "Reset user content" on the
    /// root channel).
    pub fn reset_user_comment(&self, session_id: u32) -> u64 {
        self.change_blobs(Some(session_id), Some(String::new()), None)
    }

    /// Remove another user's avatar.
    pub fn reset_user_avatar(&self, session_id: u32) -> u64 {
        self.change_blobs(Some(session_id), None, Some(vec![]))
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

    pub fn remove_avatar(&self) -> u64 {
        self.change_blobs(None, None, Some(vec![]))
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
        self.send_message_to(vec![], vec![], vec![session_id], message);
    }

    pub fn set_user_priority_speaker(&self, session_id: u32, priority: bool) -> u64 {
        let is_self = self.state.read().unwrap().my_session == Some(session_id);
        let ustate = proto::UserState {
            session: if is_self { None } else { Some(session_id) },
            priority_speaker: Some(priority),
            ..Default::default()
        };
        self.send_tracked(TYPE_USER_STATE, &ustate, &[session_id])
    }

    pub fn set_user_server_mute_deaf(&self, session_id: u32, mute: bool, deaf: bool) -> u64 {
        let ustate = proto::UserState {
            session: Some(session_id),
            mute: Some(mute),
            deaf: Some(deaf),
            ..Default::default()
        };
        self.send_tracked(TYPE_USER_STATE, &ustate, &[session_id])
    }

    pub fn move_user(&self, session_id: u32, channel_id: u32) -> u64 {
        let ustate = proto::UserState {
            session: Some(session_id),
            channel_id: Some(channel_id),
            ..Default::default()
        };
        self.send_tracked(TYPE_USER_STATE, &ustate, &[session_id])
    }

    pub fn kick_user(&self, session_id: u32, reason: Option<String>) -> u64 {
        let uremove = proto::UserRemove {
            session: session_id,
            reason,
            ban: Some(false),
            actor: self.state.read().unwrap().my_session,
            ..Default::default()
        };
        self.send_tracked(TYPE_USER_REMOVE, &uremove, &[session_id])
    }

    /// Ban a user by certificate, by address or both. Servers before Mumble
    /// 1.6 always ban both.
    pub fn ban_user(
        &self,
        session_id: u32,
        reason: Option<String>,
        ban_certificate: bool,
        ban_address: bool,
    ) -> Result<u64, MumbleError> {
        if !ban_certificate && !ban_address {
            return Err(MumbleError::EmptyBan);
        }
        let (me, selective) = {
            let state = self.state.read().unwrap();
            (state.my_session, state.server_info.selective_bans)
        };
        if !selective && !(ban_certificate && ban_address) {
            return Err(MumbleError::UnsupportedByServer);
        }
        let msg = proto::UserRemove {
            session: session_id,
            reason,
            ban: Some(true),
            actor: me,
            ban_certificate: selective.then_some(ban_certificate),
            ban_ip: selective.then_some(ban_address),
        };
        Ok(self.send_tracked(TYPE_USER_REMOVE, &msg, &[session_id]))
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

    /// Groups that `acl` has rules for but that don't exist, when this server
    /// can't take such rules. `set_channel_acl` refuses while there are any.
    pub fn undefined_acl_groups(&self, acl: &crate::ChannelAcl) -> Vec<String> {
        let state = self.state.read().unwrap();
        if state
            .server_version_num
            .is_some_and(|v| v < GROUPS_MUST_EXIST_SINCE)
        {
            return vec![];
        }
        let known = state.last_acl.as_ref();
        undefined_acl_groups(acl, known.filter(|k| k.channel_id == acl.channel_id))
    }

    pub fn set_channel_acl(&self, acl: crate::ChannelAcl) -> u64 {
        let missing = self.undefined_acl_groups(&acl);
        if !missing.is_empty() {
            self.handler.on_command_failed(
                command_name(TYPE_ACL),
                format!("no such group: {}", missing.join(", ")),
            );
            return 0;
        }
        let channel_id = acl.channel_id;
        let message = acl_message(acl);
        let operation = self.send_tracked(TYPE_ACL, &message, &[]);
        self.request_channel_permissions(channel_id);
        self.request_channel_acl(channel_id);
        operation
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
        self.render_into(frames, &mut out, None);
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

    pub fn remove_registered_user(&self, user_id: u32) -> u64 {
        let ul = proto::UserList {
            users: vec![proto::user_list::User {
                user_id,
                name: None,
                last_seen: None,
                last_channel: None,
            }],
        };
        let operation = self.send_tracked(TYPE_USER_LIST, &ul, &[]);
        self.request_registered_users();
        operation
    }

    pub fn rename_registered_user(&self, user_id: u32, new_name: String) -> u64 {
        let ul = proto::UserList {
            users: vec![proto::user_list::User {
                user_id,
                name: Some(new_name),
                last_seen: None,
                last_channel: None,
            }],
        };
        let operation = self.send_tracked(TYPE_USER_LIST, &ul, &[]);
        self.request_registered_users();
        operation
    }

    pub fn request_ban_list(&self) {
        let bl = proto::BanList {
            bans: vec![],
            query: Some(true),
        };
        self.send_proto(TYPE_BAN_LIST, &bl);
    }

    /// Replace the server's ban list `base` (as received before) with `bans`.
    /// Mumble can only replace the whole list, so it is read again first:
    /// when somebody changed it meanwhile, nothing is written and the
    /// operation ends in `Conflict`. The current list is reported through
    /// `on_ban_list_updated` either way.
    pub fn update_ban_list(
        &self,
        base: Vec<BanEntryInfo>,
        bans: Vec<BanEntryInfo>,
    ) -> Result<u64, MumbleError> {
        let certificate_only = self.state.read().unwrap().server_info.selective_bans;
        let mut entries = Vec::with_capacity(bans.len());
        for ban in &bans {
            if !base.contains(ban) && !crate::bans::is_valid_ban(ban.clone(), certificate_only) {
                return Err(MumbleError::InvalidBan);
            }
            entries.push(crate::bans::encode(ban)?);
        }
        let update = proto::BanList {
            bans: entries,
            query: Some(false),
        };
        let id = self.next_operation.fetch_add(1, Ordering::Relaxed);
        let mut pending = PendingAction::app(id, vec![]);
        pending.ban_edit = Some(BanEdit {
            base,
            update: update.encode_to_vec(),
        });
        let query = proto::BanList {
            bans: vec![],
            query: Some(true),
        };
        Ok(self.queue_operation(pending, TYPE_BAN_LIST, query.encode_to_vec()))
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

    /// Set or clear (empty) a comment or avatar, of ourselves or of
    /// `session`.
    fn change_blobs(
        &self,
        session: Option<u32>,
        comment: Option<String>,
        texture: Option<Vec<u8>>,
    ) -> u64 {
        let session = session.or_else(|| self.get_my_session());
        self.send_tracked(
            TYPE_USER_STATE,
            &proto::UserState {
                session,
                comment,
                texture,
                ..Default::default()
            },
            session.as_slice(),
        )
    }

    /// Send a request the server may refuse. Returns the operation id
    /// reported by `on_operation_finished`, or 0 when it could not be sent
    /// (reported by `on_command_failed`). `sessions`: whom a denial may name
    /// besides ourselves.
    ///
    /// Every such request is tracked, even if nobody looks at the result: the
    /// server answers in order, so a denial belongs to the oldest one open.
    fn send_tracked<M: Message>(&self, type_id: u16, msg: &M, sessions: &[u32]) -> u64 {
        let id = self.next_operation.fetch_add(1, Ordering::Relaxed);
        let me = self.get_my_session();
        let named = me
            .into_iter()
            .chain(sessions.iter().copied().filter(|s| Some(*s) != me))
            .collect();
        self.queue_operation(PendingAction::app(id, named), type_id, msg.encode_to_vec())
    }

    fn queue_operation(&self, pending: PendingAction, type_id: u16, payload: Vec<u8>) -> u64 {
        let id = pending.request;
        let hc = self.host_conn.read().ok().and_then(|g| g.clone());
        let failure = match hc {
            None => "not connected",
            Some(hc) => match hc.queue_tracked(pending, vec![(type_id, payload)]) {
                Ok(()) => return id,
                Err(HostError::Busy) => "the send queue is full",
                Err(_) => "the connection is closed",
            },
        };
        self.handler
            .on_command_failed(command_name(type_id), failure.to_string());
        0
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
    /// `each_user` sees what each person says in this block, as loud as we
    /// hear it.
    pub(crate) fn render_into(
        &self,
        frames: usize,
        out: &mut [f32],
        each_user: Option<&mut dyn FnMut(&crate::audio_mixer::FetchedUser)>,
    ) {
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
        let n = crate::audio_mixer::render_shared(
            &self.audio_mixer,
            frames,
            deafened,
            conn,
            out,
            each_user.filter(|_| !deafened),
        );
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

    /// Pretends the current connection came from `address` (used by tests).
    #[doc(hidden)]
    pub fn set_local_address(&self, address: SocketAddr) {
        *self.local_address.lock().unwrap() = Some(address);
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

/// How the server marks voice meant for us alone.
const VOICE_CONTEXT_WHISPER: u8 = 2;

fn peer_is_ipv6(stream: &tokio::net::TcpStream) -> bool {
    stream.peer_addr().is_ok_and(|a| a.is_ipv6())
}

/// Voice moves to TCP when no UDP ping was answered for this long.
const UDP_SILENCE_LIMIT: Duration = Duration::from_secs(8);

/// Whether to ping over UDP now (asked every second): every 5 s, and every
/// second while an answer is missing, so that a few lost pings don't move voice
/// to TCP but an outage does soon.
fn udp_ping_due(last_sent: Option<Instant>, last_reply: Instant, now: Instant) -> bool {
    let Some(sent) = last_sent else { return true };
    let unanswered = last_reply < sent && now.duration_since(last_reply) < UDP_SILENCE_LIMIT;
    unanswered || now.duration_since(sent) >= Duration::from_millis(4900)
}

/// How long a connection waits for plugins to see `ServerDisconnected`.
pub(crate) const DISCONNECT_FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// How long incoming/outgoing chat waits for the plugin filter chain before
/// passing the message unchanged.
pub(crate) const CHAT_FILTER_TIMEOUT: Duration = Duration::from_millis(500);
/// A server action whose barrier ping never came back is resolved after this.
pub(crate) const SERVER_ACTION_TIMEOUT: Duration = Duration::from_secs(10);

/// One voice packet from the server, over UDP or tunneled through TCP.
/// Voice of a session the server never announced is dropped, as Mumble does:
/// such a stream has no user to mute, show or remove.
fn receive_voice(
    packet: crate::voice_packet::ServerVoicePacket,
    state: &RwLock<ClientState>,
    mixer: &Mutex<AudioMixer>,
    port: &crate::audio_io::AudioPort,
    hc: &ClientHostConn,
    handler: &dyn MumbleEventHandler,
    self_priority: bool,
) {
    let session = packet.session_id;
    let (volume, priority) = {
        let state = state.read().unwrap();
        let Some(user) = state.users.get(&session) else {
            return;
        };
        let known = |friends: &std::collections::HashSet<String>| {
            user.cert_hash.as_ref().is_some_and(|c| friends.contains(c))
        };
        if packet.target == VOICE_CONTEXT_WHISPER
            && state.whisperers.as_ref().is_some_and(|f| !known(f))
        {
            return;
        }
        (
            state.user_volumes.get(&session).copied().unwrap_or(1.0),
            user.is_priority_speaker,
        )
    };
    let change = match mixer.lock() {
        Ok(mut mixer) => mixer.process_incoming_voice(packet, volume, priority, self_priority),
        Err(_) => None,
    };
    // After the mixer lock is released (see `voice_arrived`).
    port.voice_arrived();
    if let Some((session, talking, talking_state)) = change {
        if talking {
            // The ticker detects the stop.
            hc.wake_ticker();
        }
        state
            .write()
            .unwrap()
            .set_user_talking(session, talking, talking_state);
        hc.talking_changed(session, talking_state);
        handler.on_user_talking_changed(session, talking, talking_state);
    }
}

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
    /// `None`: requested by the app (`request` is its operation id, 0 when
    /// nobody waits for the result).
    plugin: Option<PluginId>,
    request: u64,
    /// The timestamp of the barrier `Ping` sent right after the action: a
    /// `Ping` reply with a timestamp at least this large proves Murmur
    /// processed the action (it handles a connection's messages in order).
    barrier: u64,
    /// Sessions a `PermissionDenied` for it may name (empty: any).
    sessions: Vec<u32>,
    query: bool,
    /// A ban list change that waits for the current list. Its barrier is set
    /// when the change is sent.
    ban_edit: Option<BanEdit>,
    deadline: Instant,
}

#[derive(Clone, Debug)]
struct BanEdit {
    base: Vec<BanEntryInfo>,
    /// Encoded `BanList` to send when the server still has `base`.
    update: Vec<u8>,
}

impl PendingAction {
    fn app(id: u64, sessions: Vec<u32>) -> Self {
        Self {
            plugin: None,
            request: id,
            barrier: 0,
            sessions,
            query: false,
            ban_edit: None,
            deadline: Instant::now() + SERVER_ACTION_TIMEOUT,
        }
    }

    fn query(mut self) -> Self {
        self.query = true;
        self
    }
}

/// Outcome to post as `HostEvent::ServerActionResult`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActionResult {
    pub plugin: Option<PluginId>,
    pub request: u64,
    pub status: i32,
    pub json: String,
    pub outcome: OperationStatus,
}

impl ActionResult {
    fn new(p: &PendingAction, outcome: OperationStatus, status: i32, json: String) -> Self {
        Self {
            outcome,
            plugin: p.plugin,
            request: p.request,
            status,
            json,
        }
    }

    /// The plugin event, `None` for the app's own requests.
    fn into_event(self, conn: ConnId) -> Option<HostEvent> {
        Some(HostEvent::ServerActionResult {
            conn,
            plugin: self.plugin?,
            request: self.request,
            status: self.status,
            json: Arc::from(self.json),
        })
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
        Some(ActionResult::new(
            &p,
            OperationStatus::Denied,
            SWIMBLE_DENIED,
            error_json(&reason),
        ))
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
            OperationStatus::Accepted,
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
            if p.ban_edit.is_some() || timestamp < p.barrier {
                return true;
            }
            out.push(if p.query {
                ActionResult::new(
                    p,
                    OperationStatus::Denied,
                    SWIMBLE_DENIED,
                    error_json("no reply from server"),
                )
            } else {
                ActionResult::new(p, OperationStatus::Accepted, SWIMBLE_OK, "{}".into())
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
            out.push(if p.query || p.plugin.is_none() {
                ActionResult::new(
                    p,
                    OperationStatus::TimedOut,
                    crate::plugin_host::ext::abi::SWIMBLE_TIMEOUT,
                    error_json("timed out"),
                )
            } else {
                ActionResult::new(p, OperationStatus::Accepted, SWIMBLE_OK, "{}".into())
            });
            false
        });
        out
    }

    /// The oldest ban list change waiting for the current list.
    fn take_ban_edit(&mut self) -> Option<PendingAction> {
        let idx = self.items.iter().position(|p| p.ban_edit.is_some())?;
        Some(self.items.remove(idx))
    }

    /// The connection closed: everything pending failed.
    pub fn close(&mut self) -> Vec<ActionResult> {
        self.items
            .drain(..)
            .map(|p| {
                ActionResult::new(
                    &p,
                    OperationStatus::ConnectionClosed,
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
    /// Receives the outcome of the app's own requests.
    handler: std::sync::OnceLock<Arc<dyn MumbleEventHandler>>,
    /// Builds a `Ping` with this connection's statistics.
    #[allow(clippy::type_complexity)]
    ping_builder: std::sync::OnceLock<Box<dyn Fn(u64) -> proto::Ping + Send + Sync>>,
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
            handler: std::sync::OnceLock::new(),
            ping_builder: std::sync::OnceLock::new(),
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
        self.finish(results, None);
    }

    /// Report outcomes to the plugin or the app that asked (no lock held).
    fn finish(&self, results: Vec<ActionResult>, denial: Option<crate::Denial>) {
        for r in results {
            if r.plugin.is_none() {
                if let (Some(handler), true) = (self.handler.get(), r.request != 0) {
                    handler.on_operation_finished(OperationResult {
                        id: r.request,
                        status: r.outcome,
                        denial: denial.clone(),
                    });
                }
            } else if let Some(event) = self.id().and_then(|conn| r.into_event(conn)) {
                post_host_event(event);
            }
        }
    }

    /// A `Ping` with `timestamp` and the connection's current statistics.
    fn ping(&self, timestamp: u64) -> proto::Ping {
        match self.ping_builder.get() {
            Some(build) => build(timestamp),
            None => proto::Ping {
                timestamp: Some(timestamp),
                ..Default::default()
            },
        }
    }

    /// Send `messages` followed by a barrier `Ping`, and remember `pending`
    /// until the server answered.
    fn queue_tracked(
        &self,
        mut pending: PendingAction,
        messages: Vec<(u16, Vec<u8>)>,
    ) -> Result<(), HostError> {
        self.live()?;
        {
            let mut actions = self.actions.lock();
            for (type_id, payload) in messages {
                self.enqueue(type_id, payload)?;
            }
            // Read the clock after the action is queued, so any ping carrying
            // a timestamp >= barrier was queued after it.
            pending.barrier = self.clock.elapsed().as_micros() as u64;
            // If the barrier cannot be queued, the heartbeat ping or the
            // deadline resolves the action instead.
            let _ = self.enqueue(TYPE_PING, self.ping(pending.barrier).encode_to_vec());
            actions.push(pending);
        }
        // The ticker resolves the action at its deadline.
        self.wake_ticker();
        Ok(())
    }

    /// Reader hook: the server's ban list. Writes a waiting change if the
    /// list is still the one it was made from.
    pub(crate) fn on_ban_list(&self, current: &[BanEntryInfo]) {
        let Some(mut pending) = self.actions.lock().take_ban_edit() else {
            return;
        };
        let Some(edit) = pending.ban_edit.take() else {
            return;
        };
        let failed = |outcome| ActionResult::new(&pending, outcome, SWIMBLE_DENIED, String::new());
        if !crate::bans::same_list(&edit.base, current) {
            let result = failed(OperationStatus::Conflict);
            self.finish(vec![result], None);
            return;
        }
        let closed = failed(OperationStatus::Failed);
        let query = proto::BanList {
            bans: vec![],
            query: Some(true),
        };
        pending.deadline = Instant::now() + SERVER_ACTION_TIMEOUT;
        let sent = self.queue_tracked(
            pending,
            vec![
                (TYPE_BAN_LIST, edit.update),
                (TYPE_BAN_LIST, query.encode_to_vec()),
            ],
        );
        if sent.is_err() {
            self.finish(vec![closed], None);
        }
    }

    /// Reader hook: `PermissionDenied`.
    pub(crate) fn on_permission_denied(&self, denied: &proto::PermissionDenied) {
        let r = self.actions.lock().on_denied(denied);
        if let Some(r) = r {
            let denial = events::denial(&read_lock(&self.state), denied);
            self.finish(vec![r], Some(denial));
        }
    }

    /// Reader hook: `QueryUsers` reply.
    pub(crate) fn on_query_users(&self, reply: &proto::QueryUsers) {
        let r = self.actions.lock().on_query_reply(reply);
        if let (Some(ActionResult { plugin: None, .. }), Some(handler)) = (&r, self.handler.get()) {
            let users = reply.ids.iter().zip(&reply.names);
            handler.on_users_resolved(
                users
                    .map(|(id, name)| crate::ResolvedUser {
                        user_id: *id,
                        name: name.clone(),
                    })
                    .collect(),
            );
        }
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
        let limits = read_lock(&self.state).text_limits();
        match crate::message_check::check_message(&msg.message, limits) {
            crate::MessageCheck::Ok => {}
            crate::MessageCheck::ImagesNotAllowed => {
                return Err("the server does not allow images".into())
            }
            crate::MessageCheck::TextTooLong { length, limit }
            | crate::MessageCheck::ImageTooLong { length, limit } => {
                return Err(format!("it is too long ({length} of {limit} allowed)"))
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
        // Tracked like every request the server may refuse (nobody waits for
        // this one's result).
        let named = self
            .my_session()
            .into_iter()
            .chain(msg.session.iter().copied());
        let pending = PendingAction::app(0, named.collect());
        match self.queue_tracked(pending, vec![(TYPE_TEXT_MESSAGE, msg.encode_to_vec())]) {
            Ok(()) => {}
            Err(HostError::Busy) => return Err("the send queue is full".into()),
            Err(_) => return Err("the connection is closed".into()),
        }
        self.post_all(event.into_iter().collect());
        Ok(Some(msg))
    }

    /// The local echo of a message this client sent, as the UI receives
    /// chat (sender = our own session).
    pub(crate) fn sent_chat_message(&self, msg: &proto::TextMessage) -> ChatMessage {
        let sender = {
            let state = read_lock(&self.state);
            let me = state.my_session.unwrap_or(0);
            let name = state
                .users
                .get(&me)
                .map(|u| u.name.clone())
                .unwrap_or_else(|| "Me".to_string());
            (me, name)
        };
        chat_message(msg.clone(), Some(sender))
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
        self.queue_tracked(
            PendingAction {
                plugin: Some(plugin),
                query,
                ..PendingAction::app(request, action_sessions(&action, me))
            },
            messages,
        )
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

/// The rules as the server stores them: only what belongs to this channel.
fn acl_message(acl: crate::ChannelAcl) -> proto::Acl {
    proto::Acl {
        channel_id: acl.channel_id,
        inherit_acls: Some(acl.inherit_acls),
        query: Some(false),
        // A group that only exists further up must not be created here too.
        groups: acl
            .groups
            .into_iter()
            .filter(|g| {
                !(g.inherited
                    && g.inherit
                    && g.inheritable
                    && g.add.is_empty()
                    && g.remove.is_empty())
            })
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
    }
}

/// Groups named by this channel's own rules that don't exist, by the rules of
/// Murmur's `parseLegacyGroupSpecification`. `known` is the server's last
/// version: a group it names without listing belongs to another channel.
fn undefined_acl_groups(acl: &crate::ChannelAcl, known: Option<&crate::ChannelAcl>) -> Vec<String> {
    const BUILT_IN: [&str; 7] = ["all", "auth", "in", "out", "sub", "none", "strong"];
    fn named(acl: &crate::ChannelAcl) -> impl Iterator<Item = &str> {
        acl.entries
            .iter()
            .filter(|e| !e.inherited && e.user_id.is_none())
            .filter_map(|e| e.group.as_deref())
            .filter_map(|spec| {
                let name = spec.trim_start_matches(['!', '~', '#', '$']);
                let modifiers = &spec[..spec.len() - name.len()];
                let is_group = !modifiers.contains(['#', '$'])
                    && !name.is_empty()
                    && !name.starts_with("sub,")
                    && !BUILT_IN.contains(&name);
                is_group.then_some(name)
            })
    }
    let lists = |acl: &crate::ChannelAcl, name: &str| acl.groups.iter().any(|g| g.name == name);
    let mut missing: Vec<String> = Vec::new();
    for name in named(acl) {
        let elsewhere = known.is_some_and(|k| !lists(k, name) && named(k).any(|n| n == name));
        if !lists(acl, name) && !elsewhere && !missing.iter().any(|m| m == name) {
            missing.push(name.to_string());
        }
    }
    missing
}

#[cfg(test)]
mod acl_message_tests {
    use super::{acl_message, undefined_acl_groups};
    use crate::{ChannelAcl, ChannelAclEntry, ChannelAclGroup};

    fn group(name: &str, inherited: bool) -> ChannelAclGroup {
        ChannelAclGroup {
            name: name.into(),
            inherited,
            inherit: true,
            inheritable: true,
            add: vec![],
            remove: vec![],
            inherited_members: vec![4],
        }
    }

    fn entry(inherited: bool) -> ChannelAclEntry {
        ChannelAclEntry {
            apply_here: true,
            apply_subs: true,
            inherited,
            user_id: None,
            group: Some("all".into()),
            grant: 4,
            deny: 0,
        }
    }

    #[test]
    fn inherited_rules_are_not_copied_into_the_channel() {
        let mut changed = group("changed-here", true);
        changed.remove = vec![9];
        let mut sealed = group("sealed-here", true);
        sealed.inheritable = false;
        let message = acl_message(ChannelAcl {
            channel_id: 7,
            inherit_acls: true,
            groups: vec![group("above", true), group("local", false), changed, sealed],
            entries: vec![entry(true), entry(false)],
        });
        let names: Vec<_> = message.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["local", "changed-here", "sealed-here"]);
        assert!(message
            .groups
            .iter()
            .all(|g| g.inherited_members.is_empty()));
        assert_eq!(message.acls.len(), 1);
        assert_eq!(message.query, Some(false));
    }

    #[test]
    fn rules_for_groups_that_do_not_exist_are_found() {
        let rule = |name: &str| ChannelAclEntry {
            group: Some(name.into()),
            ..entry(false)
        };
        let acl = |groups: Vec<ChannelAclGroup>, names: &[&str]| ChannelAcl {
            channel_id: 7,
            inherit_acls: true,
            groups,
            entries: names.iter().map(|n| rule(n)).collect(),
        };
        let built_in = [
            "all",
            "auth",
            "in",
            "out",
            "sub",
            "sub,0,1,2",
            "none",
            "strong",
            "!in",
            "~sub,1",
            "#token",
            "!#token",
            "$abcdef",
            "",
        ];
        assert!(undefined_acl_groups(&acl(vec![], &built_in), None).is_empty());

        let defined = vec![group("staff", false), group("above", true)];
        let names = ["staff", "!above", "typo", "~!typo", "Staff"];
        assert_eq!(
            undefined_acl_groups(&acl(defined, &names), None),
            ["typo", "Staff"]
        );

        // The server knows a group of another channel: its own rule names it.
        // A group that was in this channel and is now deleted is gone.
        let known = acl(vec![group("deleted", false)], &["elsewhere", "deleted"]);
        assert_eq!(
            undefined_acl_groups(&acl(vec![], &["elsewhere", "deleted"]), Some(&known)),
            ["deleted"]
        );

        let mut foreign = acl(vec![], &["typo"]);
        foreign.entries[0].inherited = true;
        assert!(undefined_acl_groups(&foreign, None).is_empty());
    }
}

#[cfg(test)]
mod plugin_host_tests {
    use super::*;

    #[test]
    fn unanswered_udp_pings_are_repeated_until_voice_moves_to_tcp() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert!(udp_ping_due(None, start, start));
        // Answered: wait for the next regular one.
        assert!(!udp_ping_due(
            Some(at(5)),
            at(5) + Duration::from_millis(30),
            at(6)
        ));
        assert!(udp_ping_due(
            Some(at(5)),
            at(5) + Duration::from_millis(30),
            at(10)
        ));
        // Not answered: at once, but no longer than voice still uses UDP.
        assert!(udp_ping_due(Some(at(5)), at(0), at(6)));
        assert!(!udp_ping_due(Some(at(8)), at(0), at(9)));
        assert!(udp_ping_due(Some(at(8)), at(0), at(13)));
    }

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
            listening_volumes: vec![],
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
            plugin: Some(PluginId(1)),
            request,
            barrier,
            sessions,
            query,
            ban_edit: None,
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
        assert_eq!(
            (results[0].plugin, results[0].request),
            (Some(PluginId(2)), 11)
        );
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
        fn on_server_event(&self, _: crate::ServerEvent) {}
        fn on_operation_finished(&self, _: crate::OperationResult) {}
        fn on_context_actions_updated(&self, _: Vec<crate::ContextActionInfo>) {}
        fn on_users_resolved(&self, _: Vec<crate::ResolvedUser>) {}
        fn on_recording_finished(&self, _: crate::RecordingResult) {}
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
        // 350 ms timeout. No upper bound or exact number of passes: a busy
        // machine delays ticks. The idle backstop is 60 s, so a stop within
        // the deadline above proves that the ticker kept running.
        assert!(after >= Duration::from_millis(350), "stop after {after:?}");
        assert!(passes() >= 2, "ran repeatedly while talking");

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
        let deadline = Instant::now() + Duration::from_secs(3);
        while passes() < before + 2 {
            assert!(
                Instant::now() < deadline,
                "sweeps run while an action is pending"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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
