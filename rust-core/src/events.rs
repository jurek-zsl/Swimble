//! Typed server events for the UI.
//!
//! The reader loop turns protocol messages into [`ServerEvent`]s; the app
//! decides which ones to show and renders the localized text. Nothing here
//! contains user-visible wording.
use crate::state::ClientState;
use crate::{proto, UserInfo};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// What happened. Fields of [`ServerEvent`] that do not apply stay empty.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServerEventKind {
    /// Synchronization finished.
    Connected,
    /// The established connection ended without the user asking for it.
    Disconnected,
    /// The server refused the login (`text`: reason).
    ConnectionRejected,
    ChannelCreated,
    /// `previous_name` is the old name.
    ChannelRenamed,
    ChannelRemoved,
    UserConnected,
    UserDisconnected,
    /// `previous_name` is the channel left, `channel_name` the one entered.
    UserMoved,
    /// `previous_name` is the old user name.
    UserRenamed,
    /// `enabled`: server mute set or cleared by the actor.
    ServerMute,
    ServerDeafen,
    /// Muted and deafened (or both cleared) in one step.
    ServerMuteDeafen,
    /// `enabled`: the user may not speak in the channel.
    Suppressed,
    /// Another user changed their own mute/deafen state.
    SelfMute,
    SelfDeafen,
    Registered,
    Recording,
    PrioritySpeaker,
    CommentChanged,
    AvatarChanged,
    /// `enabled`: started or stopped listening to `channel_name`.
    ChannelListening,
    UserKicked,
    UserBanned,
    /// See `denial`.
    PermissionDenied,
    /// The server asks for a newer client (`text`: version).
    SuggestedVersion,
    /// The server asks for positional audio to be on or off (`enabled`).
    SuggestedPositional,
    /// The server asks for push-to-talk to be on or off (`enabled`).
    SuggestedPushToTalk,
    /// The server requires a codec other than Opus; the client disconnects.
    CodecIncompatible,
}

/// How an event relates to the channel the local user is in.
#[derive(uniffi::Enum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventProximity {
    #[default]
    Elsewhere,
    /// In the local user's channel or one linked to it.
    MyChannel,
    /// The target entered the local user's channel.
    EnteredMyChannel,
    /// The target left the local user's channel.
    LeftMyChannel,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct EventUser {
    pub session_id: u32,
    pub name: String,
    pub is_self: bool,
}

