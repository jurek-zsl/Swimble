use crate::plugin_host::connections::{BlobState, ConnSnapshot, SnapChannel, SnapUser};
use crate::proto;
use crate::{
    BanEntryInfo, ChannelInfo, ConnectionStatus, RegisteredUser, ServerConnectionInfo,
    TalkingState, UserInfo, UserStatsInfo,
};
use std::collections::HashMap;
use std::sync::Arc;

/// One server blob: a user comment, avatar or channel description. Murmur
/// sends large ones only as a SHA-1 hash until the client asks for them with
/// `RequestBlob`; like Mumble, Swimble only asks for blobs that are shown
/// (`MumbleClient::user_comment`, `user_texture`, `channel_description`),
/// so content is held only for those.
#[derive(Debug, PartialEq, Eq)]
pub struct Blob<T: ?Sized> {
    /// Announced hash (lower-case hex); `None` when there is no blob.
    pub hash: Option<String>,
    /// The content matching `hash`, once received.
    pub content: Option<Arc<T>>,
    /// When a `RequestBlob` for the current hash was last sent. A request may
    /// be repeated after [`BLOB_REQUEST_RETRY`] (the send failed, e.g. a full
    /// command queue, or the server never answered).
    pub requested: Option<std::time::Instant>,
}

/// How long a sent `RequestBlob` blocks asking again for the same blob.
pub const BLOB_REQUEST_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

impl<T: ?Sized> Clone for Blob<T> {
    fn clone(&self) -> Self {
        Self {
            hash: self.hash.clone(),
            content: self.content.clone(),
            requested: self.requested,
        }
    }
}

impl<T: ?Sized> Default for Blob<T> {
    fn default() -> Self {
        Self {
            hash: None,
            content: None,
            requested: None,
        }
    }
}

/// What a state message changed about one [`Blob`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlobUpdate {
    /// The blob itself (its hash) changed or was removed.
    pub changed: bool,
    /// Content arrived (inline or as a `RequestBlob` reply) or was dropped.
    pub content_changed: bool,
}

impl<T: ?Sized + AsRef<[u8]>> Blob<T> {
    /// Announced but its content not received yet
    /// (`MUMBLE_EC_UNSYNCHRONIZED_BLOB` for plugins).
    pub fn unsynchronized(&self) -> bool {
        self.hash.is_some() && self.content.is_none()
    }

    /// Mark the content as requested; `false` when there is nothing to
    /// request (no blob, content known, or requested in the last
    /// [`BLOB_REQUEST_RETRY`]).
    pub fn begin_request(&mut self) -> bool {
        let now = std::time::Instant::now();
        let pending = self
            .requested
            .is_some_and(|at| now.duration_since(at) < BLOB_REQUEST_RETRY);
        if self.hash.is_none() || self.content.is_some() || pending {
            return false;
        }
        self.requested = Some(now);
        true
    }

    /// Apply a state message's hash and/or inline content (empty = removed).
    fn apply(&mut self, new_hash: Option<&[u8]>, new_content: Option<Arc<T>>) -> BlobUpdate {
        let old_hash = self.hash.clone();
        if let Some(hash) = new_hash {
            self.hash = (!hash.is_empty()).then(|| hex_lower(hash));
        }
        if let Some(content) = &new_content {
            let bytes = (**content).as_ref();
            if bytes.is_empty() {
                self.hash = None;
            } else if new_hash.is_none() {
                // Murmur's blob hash is the SHA-1 of the content.
                use sha1::Digest;
                self.hash = Some(hex_lower(&sha1::Sha1::digest(bytes)));
            }
        }
        let mut update = BlobUpdate::default();
        if self.hash != old_hash {
            update.changed = true;
            self.requested = None;
            if self.content.take().is_some() {
                update.content_changed = true;
            }
        }
        if let Some(content) = new_content {
            self.requested = None;
            let bytes = (*content).as_ref();
            let same = self.content.as_deref().is_some_and(|c| c.as_ref() == bytes);
            if !bytes.is_empty() && !same {
                self.content = Some(content);
                update.content_changed = true;
            }
        }
        update
    }

    /// Drop the content but keep the hash, so it can be requested again.
    fn forget_content(&mut self) {
        self.content = None;
        self.requested = None;
    }

    /// Content state for the plugin API.
    fn state(&self) -> BlobState<Arc<T>> {
        match (&self.hash, &self.content) {
            (_, Some(c)) => BlobState::Known(Arc::clone(c)),
            (Some(_), None) => BlobState::Unsynchronized,
            (None, None) => BlobState::Absent,
        }
    }
}

/// Blob bookkeeping for one user.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserBlobs {
    pub comment: Blob<str>,
    pub texture: Blob<[u8]>,
}

/// What [`ClientState::update_user`] changed about a user's blobs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserBlobUpdate {
    pub comment: BlobUpdate,
    pub texture: BlobUpdate,
}

/// Blob bookkeeping for one channel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelBlobs {
    pub description: Blob<str>,
}

/// Lower-case hex of `bytes`.
pub fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// `(major, minor, patch)` from a Mumble `Version` message: `version_v2`
/// (16 bits each, 1.5+) wins over `version_v1` (8 bits each).
pub fn version_triple(v1: Option<u32>, v2: Option<u64>) -> Option<(u32, u32, u32)> {
    if let Some(v2) = v2.filter(|v| *v != 0) {
        return Some((
            ((v2 >> 48) & 0xFFFF) as u32,
            ((v2 >> 32) & 0xFFFF) as u32,
            ((v2 >> 16) & 0xFFFF) as u32,
        ));
    }
    v1.filter(|v| *v != 0)
        .map(|v| ((v >> 16) & 0xFFFF, (v >> 8) & 0xFF, v & 0xFF))
}

/// `MUMBLE_TS_*` value of a talking state.
pub fn talking_to_mumble(state: TalkingState) -> i32 {
    match state {
        TalkingState::Passive => 0,
        TalkingState::Talking => 1,
        TalkingState::Whisper => 2,
        TalkingState::Shout => 3,
    }
}

