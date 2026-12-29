mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

use mumble_core::{
    generate_client_identity, BanEntryInfo, ChannelInfo, ChatMessage, ConnectionStatus,
    MumbleClient, MumbleEventHandler, RegisteredUser, ServerConnectionInfo, TalkingState, UserInfo,
    UserStatsInfo,
};

#[derive(Default)]
struct TestHandlerInner {
    connection_statuses: Vec<ConnectionStatus>,
    acl: Option<mumble_core::ChannelAcl>,
    channels: Vec<ChannelInfo>,
    users: Vec<UserInfo>,
    chat_messages: Vec<ChatMessage>,
    events: Vec<mumble_core::ServerEvent>,
    operations: Vec<mumble_core::OperationResult>,
    textures_changed: Vec<u32>,
    comments_changed: Vec<u32>,
    descriptions_changed: Vec<u32>,
    talking: Vec<(u32, TalkingState)>,
}

struct TestHandler {
    inner: Arc<Mutex<TestHandlerInner>>,
    connected_notify: Arc<Notify>,
    #[allow(dead_code)]
    chat_notify: Arc<Notify>,
    user_update_notify: Arc<Notify>,
}

impl TestHandler {
    fn new(
        connected_notify: Arc<Notify>,
        chat_notify: Arc<Notify>,
        user_update_notify: Arc<Notify>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(TestHandlerInner::default())),
            connected_notify,
            chat_notify,
            user_update_notify,
        }
    }
}

impl MumbleEventHandler for TestHandler {
    fn on_server_event(&self, event: mumble_core::ServerEvent) {
        self.inner.lock().unwrap().events.push(event);
    }
    fn on_operation_finished(&self, result: mumble_core::OperationResult) {
        self.inner.lock().unwrap().operations.push(result);
    }
    fn on_context_actions_updated(&self, _: Vec<mumble_core::ContextActionInfo>) {}
    fn on_users_resolved(&self, _: Vec<mumble_core::ResolvedUser>) {}
    fn on_recording_finished(&self, _: mumble_core::RecordingResult) {}
    fn on_server_identity_challenge(&self, challenge: mumble_core::ServerIdentityChallenge) {
        panic!("Unexpected certificate challenge after explicit test pin: {challenge:?}");
    }
    fn on_channel_acl_received(&self, acl: mumble_core::ChannelAcl) {
        self.inner.lock().unwrap().acl = Some(acl);
    }

    fn on_connection_status_changed(&self, status: ConnectionStatus) {
        println!("TestHandler: connection status -> {:?}", status);
        self.inner.lock().unwrap().connection_statuses.push(status);
        if status == ConnectionStatus::Connected {
            self.connected_notify.notify_waiters();
        }
    }

    fn on_channels_updated(&self, channels: Vec<ChannelInfo>) {
        println!("TestHandler: channels updated (count: {})", channels.len());
        self.inner.lock().unwrap().channels = channels;
    }

    fn on_users_updated(&self, users: Vec<UserInfo>) {
        println!("TestHandler: users updated (count: {})", users.len());
        self.inner.lock().unwrap().users = users;
        self.user_update_notify.notify_waiters();
    }

    fn on_user_talking_changed(
        &self,
        session_id: u32,
        is_talking: bool,
        talking_state: TalkingState,
    ) {
        println!(
            "TestHandler: user {} talking: {} ({:?})",
            session_id, is_talking, talking_state
        );
        let state = if is_talking {
            talking_state
        } else {
            TalkingState::Passive
        };
        self.inner.lock().unwrap().talking.push((session_id, state));
    }

    fn on_chat_message(&self, message: ChatMessage) {
        println!(
            "TestHandler: chat message from {}: {}",
            message.sender_name, message.html_body
        );
        self.inner.lock().unwrap().chat_messages.push(message);
        self.chat_notify.notify_waiters();
    }

    fn on_ping_updated(&self, tcp_ms: f32, udp_ms: f32, using_udp_tunnel: bool) {
        println!(
            "TestHandler: ping updated: tcp={:.2}ms, udp={:.2}ms, tunnel={}",
            tcp_ms, udp_ms, using_udp_tunnel
        );
    }

    fn on_server_connection_info_updated(&self, info: ServerConnectionInfo) {
        println!("TestHandler: server info updated: {:?}", info);
    }

    fn on_registered_users_updated(&self, users: Vec<RegisteredUser>) {
        println!(
            "TestHandler: registered users updated (count: {})",
            users.len()
        );
    }

    fn on_ban_list_updated(&self, bans: Vec<BanEntryInfo>) {
        println!("TestHandler: ban list updated (count: {})", bans.len());
    }

    fn on_user_stats_received(&self, stats: UserStatsInfo) {
        println!("TestHandler: user stats received: {:?}", stats);
    }

    fn on_connection_error(&self, kind: mumble_core::ConnectionErrorKind, message: String) {
        println!("TestHandler: connection error {kind:?}: {message}");
    }

    fn on_command_failed(&self, command: String, reason: String) {
        println!("TestHandler: command failed {command}: {reason}");
    }
    fn on_user_texture_changed(&self, session_id: u32) {
        self.inner.lock().unwrap().textures_changed.push(session_id);
    }
    fn on_user_comment_changed(&self, session_id: u32) {
        self.inner.lock().unwrap().comments_changed.push(session_id);
    }
    fn on_channel_description_changed(&self, channel_id: u32) {
        self.inner
            .lock()
            .unwrap()
            .descriptions_changed
            .push(channel_id);
    }
    fn on_local_transmission_changed(&self, _: bool) {}
}

