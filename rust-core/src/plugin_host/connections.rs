//! Live Mumble connections as seen by the plugin host.
//!
//! [`HostConnection`] is the **only** way plugin-host code touches a live
//! connection. `client.rs` implements it for `MumbleClient`'s per-connection
//! state (a later stage); tests use [`crate::plugin_host::testing::FakeConnection`].
//! Implementations must never block on the network or on a tokio runtime: all
//! `send_*`/`request_*` methods enqueue and return.
//!
//! [`ConnectionRegistry`] hands out `mumble_connection_t` ids: they start at 0,
//! are never reused (one per `MumbleClient::connect`, tagged with that
//! client's generation counter) and are retired on teardown. The registry holds
//! only `Weak` references so a dropped client can never be kept alive by a
//! plugin.

use super::ids::PluginId;
use super::HostError;
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Weak};

/// A `mumble_connection_t`. Never reused within a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnId(pub i32);

impl ConnId {
    /// Sentinel used over the ABI for "no connection".
    pub const NONE: i32 = -1;

    pub const fn raw(self) -> i32 {
        self.0
    }
}

impl fmt::Display for ConnId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "conn{}", self.0)
    }
}

/// State of a blob (comment, description) that Murmur may send only as a hash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BlobState<T> {
    /// No blob is set.
    #[default]
    Absent,
    /// The server announced a blob (hash) that has not been fetched yet; the
    /// Mumble API reports `MUMBLE_EC_UNSYNCHRONIZED_BLOB`.
    Unsynchronized,
    /// The blob content is known.
    Known(T),
}

impl<T> BlobState<T> {
    /// The content if known.
    pub fn known(&self) -> Option<&T> {
        match self {
            BlobState::Known(v) => Some(v),
            _ => None,
        }
    }
}

/// One user as of a [`ConnSnapshot`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapUser {
    /// Session id (`mumble_userid_t`).
    pub session: u32,
    pub name: String,
    pub channel_id: i32,
    /// Certificate hash (SHA-1 hex) as reported by the server; empty if none.
    pub cert_hash: String,
    /// Registered user id, if registered.
    pub user_id: Option<u32>,
    pub comment: BlobState<Arc<str>>,
    pub is_muted: bool,
    pub is_deafened: bool,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub suppressed: bool,
    pub priority: bool,
    pub recording: bool,
    /// `MUMBLE_TS_*` value.
    pub talking: i32,
    /// Whether the user has an avatar texture (content or hash).
    pub texture_known: bool,
    /// SHA-1 of the avatar texture as lower-case hex, when announced.
    pub texture_hash: Option<String>,
    /// SHA-1 of the comment as lower-case hex, when announced as a hash.
    pub comment_hash: Option<String>,
    /// Channels the user listens to (Mumble 1.4 channel listeners).
    pub listening: Vec<i32>,
}

/// One channel as of a [`ConnSnapshot`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapChannel {
    pub id: i32,
    /// Parent channel id; `None` for the root channel (id 0).
    pub parent: Option<i32>,
    pub name: String,
    pub description: BlobState<Arc<str>>,
    pub position: i32,
    pub temporary: bool,
    pub links: Vec<i32>,
    /// Maximum users (0 = unlimited).
    pub max_users: u32,
    /// Our `ChanACL` permission bits in this channel, once queried.
    pub permissions: Option<u32>,
    /// Entering requires a password/token (`ChannelState.is_enter_restricted`).
    pub enter_restricted: bool,
    /// We may enter despite the restriction (`ChannelState.can_enter`).
    pub can_enter: bool,
    /// SHA-1 of the description as lower-case hex, when announced as a hash.
    pub description_hash: Option<String>,
}