#[derive(Clone, Debug)]
pub struct ClientState {
    pub my_session: Option<u32>,
    /// What SuperUser may do, in every channel; `None` for everybody else.
    pub superuser_permissions: Option<u32>,
    pub channels: HashMap<u32, ChannelInfo>,
    pub users: HashMap<u32, UserInfo>,
    pub connection_status: ConnectionStatus,
    pub user_volumes: HashMap<u32, f32>,
    /// Certificates of those whose whispers are played (`None`: everyone's).
    /// A setting: it outlives the connection.
    pub whisperers: Option<std::collections::HashSet<String>>,
    pub server_info: ServerConnectionInfo,
    pub registered_users: Vec<RegisteredUser>,
    pub ban_list: Vec<BanEntryInfo>,
    pub user_stats: HashMap<u32, UserStatsInfo>,
    pub is_synced: bool,
    pub disconnect_reason: String,
    pub reconnect_allowed: bool,
    /// `Reject.type` of a refused login.
    pub reject_type: Option<u32>,
    /// SHA-1 of the server's leaf certificate, lower-case hex (`getServerHash`).
    pub server_cert_sha1_hex: Option<String>,
    /// Numeric server version once the server's `Version` arrived.
    pub server_version_num: Option<(u32, u32, u32)>,
    /// The access rules the server sent last.
    pub last_acl: Option<crate::ChannelAcl>,
    /// `ServerConfig.message_length` (0 = unknown).
    pub max_message_length: u32,
    /// `ServerConfig.image_message_length` (0 = unknown).
    pub max_image_length: u32,
    /// `ServerConfig.allow_html` (`None` until received).
    pub allow_html: Option<bool>,
    /// Maximum voice bandwidth in bit/s (0 = unknown).
    pub max_bandwidth_bps: u32,
    /// Comment/avatar blob flags per session.
    pub user_blobs: HashMap<u32, UserBlobs>,
    /// Description blob flags per channel.
    pub channel_blobs: HashMap<u32, ChannelBlobs>,
    /// Menu actions offered by the server.
    pub context_actions: Vec<crate::ContextActionInfo>,
    /// Certificate chain of the connected server (DER, leaf first).
    pub server_certificates: Vec<Vec<u8>>,
}

/// Limits on what one server can make the client hold. They are far above
/// what real servers use (Murmur's own channel limit defaults to 1000).
pub const MAX_USERS: usize = 16_384;
pub const MAX_CHANNELS: usize = 16_384;
pub const MAX_CONTEXT_ACTIONS: usize = 256;
/// Total size of the comments, avatars and descriptions kept in memory.
pub const BLOB_BUDGET: usize = 64 * 1024 * 1024;

