uniffi::setup_scaffolding!();

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/mumble_proto.rs"));
}

pub mod udp_proto {
    include!(concat!(env!("OUT_DIR"), "/mumble_udp.rs"));
}

pub mod audio_file;
pub mod audio_io;
pub mod audio_mixer;
pub mod bans;
pub mod cert;
pub mod certinfo;
pub mod client;
pub mod connection;
pub mod crypt_ocb2;
pub mod dns;
pub mod events;
pub mod framing;
#[cfg(test)]
mod fuzz_tests;
pub mod log;
pub mod message_check;
pub mod ping;
mod plugin_ffi;
pub mod plugin_host;
pub mod plugins;
pub mod positional;
pub mod recorder;
pub mod rpc;
mod speech_tap;
pub mod state;
pub mod voice_packet;

pub use cert::{
    export_identity_to_pkcs12, generate_client_identity, import_identity_from_pkcs12,
    ClientIdentity,
};
pub use certinfo::CertificateInfo;
pub use client::MumbleClient;
pub use connection::{ProxyConfig, ProxyKind};
pub use dns::{resolve_mumble_srv, ResolvedEndpoint};
pub use events::{Denial, DenialKind, EventProximity, EventUser, ServerEvent, ServerEventKind};
pub use log::{developer_log, set_protocol_log, LogLine};
pub use message_check::MessageCheck;
pub use ping::ping_mumble_server;
pub use recorder::{RecordingFormat, RecordingOptions, RecordingResult};

#[derive(uniffi::Error, Debug, PartialEq)]
pub enum MumbleError {
    NetworkError(String),
    CertificateError(String),
    ProtocolError(String),
    /// The file is not a PKCS#12 bundle.
    InvalidPkcs12,
    /// The bundle's password is wrong (or it uses an unknown cipher).
    WrongPassword,
    NoCertificate,
    NoPrivateKey,
    /// The private key does not belong to the certificate.
    KeyMismatch,
    /// The bundle holds more than one certificate with its key.
    MultipleIdentities,
    UnsupportedKey(String),
    /// A ban without a usable address or certificate hash.
    InvalidBan,
    /// Neither the certificate nor the address was chosen.
    EmptyBan,
    /// The server is too old for this request.
    UnsupportedByServer,
    /// The server forbids recording.
    RecordingForbidden,
    /// The recording file could not be created.
    RecordingFailed(String),
}

impl std::fmt::Display for MumbleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NetworkError(s) => write!(f, "Network error: {}", s),
            Self::CertificateError(s) => write!(f, "Certificate error: {}", s),
            Self::ProtocolError(s) => write!(f, "Protocol error: {}", s),
            Self::InvalidPkcs12 => write!(f, "This is not a PKCS#12 file."),
            Self::WrongPassword => write!(f, "The password is wrong."),
            Self::NoCertificate => write!(f, "The file holds no certificate."),
            Self::NoPrivateKey => write!(f, "The file holds no private key."),
            Self::KeyMismatch => {
                write!(f, "The private key does not belong to the certificate.")
            }
            Self::MultipleIdentities => write!(f, "The file holds more than one identity."),
            Self::UnsupportedKey(s) => write!(f, "Unsupported private key: {s}"),
            Self::InvalidBan => write!(f, "The ban needs a valid address or certificate."),
            Self::EmptyBan => write!(f, "Choose the certificate, the address or both."),
            Self::UnsupportedByServer => write!(f, "The server does not support this."),
            Self::RecordingForbidden => write!(f, "The server does not allow recording."),
            Self::RecordingFailed(s) => write!(f, "Recording failed: {s}"),
        }
    }
}