/// Immutable, cheap-to-share view of one connection. Producers replace the
/// whole `Arc` on change; readers never lock.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnSnapshot {
    /// `ServerSync` received (Mumble's "synchronized").
    pub synchronized: bool,
    /// Our own session id once known.
    pub local_session: Option<u32>,
    /// All users including ourselves, sorted by session. Entries are shared
    /// between snapshots, so a one-user patch does not copy the others.
    pub users: Vec<Arc<SnapUser>>,
    /// All channels including the root (shared like `users`).
    pub channels: Vec<Arc<SnapChannel>>,
    /// SHA-1 of the server certificate as lower-case hex (`getServerHash`).
    pub server_cert_sha1_hex: Option<String>,
    /// Server version `(major, minor, patch)` once known.
    pub server_version: Option<(u32, u32, u32)>,
    /// Window title (server label).
    pub title: String,
    pub host: String,
    pub port: u16,
    /// `ServerConfig.message_length` (0 = unknown / server default).
    pub max_message_length: u32,
    /// `ServerConfig.image_message_length` (0 = unknown / server default).
    pub max_image_length: u32,
    /// `ServerConfig.allow_html`; `None` until `ServerConfig` arrived
    /// (Murmur's default is `true`).
    pub allow_html: Option<bool>,
    /// Welcome text from `ServerSync`/`ServerConfig`.
    pub welcome_text: String,
    /// Maximum voice bandwidth in bit/s from `ServerSync` (0 = unknown).
    pub max_bandwidth: u32,
}

impl ConnSnapshot {
    pub fn user(&self, session: u32) -> Option<&SnapUser> {
        self.users
            .iter()
            .find(|u| u.session == session)
            .map(Arc::as_ref)
    }

    pub fn channel(&self, id: i32) -> Option<&SnapChannel> {
        self.channels.iter().find(|c| c.id == id).map(Arc::as_ref)
    }

    /// Exact, case-sensitive lookup (Mumble semantics).
    pub fn user_by_name(&self, name: &str) -> Option<&SnapUser> {
        self.users.iter().find(|u| u.name == name).map(Arc::as_ref)
    }

    /// Exact, case-sensitive lookup (Mumble semantics).
    pub fn channel_by_name(&self, name: &str) -> Option<&SnapChannel> {
        self.channels
            .iter()
            .find(|c| c.name == name)
            .map(Arc::as_ref)
    }

    pub fn users_in_channel(&self, channel: i32) -> impl Iterator<Item = &SnapUser> {
        self.users
            .iter()
            .map(Arc::as_ref)
            .filter(move |u| u.channel_id == channel)
    }

    /// True when the server is at least `major.minor` (unknown → false).
    pub fn server_at_least(&self, major: u32, minor: u32) -> bool {
        self.server_version
            .is_some_and(|(ma, mi, _)| (ma, mi) >= (major, minor))
    }
}

/// Recipients of a text message (Mumble `TextMessage` fields).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextTarget {
    pub channels: Vec<i32>,
    /// Channels whose whole subtree receives the message.
    pub trees: Vec<i32>,
    pub users: Vec<u32>,
}

/// One whisper/shout target entry (Mumble `VoiceTarget.Target`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WhisperTargetSpec {
    Users(Vec<u32>),
    Channel {
        id: i32,
        links: bool,
        children: bool,
        group: Option<String>,
    },
}

/// Server-side actions a plugin may request (permission-checked by Murmur).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerAction {
    Move {
        session: u32,
        channel: i32,
    },
    Mute {
        session: u32,
        muted: bool,
    },
    Deafen {
        session: u32,
        deafened: bool,
    },
    Kick {
        session: u32,
        reason: String,
    },
    Ban {
        session: u32,
        reason: String,
    },
    PrioritySpeaker {
        session: u32,
        enabled: bool,
    },
    Join {
        channel: i32,
        password: Option<String>,
    },
    Listen {
        channels: Vec<i32>,
    },
    Unlisten {
        channels: Vec<i32>,
    },
    SetComment {
        html: String,
    },
    /// PNG bytes; empty clears the avatar.
    SetAvatar {
        png: Vec<u8>,
    },
    /// `target_id` 1..=30 as in `VoiceTarget.id`.
    SetWhisperTarget {
        target_id: u32,
        targets: Vec<WhisperTargetSpec>,
    },
    QueryUsers {
        ids: Vec<u32>,
        names: Vec<String>,
    },
}