#[tokio::test]
async fn test_murmur_live_integration() {
    let port = common::require_murmur();
    let test_name = format!("SwimbleTest{}", std::process::id());
    let connected_notify = Arc::new(Notify::new());
    let chat_notify = Arc::new(Notify::new());
    let user_update_notify = Arc::new(Notify::new());

    let handler = TestHandler::new(
        Arc::clone(&connected_notify),
        Arc::clone(&chat_notify),
        Arc::clone(&user_update_notify),
    );

    let client = MumbleClient::new(Box::new(handler));

    // 1. Generate client identity certificate using rcgen
    println!("==> Generating client identity certificate...");
    let identity = generate_client_identity(test_name.clone());
    assert!(
        !identity.cert_pem.is_empty(),
        "Certificate PEM should not be empty"
    );
    assert!(!identity.key_pem.is_empty(), "Key PEM should not be empty");

    // The fixture intentionally uses a self-signed certificate. First prove
    // strict verification rejects it, then explicitly approve only that leaf.
    let failure = Arc::new(Mutex::new(None));
    let strict = mumble_core::connection::connect_tls(
        "127.0.0.1",
        port,
        None,
        None,
        "127.0.0.1",
        port,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await;
    assert!(
        strict.is_err(),
        "Fixture must be rejected without explicit trust"
    );
    let challenge = failure
        .lock()
        .unwrap()
        .take()
        .expect("Certificate challenge");
    let changed = mumble_core::connection::connect_tls(
        "127.0.0.1",
        port,
        None,
        None,
        "127.0.0.1",
        port,
        Some("00".into()),
        Arc::clone(&failure),
        &Default::default(),
    )
    .await;
    assert!(
        changed.is_err(),
        "A different pinned certificate must be rejected"
    );

    // 2. Connect to local Murmur server
    println!("==> Connecting to Murmur on 127.0.0.1:{port}...");
    client.connect(
        "127.0.0.1".to_string(),
        port,
        test_name.clone(),
        None,
        Some(identity.cert_pem),
        Some(identity.key_pem),
        Some(challenge.fingerprint),
    );

    // 3. Wait for ServerSync (ConnectionStatus::Connected)
    let connected =
        tokio::time::timeout(Duration::from_secs(10), connected_notify.notified()).await;
    assert!(
        connected.is_ok(),
        "Timed out waiting for ServerSync / ConnectionStatus::Connected"
    );

    // Assert connection status
    assert_eq!(client.get_connection_status(), ConnectionStatus::Connected);
    let my_session = client
        .get_my_session()
        .expect("My session should be set on ServerSync");
    println!("==> Connected successfully! My session ID: {}", my_session);

    // 4. Assert that the Root channel and AntigravityTester user exist in state tree
    let channels = client.get_channels();
    println!("==> Discovered channels: {:?}", channels);
    client.request_channel_permissions(0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        client
            .get_channels()
            .iter()
            .find(|c| c.id == 0)
            .unwrap()
            .permissions
            .is_some(),
        "Murmur must return effective permissions"
    );
    let root_channel = channels.iter().find(|c| c.id == 0);
    assert!(root_channel.is_some(), "Root channel (id 0) must exist");
    assert_eq!(
        root_channel.unwrap().name,
        "Root",
        "Root channel name must be 'Root'"
    );

    let users = client.get_users();
    println!("==> Discovered users: {:?}", users);
    let me = users.iter().find(|u| u.name == test_name);
    assert!(
        me.is_some(),
        "'AntigravityTester' user must exist in state tree"
    );
    assert_eq!(me.unwrap().session_id, my_session);
    assert_eq!(
        me.unwrap().channel_id,
        0,
        "User should start in Root channel (id 0)"
    );

    // 5. Send a channel chat message
    println!("==> Sending channel chat message...");
    client.send_chat_message(0, "Hello Murmur from Antigravity test!".to_string());
    // Give brief time for the message packet to be processed by Murmur
    tokio::time::sleep(Duration::from_millis(100)).await;

    // 6. Toggle self-mute and wait for user state update
    println!("==> Toggling self-mute to true...");
    client.set_self_mute(true);
    let mute_reflected = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(user) = client
                .get_users()
                .iter()
                .find(|u| u.session_id == my_session)
            {
                if user.is_self_muted {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        mute_reflected.is_ok(),
        "Timed out waiting for self-mute to reflect in user state"
    );
    println!("==> Self-mute successfully updated and verified!");

    // 7. Disconnect cleanly
    println!("==> Disconnecting cleanly...");
    client.disconnect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        client.get_connection_status(),
        ConnectionStatus::Disconnected
    );
    println!("==> Integration test passed cleanly!");
}

#[tokio::test]
async fn test_ping_mumble_server_udp_and_tcp() {
    let port = common::require_murmur();
    // 1. Local Murmur supports standard UDP ping
    let local_ping = mumble_core::ping_mumble_server("127.0.0.1".into(), port, 2000).await;
    assert!(
        local_ping.is_ok(),
        "Local UDP ping failed: {:?}",
        local_ping.err()
    );
    let info = local_ping.unwrap();
    println!(
        "Local ping info: latency={}ms, users={}/{}, version={}",
        info.latency_ms, info.current_users, info.max_users, info.version
    );
    assert!(info.latency_ms >= 0.0);
}

#[tokio::test]
#[ignore = "Optional external network check; local tests must not depend on a community server"]
async fn test_remote_ping_gameone() {
    let remote_ping =
        mumble_core::ping_mumble_server("mumble.gameone.dev".into(), 64738, 3000).await;
    println!("Remote ping result: {:?}", remote_ping);
    assert!(remote_ping.is_ok());
}

// Run against the disposable admin fixture documented in scripts/test_acl.sh.
#[tokio::test]
#[ignore = "Run by scripts/test_acl.sh"]
async fn test_acl_admin_fixture() {
    common::require_admin_murmur();
    let connected = Arc::new(Notify::new());
    let handler = TestHandler::new(
        Arc::clone(&connected),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    let handler_state = Arc::clone(&handler.inner);
    let client = MumbleClient::new(Box::new(handler));
    let failure = Arc::new(Mutex::new(None));
    assert!(mumble_core::connection::connect_tls(
        "127.0.0.1",
        64739,
        None,
        None,
        "127.0.0.1",
        64739,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await
    .is_err());
    let fingerprint = failure.lock().unwrap().take().unwrap().fingerprint;
    client.connect(
        "127.0.0.1".into(),
        64739,
        "SuperUser".into(),
        Some("swimble-local-acl-fixture".into()),
        None,
        None,
        Some(fingerprint.clone()),
    );
    tokio::time::timeout(Duration::from_secs(5), connected.notified())
        .await
        .unwrap();
    let my_session = client.get_my_session().unwrap();
    // Round-trip channel ACLs on this disposable server.
    let channel_name = format!("Swimble ACL test {}", my_session);
    client.create_channel(
        0,
        channel_name.clone(),
        "Integration fixture".into(),
        0,
        false,
    );
    let channel_id = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(channel) = client
                .get_channels()
                .iter()
                .find(|c| c.name == channel_name)
            {
                break channel.id;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Fixture channel creation");
    client.request_channel_acl(channel_id);
    let acl = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(acl) = handler_state
                .lock()
                .unwrap()
                .acl
                .clone()
                .filter(|a| a.channel_id == channel_id)
            {
                break acl;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Murmur ACL query");
    let mut updated = acl;
    // Murmur 1.6 exits when a rule names a group that doesn't exist.
    let mut typo = updated.clone();
    typo.entries.push(mumble_core::ChannelAclEntry {
        apply_here: true,
        apply_subs: false,
        inherited: false,
        user_id: None,
        group: Some("no-such-group".into()),
        grant: 0x200,
        deny: 0,
    });
    if !client.undefined_acl_groups(&typo).is_empty() {
        assert_eq!(client.set_channel_acl(typo), 0);
    }
    updated.groups.push(mumble_core::ChannelAclGroup {
        name: "swimble-integration-fixture".into(),
        inherited: false,
        inherit: true,
        inheritable: true,
        add: vec![],
        remove: vec![],
        inherited_members: vec![],
    });
    updated.entries.push(mumble_core::ChannelAclEntry {
        apply_here: true,
        apply_subs: false,
        inherited: false,
        user_id: None,
        group: Some("swimble-integration-fixture".into()),
        grant: 0x200,
        deny: 0,
    });
    handler_state.lock().unwrap().acl = None;
    client.set_channel_acl(updated);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if handler_state.lock().unwrap().acl.as_ref().is_some_and(|a| {
                a.entries.iter().any(|e| {
                    e.group.as_deref() == Some("swimble-integration-fixture")
                        && e.grant & 0x200 != 0
                })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Murmur must apply and return the new ACL rule");
    // Apply a registered-user rule and verify the affected Swimble client's
    // server suppression state, then restore Speak permission while connected.
    let user_connected = Arc::new(Notify::new());
    let user_handler = TestHandler::new(
        Arc::clone(&user_connected),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    let user = MumbleClient::new(Box::new(user_handler));
    let identity = generate_client_identity("AclUser".into());
    user.connect(
        "127.0.0.1".into(),
        64739,
        "AclUser".into(),
        None,
        Some(identity.cert_pem.clone()),
        Some(identity.key_pem.clone()),
        Some(fingerprint.clone()),
    );
    tokio::time::timeout(Duration::from_secs(5), user_connected.notified())
        .await
        .unwrap();
    let session = user.get_my_session().unwrap();
    user.register_user(None);
    let registered_id = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(id) = user
                .get_users()
                .iter()
                .find(|u| u.session_id == session)
                .and_then(|u| u.user_id)
            {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Fixture user registration");
    let mut acl = handler_state.lock().unwrap().acl.clone().unwrap();
    acl.entries.push(mumble_core::ChannelAclEntry {
        apply_here: true,
        apply_subs: true,
        inherited: false,
        user_id: Some(registered_id),
        group: None,
        grant: 0,
        deny: 0x8,
    });
    // Respect Murmur's control-message leaky bucket, as a human editor does.
    tokio::time::sleep(Duration::from_secs(2)).await;
    handler_state.lock().unwrap().acl = None;
    client.set_channel_acl(acl.clone());
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if handler_state.lock().unwrap().acl.as_ref().is_some_and(|a| {
                a.entries
                    .iter()
                    .any(|e| e.user_id == Some(registered_id) && e.deny & 8 != 0)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Murmur must retain ACL for id {registered_id}; users={:?}; acl={:?}",
            user.get_users(),
            handler_state.lock().unwrap().acl
        )
    });
    user.join_channel(channel_id);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if user
                .get_users()
                .iter()
                .any(|u| u.session_id == session && u.channel_id == channel_id && u.is_suppressed)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Murmur must apply denied Speak to registered id {registered_id}; users={:?}; acl={:?}",
            user.get_users(),
            handler_state.lock().unwrap().acl
        )
    });
    let rule = acl.entries.last_mut().unwrap();
    rule.deny = 0;
    rule.grant = 0x8;
    tokio::time::sleep(Duration::from_secs(2)).await;
    client.set_channel_acl(acl);
    // Mumble 1.5.915 sends suppress=true even when it clears suppression
    // (fixed upstream in Server::clearACLCache). Permissions are immediately
    // correct; reconnect to obtain a fresh authoritative UserState snapshot.
    user.request_channel_permissions(channel_id);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if user
                .get_channels()
                .iter()
                .any(|c| c.id == channel_id && c.permissions.is_some_and(|p| p & 8 != 0))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Murmur must restore effective Speak permission");
    user.connect(
        "127.0.0.1".into(),
        64739,
        "AclUser".into(),
        None,
        Some(identity.cert_pem),
        Some(identity.key_pem),
        Some(fingerprint),
    );
    tokio::time::timeout(Duration::from_secs(5), user_connected.notified())
        .await
        .unwrap();
    let session = user.get_my_session().unwrap();
    user.join_channel(channel_id);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if user
                .get_users()
                .iter()
                .any(|u| u.session_id == session && u.channel_id == channel_id && !u.is_suppressed)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Restored Speak must be reflected after reconnect");
    // Standard channel listeners, links, and metadata edits round-trip through Murmur.
    user.set_channel_listening(0, true);
    wait_for(|| {
        user.get_users()
            .iter()
            .any(|u| u.session_id == session && u.listening_channels.contains(&0))
    })
    .await;
    user.set_channel_listening(0, false);
    wait_for(|| {
        user.get_users()
            .iter()
            .any(|u| u.session_id == session && !u.listening_channels.contains(&0))
    })
    .await;
    client.edit_channel(channel_id, "Updated fixture".into(), Some(0), 17, 8);
    wait_for(|| {
        client.get_channels().iter().any(|c| {
            c.id == channel_id
                && c.name == "Updated fixture"
                && c.position == 17
                && c.max_users == 8
        })
    })
    .await;
    client.set_channel_link(channel_id, 0, true);
    wait_for(|| {
        client
            .get_channels()
            .iter()
            .any(|c| c.id == channel_id && c.links.contains(&0))
    })
    .await;
    client.unlink_channel(channel_id);
    wait_for(|| {
        client
            .get_channels()
            .iter()
            .any(|c| c.id == channel_id && !c.links.contains(&0))
    })
    .await;
    user.set_comment("Clear-on-exit integration fixture".into());
    wait_for(|| {
        client.user_comment(session).as_deref() == Some("Clear-on-exit integration fixture")
    })
    .await;
    user.clear_comment_and_disconnect();
    wait_for(|| !client.get_users().iter().any(|u| u.session_id == session)).await;

    client.remove_channel(channel_id);
    client.disconnect();
}

#[tokio::test]
async fn test_live_voice_stereo_and_deafening() {
    let port = common::require_murmur();
    let failure = Arc::new(Mutex::new(None));
    assert!(mumble_core::connection::connect_tls(
        "127.0.0.1",
        port,
        None,
        None,
        "127.0.0.1",
        port,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await
    .is_err());
    let pin = failure.lock().unwrap().take().unwrap().fingerprint;
    let mut clients = Vec::new();
    for name in ["SwimbleVoiceSender", "SwimbleVoiceReceiver"] {
        let connected = Arc::new(Notify::new());
        let handler = TestHandler::new(
            Arc::clone(&connected),
            Arc::new(Notify::new()),
            Arc::new(Notify::new()),
        );
        let client = MumbleClient::new(Box::new(handler));
        let identity = generate_client_identity(name.into());
        client.connect(
            "127.0.0.1".into(),
            port,
            name.into(),
            None,
            Some(identity.cert_pem),
            Some(identity.key_pem),
            Some(pin.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), connected.notified())
            .await
            .unwrap();
        clients.push(client);
    }
    let sender = &clients[0];
    let receiver = &clients[1];
    receiver.configure_spatial_audio(true, false, 10);
    let samples: Vec<f32> = (0..960)
        .map(|i| (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48000.0).sin() * 0.2)
        .collect();
    let mut energy = [0.0f32; 2];
    for _ in 0..30 {
        sender.push_mic_pcm(samples.clone(), None);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let out = receiver.pull_speaker_pcm(960);
        assert_eq!(out.len(), 1920);
        for pair in out.as_chunks::<2>().0 {
            energy[0] += pair[0] * pair[0];
            energy[1] += pair[1] * pair[1];
        }
    }
    sender.finish_mic_stream();
    assert!(
        energy.iter().sum::<f32>() > 0.1,
        "Voice must traverse Murmur and decode to PCM: {energy:?}"
    );
    assert!(
        (energy[0] - energy[1]).abs() > 0.01,
        "Spatial playback must produce different stereo channels: {energy:?}"
    );
    receiver.set_self_deaf(true);
    assert!(receiver.pull_speaker_pcm(960).iter().all(|&s| s == 0.0));
    for client in clients {
        client.disconnect();
    }
}

/// Issue #3: deafening implies self-mute and Murmur never lifts it on
/// un-deafen, so the user stayed silently muted. Un-deafening must be followed
/// by an explicit un-mute, after which the server forwards voice again.
#[tokio::test]
async fn undeafen_then_unmute_restores_transmission() {
    let port = common::require_murmur();
    let failure = Arc::new(Mutex::new(None));
    assert!(mumble_core::connection::connect_tls(
        "127.0.0.1",
        port,
        None,
        None,
        "127.0.0.1",
        port,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await
    .is_err());
    let pin = failure.lock().unwrap().take().unwrap().fingerprint;
    let mut clients = Vec::new();
    for name in ["SwimbleUndeafSender", "SwimbleUndeafReceiver"] {
        let connected = Arc::new(Notify::new());
        let handler = TestHandler::new(
            Arc::clone(&connected),
            Arc::new(Notify::new()),
            Arc::new(Notify::new()),
        );
        let client = MumbleClient::new(Box::new(handler));
        let identity = generate_client_identity(name.into());
        client.connect(
            "127.0.0.1".into(),
            port,
            name.into(),
            None,
            Some(identity.cert_pem),
            Some(identity.key_pem),
            Some(pin.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), connected.notified())
            .await
            .unwrap();
        clients.push(client);
    }
    let sender = &clients[0];
    let receiver = &clients[1];
    let me = sender.get_my_session().unwrap();
    let server_view = |muted: bool, deaf: bool| {
        receiver
            .get_users()
            .iter()
            .any(|u| u.session_id == me && u.is_self_muted == muted && u.is_self_deafened == deaf)
    };

    // Murmur rate-limits client messages (messageburst=5, messagelimit=1/s).
    let pace = || tokio::time::sleep(Duration::from_millis(1100));
    sender.set_self_deaf(true);
    wait_for(|| server_view(true, true)).await;
    pace().await;
    // A plain un-deafen leaves Murmur's implied mute in place...
    sender.set_self_deaf(false);
    wait_for(|| server_view(true, false)).await;
    pace().await;
    // ...so the client follows it with the un-mute the user expects.
    sender.set_self_mute(false);
    wait_for(|| server_view(false, false)).await;

    let samples: Vec<f32> = (0..960)
        .map(|i| (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48000.0).sin() * 0.2)
        .collect();
    let mut energy = 0.0f32;
    for _ in 0..30 {
        sender.push_mic_pcm(samples.clone(), None);
        tokio::time::sleep(Duration::from_millis(20)).await;
        energy += receiver
            .pull_speaker_pcm(960)
            .iter()
            .map(|s| s * s)
            .sum::<f32>();
    }
    sender.finish_mic_stream();
    assert!(energy > 0.1, "Voice must flow after un-deafen: {energy}");

    // Un-muting while deafened also un-deafens (Mumble client convention),
    // in one message: this is how the app lifts a deafen-implied mute.
    pace().await;
    sender.set_self_deaf(true);
    wait_for(|| server_view(true, true)).await;
    pace().await;
    sender.set_self_mute(false);
    assert!(sender
        .get_users()
        .iter()
        .any(|u| u.session_id == me && !u.is_self_muted && !u.is_self_deafened));
    wait_for(|| server_view(false, false)).await;
    for client in clients {
        client.disconnect();
    }
}

const MIXED: mumble_core::RecordingOptions = mumble_core::RecordingOptions {
    format: mumble_core::RecordingFormat::Wav,
    separate_speakers: false,
};

async fn wait_for(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("Murmur did not acknowledge the operation");
}

#[tokio::test]
async fn native_audio_bridge_recording_and_forced_tcp() {
    let port = common::require_murmur();
    let failure = Arc::new(Mutex::new(None));
    let _ = mumble_core::connection::connect_tls(
        "127.0.0.1",
        port,
        None,
        None,
        "127.0.0.1",
        port,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await;
    let fingerprint = failure.lock().unwrap().take().unwrap().fingerprint;
    let mut clients = Vec::new();
    for label in ["Recorder", "Source"] {
        let connected = Arc::new(Notify::new());
        let handler = TestHandler::new(
            Arc::clone(&connected),
            Arc::new(Notify::new()),
            Arc::new(Notify::new()),
        );
        let client = MumbleClient::new(Box::new(handler));
        client.configure_network(true, true, String::new(), true);
        let identity = generate_client_identity(label.into());
        client.connect(
            "127.0.0.1".into(),
            port,
            format!("{label}{}", std::process::id()),
            None,
            Some(identity.cert_pem),
            Some(identity.key_pem),
            Some(fingerprint.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), connected.notified())
            .await
            .unwrap();
        clients.push(client);
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("aligned.wav");
    let receiver = &clients[0];
    let sender = &clients[1];
    let handle = Arc::clone(receiver).audio_port_handle();
    unsafe {
        mumble_core::audio_io::swimble_audio_active(handle, true);
    }
    assert!(receiver
        .start_recording(path.to_str().unwrap().into(), MIXED)
        .is_ok());
    let tone: Vec<f32> = (0..960)
        .map(|i| (i as f32 * 440.0 * 2.0 * std::f32::consts::PI / 48000.0).sin() * 0.2)
        .collect();
    let microphone = [0.12; 960];
    let mut left = [0.0; 960];
    let mut right = [0.0; 960];
    let blocks = std::env::var("SWIMBLE_PROFILE_BLOCKS")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(50)
        .clamp(50, 3000);
    for _ in 0..blocks {
        sender.push_mic_pcm(tone.clone(), None);
        unsafe {
            mumble_core::audio_io::swimble_audio_capture(
                handle,
                microphone.as_ptr(),
                960,
                48000,
                1.0,
                0,
            );
            mumble_core::audio_io::swimble_audio_playback(
                handle,
                left.as_mut_ptr(),
                right.as_mut_ptr(),
                960,
                1.0,
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    receiver.stop_recording();
    unsafe {
        mumble_core::audio_io::swimble_audio_active(handle, false);
        mumble_core::audio_io::swimble_audio_release(handle);
    }
    let reader = hound::WavReader::open(&path).unwrap();
    assert!(
        ((blocks * 900)..(blocks * 1200)).contains(&reader.duration()),
        "Duplex recording must use one sample clock, got {} frames",
        reader.duration()
    );
    let mut energy = [0u64; 2];
    for (i, sample) in reader.into_samples::<i16>().enumerate() {
        energy[i % 2] += sample.unwrap().unsigned_abs() as u64;
    }
    assert!(
        energy[0] > 100000 && energy[1] > 100000,
        "Both recording tracks must contain audio: {energy:?}"
    );
    assert_eq!(
        sender.get_server_connection_info().udp_packets_sent,
        0,
        "Forced TCP must suppress encrypted UDP pings and voice"
    );
    // Reuse this live connection to verify that server loopback also closes
    // on release, rather than echoing private mic audio into the remote track.
    sender.disconnect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    for _ in 0..4 {
        receiver.pull_speaker_pcm(8192);
    }
    for rate in [48000, 44100] {
        assert_recording_gate(receiver, rate, 2).await;
    }
    receiver.disconnect();
}

/// Two people whisper and talk while a third records them separately.
#[tokio::test]
async fn speakers_are_recorded_apart_and_unwanted_whispers_dropped() {
    let port = common::require_murmur();
    let name = |who: &str| format!("Apart{who}{}", std::process::id());
    let (listener, heard) = login("127.0.0.1", port, &name("Me"), None).await;
    let (ann, _) = login("127.0.0.1", port, &name("Ann"), None).await;
    let (bob, _) = login("127.0.0.1", port, &name("Bob"), None).await;
    wait_for(|| {
        let users = listener.get_users();
        ["Ann", "Bob"]
            .iter()
            .all(|who| users.iter().any(|u| u.name == name(who)))
    })
    .await;
    let me = listener.get_my_session().unwrap();
    let ann_session = ann.get_my_session().unwrap();
    let bob_session = bob.get_my_session().unwrap();
    for speaker in [&ann, &bob] {
        speaker.set_voice_target(mumble_core::VoiceTargetConfig {
            id: 1,
            sessions: vec![me],
            channel_id: None,
            group: None,
            links: false,
            children: false,
        });
    }
    let users = listener.get_users();
    let friend = users.iter().find(|u| u.name == name("Ann")).unwrap();
    let certificate = friend.cert_hash.clone().unwrap();
    listener.accept_whispers_only_from(Some(vec![certificate]));

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("call");
    let handle = Arc::clone(&listener).audio_port_handle();
    unsafe { mumble_core::audio_io::swimble_audio_active(handle, true) };
    listener
        .start_recording(
            path.to_str().unwrap().into(),
            mumble_core::RecordingOptions {
                format: mumble_core::RecordingFormat::Flac,
                separate_speakers: true,
            },
        )
        .unwrap();
    let speak = async |ann_target: Option<u8>, bob_target: Option<u8>| {
        for block in 0..50 {
            let tone = |hz: f32| -> Vec<f32> {
                (0..960)
                    .map(|i| {
                        let t = (block * 960 + i) as f32 / 48000.0;
                        (t * hz * std::f32::consts::TAU).sin() * 0.3
                    })
                    .collect()
            };
            ann.push_mic_pcm(tone(440.0), ann_target);
            bob.push_mic_pcm(tone(660.0), bob_target);
            let (mut left, mut right) = ([0.0; 960], [0.0; 960]);
            unsafe {
                let (l, r) = (left.as_mut_ptr(), right.as_mut_ptr());
                mumble_core::audio_io::swimble_audio_playback(handle, l, r, 960, 1.0);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ann.finish_mic_stream();
        bob.finish_mic_stream();
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    speak(Some(1), Some(1)).await;
    let whispers = std::mem::take(&mut heard.lock().unwrap().talking);
    assert!(whispers.contains(&(ann_session, TalkingState::Whisper)));
    assert!(!whispers.iter().any(|&(who, _)| who == bob_session));
    // Ordinary speech is not a whisper.
    speak(None, None).await;
    let talk = std::mem::take(&mut heard.lock().unwrap().talking);
    assert!(talk.contains(&(bob_session, TalkingState::Talking)));
    listener.stop_recording();
    unsafe {
        mumble_core::audio_io::swimble_audio_active(handle, false);
        mumble_core::audio_io::swimble_audio_release(handle);
    }

    let track = |who: &str| -> Vec<f32> {
        let file = path.join(format!("{}.flac", name(who)));
        let mut flac = claxon::FlacReader::open(file).unwrap();
        flac.samples().map(|s| s.unwrap() as f32).collect()
    };
    let power = |samples: &[f32], hz: f32| -> f32 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, s) in samples.iter().enumerate() {
            let phase = i as f32 / 48000.0 * hz * std::f32::consts::TAU;
            re += s * phase.cos();
            im += s * phase.sin();
        }
        (re * re + im * im).sqrt() / samples.len() as f32
    };
    let (own, ann_track, bob_track) = (track("Me"), track("Ann"), track("Bob"));
    assert!(own.len() > 72_000, "{}", own.len());
    assert_eq!((ann_track.len(), bob_track.len()), (own.len(), own.len()));
    assert!(own.iter().all(|&s| s == 0.0));
    let half = own.len() / 2;
    assert!(ann_track[..half].iter().any(|&s| s != 0.0));
    assert!(bob_track[..half - 9600].iter().all(|&s| s == 0.0));
    let (ann_track, bob_track) = (&ann_track[half..], &bob_track[half..]);
    assert!(power(ann_track, 440.0) > 20.0 * power(ann_track, 660.0));
    assert!(power(bob_track, 660.0) > 20.0 * power(bob_track, 440.0));
    for client in [listener, ann, bob] {
        client.disconnect();
    }
}

/// Exercise the real capture worker and WAV writer with synthetic hardware I/O.
/// Negative targets represent released PTT, mute, or a closed VAD gate.
#[tokio::test]
async fn native_audio_recording_respects_transmission_gate() {
    let client = MumbleClient::new(Box::new(TestHandler::new(
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    )));
    for rate in [48000, 44100] {
        for loopback in [0, 1] {
            assert_recording_gate(&client, rate, loopback).await;
        }
    }
}

async fn assert_recording_gate(client: &Arc<MumbleClient>, rate: u32, loopback: u32) {
    client.set_loopback_mode(loopback);
    let handle = Arc::clone(client).audio_port_handle();
    let directory = tempfile::tempdir().unwrap();
    unsafe { mumble_core::audio_io::swimble_audio_active(handle, true) };
    if loopback == 2 {
        // Settle codec history and queued audio from the preceding duplex
        // test before asserting that an entirely silent WAV stays silent.
        let silence = vec![0.0; (rate / 100) as usize];
        for _ in 0..20 {
            let mut left = [0.0; 480];
            let mut right = [0.0; 480];
            unsafe {
                mumble_core::audio_io::swimble_audio_capture(
                    handle,
                    silence.as_ptr(),
                    silence.len() as u32,
                    rate,
                    1.0,
                    0,
                );
                mumble_core::audio_io::swimble_audio_playback(
                    handle,
                    left.as_mut_ptr(),
                    right.as_mut_ptr(),
                    480,
                    1.0,
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    for (name, initial_target, initial_sample, final_target, final_sample) in [
        // Closed mic must stay silent, including filter history when
        // PTT is pressed again with a silent microphone.
        ("reopen", -1, 0.7, 0, 0.0),
        // A genuine transmitted voice precedes private post-release
        // speech, so silence cannot pass by disabling recording.
        ("release", 0, 0.2, -1, 0.7),
    ] {
        let path = directory.path().join(format!("{name}.wav"));
        assert!(client
            .start_recording(path.to_str().unwrap().into(), MIXED)
            .is_ok());
        let mut preview_energy = 0.0f32;
        for (target, sample, blocks) in [
            (initial_target, initial_sample, 20),
            (final_target, final_sample, 40),
        ] {
            // A tone remains audible through Opus high-pass filtering;
            // DC input could hide a server-loopback leak as it decays.
            let mic: Vec<f32> = (0..rate / 100)
                .map(|i| {
                    sample * (i as f32 * 440.0 * 2.0 * std::f32::consts::PI / rate as f32).sin()
                })
                .collect();
            for _ in 0..blocks {
                let mut left = [0.0; 480];
                let mut right = [0.0; 480];
                unsafe {
                    mumble_core::audio_io::swimble_audio_capture(
                        handle,
                        mic.as_ptr(),
                        mic.len() as u32,
                        rate,
                        1.0,
                        target,
                    );
                    mumble_core::audio_io::swimble_audio_playback(
                        handle,
                        left.as_mut_ptr(),
                        right.as_mut_ptr(),
                        480,
                        1.0,
                    );
                }
                preview_energy += left.iter().map(|value| value.abs()).sum::<f32>();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        client.stop_recording();
        let reader = hound::WavReader::open(path).unwrap();
        assert_eq!(reader.spec().sample_rate, 48000);
        let samples: Vec<i16> = reader.into_samples().map(Result::unwrap).collect();
        let mic: Vec<i16> = samples.iter().step_by(2).copied().collect();
        assert!(mic.len() >= 24000, "Recording must advance with playback");
        let remote: Vec<i16> = samples.iter().skip(1).step_by(2).copied().collect();
        if loopback != 2 || name == "reopen" {
            assert!(
                remote.iter().all(|&sample| sample == 0),
                "Closed mic leaked into remote track: {rate} Hz, loopback {loopback}, {name}"
            );
        } else {
            assert!(
                remote[remote.len() - 9600..]
                    .iter()
                    .all(|&sample| sample == 0),
                "Server echoed post-release mic: {rate} Hz"
            );
        }
        if name == "reopen" {
            assert!(
                mic.iter().all(|&sample| sample == 0),
                "Closed mic or resampler history leaked: {rate} Hz, loopback {loopback}"
            );
        } else {
            assert!(mic.iter().any(|sample| sample.unsigned_abs() > 1000));
            assert!(
                mic[mic.len() - 9600..].iter().all(|&sample| sample == 0),
                "Post-release mic leaked: {rate} Hz, loopback {loopback}"
            );
        }
        if loopback == 1 {
            assert!(preview_energy > 100.0, "Local preview must remain audible");
        }
    }
    unsafe {
        mumble_core::audio_io::swimble_audio_active(handle, false);
        mumble_core::audio_io::swimble_audio_release(handle);
    }
}

/// PRO-01 against a real Murmur configured with `allowrecording=false`
/// (docker run -p 64739:64738 -e MUMBLE_CONFIG_ALLOWRECORDING=false ...).
#[tokio::test]
#[ignore = "Run by scripts/test_acl.sh"]
async fn live_server_forbidding_recording_is_honoured() {
    common::require_admin_murmur();
    let handler = TestHandler::new(
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    let client = MumbleClient::new(Box::new(handler));
    let identity = generate_client_identity(format!("NoRec{}", std::process::id()));
    let failure = Arc::new(Mutex::new(None));
    let _ = mumble_core::connection::connect_tls(
        "127.0.0.1",
        64739,
        None,
        None,
        "127.0.0.1",
        64739,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await;
    let fingerprint = failure
        .lock()
        .unwrap()
        .take()
        .expect("self-signed challenge")
        .fingerprint;
    client.connect(
        "127.0.0.1".into(),
        64739,
        format!("NoRec{}", std::process::id()),
        None,
        Some(identity.cert_pem),
        Some(identity.key_pem),
        Some(fingerprint),
    );
    wait_for(|| client.get_connection_status() == ConnectionStatus::Connected).await;
    wait_for(|| !client.recording_allowed()).await;
    let dir = tempfile::tempdir().unwrap();
    assert!(client
        .start_recording(dir.path().join("x.wav").to_string_lossy().into(), MIXED)
        .is_err());
    client.disconnect();
}

/// Avatars are fetched on demand (like Mumble): a peer's avatar shows up as a
/// hash, `user_texture` requests the bytes once, and their arrival is reported
/// without a full user-list update or another "changed avatar" line.
#[tokio::test]
async fn avatars_and_comments_are_fetched_on_demand() {
    let port = common::require_murmur();
    let failure = Arc::new(Mutex::new(None));
    assert!(mumble_core::connection::connect_tls(
        "127.0.0.1",
        port,
        None,
        None,
        "127.0.0.1",
        port,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await
    .is_err());
    let pin = failure.lock().unwrap().take().unwrap().fingerprint;
    let mut clients = Vec::new();
    let mut inners = Vec::new();
    let tag = std::process::id();
    let names = [
        format!("SwimbleAvatarA{tag}"),
        format!("SwimbleAvatarB{tag}"),
    ];
    for name in &names {
        let connected = Arc::new(Notify::new());
        let handler = TestHandler::new(
            Arc::clone(&connected),
            Arc::new(Notify::new()),
            Arc::new(Notify::new()),
        );
        inners.push(Arc::clone(&handler.inner));
        let client = MumbleClient::new(Box::new(handler));
        let identity = generate_client_identity(name.clone());
        client.connect(
            "127.0.0.1".into(),
            port,
            name.clone(),
            None,
            Some(identity.cert_pem),
            Some(identity.key_pem),
            Some(pin.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), connected.notified())
            .await
            .unwrap();
        clients.push(client);
    }
    let (owner, viewer) = (&clients[0], &clients[1]);
    let seen = Arc::clone(&inners[1]);
    let owner_session = || {
        seen.lock()
            .unwrap()
            .users
            .iter()
            .find(|u| u.name == names[0])
            .map(|u| (u.session_id, u.texture_hash.clone()))
    };
    wait_for(|| owner_session().is_some()).await;
    let (session, hash) = owner_session().unwrap();
    assert!(hash.is_none());

    // Large enough that Murmur announces it by hash only.
    let avatar: Vec<u8> = (0..4096u32).map(|i| (i * 7 % 251) as u8).collect();
    owner.set_avatar(avatar.clone());
    wait_for(|| owner_session().is_some_and(|(_, h)| h.is_some())).await;
    let changed_lines = || {
        seen.lock()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.kind == mumble_core::ServerEventKind::AvatarChanged)
            .count()
    };
    wait_for(|| changed_lines() == 1).await;

    // Not fetched until asked for.
    assert!(seen.lock().unwrap().textures_changed.is_empty());
    assert_eq!(viewer.user_texture(session), None);
    wait_for(|| seen.lock().unwrap().textures_changed.contains(&session)).await;
    assert_eq!(viewer.user_texture(session), Some(avatar.clone()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(changed_lines(), 1, "a blob reply is not an avatar change");

    // Comments work the same way.
    let comment = format!("<p>{}</p>", "long comment ".repeat(40));
    owner.set_comment(comment.clone());
    let comment_hash = || {
        seen.lock()
            .unwrap()
            .users
            .iter()
            .find(|u| u.session_id == session)
            .and_then(|u| u.comment_hash.clone())
    };
    wait_for(|| comment_hash().is_some()).await;
    let comment_lines = || {
        seen.lock()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.kind == mumble_core::ServerEventKind::CommentChanged)
            .count()
    };
    wait_for(|| comment_lines() == 1).await;
    assert!(seen.lock().unwrap().comments_changed.is_empty());
    assert_eq!(viewer.user_comment(session), None);
    wait_for(|| seen.lock().unwrap().comments_changed.contains(&session)).await;
    assert_eq!(viewer.user_comment(session), Some(comment));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(comment_lines(), 1, "a blob reply is not a comment change");

    // Removal clears the hash and the cached bytes.
    owner.remove_avatar();
    wait_for(|| owner_session().is_some_and(|(_, h)| h.is_none())).await;
    assert_eq!(viewer.user_texture(session), None);
    for client in clients {
        client.disconnect();
    }
}

/// Channel descriptions are fetched on demand too. Needs the local Murmur's
/// SuperUser password set to `swimbletest` (`mumble-server -supw swimbletest`)
/// so the description of the root channel can be changed.
#[tokio::test]
#[ignore = "Run by scripts/test_acl.sh"]
async fn channel_descriptions_are_fetched_on_demand() {
    common::require_admin_murmur();
    let failure = Arc::new(Mutex::new(None));
    assert!(mumble_core::connection::connect_tls(
        "127.0.0.1",
        64739,
        None,
        None,
        "127.0.0.1",
        64739,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await
    .is_err());
    let pin = failure.lock().unwrap().take().unwrap().fingerprint;
    let tag = std::process::id();
    let logins = [
        (
            "SuperUser".to_string(),
            Some("swimble-local-acl-fixture".to_string()),
        ),
        (format!("SwimbleDescViewer{tag}"), None),
    ];
    let mut clients = Vec::new();
    let mut inners = Vec::new();
    for (name, password) in &logins {
        let connected = Arc::new(Notify::new());
        let handler = TestHandler::new(
            Arc::clone(&connected),
            Arc::new(Notify::new()),
            Arc::new(Notify::new()),
        );
        inners.push(Arc::clone(&handler.inner));
        let client = MumbleClient::new(Box::new(handler));
        let identity = generate_client_identity(name.clone());
        client.connect(
            "127.0.0.1".into(),
            64739,
            name.clone(),
            password.clone(),
            Some(identity.cert_pem),
            Some(identity.key_pem),
            Some(pin.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), connected.notified())
            .await
            .unwrap();
        clients.push(client);
    }
    let (admin, viewer) = (&clients[0], &clients[1]);
    let seen = Arc::clone(&inners[1]);
    let root_hash = || {
        seen.lock()
            .unwrap()
            .channels
            .iter()
            .find(|c| c.id == 0)
            .and_then(|c| c.description_hash.clone())
    };
    let description = format!("<p>{} {tag}</p>", "root description ".repeat(40));
    let expected_hash: String = {
        use sha1::Digest;
        sha1::Sha1::digest(description.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    admin.set_channel_description(0, description.clone());
    // The new hash, not just any (a failed earlier run may have left one).
    wait_for(|| root_hash().as_deref() == Some(expected_hash.as_str())).await;
    assert!(seen.lock().unwrap().descriptions_changed.is_empty());
    assert_eq!(viewer.channel_description(0), None);
    wait_for(|| seen.lock().unwrap().descriptions_changed.contains(&0)).await;
    assert_eq!(viewer.channel_description(0), Some(description));

    admin.set_channel_description(0, String::new());
    wait_for(|| root_hash().is_none()).await;
    assert_eq!(viewer.channel_description(0), None);
    for client in clients {
        client.disconnect();
    }
}

/// A client that trusts exactly the certificate the server shows now.
async fn login(
    host: &str,
    port: u16,
    name: &str,
    password: Option<&str>,
) -> (Arc<MumbleClient>, Arc<Mutex<TestHandlerInner>>) {
    let failure = Arc::new(Mutex::new(None));
    let first = mumble_core::connection::connect_tls(
        host,
        port,
        None,
        None,
        host,
        port,
        None,
        Arc::clone(&failure),
        &Default::default(),
    )
    .await;
    assert!(first.is_err(), "a self-signed certificate needs approval");
    let pin = failure.lock().unwrap().take().unwrap().fingerprint;
    let handler = TestHandler::new(Default::default(), Default::default(), Default::default());
    let inner = Arc::clone(&handler.inner);
    let client = MumbleClient::new(Box::new(handler));
    let identity = generate_client_identity(name.into());
    client.connect(
        host.into(),
        port,
        name.into(),
        password.map(Into::into),
        password.is_none().then_some(identity.cert_pem),
        password.is_none().then_some(identity.key_pem),
        Some(pin),
    );
    (client, inner)
}

#[tokio::test]
async fn ipv6_login_ping_and_repeated_reconnects() {
    let port = common::require_murmur();
    let ping = mumble_core::ping_mumble_server("::1".into(), port, 2000).await;
    assert!(ping.is_ok(), "UDP over IPv6: {ping:?}");

    let name = format!("SwimbleV6{}", std::process::id());
    for _ in 0..3 {
        let (client, _) = login("::1", port, &name, None).await;
        wait_for(|| client.get_connection_status() == ConnectionStatus::Connected).await;
        let users = client.get_users();
        assert_eq!(users.iter().filter(|u| u.name == name).count(), 1);
        client.disconnect();
        wait_for(|| client.get_connection_status() == ConnectionStatus::Disconnected).await;
    }
}

#[tokio::test]
#[ignore = "Run by scripts/test_acl.sh"]
async fn superuser_is_told_what_it_may_do() {
    common::require_admin_murmur();
    const WRITE_AND_MAKE_CHANNEL: u32 = 0x1 | 0x40;
    let password = Some("swimble-local-acl-fixture");
    let (admin, _) = login("127.0.0.1", 64739, "SuperUser", password).await;
    wait_for(|| admin.get_connection_status() == ConnectionStatus::Connected).await;
    let may_edit = |name: Option<&str>| {
        let channels = admin.get_channels();
        let mut found = channels.iter().filter(|c| name.is_none_or(|n| c.name == n));
        found.any(|c| c.permissions.unwrap_or(0) & WRITE_AND_MAKE_CHANNEL == WRITE_AND_MAKE_CHANNEL)
    };
    assert!(may_edit(None), "{:?}", admin.get_channels());

    // Also in a channel that appears later.
    let name = format!("New{}", std::process::id());
    admin.create_channel(0, name.clone(), String::new(), 0, true);
    wait_for(|| may_edit(Some(&name))).await;
    admin.disconnect();
}

#[tokio::test]
#[ignore = "Run by scripts/test_acl.sh"]
async fn bans_are_enforced_and_can_be_lifted() {
    common::require_admin_murmur();
    let password = Some("swimble-local-acl-fixture");
    let (admin, events) = login("127.0.0.1", 64739, "SuperUser", password).await;
    wait_for(|| admin.get_connection_status() == ConnectionStatus::Connected).await;
    let name = format!("Banned{}", std::process::id());
    let (guest, _) = login("127.0.0.1", 64739, &name, None).await;
    let session = || {
        let users = admin.get_users();
        users.iter().find(|u| u.name == name).map(|u| u.session_id)
    };
    wait_for(|| session().is_some()).await;

    let accepted = |id: u64| {
        let events = events.lock().unwrap();
        events.operations.iter().any(|o| {
            o.id == id && {
                assert_eq!(o.status, mumble_core::OperationStatus::Accepted, "{o:?}");
                true
            }
        })
    };
    let ban = admin
        .ban_user(session().unwrap(), Some("test".into()), true, true)
        .unwrap();
    wait_for(|| accepted(ban)).await;
    wait_for(|| session().is_none()).await;
    wait_for(|| guest.get_connection_status() != ConnectionStatus::Connected).await;

    admin.request_ban_list();
    wait_for(|| admin.get_ban_list().iter().any(|b| b.name == name)).await;
    // A banned address never gets to see the server's certificate.
    let shown = Arc::new(Mutex::new(None));
    let refused = mumble_core::connection::connect_tls(
        "127.0.0.1",
        64739,
        None,
        None,
        "127.0.0.1",
        64739,
        None,
        Arc::clone(&shown),
        &Default::default(),
    )
    .await;
    assert!(refused.is_err());
    assert!(shown.lock().unwrap().is_none(), "the ban had no effect");

    let bans = admin.get_ban_list();
    let kept = bans.iter().filter(|b| b.name != name).cloned().collect();
    let lift = admin.update_ban_list(bans, kept).unwrap();
    wait_for(|| accepted(lift)).await;
    // Back in, from the same address.
    let (again, _) = login("127.0.0.1", 64739, &name, None).await;
    wait_for(|| again.get_connection_status() == ConnectionStatus::Connected).await;
    for client in [&admin, &guest, &again] {
        client.disconnect();
    }
}

/// The original Mumble client in its container (scripts/test_original_mumble.sh).
mod original {
    use std::process::{Child, Command, Stdio};

    pub fn run(script: &str) -> Vec<u8> {
        let output = command(script).output().expect("docker runs");
        output.stdout
    }
    pub fn start(script: &str) -> Child {
        command(script).stdout(Stdio::piped()).spawn().unwrap()
    }
    fn command(script: &str) -> Command {
        let mut command = Command::new("docker");
        command.args(["exec", "swimble-original", "bash", "-c", script]);
        command
    }
    /// The chat log, as the client shows it.
    pub fn log(kind: &str) -> String {
        let script = format!(
            "xdotool mousemove 120 390 click 1 key ctrl+a ctrl+c; sleep 0.3; timeout 3 xclip -o -selection clipboard -t {kind}"
        );
        String::from_utf8_lossy(&run(&script)).into_owned()
    }
}

/// Half a second of what was played, from its start.
struct Heard {
    sides: [Vec<f32>; 2],
    frequency: f32,
}

impl Heard {
    fn new(samples: &[[f32; 2]], skip: usize, frequency: f32) -> Self {
        let start = samples
            .iter()
            .position(|s| s[0].abs().max(s[1].abs()) > 0.01);
        let samples = &samples[start.unwrap_or(samples.len())..];
        let side = |i: usize| {
            samples
                .iter()
                .skip(skip)
                .take(24000)
                .map(|s| s[i])
                .collect()
        };
        Self {
            sides: [side(0), side(1)],
            frequency,
        }
    }
    fn levels(&self) -> [f32; 2] {
        let level =
            |s: &Vec<f32>| (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt();
        [level(&self.sides[0]), level(&self.sides[1])]
    }
    /// The share of the energy that is the spoken tone, over 0.1 s pieces, so
    /// that a skipped packet doesn't cancel the rest.
    fn purity(&self) -> f64 {
        let (mut matching, mut total) = (0.0f64, 1e-12f64);
        for piece in self.sides.iter().flat_map(|side| side.chunks(4800)) {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &s) in piece.iter().enumerate() {
                let angle = i as f64 * self.frequency as f64 * std::f64::consts::TAU / 48000.0;
                re += s as f64 * angle.cos();
                im += s as f64 * angle.sin();
                total += (s as f64).powi(2);
            }
            matching += 2.0 * (re * re + im * im) / piece.len() as f64;
        }
        matching / total
    }
    fn is_clear(&self) -> bool {
        let levels = self.levels();
        levels[0].max(levels[1]) > 0.02 && self.purity() > 0.8
    }
    #[track_caller]
    fn assert_silent(&self, what: &str) {
        let levels = self.levels();
        assert!(
            levels[0].max(levels[1]) < 0.005,
            "{what}: levels {levels:?}"
        );
    }
    /// Right level divided by left level.
    fn balance(&self) -> f32 {
        let [left, right] = self.levels();
        right / left.max(1e-6)
    }
}

/// A game on this machine at x = 1, reporting through Mumble Link.
struct Game {
    running: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Game {
    fn start(context: &str) -> Self {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        const SIZE: usize = 10580;
        let name = format!("/MumbleLink.{}", unsafe { libc::getuid() });
        let name = std::ffi::CString::new(name).unwrap();
        let memory = unsafe {
            // Stays when a game or Swimble quits; macOS sizes it only once.
            let flags = libc::O_RDWR | libc::O_CREAT;
            let fd = libc::shm_open(name.as_ptr(), flags, 0o600);
            assert!(fd >= 0, "Mumble Link can't be opened");
            let _ = libc::ftruncate(fd, SIZE as libc::off_t);
            let access = libc::PROT_READ | libc::PROT_WRITE;
            libc::mmap(std::ptr::null_mut(), SIZE, access, libc::MAP_SHARED, fd, 0)
        };
        assert_ne!(memory, libc::MAP_FAILED);
        let memory = memory as usize;
        let tick = || unsafe { (*(memory as *const AtomicU32).add(1)).load(Ordering::Relaxed) };
        let before = tick();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(before, tick(), "a real game is using Mumble Link: quit it");
        let context = context.as_bytes().to_vec();
        let running = Arc::new(AtomicBool::new(true));
        let keep = Arc::clone(&running);
        let thread = std::thread::spawn(move || {
            // SAFETY: the mapping is SIZE bytes long and never unmapped.
            let word = |i: usize| unsafe { &*(memory as *const AtomicU32).add(i) };
            let set = |i: usize, value: u32| word(i).store(value, Ordering::Relaxed);
            for pose in [2, 267] {
                set(pose, 1f32.to_bits()); // Mumble takes 0, 0, 0 for "no position"
                set(pose + 5, 1f32.to_bits()); // front: +z
                set(pose + 7, 1f32.to_bits()); // up: +y
            }
            for (i, c) in "Game".chars().enumerate() {
                set(11 + i, c as u32);
            }
            set(532, context.len() as u32);
            for (i, bytes) in context.chunks(4).enumerate() {
                let mut four = [0; 4];
                four[..bytes.len()].copy_from_slice(bytes);
                set(533 + i, u32::from_ne_bytes(four));
            }
            set(0, 2);
            for tick in 1.. {
                if !keep.load(Ordering::Relaxed) {
                    break;
                }
                set(1, tick);
                std::thread::sleep(Duration::from_millis(20));
            }
            (0..SIZE / 4).for_each(|i| set(i, 0));
        });
        Self {
            running,
            thread: Some(thread),
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        self.running
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

/// scripts/test_original_mumble.sh makes the server's network lose packets.
fn bad_network() -> bool {
    std::env::var("BAD_NETWORK").is_ok_and(|v| !v.is_empty())
}

/// Listens until the speech was clear, and returns a clear utterance. Chance can
/// spoil one utterance on a bad network, so there two of three have to be clear.
async fn assert_clear(what: &str, mut listen: impl AsyncFnMut() -> Heard) -> Heard {
    let (needed, allowed) = if bad_network() { (2, 1) } else { (1, 0) };
    let (mut clear, mut unclear) = (0, 0);
    loop {
        let heard = listen().await;
        if heard.is_clear() {
            clear += 1;
            if clear == needed {
                return heard;
            }
            continue;
        }
        unclear += 1;
        let (levels, purity) = (heard.levels(), heard.purity());
        println!("UNCLEAR {what}: levels {levels:?}, purity {purity}");
        assert!(
            unclear <= allowed,
            "{what}: {unclear} unclear, {clear} clear; levels {levels:?}, purity {purity}"
        );
    }
}

/// Swimble speaks a 600 Hz tone for a second; what the original client plays.
async fn heard_by_original(client: &MumbleClient, target: Option<u8>) -> Heard {
    let recorder = original::start(
        "timeout 2.2 parec -d ears.monitor --raw --format=s16le --rate=48000 --channels=2",
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut clock = tokio::time::interval(Duration::from_millis(20));
    for block in 0..50 {
        clock.tick().await;
        let samples = (0..960)
            .map(|i| {
                let t = (block * 960 + i) as f32 / 48000.0;
                (t * 600.0 * std::f32::consts::TAU).sin() * 0.3
            })
            .collect();
        client.push_mic_pcm(samples, target);
    }
    client.finish_mic_stream();
    let bytes = tokio::task::spawn_blocking(|| recorder.wait_with_output().unwrap().stdout)
        .await
        .unwrap();
    let sample = |b: &[u8]| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
    let samples: Vec<[f32; 2]> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| [sample(&b[..2]), sample(&b[2..])])
        .collect();
    Heard::new(&samples, 0, 600.0)
}

/// The original client speaks a 440 Hz tone with push-to-talk; what Swimble plays.
async fn heard_by_swimble(client: &MumbleClient) -> Heard {
    let mut speech = original::start(
        "(sox -q -n -r 48000 -c 1 -b 16 -e signed -t raw - synth 1.6 sine 440 vol 0.4 | pacat -d mic --raw --format=s16le --rate=48000 --channels=1) & \
         sleep 0.3; mumble rpc starttalking; sleep 1; mumble rpc stoptalking; wait",
    );
    let mut heard = Vec::new();
    let mut clock = tokio::time::interval(Duration::from_millis(20));
    for _ in 0..150 {
        clock.tick().await;
        let out = client.pull_speaker_pcm(960);
        heard.extend_from_slice(out.as_chunks::<2>().0);
    }
    let _ = speech.wait();
    Heard::new(&heard, 4800, 440.0)
}

/// Both directions against the original client, not only another Swimble, so a
/// mistake made the same way when sending and receiving can't hide.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run scripts/test_original_mumble.sh"]
async fn original_mumble_client_interoperates() {
    // Murmur never forwards SuperUser's voice, so somebody else speaks.
    let password = Some("swimble-local-acl-fixture");
    let (admin, _) = login("127.0.0.1", 64739, "SuperUser", password).await;
    let (client, inner) = login("127.0.0.1", 64739, "Swimble", None).await;
    let user = |name: &str| {
        let inner = inner.lock().unwrap();
        inner.users.iter().find(|u| u.name == name).cloned()
    };
    wait_for(|| user("Original").is_some() && user("Swimble").is_some()).await;
    let them = user("Original").unwrap().session_id;

    // Voice in the same channel, and that speech is seen to end.
    assert_clear("Swimble hears the original client", async || {
        heard_by_swimble(&client).await
    })
    .await;
    let states = inner.lock().unwrap().talking.clone();
    assert!(states.contains(&(them, TalkingState::Talking)));
    assert_eq!(states.last(), Some(&(them, TalkingState::Passive)));
    assert_clear("the original client hears Swimble", async || {
        heard_by_original(&client, None).await
    })
    .await;

    // Text and an image, both ways.
    client.send_chat_message(0, "<b>bold</b> from Swimble &amp; co".into());
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mP4z8CAFWEXHbQSACj/P8Fu7N9hAAAAAElFTkSuQmCC";
    client.send_chat_message(0, format!("<img src=\"data:image/png;base64,{png}\"/>"));
    client.send_message_to(vec![], vec![], vec![them], "only for you".into());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let text = original::log("UTF8_STRING");
    assert!(text.contains("bold from Swimble & co"), "{text}");
    assert!(text.contains("only for you"), "{text}");
    assert!(original::log("text/html").contains("<img"), "image shown");
    original::run(
        "xdotool mousemove 120 421 click 1 type 'typed <here> & sent'; xdotool key Return",
    );
    wait_for(|| {
        let inner = inner.lock().unwrap();
        let mut messages = inner.chat_messages.iter();
        messages.any(|m| {
            m.sender_session == them && m.html_body.contains("typed &lt;here&gt; &amp; sent")
        })
    })
    .await;

    // Mute, recording and priority speaker.
    original::run("mumble rpc mute");
    wait_for(|| user("Original").unwrap().is_self_muted).await;
    original::run("mumble rpc unmute");
    wait_for(|| !user("Original").unwrap().is_self_muted).await;
    original::run("xdotool mousemove 159 43 click 1; sleep 1; xdotool mousemove 306 105 click 1");
    wait_for(|| user("Original").unwrap().is_recording).await;
    original::run("xdotool mousemove 493 105 click 1; sleep 0.5; xdotool key Escape");
    wait_for(|| !user("Original").unwrap().is_recording).await;
    client.set_recording_state(true);
    admin.set_user_priority_speaker(them, true);
    wait_for(|| user("Original").unwrap().is_priority_speaker).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    client.set_recording_state(false);
    admin.set_user_priority_speaker(them, false);
    let text = original::log("UTF8_STRING").to_lowercase();
    assert!(text.contains("swimble started recording"), "{text}");
    assert!(text.contains("priority speaker"), "{text}");

    // From another channel nothing is heard, except by whisper, shout and listening.
    admin.create_channel(0, "Side".into(), String::new(), 0, false);
    let side = || {
        let inner = inner.lock().unwrap();
        let mut channels = inner.channels.iter();
        channels.find(|c| c.name == "Side").map(|c| c.id)
    };
    wait_for(|| side().is_some()).await;
    client.join_channel(side().unwrap());
    wait_for(|| user("Swimble").unwrap().channel_id != 0).await;
    let heard = heard_by_original(&client, None).await;
    heard.assert_silent("another channel is silent");
    let target = |id, sessions, channel_id| mumble_core::VoiceTargetConfig {
        id,
        sessions,
        channel_id,
        group: None,
        links: false,
        children: false,
    };
    client.set_voice_target(target(1, vec![them], None));
    client.set_voice_target(target(2, vec![], Some(0)));
    assert_clear("whisper", async || {
        heard_by_original(&client, Some(1)).await
    })
    .await;
    assert_clear("shout", async || heard_by_original(&client, Some(2)).await).await;
    let heard = heard_by_swimble(&client).await;
    heard.assert_silent("not listening");
    client.set_channel_listening(0, true);
    wait_for(|| user("Swimble").unwrap().listening_channels == [0]).await;
    assert_clear("listening", async || heard_by_swimble(&client).await).await;
    client.set_channel_listening(0, false);
    client.join_channel(0);
    wait_for(|| user("Swimble").unwrap().channel_id == 0).await;

    // The original stands 4 m to the right, in the same game and then in another.
    client.configure_spatial_audio(false, true, 10);
    for (theirs, same) in [("arena", true), ("elsewhere", false)] {
        let _game = Game::start("arena");
        // Long enough for every utterance below.
        let seconds = if bad_network() { 24 } else { 9 };
        let mut game = original::start(&format!("perl /game.pl {theirs} 5 {seconds}"));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let right = assert_clear("Swimble hears the other player", async || {
            heard_by_swimble(&client).await
        })
        .await
        .balance();
        let left = assert_clear("the original hears the other player", async || {
            heard_by_original(&client, None).await
        })
        .await
        .balance();
        println!("{theirs}: right/left at Swimble {right}, at the original {left}");
        if same {
            assert!(right > 1.3, "they are on Swimble's right: {right}");
            assert!(left < 0.75, "Swimble is on their left: {left}");
        } else {
            assert!((0.95..1.05).contains(&right), "no position: {right}");
            assert!((0.95..1.05).contains(&left), "no position: {left}");
        }
        assert!(game.wait().unwrap().success());
    }
    client.disconnect();
    admin.disconnect();
}

/// UDP stops at the server in the middle of a call and comes back later: voice
/// goes on through TCP, then returns to UDP.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run scripts/test_original_mumble.sh"]
async fn voice_survives_a_udp_outage() {
    let (client, inner) = login("127.0.0.1", 64739, "Swimble", None).await;
    let has_original = || {
        let inner = inner.lock().unwrap();
        inner.users.iter().any(|u| u.name == "Original")
    };
    wait_for(has_original).await;
    let firewall = |change: &str| {
        let server = std::process::Command::new("docker")
            .args(["inspect", "-f", "{{.HostConfig.NetworkMode}}"])
            .arg("swimble-original")
            .output()
            .unwrap();
        let network = String::from_utf8(server.stdout).unwrap();
        let rule = ["INPUT", "-p", "udp", "--dport", "64738", "-j", "DROP"];
        let status = std::process::Command::new("docker")
            .args(["run", "--rm", "--user", "root", "--cap-add", "NET_ADMIN"])
            .args(["--network", network.trim(), "swimble-original-mumble"])
            .args(["iptables", change])
            .args(rule)
            .status();
        assert!(status.unwrap().success());
    };
    let tunnel = |expected: bool| {
        let client = Arc::clone(&client);
        async move {
            let start = std::time::Instant::now();
            while client.get_server_connection_info().using_udp_tunnel != expected {
                let waited = start.elapsed();
                assert!(
                    waited < Duration::from_secs(60),
                    "tunnel stays {}",
                    !expected
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            start.elapsed()
        }
    };
    tunnel(false).await;
    firewall("-A");
    let waited = tunnel(true).await;
    println!("UDP lost: on TCP after {waited:?}");
    // At most 8 s of silence, and the state is refreshed every 5 s.
    assert!(waited < Duration::from_secs(14), "{waited:?}");
    assert_clear("voice through TCP", async || {
        heard_by_original(&client, None).await
    })
    .await;
    // Dropped, not refused: a refusal makes Docker's port forwarding choose a
    // new port, and Murmur ignores a known user's datagrams from another port.
    firewall("-D");
    println!("UDP back: on UDP after {:?}", tunnel(false).await);
    assert_clear("voice through UDP again", async || {
        heard_by_original(&client, None).await
    })
    .await;
    let states = inner.lock().unwrap().connection_statuses.clone();
    let connects = states.iter().filter(|s| **s == ConnectionStatus::Connected);
    assert_eq!(connects.count(), 1, "it never reconnected");
    client.disconnect();
}