/// `text` cut to at most `max` characters.
fn clipped(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

impl Default for ClientState {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientState {
    pub fn new() -> Self {
        Self {
            my_session: None,
            superuser_permissions: None,
            channels: HashMap::new(),
            users: HashMap::new(),
            connection_status: ConnectionStatus::Disconnected,
            user_volumes: HashMap::new(),
            whisperers: None,
            server_info: ServerConnectionInfo {
                server_version: "Unknown".into(),
                server_os: "Unknown".into(),
                server_os_version: "".into(),
                welcome_text: "".into(),
                tls_cipher: "Unknown".into(),
                max_bandwidth_kbps: 64,
                max_users: 100,
                using_udp_tunnel: false,
                tcp_ping_ms: 0.0,
                udp_ping_ms: 0.0,
                good_packets: 0,
                late_packets: 0,
                lost_packets: 0,
                resync_packets: 0,
                local_good_packets: 0,
                local_late_packets: 0,
                local_lost_packets: 0,
                local_resync_packets: 0,
                udp_packets_sent: 0,
                tcp_packets_sent: 0,
                recording_allowed: true,
                max_message_length: 0,
                max_image_message_length: 0,
                allow_html: None,
                selective_bans: false,
            },
            context_actions: Vec::new(),
            server_certificates: Vec::new(),
            registered_users: Vec::new(),
            ban_list: Vec::new(),
            user_stats: HashMap::new(),
            is_synced: false,
            disconnect_reason: String::new(),
            reconnect_allowed: true,
            reject_type: None,
            server_cert_sha1_hex: None,
            server_version_num: None,
            last_acl: None,
            max_message_length: 0,
            max_image_length: 0,
            allow_html: None,
            max_bandwidth_bps: 0,
            user_blobs: HashMap::new(),
            channel_blobs: HashMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.my_session = None;
        self.superuser_permissions = None;
        self.channels.clear();
        self.users.clear();
        // Session IDs are only meaningful within one connection.
        self.user_volumes.clear();
        self.registered_users.clear();
        self.ban_list.clear();
        self.user_stats.clear();
        self.connection_status = ConnectionStatus::Disconnected;
        self.server_info = Self::new().server_info;
        self.is_synced = false;
        self.disconnect_reason.clear();
        self.reconnect_allowed = true;
        self.reject_type = None;
        self.server_cert_sha1_hex = None;
        self.server_version_num = None;
        self.last_acl = None;
        self.max_message_length = 0;
        self.max_image_length = 0;
        self.allow_html = None;
        self.max_bandwidth_bps = 0;
        self.user_blobs.clear();
        self.channel_blobs.clear();
        self.context_actions.clear();
        self.server_certificates.clear();
    }

    /// The limits outgoing text is checked against.
    pub fn text_limits(&self) -> crate::message_check::TextLimits {
        crate::message_check::TextLimits {
            text: self.max_message_length,
            image: self.max_image_length,
            allow_html: self.allow_html,
        }
    }

    /// Apply a `ContextActionModify`; whether the list changed.
    pub fn update_context_action(&mut self, msg: proto::ContextActionModify) -> bool {
        let before = self.context_actions.len();
        if msg.operation == Some(1) {
            self.context_actions.retain(|a| a.action != msg.action);
            return self.context_actions.len() != before;
        }
        let context = msg.context.unwrap_or(0);
        let action = crate::ContextActionInfo {
            title: clipped(msg.text.as_deref().unwrap_or(&msg.action), 256),
            action: msg.action,
            for_server: context & 1 != 0,
            for_channel: context & 2 != 0,
            for_user: context & 4 != 0,
        };
        if action.action.len() > 4096 || before >= MAX_CONTEXT_ACTIONS {
            return false;
        }
        if self.context_actions.contains(&action) {
            return false;
        }
        self.context_actions.push(action);
        true
    }

    /// Whether `ancestor` is `channel` or one of its parents.
    fn is_within(&self, channel: u32, ancestor: u32) -> bool {
        let mut current = Some(channel);
        // Bounded: a hostile server may have sent a loop before.
        for _ in 0..=self.channels.len() {
            match current {
                Some(id) if id == ancestor => return true,
                Some(id) => {
                    current = self
                        .channels
                        .get(&id)
                        .and_then(|c| c.parent_id)
                        .filter(|p| *p != id)
                }
                None => return false,
            }
        }
        true
    }

    /// Drop cached blob contents (they can be requested again) once they
    /// exceed the budget. The one that just arrived stays.
    fn trim_blobs(&mut self, budget: usize, keep_user: Option<u32>, keep_channel: Option<u32>) {
        fn size<T: ?Sized + AsRef<[u8]>>(b: &Blob<T>) -> usize {
            b.content.as_deref().map_or(0, |c| c.as_ref().len())
        }
        let mut total: usize = self
            .user_blobs
            .values()
            .map(|b| size(&b.comment) + size(&b.texture))
            .sum::<usize>()
            + self
                .channel_blobs
                .values()
                .map(|b| size(&b.description))
                .sum::<usize>();
        for (id, blobs) in self.user_blobs.iter_mut() {
            if total <= budget {
                return;
            }
            if keep_user != Some(*id) {
                total -= size(&blobs.comment) + size(&blobs.texture);
                blobs.comment.forget_content();
                blobs.texture.forget_content();
            }
        }
        for (id, blobs) in self.channel_blobs.iter_mut() {
            if total <= budget {
                return;
            }
            if keep_channel != Some(*id) {
                total -= size(&blobs.description);
                blobs.description.forget_content();
            }
        }
    }

    /// Apply the `ServerSync` that ends a login: who we are and what we may do.
    pub fn apply_sync(&mut self, sync: &proto::ServerSync) {
        self.my_session = sync.session;
        // Murmur never answers a `PermissionQuery` of SuperUser (user ID 0), who
        // may do the same in every channel. Everybody else asks per channel.
        let me = sync.session.and_then(|session| self.users.get(&session));
        self.superuser_permissions = me
            .filter(|user| user.user_id == Some(0))
            .and(sync.permissions)
            .map(|permissions| permissions as u32);
        if self.superuser_permissions.is_some() {
            for channel in self.channels.values_mut() {
                channel.permissions = self.superuser_permissions;
            }
        }
    }

    /// Apply a `ChannelState`; returns what changed about the description.
    pub fn update_channel(&mut self, state: proto::ChannelState) -> BlobUpdate {
        let Some(id) = state.channel_id else {
            return BlobUpdate::default();
        };
        if self.channels.len() >= MAX_CHANNELS && !self.channels.contains_key(&id) {
            return BlobUpdate::default();
        }
        // A channel cannot move below itself (Mumble ignores that as well).
        let parent = state
            .parent
            .filter(|p| *p != id && !(self.channels.contains_key(&id) && self.is_within(*p, id)));
        let old_links = self
            .channels
            .get(&id)
            .map(|c| c.links.clone())
            .unwrap_or_default();
        let entry = self.channels.entry(id).or_insert_with(|| ChannelInfo {
            id,
            parent_id: None,
            name: String::new(),
            description_hash: None,
            position: 0,
            is_temporary: false,
            is_enter_restricted: false,
            can_enter: true,
            permissions: self.superuser_permissions,
            links: Vec::new(),
            max_users: 0,
        });

        if let Some(max_users) = state.max_users {
            entry.max_users = max_users;
        }
        if !state.links.is_empty() {
            entry.links = state.links.clone();
        }
        entry.links.retain(|l| !state.links_remove.contains(l));
        for link in &state.links_add {
            if !entry.links.contains(link) {
                entry.links.push(*link);
            }
        }
        entry.links.retain(|l| *l != id);
        let new_links = entry.links.clone();
        if let Some(parent) = parent {
            entry.parent_id = Some(parent);
        }
        if let Some(name) = state.name {
            entry.name = name;
        }
        let blobs = self.channel_blobs.entry(id).or_default();
        let description = blobs.description.apply(
            state.description_hash.as_deref(),
            state.description.map(Arc::<str>::from),
        );
        entry.description_hash = blobs.description.hash.clone();
        if let Some(pos) = state.position {
            entry.position = pos;
        }
        if let Some(temp) = state.temporary {
            entry.is_temporary = temp;
        }
        if let Some(restricted) = state.is_enter_restricted {
            entry.is_enter_restricted = restricted;
        }
        if let Some(can) = state.can_enter {
            entry.can_enter = can;
            if !can {
                entry.is_enter_restricted = true;
            }
        }

        // Links are symmetric: keep the other end in step.
        for linked in old_links.iter().filter(|l| !new_links.contains(l)) {
            if let Some(other) = self.channels.get_mut(linked) {
                other.links.retain(|&channel| channel != id);
            }
        }
        for linked in new_links.iter().filter(|l| !old_links.contains(l)) {
            if let Some(other) = self.channels.get_mut(linked) {
                if !other.links.contains(&id) {
                    other.links.push(id);
                }
            }
        }
        if description.content_changed {
            self.trim_blobs(BLOB_BUDGET, None, Some(id));
        }
        description
    }

    pub fn remove_channel(&mut self, channel_id: u32) -> Option<ChannelInfo> {
        for channel in self.channels.values_mut() {
            channel.links.retain(|&id| id != channel_id);
        }
        self.channel_blobs.remove(&channel_id);
        self.channels.remove(&channel_id)
    }

    /// Apply a `UserState`; returns what changed about the comment and avatar.
    pub fn update_user(&mut self, state: proto::UserState) -> UserBlobUpdate {
        let Some(session) = state.session else {
            return UserBlobUpdate::default();
        };
        if self.users.len() >= MAX_USERS && !self.users.contains_key(&session) {
            return UserBlobUpdate::default();
        }
        let is_self = self.my_session == Some(session);
        let entry = self.users.entry(session).or_insert_with(|| UserInfo {
            session_id: session,
            channel_id: 0,
            name: String::new(),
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
            listening_channels: Vec::new(),
            listening_volumes: Vec::new(),
        });

        if let Some(cid) = state.channel_id {
            entry.channel_id = cid;
        }
        if let Some(name) = state.name {
            entry.name = name;
        }
        if let Some(mute) = state.mute {
            entry.is_muted = mute;
        }
        if let Some(suppress) = state.suppress {
            entry.is_suppressed = suppress;
        }
        if let Some(deaf) = state.deaf {
            entry.is_deafened = deaf;
        }
        if let Some(smute) = state.self_mute {
            entry.is_self_muted = smute;
        }
        if let Some(sdeaf) = state.self_deaf {
            entry.is_self_deafened = sdeaf;
        }
        if let Some(priority) = state.priority_speaker {
            entry.is_priority_speaker = priority;
        }
        if let Some(rec) = state.recording {
            entry.is_recording = rec;
        }
        let blobs = self.user_blobs.entry(session).or_default();
        let update = UserBlobUpdate {
            comment: blobs.comment.apply(
                state.comment_hash.as_deref(),
                state.comment.map(Arc::<str>::from),
            ),
            texture: blobs.texture.apply(
                state.texture_hash.as_deref(),
                state.texture.map(Arc::<[u8]>::from),
            ),
        };
        entry.comment_hash = blobs.comment.hash.clone();
        entry.texture_hash = blobs.texture.hash.clone();
        for id in &state.listening_channel_add {
            if !entry.listening_channels.contains(id) {
                entry.listening_channels.push(*id);
            }
        }
        entry
            .listening_channels
            .retain(|id| !state.listening_channel_remove.contains(id));
        // Only our own listeners' volumes concern us (as in Mumble).
        if is_self {
            for adjustment in &state.listening_volume_adjustment {
                let (Some(channel_id), Some(volume)) =
                    (adjustment.listening_channel, adjustment.volume_adjustment)
                else {
                    continue;
                };
                if !volume.is_finite() || volume < 0.0 {
                    continue;
                }
                entry
                    .listening_volumes
                    .retain(|v| v.channel_id != channel_id);
                if volume != 1.0 {
                    entry
                        .listening_volumes
                        .push(crate::ListenerVolume { channel_id, volume });
                }
            }
            let listening = &entry.listening_channels;
            entry
                .listening_volumes
                .retain(|v| listening.contains(&v.channel_id));
        }
        if let Some(uid) = state.user_id {
            entry.user_id = Some(uid);
        }
        if let Some(hash) = state.hash {
            entry.cert_hash = Some(hash);
        }
        if update.comment.content_changed || update.texture.content_changed {
            self.trim_blobs(BLOB_BUDGET, Some(session), None);
        }
        update
    }

    /// Cached avatar bytes of `session`, if they were received.
    pub fn user_texture(&self, session: u32) -> Option<Arc<[u8]>> {
        self.user_blobs
            .get(&session)
            .and_then(|b| b.texture.content.clone())
    }

    /// Cached comment of `session`, if it was received.
    pub fn user_comment(&self, session: u32) -> Option<Arc<str>> {
        self.user_blobs
            .get(&session)
            .and_then(|b| b.comment.content.clone())
    }

    /// Cached description of `channel`, if it was received.
    pub fn channel_description(&self, channel: u32) -> Option<Arc<str>> {
        self.channel_blobs
            .get(&channel)
            .and_then(|b| b.description.content.clone())
    }

    pub fn remove_user(&mut self, session: u32) -> Option<UserInfo> {
        self.user_blobs.remove(&session);
        // The server reuses session numbers: nothing may pass on to the next
        // user who gets this one.
        self.user_volumes.remove(&session);
        self.user_stats.remove(&session);
        self.users.remove(&session)
    }

    /// Comment state for the plugin API: announced-but-unfetched hashes are
    /// [`BlobState::Unsynchronized`] (`MUMBLE_EC_UNSYNCHRONIZED_BLOB`).
    pub fn user_comment_state(&self, session: u32) -> BlobState<Arc<str>> {
        self.user_blobs
            .get(&session)
            .map_or(BlobState::Absent, |b| b.comment.state())
    }

    /// Description state for the plugin API (see [`Self::user_comment_state`]).
    pub fn channel_description_state(&self, channel: u32) -> BlobState<Arc<str>> {
        self.channel_blobs
            .get(&channel)
            .map_or(BlobState::Absent, |b| b.description.state())
    }

    /// Plugin-host view of this connection. `title`, `host` and `port` are
    /// left at their defaults for the caller to fill in.
    pub fn to_conn_snapshot(&self) -> ConnSnapshot {
        let mut users: Vec<Arc<SnapUser>> = self
            .users
            .values()
            .map(|u| {
                let blobs = self.user_blobs.get(&u.session_id);
                Arc::new(SnapUser {
                    session: u.session_id,
                    name: u.name.clone(),
                    channel_id: u.channel_id as i32,
                    cert_hash: u.cert_hash.clone().unwrap_or_default(),
                    user_id: u.user_id,
                    comment: self.user_comment_state(u.session_id),
                    is_muted: u.is_muted,
                    is_deafened: u.is_deafened,
                    self_mute: u.is_self_muted,
                    self_deaf: u.is_self_deafened,
                    suppressed: u.is_suppressed,
                    priority: u.is_priority_speaker,
                    recording: u.is_recording,
                    talking: talking_to_mumble(u.talking_state),
                    texture_known: u.texture_hash.is_some(),
                    texture_hash: blobs.and_then(|b| b.texture.hash.clone()),
                    comment_hash: blobs.and_then(|b| b.comment.hash.clone()),
                    listening: u.listening_channels.iter().map(|c| *c as i32).collect(),
                })
            })
            .collect();
        users.sort_by_key(|u| u.session);
        let mut channels: Vec<Arc<SnapChannel>> = self
            .channels
            .values()
            .map(|c| {
                Arc::new(SnapChannel {
                    id: c.id as i32,
                    parent: if c.id == 0 {
                        None
                    } else {
                        c.parent_id.map(|p| p as i32)
                    },
                    name: c.name.clone(),
                    description: self.channel_description_state(c.id),
                    position: c.position,
                    temporary: c.is_temporary,
                    links: c.links.iter().map(|l| *l as i32).collect(),
                    max_users: c.max_users,
                    permissions: c.permissions,
                    enter_restricted: c.is_enter_restricted,
                    can_enter: c.can_enter,
                    description_hash: self
                        .channel_blobs
                        .get(&c.id)
                        .and_then(|b| b.description.hash.clone()),
                })
            })
            .collect();
        channels.sort_by_key(|c| c.id);
        ConnSnapshot {
            synchronized: self.is_synced,
            local_session: self.my_session,
            users,
            channels,
            server_cert_sha1_hex: self.server_cert_sha1_hex.clone(),
            server_version: self.server_version_num,
            title: String::new(),
            host: String::new(),
            port: 0,
            max_message_length: self.max_message_length,
            max_image_length: self.max_image_length,
            allow_html: self.allow_html,
            welcome_text: self.server_info.welcome_text.clone(),
            max_bandwidth: self.max_bandwidth_bps,
        }
    }

    pub fn set_user_talking(
        &mut self,
        session_id: u32,
        is_talking: bool,
        talking_state: TalkingState,
    ) -> bool {
        if let Some(user) = self.users.get_mut(&session_id) {
            user.is_talking = is_talking;
            user.talking_state = talking_state;
            true
        } else {
            false
        }
    }

    pub fn channels_list(&self) -> Vec<ChannelInfo> {
        let mut list: Vec<ChannelInfo> = self.channels.values().cloned().collect();
        list.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));
        list
    }

    pub fn users_list(&self) -> Vec<UserInfo> {
        let mut list: Vec<UserInfo> = self.users.values().cloned().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_client_state_sync_and_channels() {
        let mut state = ClientState::new();
        assert!(!state.is_synced);
        state.is_synced = true;

        state.update_channel(crate::proto::ChannelState {
            channel_id: Some(1),
            name: Some("TestRoom".to_string()),
            ..Default::default()
        });

        assert_eq!(state.channels.len(), 1);
        let ch = state.channels.get_mut(&1).unwrap();
        assert!(ch.can_enter);
        ch.is_enter_restricted = true;
        ch.can_enter = false;

        assert!(!state.channels.get(&1).unwrap().can_enter);
        assert!(state.channels.get(&1).unwrap().is_enter_restricted);

        state.reset();
        assert!(!state.is_synced);
        assert_eq!(state.channels.len(), 0);
    }
}

#[cfg(test)]
mod limits_and_links_tests {
    use super::*;

    fn channel(id: u32, parent: Option<u32>) -> proto::ChannelState {
        proto::ChannelState {
            channel_id: Some(id),
            parent,
            name: Some(format!("c{id}")),
            ..Default::default()
        }
    }

    fn links(st: &ClientState, id: u32) -> Vec<u32> {
        let mut l = st.channels[&id].links.clone();
        l.sort();
        l
    }

    #[test]
    fn replacing_the_link_list_updates_both_ends() {
        let mut st = ClientState::new();
        for id in 0..4 {
            st.update_channel(channel(id, (id != 0).then_some(0)));
        }
        st.update_channel(proto::ChannelState {
            links_add: vec![2],
            ..channel(1, None)
        });
        assert_eq!(links(&st, 2), vec![1]);
        st.update_channel(proto::ChannelState {
            links: vec![3],
            ..channel(1, None)
        });
        assert_eq!(links(&st, 1), vec![3]);
        assert_eq!(links(&st, 2), Vec::<u32>::new(), "old link stayed behind");
        assert_eq!(links(&st, 3), vec![1]);
        st.update_channel(proto::ChannelState {
            links_remove: vec![1],
            ..channel(3, None)
        });
        assert!(links(&st, 1).is_empty() && links(&st, 3).is_empty());
        // Removing a channel removes its links.
        st.update_channel(proto::ChannelState {
            links_add: vec![2],
            ..channel(1, None)
        });
        st.remove_channel(1);
        assert!(links(&st, 2).is_empty());
    }

    #[test]
    fn a_channel_cannot_move_below_itself() {
        let mut st = ClientState::new();
        st.update_channel(channel(0, None));
        st.update_channel(channel(1, Some(0)));
        st.update_channel(channel(2, Some(1)));
        st.update_channel(channel(1, Some(2)));
        assert_eq!(st.channels[&1].parent_id, Some(0));
        st.update_channel(channel(1, Some(1)));
        assert_eq!(st.channels[&1].parent_id, Some(0));
        st.update_channel(channel(2, Some(0)));
        assert_eq!(st.channels[&2].parent_id, Some(0));
    }

    #[test]
    fn removed_sessions_leave_nothing_behind() {
        let mut st = ClientState::new();
        st.update_user(proto::UserState {
            session: Some(4),
            ..Default::default()
        });
        st.user_volumes.insert(4, 0.0);
        st.user_stats.insert(4, Default::default());
        st.remove_user(4);
        assert!(st.user_volumes.is_empty() && st.user_stats.is_empty());
        // A state without a session names nobody.
        st.update_user(proto::UserState::default());
        assert!(st.users.is_empty());
    }

    #[test]
    fn hostile_amounts_are_capped() {
        let mut st = ClientState::new();
        for id in 0..(MAX_CHANNELS as u32 + 10) {
            st.update_channel(proto::ChannelState {
                channel_id: Some(id),
                ..Default::default()
            });
        }
        assert_eq!(st.channels.len(), MAX_CHANNELS);
        // Known channels still update at the limit.
        st.update_channel(channel(5, None));
        assert_eq!(st.channels[&5].name, "c5");
        for i in 0..400 {
            st.update_context_action(proto::ContextActionModify {
                action: format!("a{i}"),
                context: Some(1),
                ..Default::default()
            });
        }
        assert_eq!(st.context_actions.len(), MAX_CONTEXT_ACTIONS);
    }

    #[test]
    fn blob_contents_are_dropped_over_budget_but_stay_requestable() {
        let mut st = ClientState::new();
        for session in 0..4 {
            st.update_user(proto::UserState {
                session: Some(session),
                texture: Some(vec![session as u8; 100]),
                ..Default::default()
            });
        }
        st.trim_blobs(250, Some(3), None);
        let kept = (0..4).filter(|s| st.user_texture(*s).is_some()).count();
        assert_eq!(kept, 2);
        assert!(st.user_texture(3).is_some());
        let dropped = (0..4).find(|s| st.user_texture(*s).is_none()).unwrap();
        let blob = &mut st.user_blobs.get_mut(&dropped).unwrap().texture;
        assert!(blob.unsynchronized() && blob.begin_request());
    }

    #[test]
    fn context_actions_are_added_and_removed() {
        let mut st = ClientState::new();
        let add = |action: &str, text: Option<&str>, context| proto::ContextActionModify {
            action: action.into(),
            text: text.map(str::to_string),
            context: Some(context),
            operation: Some(0),
        };
        assert!(st.update_context_action(add("x", Some("Do X"), 5)));
        assert!(!st.update_context_action(add("x", Some("Do X"), 5)));
        assert!(st.update_context_action(add("y", None, 2)));
        assert_eq!(st.context_actions[1].title, "y");
        let x = &st.context_actions[0];
        assert!(x.for_server && x.for_user && !x.for_channel);
        assert!(st.update_context_action(proto::ContextActionModify {
            action: "x".into(),
            operation: Some(1),
            ..Default::default()
        }));
        assert_eq!(st.context_actions.len(), 1);
        st.reset();
        assert!(st.context_actions.is_empty());
    }

    #[test]
    fn listener_volumes_are_kept_for_ourselves_only() {
        let mut st = ClientState::new();
        st.my_session = Some(1);
        let msg = |session, volume: f32| proto::UserState {
            session: Some(session),
            listening_channel_add: vec![7],
            listening_volume_adjustment: vec![proto::user_state::VolumeAdjustment {
                listening_channel: Some(7),
                volume_adjustment: Some(volume),
            }],
            ..Default::default()
        };
        st.update_user(msg(1, 0.5));
        st.update_user(msg(2, 0.5));
        assert_eq!(st.users[&1].listening_volumes[0].volume, 0.5);
        assert!(st.users[&2].listening_volumes.is_empty());
        st.update_user(msg(1, f32::NAN));
        assert_eq!(st.users[&1].listening_volumes[0].volume, 0.5);
        st.update_user(msg(1, 1.0));
        assert!(st.users[&1].listening_volumes.is_empty());
        st.update_user(msg(1, 2.0));
        st.update_user(proto::UserState {
            session: Some(1),
            listening_channel_remove: vec![7],
            ..Default::default()
        });
        assert!(st.users[&1].listening_volumes.is_empty());
    }
}

#[cfg(test)]
mod superuser_tests {
    use super::*;

    const ALL: u32 = 0x1f_0fff;

    /// Logged in as session 1 with this registration, in two channels.
    fn synced(user_id: Option<u32>) -> ClientState {
        let mut st = ClientState::new();
        for id in [0, 1] {
            st.update_channel(channel(id));
        }
        st.update_user(proto::UserState {
            session: Some(1),
            user_id,
            ..Default::default()
        });
        st.apply_sync(&proto::ServerSync {
            session: Some(1),
            permissions: Some(ALL as u64),
            ..Default::default()
        });
        st
    }

    fn channel(id: u32) -> proto::ChannelState {
        proto::ChannelState {
            channel_id: Some(id),
            parent: (id != 0).then_some(0),
            ..Default::default()
        }
    }

    #[test]
    fn superuser_may_do_everything_everywhere() {
        // Murmur answers no permission query of SuperUser: the login says it all.
        let mut st = synced(Some(0));
        st.update_channel(channel(2));
        for id in [0, 1, 2] {
            assert_eq!(st.channels[&id].permissions, Some(ALL), "channel {id}");
        }
    }

    #[test]
    fn others_wait_for_the_answers_per_channel() {
        for user_id in [None, Some(5)] {
            assert_eq!(synced(user_id).channels[&1].permissions, None);
        }
    }

    #[test]
    fn the_next_login_does_not_inherit_superuser() {
        let mut st = synced(Some(0));
        st.reset();
        st.update_channel(channel(0));
        assert_eq!(st.channels[&0].permissions, None);
    }
}

#[cfg(test)]
mod reset_tests {
    use super::*;
    #[test]
    fn reset_drops_session_scoped_state() {
        // NET-01: numeric session IDs must not leak into the next server.
        let mut st = ClientState::new();
        st.user_volumes.insert(7, 0.2);
        st.my_session = Some(3);
        st.server_info.recording_allowed = false;
        st.reset();
        assert!(st.user_volumes.is_empty());
        assert_eq!(st.my_session, None);
        assert!(
            st.server_info.recording_allowed,
            "policy defaults to allowed until the server says otherwise"
        );
    }
}

#[cfg(test)]
mod plugin_host_state_tests {
    use super::*;

    #[test]
    fn version_triple_prefers_v2() {
        assert_eq!(version_triple(Some(0x010400), None), Some((1, 4, 0)));
        assert_eq!(
            version_triple(Some(0x010500), Some((1 << 48) | (5 << 32) | (735 << 16))),
            Some((1, 5, 735))
        );
        assert_eq!(version_triple(Some(0x010203), Some(0)), Some((1, 2, 3)));
        assert_eq!(version_triple(None, None), None);
        assert_eq!(version_triple(Some(0), None), None);
    }

    #[test]
    fn hex_and_talking_helpers() {
        assert_eq!(hex_lower(&[0x00, 0xAB, 0x0f]), "00ab0f");
        assert_eq!(hex_lower(&[]), "");
        assert_eq!(talking_to_mumble(TalkingState::Passive), 0);
        assert_eq!(talking_to_mumble(TalkingState::Talking), 1);
        assert_eq!(talking_to_mumble(TalkingState::Whisper), 2);
        assert_eq!(talking_to_mumble(TalkingState::Shout), 3);
    }

    /// Murmur's blob hash: SHA-1 of the content.
    fn sha(content: &[u8]) -> Vec<u8> {
        use sha1::Digest;
        sha1::Sha1::digest(content).to_vec()
    }

    fn user_state(session: u32) -> proto::UserState {
        proto::UserState {
            session: Some(session),
            name: Some(format!("u{session}")),
            ..Default::default()
        }
    }

    #[test]
    fn comment_blob_flags() {
        let mut st = ClientState::new();
        st.update_user(user_state(1));
        assert_eq!(st.user_comment_state(1), BlobState::Absent);
        // Hash only: unsynchronized until fetched.
        let long = sha(b"long comment");
        st.update_user(proto::UserState {
            comment_hash: Some(long.clone()),
            ..user_state(1)
        });
        assert_eq!(st.user_comment_state(1), BlobState::Unsynchronized);
        assert_eq!(st.user_blobs[&1].comment.hash, Some(hex_lower(&long)));
        // Blob reply.
        st.update_user(proto::UserState {
            comment: Some("long comment".into()),
            ..user_state(1)
        });
        assert_eq!(
            st.user_comment_state(1),
            BlobState::Known("long comment".into())
        );
        // Same hash again keeps it fetched; a new hash invalidates.
        st.update_user(proto::UserState {
            comment_hash: Some(long.clone()),
            ..user_state(1)
        });
        assert!(matches!(st.user_comment_state(1), BlobState::Known(_)));
        st.update_user(proto::UserState {
            comment_hash: Some(vec![3]),
            ..user_state(1)
        });
        assert_eq!(st.user_comment_state(1), BlobState::Unsynchronized);
        // Inline hash + comment together count as fetched.
        st.update_user(proto::UserState {
            comment_hash: Some(vec![4]),
            comment: Some("x".into()),
            ..user_state(1)
        });
        assert_eq!(st.user_comment_state(1), BlobState::Known("x".into()));
        // Cleared comment clears the hash.
        st.update_user(proto::UserState {
            comment: Some(String::new()),
            ..user_state(1)
        });
        assert_eq!(st.user_comment_state(1), BlobState::Absent);
        assert_eq!(st.user_blobs[&1].comment.hash, None);
        // Empty hash clears too.
        st.update_user(proto::UserState {
            comment_hash: Some(vec![9]),
            ..user_state(1)
        });
        st.update_user(proto::UserState {
            comment_hash: Some(vec![]),
            ..user_state(1)
        });
        assert_eq!(st.user_comment_state(1), BlobState::Absent);
        // Removal forgets the flags.
        st.remove_user(1);
        assert!(!st.user_blobs.contains_key(&1));
    }

    #[test]
    fn avatar_bytes_are_cached_by_hash_and_fetched_on_demand() {
        use sha1::Digest;
        let bytes = vec![1u8, 2, 3];
        let hash = sha1::Sha1::digest(&bytes).to_vec();
        let mut st = ClientState::new();

        // Announced by hash only: known avatar, no bytes yet.
        let up = st.update_user(proto::UserState {
            texture_hash: Some(hash.clone()),
            ..user_state(2)
        });
        assert_eq!(
            up.texture,
            BlobUpdate {
                changed: true,
                content_changed: false
            }
        );
        assert_eq!(
            st.users[&2].texture_hash.as_deref(),
            Some(hex_lower(&hash).as_str())
        );
        assert!(st.user_texture(2).is_none());

        // Blob reply: bytes cached, the avatar itself did not change.
        assert!(st.user_blobs.get_mut(&2).unwrap().texture.begin_request());
        assert!(!st.user_blobs.get_mut(&2).unwrap().texture.begin_request());
        let up = st.update_user(proto::UserState {
            texture: Some(bytes.clone()),
            ..user_state(2)
        });
        assert_eq!(
            up.texture,
            BlobUpdate {
                changed: false,
                content_changed: true
            }
        );
        assert_eq!(st.user_texture(2).as_deref(), Some(&bytes[..]));
        assert!(st.user_blobs[&2].texture.requested.is_none());
        assert_eq!(
            st.users[&2].texture_hash.as_deref(),
            Some(hex_lower(&hash).as_str())
        );

        // Re-announcing the same hash keeps the bytes.
        let up = st.update_user(proto::UserState {
            texture_hash: Some(hash.clone()),
            ..user_state(2)
        });
        assert_eq!(up.texture, BlobUpdate::default());
        assert!(st.user_texture(2).is_some());

        // A new avatar drops the stale bytes.
        let up = st.update_user(proto::UserState {
            texture_hash: Some(vec![0xab]),
            ..user_state(2)
        });
        assert_eq!(
            up.texture,
            BlobUpdate {
                changed: true,
                content_changed: true
            }
        );
        assert!(st.user_texture(2).is_none());
        assert_eq!(st.users[&2].texture_hash.as_deref(), Some("ab"));

        // Inline bytes without a hash get their SHA-1 as the hash.
        let up = st.update_user(proto::UserState {
            texture: Some(bytes.clone()),
            ..user_state(2)
        });
        assert_eq!(
            up.texture,
            BlobUpdate {
                changed: true,
                content_changed: true
            }
        );
        assert_eq!(
            st.users[&2].texture_hash.as_deref(),
            Some(hex_lower(&hash).as_str())
        );

        // Removal clears hash and bytes.
        let up = st.update_user(proto::UserState {
            texture: Some(vec![]),
            ..user_state(2)
        });
        assert_eq!(
            up.texture,
            BlobUpdate {
                changed: true,
                content_changed: true
            }
        );
        assert!(st.users[&2].texture_hash.is_none());
        assert!(st.user_texture(2).is_none());
    }

    #[test]
    fn texture_and_description_blob_flags() {
        let mut st = ClientState::new();
        st.update_user(proto::UserState {
            texture_hash: Some(vec![0xff]),
            ..user_state(2)
        });
        let snap = st.to_conn_snapshot();
        let u = snap.user(2).unwrap();
        assert!(u.texture_known);
        assert_eq!(u.texture_hash.as_deref(), Some("ff"));
        assert!(st.user_blobs[&2].texture.content.is_none());
        st.update_user(proto::UserState {
            texture: Some(vec![1, 2, 3]),
            ..user_state(2)
        });
        assert!(st.user_blobs[&2].texture.content.is_some());

        st.update_channel(proto::ChannelState {
            channel_id: Some(5),
            parent: Some(0),
            name: Some("c".into()),
            description_hash: Some(sha(b"desc")),
            ..Default::default()
        });
        assert_eq!(st.channel_description_state(5), BlobState::Unsynchronized);
        st.update_channel(proto::ChannelState {
            channel_id: Some(5),
            description: Some("desc".into()),
            ..Default::default()
        });
        assert_eq!(
            st.channel_description_state(5),
            BlobState::Known("desc".into())
        );
        let snap = st.to_conn_snapshot();
        assert_eq!(
            snap.channel(5).unwrap().description_hash,
            Some(hex_lower(&sha(b"desc")))
        );
        st.remove_channel(5);
        assert!(!st.channel_blobs.contains_key(&5));
        assert_eq!(st.channel_description_state(5), BlobState::Absent);
    }

    #[test]
    fn conn_snapshot_maps_everything() {
        let mut st = ClientState::new();
        st.my_session = Some(1);
        st.is_synced = true;
        st.server_cert_sha1_hex = Some("abcd".into());
        st.server_version_num = Some((1, 5, 0));
        st.max_message_length = 5000;
        st.max_image_length = 131072;
        st.allow_html = Some(false);
        st.max_bandwidth_bps = 72000;
        st.server_info.welcome_text = "hi".into();
        st.update_channel(proto::ChannelState {
            channel_id: Some(0),
            parent: Some(0),
            name: Some("Root".into()),
            ..Default::default()
        });
        st.update_channel(proto::ChannelState {
            channel_id: Some(3),
            parent: Some(0),
            name: Some("Sub".into()),
            links: vec![0],
            max_users: Some(4),
            temporary: Some(true),
            ..Default::default()
        });
        st.update_user(proto::UserState {
            channel_id: Some(3),
            mute: Some(true),
            self_deaf: Some(true),
            user_id: Some(9),
            hash: Some("certhash".into()),
            listening_channel_add: vec![0],
            ..user_state(2)
        });
        st.update_user(user_state(1));
        st.set_user_talking(2, true, TalkingState::Shout);
        let s = st.to_conn_snapshot();
        assert!(s.synchronized);
        assert_eq!(s.local_session, Some(1));
        assert_eq!(
            s.users.iter().map(|u| u.session).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            s.channels.iter().map(|c| c.id).collect::<Vec<_>>(),
            vec![0, 3]
        );
        assert_eq!(s.channel(0).unwrap().parent, None, "root has no parent");
        let sub = s.channel(3).unwrap();
        assert_eq!(
            (sub.parent, sub.links.clone(), sub.max_users, sub.temporary),
            (Some(0), vec![0], 4, true)
        );
        let u = s.user(2).unwrap();
        assert_eq!(u.channel_id, 3);
        assert!(u.is_muted && u.self_deaf && !u.is_deafened);
        assert_eq!(u.user_id, Some(9));
        assert_eq!(u.cert_hash, "certhash");
        assert_eq!(u.listening, vec![0]);
        assert_eq!(u.talking, 3);
        assert_eq!(s.user(1).unwrap().cert_hash, "");
        assert_eq!(s.server_cert_sha1_hex.as_deref(), Some("abcd"));
        assert_eq!(s.server_version, Some((1, 5, 0)));
        assert_eq!(
            (s.max_message_length, s.max_image_length, s.allow_html),
            (5000, 131072, Some(false))
        );
        assert_eq!((s.welcome_text.as_str(), s.max_bandwidth), ("hi", 72000));
        assert_eq!(s.users_in_channel(3).count(), 1);
    }

    #[test]
    fn reset_clears_plugin_host_fields() {
        let mut st = ClientState::new();
        st.server_cert_sha1_hex = Some("x".into());
        st.server_version_num = Some((1, 4, 0));
        st.max_message_length = 1;
        st.max_image_length = 1;
        st.allow_html = Some(true);
        st.max_bandwidth_bps = 1;
        st.update_user(proto::UserState {
            comment_hash: Some(vec![1]),
            ..user_state(1)
        });
        st.reset();
        assert!(st.server_cert_sha1_hex.is_none());
        assert!(st.server_version_num.is_none());
        assert_eq!(
            (
                st.max_message_length,
                st.max_image_length,
                st.max_bandwidth_bps
            ),
            (0, 0, 0)
        );
        assert!(st.allow_html.is_none());
        assert!(st.user_blobs.is_empty() && st.channel_blobs.is_empty());
    }
}