/// The host's handle on one live connection. Every method must be
/// non-blocking and callable from any thread.
pub trait HostConnection: Send + Sync {
    /// Current state. Must be cheap (clone of an `Arc`).
    fn snapshot(&self) -> Arc<ConnSnapshot>;

    /// Send a `PluginDataTransmission` (limits are enforced by callers).
    fn send_plugin_data(
        &self,
        receivers: &[u32],
        data: &[u8],
        data_id: &str,
    ) -> Result<(), HostError>;

    /// Send a `TextMessage`.
    fn send_text_message(&self, target: &TextTarget, html: &str) -> Result<(), HostError>;

    /// Move a user; `password` is sent as an access token first (Mumble semantics).
    fn request_user_move(
        &self,
        session: u32,
        channel: i32,
        password: Option<&str>,
    ) -> Result<(), HostError>;

    fn set_self_mute(&self, muted: bool) -> Result<(), HostError>;

    fn set_self_deaf(&self, deafened: bool) -> Result<(), HostError>;

    fn set_comment(&self, html: String) -> Result<(), HostError>;

    /// Ask the server for unsynchronized comments (by session) and channel
    /// descriptions, once each, as Mumble does when a plugin reads one.
    fn request_blobs(&self, _sessions: &[u32], _channels: &[u32]) {}

    /// Enqueue a server action on behalf of `plugin` (for UI attribution).
    /// `Err` means it was not sent (nothing will be reported). On `Ok` the
    /// connection must later post exactly one
    /// [`HostEvent::ServerActionResult`](super::events::HostEvent::ServerActionResult)
    /// with the same `plugin` and `request`: `SWIMBLE_OK` when Murmur accepted
    /// it (for fire-and-forget messages: when sent and no `PermissionDenied`
    /// arrived for it), `SWIMBLE_DENIED` for `PermissionDenied`, and for
    /// `QueryUsers` the `QueryUsers` reply as JSON.
    fn perform_server_action(
        &self,
        plugin: PluginId,
        request: u64,
        action: ServerAction,
    ) -> Result<(), HostError>;

    /// Replace the access tokens and resend `Authenticate.tokens`.
    fn set_tokens(&self, tokens: Vec<String>) -> Result<(), HostError>;

    /// Send `UserState.plugin_context`/`plugin_identity` for the local user.
    /// Called by the positional worker only when either value changed; an
    /// empty context/identity clears it. Non-blocking.
    fn set_plugin_context(&self, context: Vec<u8>, identity: String) -> Result<(), HostError>;
}

struct Entry {
    conn: Weak<dyn HostConnection>,
    generation: u64,
}

/// Registry of live connections. Thread-safe; ids start at 0.
pub struct ConnectionRegistry {
    next: AtomicI32,
    entries: RwLock<BTreeMap<ConnId, Entry>>,
    focused: AtomicI32,
}