impl std::error::Error for MumbleError {}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalkingState {
    Passive,
    Talking,
    Whisper,
    Shout,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ServerIdentityChallenge {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub previous_fingerprint: Option<String>,
    pub reason: String,
    /// What the server presented, its own certificate first.
    pub chain: Vec<CertificateInfo>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ChannelAclEntry {
    pub apply_here: bool,
    pub apply_subs: bool,
    pub inherited: bool,
    pub user_id: Option<u32>,
    pub group: Option<String>,
    pub grant: u32,
    pub deny: u32,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ChannelAclGroup {
    pub name: String,
    pub inherited: bool,
    pub inherit: bool,
    pub inheritable: bool,
    pub add: Vec<u32>,
    pub remove: Vec<u32>,
    pub inherited_members: Vec<u32>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ChannelAcl {
    pub channel_id: u32,
    pub inherit_acls: bool,
    pub groups: Vec<ChannelAclGroup>,
    pub entries: Vec<ChannelAclEntry>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ChannelInfo {
    pub id: u32,
    pub parent_id: Option<u32>,
    pub name: String,
    /// SHA-1 (lower-case hex) of the channel description, `None` without one.
    /// The text is fetched on demand with `MumbleClient::channel_description`.
    pub description_hash: Option<String>,
    pub position: i32,
    pub is_temporary: bool,
    pub is_enter_restricted: bool,
    pub can_enter: bool,
    pub permissions: Option<u32>,
    pub links: Vec<u32>,
    pub max_users: u32,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct UserInfo {
    pub session_id: u32,
    pub channel_id: u32,
    pub name: String,
    pub is_muted: bool,
    pub is_suppressed: bool,
    pub is_deafened: bool,
    pub is_self_muted: bool,
    pub is_self_deafened: bool,
    pub is_priority_speaker: bool,
    pub is_recording: bool,
    /// SHA-1 (lower-case hex) of the user's comment, `None` without one. The
    /// text is fetched on demand with `MumbleClient::user_comment`.
    pub comment_hash: Option<String>,
    pub user_id: Option<u32>,
    pub is_talking: bool,
    pub talking_state: TalkingState,
    pub cert_hash: Option<String>,
    /// SHA-1 (lower-case hex) of the user's avatar, `None` without one. The
    /// bytes are fetched on demand with `MumbleClient::user_texture`.
    pub texture_hash: Option<String>,
    pub listening_channels: Vec<u32>,
    /// Volume of the channels listened to, where it is not 1 (known only for
    /// the local user).
    pub listening_volumes: Vec<ListenerVolume>,
}

/// Volume factor of one channel listener.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ListenerVolume {
    pub channel_id: u32,
    pub volume: f32,
}

/// An action the server offers in its menus (`ContextActionModify`).
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ContextActionInfo {
    pub action: String,
    /// Untrusted text from the server.
    pub title: String,
    pub for_server: bool,
    pub for_channel: bool,
    pub for_user: bool,
}

/// A registered user found by `query_users`.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ResolvedUser {
    pub user_id: u32,
    pub name: String,
}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationStatus {
    /// The server processed the request without refusing it.
    Accepted,
    Denied,
    /// No answer in time; the request may still have been carried out.
    TimedOut,
    ConnectionClosed,
    /// Somebody else changed the data meanwhile; nothing was written.
    Conflict,
    /// The request could not be sent.
    Failed,
}

/// Outcome of a request that returned an operation id.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct OperationResult {
    pub id: u64,
    pub status: OperationStatus,
    pub denial: Option<Denial>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub sender_session: u32,
    pub sender_name: String,
    pub channel_id: Option<u32>,
    pub recipient_session: Option<u32>,
    pub html_body: String,
    pub timestamp: u64,
    /// Every channel the message was sent to.
    pub channel_ids: Vec<u32>,
    /// Channels it was sent to together with their subchannels.
    pub tree_ids: Vec<u32>,
    /// Users it was sent to directly.
    pub recipient_sessions: Vec<u32>,
    /// Sent to users only, not to a channel.
    pub is_private: bool,
    /// Written by the server itself (no sender).
    pub from_server: bool,
}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Failed,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct VoiceTargetConfig {
    pub id: u32,
    pub sessions: Vec<u32>,
    pub channel_id: Option<u32>,
    pub group: Option<String>,
    pub links: bool,
    pub children: bool,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ServerConnectionInfo {
    pub server_version: String,
    pub server_os: String,
    pub server_os_version: String,
    pub welcome_text: String,
    pub tls_cipher: String,
    pub max_bandwidth_kbps: u32,
    pub max_users: u32,
    pub using_udp_tunnel: bool,
    pub tcp_ping_ms: f32,
    pub udp_ping_ms: f32,
    /// Packet statistics reported by the server: what it received from us.
    pub good_packets: u32,
    pub late_packets: u32,
    pub lost_packets: u32,
    pub resync_packets: u32,
    /// Local statistics: what this client received from the server.
    pub local_good_packets: u32,
    pub local_late_packets: u32,
    pub local_lost_packets: u32,
    pub local_resync_packets: u32,
    pub udp_packets_sent: u32,
    pub tcp_packets_sent: u32,
    /// Server policy: false when the server forbids clients from recording.
    pub recording_allowed: bool,
    /// Longest text message in UTF-16 units (0: unlimited or not known yet).
    pub max_message_length: u32,
    /// Longest message including images.
    pub max_image_message_length: u32,
    pub allow_html: Option<bool>,
    /// The server can ban only the certificate or only the address
    /// (Mumble 1.6).
    pub selective_bans: bool,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ServerPingInfo {
    pub latency_ms: f32,
    pub current_users: u32,
    pub max_users: u32,
    pub version: String,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct RegisteredUser {
    pub user_id: u32,
    pub name: String,
    pub last_seen: Option<String>,
    pub last_channel_id: Option<u32>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct BanEntryInfo {
    pub ip: String,
    pub mask: u32,
    pub name: String,
    pub hash: String,
    pub reason: String,
    pub start: String,
    pub duration: u32,
}

#[derive(uniffi::Record, Clone, Debug, Default, PartialEq)]
pub struct PacketStats {
    pub good: u32,
    pub late: u32,
    pub lost: u32,
    pub resync: u32,
}

/// Packet statistics of the last `window_seconds` (Mumble 1.6).
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct RollingStats {
    pub window_seconds: Option<u32>,
    pub from_client: Option<PacketStats>,
    pub from_server: Option<PacketStats>,
}

/// `None`: the server did not tell, usually because the user may not see it.
#[derive(uniffi::Record, Clone, Debug, Default, PartialEq)]
pub struct UserStatsInfo {
    pub session_id: u32,
    pub user_name: String,
    pub version: Option<String>,
    pub release: Option<String>,
    pub os: Option<String>,
    pub os_version: Option<String>,
    pub ip_address: Option<String>,
    /// The user's certificate first, then its issuers.
    pub certificates: Vec<CertificateInfo>,
    /// Issued by an authority the server trusts.
    pub strong_certificate: bool,
    pub opus_supported: Option<bool>,
    pub tcp_ping_avg_ms: Option<f32>,
    /// Standard deviation.
    pub tcp_ping_dev_ms: Option<f32>,
    pub udp_ping_avg_ms: Option<f32>,
    pub udp_ping_dev_ms: Option<f32>,
    pub tcp_packets: Option<u32>,
    pub udp_packets: Option<u32>,
    /// What the server received from the user.
    pub from_client: Option<PacketStats>,
    /// What the user received from the server.
    pub from_server: Option<PacketStats>,
    pub rolling: Option<RollingStats>,
    pub bandwidth_kbps: Option<f32>,
    pub online_seconds: Option<u32>,
    pub idle_seconds: Option<u32>,
}

/// Why a connection attempt or an established connection failed.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionErrorKind {
    /// Host name could not be resolved or no endpoint was reachable.
    Unreachable,
    /// TCP/TLS handshake failed or timed out.
    Tls,
    /// The server did not finish authentication/synchronization in time.
    HandshakeTimeout,
    /// The server rejected the connection (see message for the reason).
    Rejected,
    /// Reading from or writing to the socket failed or stalled.
    Io,
    /// The proxy could not be reached or refused the connection.
    Proxy,
}

#[uniffi::export(callback_interface)]
pub trait MumbleEventHandler: Send + Sync {
    fn on_server_identity_challenge(&self, challenge: ServerIdentityChallenge);
    fn on_channel_acl_received(&self, acl: ChannelAcl);
    fn on_connection_status_changed(&self, status: ConnectionStatus);
    fn on_channels_updated(&self, channels: Vec<ChannelInfo>);
    fn on_users_updated(&self, users: Vec<UserInfo>);
    fn on_user_talking_changed(
        &self,
        session_id: u32,
        is_talking: bool,
        talking_state: TalkingState,
    );
    fn on_chat_message(&self, message: ChatMessage);
    fn on_ping_updated(&self, tcp_ms: f32, udp_ms: f32, using_udp_tunnel: bool);
    fn on_server_connection_info_updated(&self, info: ServerConnectionInfo);
    fn on_registered_users_updated(&self, users: Vec<RegisteredUser>);
    fn on_ban_list_updated(&self, bans: Vec<BanEntryInfo>);
    fn on_user_stats_received(&self, stats: UserStatsInfo);
    /// A connection attempt or session ended abnormally.
    fn on_connection_error(&self, kind: ConnectionErrorKind, message: String);
    /// A control command could not be queued for sending (queue full or no connection).
    fn on_command_failed(&self, command: String, reason: String);
    /// Avatar bytes of `session_id` arrived or were dropped; read them with
    /// `MumbleClient::user_texture`.
    fn on_user_texture_changed(&self, session_id: u32);
    /// The comment of `session_id` arrived or was dropped; read it with
    /// `MumbleClient::user_comment`.
    fn on_user_comment_changed(&self, session_id: u32);
    /// The description of `channel_id` arrived or was dropped; read it with
    /// `MumbleClient::channel_description`.
    fn on_channel_description_changed(&self, channel_id: u32);
    /// The local capture gate opened (`true`) or closed (`false`): the
    /// microphone started or stopped transmitting (or, with no connection,
    /// would have). Called on the audio worker thread on every edge only,
    /// including a final `false` when audio deactivates mid-transmission;
    /// independent of the connection, so local loopback previews see it too.
    fn on_local_transmission_changed(&self, transmitting: bool);
    /// Something happened on the server that may be worth telling the user.
    fn on_server_event(&self, event: ServerEvent);
    /// A request that returned an operation id was answered.
    fn on_operation_finished(&self, result: OperationResult);
    /// The actions the server offers in its menus changed.
    fn on_context_actions_updated(&self, actions: Vec<ContextActionInfo>);
    /// Registered users asked for with `query_users`. Unknown ones are left
    /// out; without the permission to edit any channel there is no answer.
    fn on_users_resolved(&self, users: Vec<ResolvedUser>);
    /// A recording is complete, or ended early (`error`). Called on the
    /// recorder thread.
    fn on_recording_finished(&self, result: RecordingResult);
}

/// Gets what other people say, for captions.
#[uniffi::export(callback_interface)]
pub trait SpeechListener: Send + Sync {
    /// 48 kHz mono, about 100 ms at a time, as loud as the user hears it.
    /// `ended`: the person stopped talking. Called on the audio worker
    /// thread; must return at once.
    fn on_speech(&self, session_id: u32, samples: Vec<i16>, ended: bool);
}

/// Forwards events only while `generation` still equals the generation this
/// connection was created with, so tasks of a replaced or closed connection can
/// never update the UI for a newer session.
pub(crate) struct GatedHandler {
    pub inner: std::sync::Arc<dyn MumbleEventHandler>,
    pub current: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub mine: u64,
}

impl GatedHandler {
    fn live(&self) -> bool {
        self.current.load(std::sync::atomic::Ordering::SeqCst) == self.mine
    }
}

impl MumbleEventHandler for GatedHandler {
    fn on_server_identity_challenge(&self, c: ServerIdentityChallenge) {
        if self.live() {
            self.inner.on_server_identity_challenge(c)
        }
    }
    fn on_channel_acl_received(&self, a: ChannelAcl) {
        if self.live() {
            self.inner.on_channel_acl_received(a)
        }
    }
    fn on_connection_status_changed(&self, s: ConnectionStatus) {
        if self.live() {
            self.inner.on_connection_status_changed(s)
        }
    }
    fn on_channels_updated(&self, c: Vec<ChannelInfo>) {
        if self.live() {
            self.inner.on_channels_updated(c)
        }
    }
    fn on_users_updated(&self, u: Vec<UserInfo>) {
        if self.live() {
            self.inner.on_users_updated(u)
        }
    }
    fn on_user_talking_changed(&self, s: u32, t: bool, st: TalkingState) {
        if self.live() {
            self.inner.on_user_talking_changed(s, t, st)
        }
    }
    fn on_chat_message(&self, m: ChatMessage) {
        if self.live() {
            self.inner.on_chat_message(m)
        }
    }
    fn on_ping_updated(&self, t: f32, u: f32, tun: bool) {
        if self.live() {
            self.inner.on_ping_updated(t, u, tun)
        }
    }
    fn on_server_connection_info_updated(&self, i: ServerConnectionInfo) {
        if self.live() {
            self.inner.on_server_connection_info_updated(i)
        }
    }
    fn on_registered_users_updated(&self, u: Vec<RegisteredUser>) {
        if self.live() {
            self.inner.on_registered_users_updated(u)
        }
    }
    fn on_ban_list_updated(&self, b: Vec<BanEntryInfo>) {
        if self.live() {
            self.inner.on_ban_list_updated(b)
        }
    }
    fn on_user_stats_received(&self, s: UserStatsInfo) {
        if self.live() {
            self.inner.on_user_stats_received(s)
        }
    }
    fn on_connection_error(&self, k: ConnectionErrorKind, m: String) {
        if self.live() {
            self.inner.on_connection_error(k, m)
        }
    }
    fn on_command_failed(&self, c: String, r: String) {
        if self.live() {
            self.inner.on_command_failed(c, r)
        }
    }
    fn on_user_texture_changed(&self, session_id: u32) {
        if self.live() {
            self.inner.on_user_texture_changed(session_id)
        }
    }
    fn on_user_comment_changed(&self, session_id: u32) {
        if self.live() {
            self.inner.on_user_comment_changed(session_id)
        }
    }
    fn on_channel_description_changed(&self, channel_id: u32) {
        if self.live() {
            self.inner.on_channel_description_changed(channel_id)
        }
    }
    fn on_local_transmission_changed(&self, transmitting: bool) {
        if self.live() {
            self.inner.on_local_transmission_changed(transmitting)
        }
    }
    fn on_server_event(&self, event: ServerEvent) {
        if self.live() {
            self.inner.on_server_event(event)
        }
    }
    fn on_operation_finished(&self, result: OperationResult) {
        if self.live() {
            self.inner.on_operation_finished(result)
        }
    }
    fn on_context_actions_updated(&self, actions: Vec<ContextActionInfo>) {
        if self.live() {
            self.inner.on_context_actions_updated(actions)
        }
    }
    fn on_users_resolved(&self, users: Vec<ResolvedUser>) {
        if self.live() {
            self.inner.on_users_resolved(users)
        }
    }
    fn on_recording_finished(&self, result: RecordingResult) {
        if self.live() {
            self.inner.on_recording_finished(result)
        }
    }
}

#[derive(uniffi::Record, Clone, Debug, Default)]
pub struct AudioMetrics {
    pub mic_db: f32,
    pub mic_frames_processed: u64,
    pub transmitting: bool,
    pub mic_samples: Vec<f32>,
    pub speaker_samples: Vec<f32>,
    pub capture_overruns: u64,
    pub playback_underruns: u64,
}

/// Outgoing voice settings in effect. They differ from the requested ones
/// when the server limits bandwidth.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct AudioQuality {
    pub bitrate: u32,
    pub packet_ms: u32,
    pub requested_bitrate: u32,
    pub requested_packet_ms: u32,
    /// False: even the smallest stream exceeds the server's limit, so the
    /// server will drop part of the voice.
    pub within_server_limit: bool,
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Default)]
    struct Count(AtomicUsize);
    impl MumbleEventHandler for Count {
        fn on_server_event(&self, _: crate::ServerEvent) {}
        fn on_operation_finished(&self, _: crate::OperationResult) {}
        fn on_context_actions_updated(&self, _: Vec<crate::ContextActionInfo>) {}
        fn on_users_resolved(&self, _: Vec<crate::ResolvedUser>) {}
        fn on_recording_finished(&self, _: crate::RecordingResult) {}
        fn on_server_identity_challenge(&self, _: ServerIdentityChallenge) {}
        fn on_channel_acl_received(&self, _: ChannelAcl) {}
        fn on_connection_status_changed(&self, _: ConnectionStatus) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn on_channels_updated(&self, _: Vec<ChannelInfo>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn on_users_updated(&self, _: Vec<UserInfo>) {}
        fn on_user_talking_changed(&self, _: u32, _: bool, _: TalkingState) {}
        fn on_chat_message(&self, _: ChatMessage) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn on_ping_updated(&self, _: f32, _: f32, _: bool) {}
        fn on_server_connection_info_updated(&self, _: ServerConnectionInfo) {}
        fn on_registered_users_updated(&self, _: Vec<RegisteredUser>) {}
        fn on_ban_list_updated(&self, _: Vec<BanEntryInfo>) {}
        fn on_user_stats_received(&self, _: UserStatsInfo) {}
        fn on_connection_error(&self, _: ConnectionErrorKind, _: String) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn on_command_failed(&self, _: String, _: String) {}
        fn on_user_texture_changed(&self, _: u32) {}
        fn on_user_comment_changed(&self, _: u32) {}
        fn on_channel_description_changed(&self, _: u32) {}
        fn on_local_transmission_changed(&self, _: bool) {}
    }

    #[test]
    fn events_of_a_replaced_connection_are_dropped() {
        let inner = Arc::new(Count::default());
        let current = Arc::new(AtomicU64::new(1));
        let old = GatedHandler {
            inner: inner.clone(),
            current: current.clone(),
            mine: 1,
        };
        old.on_connection_status_changed(ConnectionStatus::Connected);
        assert_eq!(inner.0.load(Ordering::SeqCst), 1);
        current.store(2, Ordering::SeqCst); // a newer connect()/disconnect() happened
        old.on_connection_status_changed(ConnectionStatus::Disconnected);
        old.on_channels_updated(vec![]);
        old.on_connection_error(ConnectionErrorKind::Io, "late".into());
        assert_eq!(
            inner.0.load(Ordering::SeqCst),
            1,
            "stale session must not reach the UI"
        );
        let new = GatedHandler {
            inner: inner.clone(),
            current,
            mine: 2,
        };
        new.on_channels_updated(vec![]);
        assert_eq!(inner.0.load(Ordering::SeqCst), 2);
    }
}