/// `PermissionDenied.DenyType`.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenialKind {
    /// Only `reason` explains it.
    Other,
    /// `permission` is missing in the channel.
    Permission,
    SuperUser,
    ChannelName,
    TextTooLong,
    TemporaryChannel,
    MissingCertificate,
    /// `name` is not accepted.
    UserName,
    ChannelFull,
    NestingLimit,
    ChannelCountLimit,
    ChannelListenerLimit,
    UserListenerLimit,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct Denial {
    pub kind: DenialKind,
    /// Mumble permission bit(s) that were missing.
    pub permission: Option<u32>,
    pub channel_id: Option<u32>,
    pub channel_name: Option<String>,
    /// The user lacking the permission.
    pub user: Option<EventUser>,
    /// The rejected name.
    pub name: Option<String>,
    pub reason: Option<String>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ServerEvent {
    pub kind: ServerEventKind,
    /// Who did it (absent: the server or unknown).
    pub actor: Option<EventUser>,
    /// Who it happened to.
    pub target: Option<EventUser>,
    pub channel_id: Option<u32>,
    pub channel_name: Option<String>,
    pub previous_name: Option<String>,
    pub proximity: EventProximity,
    pub enabled: Option<bool>,
    /// Reason or other text from the server; untrusted.
    pub text: Option<String>,
    pub denial: Option<Denial>,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl ServerEvent {
    pub fn new(kind: ServerEventKind) -> Self {
        Self {
            kind,
            actor: None,
            target: None,
            channel_id: None,
            channel_name: None,
            previous_name: None,
            proximity: EventProximity::Elsewhere,
            enabled: None,
            text: None,
            denial: None,
            timestamp: now_ms(),
        }
    }

    pub fn channel(kind: ServerEventKind, id: u32, name: &str) -> Self {
        Self {
            channel_id: Some(id),
            channel_name: Some(name.to_string()),
            ..Self::new(kind)
        }
    }

    pub fn with_text(kind: ServerEventKind, text: Option<String>) -> Self {
        Self {
            text: text.filter(|t| !t.trim().is_empty()),
            ..Self::new(kind)
        }
    }
}

/// `session` as an event participant.
pub fn event_user(state: &ClientState, session: u32) -> EventUser {
    EventUser {
        session_id: session,
        name: state
            .users
            .get(&session)
            .map(|u| u.name.clone())
            .unwrap_or_default(),
        is_self: state.my_session == Some(session),
    }
}

/// Channels linked to `start` (transitively), including itself.
fn all_links(state: &ClientState, start: u32) -> HashSet<u32> {
    let mut seen = HashSet::from([start]);
    let mut stack = vec![start];
    while let Some(id) = stack.pop() {
        for next in state.channels.get(&id).map_or(&[][..], |c| &c.links) {
            if seen.insert(*next) {
                stack.push(*next);
            }
        }
    }
    seen
}

fn my_channel(state: &ClientState) -> Option<u32> {
    state
        .my_session
        .and_then(|me| state.users.get(&me))
        .map(|u| u.channel_id)
}

fn proximity_of(state: &ClientState, channel: u32) -> EventProximity {
    match my_channel(state) {
        Some(mine) if mine == channel || all_links(state, mine).contains(&channel) => {
            EventProximity::MyChannel
        }
        _ => EventProximity::Elsewhere,
    }
}

fn channel_name(state: &ClientState, id: u32) -> Option<String> {
    state.channels.get(&id).map(|c| c.name.clone())
}

/// Events for one `UserState` of a synchronized connection. `prev` is the
/// user before the update, `state` the client state after it, and `blobs`
/// tells whether the comment and avatar changed.
pub fn user_state_server_events(
    state: &ClientState,
    prev: Option<&UserInfo>,
    msg: &proto::UserState,
    blobs: (bool, bool),
) -> Vec<ServerEvent> {
    let Some(session) = msg.session else {
        return vec![];
    };
    let Some(now) = state.users.get(&session) else {
        return vec![];
    };
    let target = event_user(state, session);
    let is_self = target.is_self;
    let actor = msg.actor.map(|a| event_user(state, a));
    let near = proximity_of(state, now.channel_id);
    let event = |kind| ServerEvent {
        actor: actor.clone(),
        target: Some(target.clone()),
        proximity: near,
        channel_id: Some(now.channel_id),
        channel_name: channel_name(state, now.channel_id),
        ..ServerEvent::new(kind)
    };
    let toggled = |kind, enabled| ServerEvent {
        enabled: Some(enabled),
        ..event(kind)
    };
    use ServerEventKind::*;

    let Some(prev) = prev else {
        if is_self {
            return vec![];
        }
        let proximity = if my_channel(state) == Some(now.channel_id) {
            EventProximity::EnteredMyChannel
        } else {
            EventProximity::Elsewhere
        };
        return vec![ServerEvent {
            proximity,
            ..event(UserConnected)
        }];
    };

    let mut out = Vec::new();
    if prev.name != now.name && !prev.name.is_empty() {
        out.push(ServerEvent {
            previous_name: Some(prev.name.clone()),
            ..event(UserRenamed)
        });
    }
    if prev.channel_id != now.channel_id {
        // Our own channel is compared after our own move was applied.
        let mine = my_channel(state);
        let proximity = if is_self {
            EventProximity::MyChannel
        } else if mine == Some(now.channel_id) {
            EventProximity::EnteredMyChannel
        } else if mine == Some(prev.channel_id) {
            EventProximity::LeftMyChannel
        } else {
            EventProximity::Elsewhere
        };
        out.push(ServerEvent {
            previous_name: channel_name(state, prev.channel_id),
            proximity,
            ..event(UserMoved)
        });
    }
    let mute = prev.is_muted != now.is_muted;
    let deaf = prev.is_deafened != now.is_deafened;
    if mute && deaf && now.is_muted == now.is_deafened {
        out.push(toggled(ServerMuteDeafen, now.is_muted));
    } else {
        if mute {
            out.push(toggled(ServerMute, now.is_muted));
        }
        if deaf {
            out.push(toggled(ServerDeafen, now.is_deafened));
        }
    }
    if prev.is_suppressed != now.is_suppressed {
        out.push(toggled(Suppressed, now.is_suppressed));
    }
    // Our own changes come from the app itself.
    if !is_self {
        if prev.is_self_deafened != now.is_self_deafened {
            out.push(toggled(SelfDeafen, now.is_self_deafened));
        } else if prev.is_self_muted != now.is_self_muted {
            out.push(toggled(SelfMute, now.is_self_muted));
        }
    }
    if prev.user_id.is_none() && now.user_id.is_some() {
        out.push(event(Registered));
    }
    if prev.is_recording != now.is_recording {
        out.push(toggled(Recording, now.is_recording));
    }
    if prev.is_priority_speaker != now.is_priority_speaker {
        out.push(toggled(PrioritySpeaker, now.is_priority_speaker));
    }
    let listening = |ids: &[u32], enabled: bool| {
        ids.iter()
            .filter(|id| state.channels.contains_key(id))
            .map(|id| ServerEvent {
                channel_id: Some(*id),
                channel_name: channel_name(state, *id),
                proximity: if my_channel(state) == Some(*id) {
                    EventProximity::MyChannel
                } else {
                    EventProximity::Elsewhere
                },
                ..toggled(ChannelListening, enabled)
            })
            .collect::<Vec<_>>()
    };
    let added: Vec<u32> = now
        .listening_channels
        .iter()
        .filter(|c| !prev.listening_channels.contains(c))
        .copied()
        .collect();
    let removed: Vec<u32> = prev
        .listening_channels
        .iter()
        .filter(|c| !now.listening_channels.contains(c))
        .copied()
        .collect();
    out.extend(listening(&added, true));
    out.extend(listening(&removed, false));
    if blobs.0 {
        out.push(event(CommentChanged));
    }
    if blobs.1 {
        out.push(event(AvatarChanged));
    }
    out
}

/// The event for a `UserRemove`, computed before the user is dropped.
pub fn user_remove_server_event(state: &ClientState, msg: &proto::UserRemove) -> ServerEvent {
    let target = event_user(state, msg.session);
    let actor = msg
        .actor
        .filter(|a| *a != msg.session)
        .map(|a| event_user(state, a));
    let kind = if msg.ban.unwrap_or(false) {
        ServerEventKind::UserBanned
    } else if actor.is_some() || (target.is_self && msg.reason.is_some()) {
        // Without an actor the server itself removed us (e.g. recording is
        // forbidden).
        ServerEventKind::UserKicked
    } else {
        ServerEventKind::UserDisconnected
    };
    let channel = state.users.get(&msg.session).map(|u| u.channel_id);
    let proximity = match channel {
        Some(c) if my_channel(state) == Some(c) => EventProximity::LeftMyChannel,
        _ => EventProximity::Elsewhere,
    };
    ServerEvent {
        actor,
        target: Some(target),
        channel_id: channel,
        channel_name: channel.and_then(|c| channel_name(state, c)),
        proximity,
        ..ServerEvent::with_text(kind, msg.reason.clone())
    }
}

/// The structured form of a `PermissionDenied`.
pub fn denial(state: &ClientState, msg: &proto::PermissionDenied) -> Denial {
    let kind = match msg.r#type {
        Some(1) => DenialKind::Permission,
        None if msg.permission.is_some() => DenialKind::Permission,
        Some(2) => DenialKind::SuperUser,
        Some(3) => DenialKind::ChannelName,
        Some(4) => DenialKind::TextTooLong,
        Some(6) => DenialKind::TemporaryChannel,
        Some(7) => DenialKind::MissingCertificate,
        Some(8) => DenialKind::UserName,
        Some(9) => DenialKind::ChannelFull,
        Some(10) => DenialKind::NestingLimit,
        Some(11) => DenialKind::ChannelCountLimit,
        Some(12) => DenialKind::ChannelListenerLimit,
        Some(13) => DenialKind::UserListenerLimit,
        _ => DenialKind::Other,
    };
    Denial {
        kind,
        permission: msg.permission,
        channel_id: msg.channel_id,
        channel_name: msg.channel_id.and_then(|c| channel_name(state, c)),
        user: msg.session.map(|s| event_user(state, s)),
        name: msg.name.clone(),
        reason: msg.reason.clone().filter(|r| !r.trim().is_empty()),
    }
}

/// Events for a `SuggestConfig`. A version suggestion counts only when it is
/// newer than `own` (`version_v2` layout).
pub fn suggestion_events(msg: &proto::SuggestConfig, own: u64) -> Vec<ServerEvent> {
    let mut out = Vec::new();
    let requested = msg.version_v2.filter(|v| *v != 0).or_else(|| {
        crate::state::version_triple(msg.version_v1, None)
            .map(|(a, b, c)| (u64::from(a) << 48) | (u64::from(b) << 32) | (u64::from(c) << 16))
    });
    if let Some(v) = requested.filter(|v| *v > own) {
        if let Some((a, b, c)) = crate::state::version_triple(None, Some(v)) {
            out.push(ServerEvent::with_text(
                ServerEventKind::SuggestedVersion,
                Some(format!("{a}.{b}.{c}")),
            ));
        }
    }
    let mut toggle = |kind, value: Option<bool>| {
        if let Some(enabled) = value {
            out.push(ServerEvent {
                enabled: Some(enabled),
                ..ServerEvent::new(kind)
            });
        }
    };
    toggle(ServerEventKind::SuggestedPositional, msg.positional);
    toggle(ServerEventKind::SuggestedPushToTalk, msg.push_to_talk);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> ClientState {
        let mut st = ClientState::new();
        for (id, name) in [(0, "Root"), (1, "One"), (2, "Two"), (3, "Three")] {
            st.update_channel(proto::ChannelState {
                channel_id: Some(id),
                parent: (id != 0).then_some(0),
                name: Some(name.into()),
                ..Default::default()
            });
        }
        for (session, name, channel) in [(1, "me", 1), (2, "ann", 1), (3, "bob", 2)] {
            st.update_user(proto::UserState {
                session: Some(session),
                name: Some(name.into()),
                channel_id: Some(channel),
                ..Default::default()
            });
        }
        st.my_session = Some(1);
        st.is_synced = true;
        st
    }

    fn apply(st: &mut ClientState, msg: proto::UserState) -> Vec<ServerEvent> {
        let prev = msg.session.and_then(|s| st.users.get(&s).cloned());
        let blobs = st.update_user(msg.clone());
        user_state_server_events(
            st,
            prev.as_ref(),
            &msg,
            (blobs.comment.changed, blobs.texture.changed),
        )
    }

    fn us(session: u32, actor: u32) -> proto::UserState {
        proto::UserState {
            session: Some(session),
            actor: Some(actor),
            ..Default::default()
        }
    }

    #[test]
    fn moves_are_classified_by_the_local_channel() {
        let mut st = state();
        let e = apply(
            &mut st,
            proto::UserState {
                channel_id: Some(1),
                ..us(3, 3)
            },
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].kind, ServerEventKind::UserMoved);
        assert_eq!(e[0].proximity, EventProximity::EnteredMyChannel);
        assert_eq!(e[0].previous_name.as_deref(), Some("Two"));
        assert_eq!(e[0].channel_name.as_deref(), Some("One"));
        let e = apply(
            &mut st,
            proto::UserState {
                channel_id: Some(3),
                ..us(2, 1)
            },
        );
        assert_eq!(e[0].proximity, EventProximity::LeftMyChannel);
        assert!(e[0].actor.as_ref().unwrap().is_self);
        let e = apply(
            &mut st,
            proto::UserState {
                channel_id: Some(2),
                ..us(2, 2)
            },
        );
        assert_eq!(e[0].proximity, EventProximity::Elsewhere);
        // Our own move.
        let e = apply(
            &mut st,
            proto::UserState {
                channel_id: Some(2),
                ..us(1, 3)
            },
        );
        assert!(e[0].target.as_ref().unwrap().is_self);
        assert_eq!(e[0].actor.as_ref().unwrap().name, "bob");
    }

    #[test]
    fn one_message_can_report_several_changes() {
        let mut st = state();
        let e = apply(
            &mut st,
            proto::UserState {
                mute: Some(true),
                deaf: Some(true),
                priority_speaker: Some(true),
                ..us(2, 3)
            },
        );
        let kinds: Vec<_> = e.iter().map(|e| (e.kind, e.enabled)).collect();
        assert_eq!(
            kinds,
            vec![
                (ServerEventKind::ServerMuteDeafen, Some(true)),
                (ServerEventKind::PrioritySpeaker, Some(true)),
            ]
        );
        // Undeafen only.
        let e = apply(
            &mut st,
            proto::UserState {
                deaf: Some(false),
                ..us(2, 3)
            },
        );
        assert_eq!(
            (e[0].kind, e[0].enabled),
            (ServerEventKind::ServerDeafen, Some(false))
        );
        // Repeating the same state says nothing.
        assert!(apply(
            &mut st,
            proto::UserState {
                deaf: Some(false),
                ..us(2, 3)
            }
        )
        .is_empty());
    }

    #[test]
    fn own_self_mute_is_silent_and_others_is_not() {
        let mut st = state();
        let mine = proto::UserState {
            self_mute: Some(true),
            ..us(1, 1)
        };
        assert!(apply(&mut st, mine).is_empty());
        let e = apply(
            &mut st,
            proto::UserState {
                self_mute: Some(true),
                self_deaf: Some(true),
                ..us(2, 2)
            },
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].kind, ServerEventKind::SelfDeafen);
        assert_eq!(e[0].proximity, EventProximity::MyChannel);
    }

    #[test]
    fn linked_channels_count_as_near() {
        let mut st = state();
        for (a, b) in [(1, 3), (3, 2)] {
            st.update_channel(proto::ChannelState {
                channel_id: Some(a),
                links_add: vec![b],
                ..Default::default()
            });
        }
        let e = apply(
            &mut st,
            proto::UserState {
                recording: Some(true),
                ..us(3, 3)
            },
        );
        assert_eq!(e[0].proximity, EventProximity::MyChannel);
    }

    #[test]
    fn connect_rename_listen_and_blobs() {
        let mut st = state();
        let e = apply(
            &mut st,
            proto::UserState {
                name: Some("eve".into()),
                channel_id: Some(1),
                ..us(9, 9)
            },
        );
        assert_eq!(e[0].kind, ServerEventKind::UserConnected);
        assert_eq!(e[0].proximity, EventProximity::EnteredMyChannel);
        let e = apply(
            &mut st,
            proto::UserState {
                name: Some("eva".into()),
                listening_channel_add: vec![1, 77],
                comment: Some("hi".into()),
                ..us(9, 9)
            },
        );
        let kinds: Vec<_> = e.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ServerEventKind::UserRenamed,
                ServerEventKind::ChannelListening,
                ServerEventKind::CommentChanged
            ]
        );
        assert_eq!(e[0].previous_name.as_deref(), Some("eve"));
    }

    #[test]
    fn removals() {
        let st = state();
        let gone = |actor, reason: Option<&str>, ban, session| {
            user_remove_server_event(
                &st,
                &proto::UserRemove {
                    session,
                    actor,
                    reason: reason.map(str::to_string),
                    ban: Some(ban),
                    ..Default::default()
                },
            )
        };
        assert_eq!(
            gone(None, None, false, 2).kind,
            ServerEventKind::UserDisconnected
        );
        assert_eq!(
            gone(Some(2), None, false, 2).kind,
            ServerEventKind::UserDisconnected
        );
        let e = gone(Some(3), Some("bye"), false, 2);
        assert_eq!(
            (e.kind, e.text.as_deref()),
            (ServerEventKind::UserKicked, Some("bye"))
        );
        assert_eq!(e.proximity, EventProximity::LeftMyChannel);
        assert_eq!(
            gone(Some(3), None, true, 1).kind,
            ServerEventKind::UserBanned
        );
        // The server removes a recording client without naming an actor.
        assert_eq!(
            gone(None, Some("no recording"), false, 1).kind,
            ServerEventKind::UserKicked
        );
    }

    #[test]
    fn suggestions() {
        let own = (1u64 << 48) | (5 << 32);
        let e = suggestion_events(
            &proto::SuggestConfig {
                version_v1: Some(0x010400),
                push_to_talk: Some(true),
                ..Default::default()
            },
            own,
        );
        assert_eq!(e.len(), 1, "an older version is no suggestion");
        assert_eq!(e[0].kind, ServerEventKind::SuggestedPushToTalk);
        let e = suggestion_events(
            &proto::SuggestConfig {
                version_v2: Some((1 << 48) | (6 << 32) | (300 << 16)),
                positional: Some(false),
                ..Default::default()
            },
            own,
        );
        assert_eq!(e[0].text.as_deref(), Some("1.6.300"));
        assert_eq!(e[1].enabled, Some(false));
    }

    #[test]
    fn denials() {
        let st = state();
        let d = denial(
            &st,
            &proto::PermissionDenied {
                permission: Some(4),
                channel_id: Some(2),
                session: Some(1),
                ..Default::default()
            },
        );
        assert_eq!(d.kind, DenialKind::Permission);
        assert_eq!(d.channel_name.as_deref(), Some("Two"));
        assert!(d.user.unwrap().is_self);
        let d = denial(
            &st,
            &proto::PermissionDenied {
                r#type: Some(9),
                ..Default::default()
            },
        );
        assert_eq!(d.kind, DenialKind::ChannelFull);
    }
}