impl Default for ConnectionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self {
            next: AtomicI32::new(0),
            entries: RwLock::new(BTreeMap::new()),
            focused: AtomicI32::new(ConnId::NONE),
        }
    }

    /// Register a new connection for client generation `generation`.
    pub fn register(&self, conn: &Arc<dyn HostConnection>, generation: u64) -> ConnId {
        let id = ConnId(self.next.fetch_add(1, Ordering::Relaxed));
        self.entries.write().insert(
            id,
            Entry {
                conn: Arc::downgrade(conn),
                generation,
            },
        );
        id
    }

    /// Forget a connection. Clears focus if it pointed there. Idempotent.
    pub fn retire(&self, id: ConnId) {
        self.entries.write().remove(&id);
        let _ =
            self.focused
                .compare_exchange(id.0, ConnId::NONE, Ordering::AcqRel, Ordering::Acquire);
    }

    /// The live connection for `id`, if registered and not dropped.
    pub fn get(&self, id: ConnId) -> Option<Arc<dyn HostConnection>> {
        self.entries.read().get(&id).and_then(|e| e.conn.upgrade())
    }

    /// Client generation recorded at registration.
    pub fn generation(&self, id: ConnId) -> Option<u64> {
        self.entries.read().get(&id).map(|e| e.generation)
    }

    /// Registered ids whose connection is still alive, ascending (= registration order).
    pub fn list(&self) -> Vec<ConnId> {
        self.entries
            .read()
            .iter()
            .filter(|(_, e)| e.conn.strong_count() > 0)
            .map(|(id, _)| *id)
            .collect()
    }

    /// `(id, synchronized)` for every live connection, in registration order.
    /// This is the input of the binding state machine.
    pub fn sync_states(&self) -> Vec<(ConnId, bool)> {
        self.entries
            .read()
            .iter()
            .filter_map(|(id, e)| e.conn.upgrade().map(|c| (*id, c.snapshot().synchronized)))
            .collect()
    }

    /// The connection of the focused window, if it is registered.
    pub fn focused(&self) -> Option<ConnId> {
        match self.focused.load(Ordering::Acquire) {
            ConnId::NONE => None,
            raw => Some(ConnId(raw)),
        }
    }

    /// Record the focused window's connection (`None` = no server window focused).
    /// Returns the previous value.
    pub fn set_focused(&self, id: Option<ConnId>) -> Option<ConnId> {
        let raw = id.map_or(ConnId::NONE, |c| c.0);
        match self.focused.swap(raw, Ordering::AcqRel) {
            ConnId::NONE => None,
            prev => Some(ConnId(prev)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::testing::FakeConnection;

    fn fake(synced: bool) -> Arc<dyn HostConnection> {
        let f = FakeConnection::new();
        f.update(|s| s.synchronized = synced);
        f
    }

    #[test]
    fn ids_start_at_zero_and_are_never_reused() {
        let reg = ConnectionRegistry::new();
        let a = fake(false);
        let b = fake(false);
        assert_eq!(reg.register(&a, 1), ConnId(0));
        assert_eq!(reg.register(&b, 1), ConnId(1));
        reg.retire(ConnId(0));
        let c = fake(false);
        assert_eq!(reg.register(&c, 2), ConnId(2));
        assert!(reg.get(ConnId(0)).is_none());
        assert_eq!(reg.list(), vec![ConnId(1), ConnId(2)]);
        assert_eq!(reg.generation(ConnId(2)), Some(2));
    }

    #[test]
    fn dropped_connection_disappears() {
        let reg = ConnectionRegistry::new();
        let a = fake(true);
        let id = reg.register(&a, 0);
        assert!(reg.get(id).is_some());
        drop(a);
        assert!(reg.get(id).is_none());
        assert!(reg.list().is_empty());
    }

    #[test]
    fn focus_tracking_and_retire_clears_focus() {
        let reg = ConnectionRegistry::new();
        let a = fake(true);
        let b = fake(false);
        let ia = reg.register(&a, 0);
        let ib = reg.register(&b, 0);
        assert_eq!(reg.focused(), None);
        assert_eq!(reg.set_focused(Some(ia)), None);
        assert_eq!(reg.set_focused(Some(ib)), Some(ia));
        assert_eq!(reg.sync_states(), vec![(ia, true), (ib, false)]);
        reg.retire(ia);
        assert_eq!(reg.focused(), Some(ib));
        reg.retire(ib);
        assert_eq!(reg.focused(), None);
    }

    #[test]
    fn snapshot_lookups_are_exact() {
        let snap = ConnSnapshot {
            users: vec![Arc::new(SnapUser {
                session: 3,
                name: "Alice".into(),
                channel_id: 1,
                ..Default::default()
            })],
            channels: vec![Arc::new(SnapChannel {
                id: 1,
                parent: Some(0),
                name: "Lobby".into(),
                ..Default::default()
            })],
            server_version: Some((1, 5, 0)),
            ..Default::default()
        };
        assert!(snap.user_by_name("alice").is_none());
        assert_eq!(snap.user_by_name("Alice").map(|u| u.session), Some(3));
        assert_eq!(snap.channel_by_name("Lobby").map(|c| c.id), Some(1));
        assert_eq!(snap.users_in_channel(1).count(), 1);
        assert!(snap.server_at_least(1, 4));
        assert!(!snap.server_at_least(1, 6));
    }
}
