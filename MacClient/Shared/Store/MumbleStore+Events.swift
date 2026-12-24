import Foundation

// What the core reports. Every callback runs on a core thread: it notes which
// connection it belongs to there, and is dropped on the main actor if a newer
// connect or disconnect has happened since.
extension MumbleStore: MumbleEventHandler {
    nonisolated private func onMain(_ apply: @escaping @MainActor @Sendable (MumbleStore) -> Void) {
        let epoch = connectionEpoch.value
        Task { @MainActor [weak self] in
            guard let self, epoch == self.connectionEpoch.value else { return }
            apply(self)
        }
    }

    // MARK: - Connection

    nonisolated public func onConnectionStatusChanged(status: ConnectionStatus) {
        onMain { store in
            guard store.client.getConnectionStatus() == status else { return }
            let wasConnected = store.connectionStatus == .connected
            store.connectionStatus = status
            // Decided once so the audio engine and the retry below always agree.
            let willReconnect = (status == .disconnected || status == .failed) && store.shouldAutoReconnect(wasConnected: wasConnected)
            store.audioEngine.connectionStatusDidChange(status, willReconnect: willReconnect)
            switch status {
            case .connected: store.sessionStarted()
            case .disconnected, .failed: store.sessionEnded(wasConnected: wasConnected, willReconnect: willReconnect)
            case .connecting, .reconnecting: break
            }
        }
    }

    private func sessionStarted() {
        reconnectAttempt = 0
        isReconnectPending = false
        connectionFailure = nil
        lastActivityDate = Date()
        if let bookmark = activeBookmark {
            AppDefaults.standard.set(bookmark.id.uuidString, forKey: "Swimble_LastConnectedBookmarkId")
        }
        // A new server session starts unmuted/undeafened. Keep the microphone closed and
        // re-apply what the user had chosen before any audio can be transmitted.
        audioEngine.isMuted = true
        if isSelfDeafened { client.setSelfDeaf(deafened: true) } else if isSelfMuted { client.setSelfMute(muted: true) }
        do { try audioEngine.start() } catch {
            logWarning(String(localized: "Audio couldn't start: \(error.localizedDescription). You can try again from the audio settings."))
        }
        mySessionId = client.getMySession()
        refreshChannelPermissions()
        applyLocalMuteGate()
        syncAccessTokensToClient()
        Self.platform.pluginConnectionChanged(store: self)
        post(StoreNotice(.connected, String(localized: "Connected to \(activeBookmark?.name ?? "")."), icon: "bolt.fill", tone: .positive))
        finishJoining()
    }

    private func sessionEnded(wasConnected: Bool, willReconnect: Bool) {
        finishRecordingBeforeSessionEnds()
        endIdleAction()
        audioEngine.stop()
        // The session is over (also when the server dropped us): don't keep showing its
        // users/channels, and don't carry its numeric IDs into the next connection.
        channels = []
        channelTree = []
        users = []
        mySessionId = nil
        resetSessionScopedState()
        previouslyLockedChannelIds.removeAll()
        Self.platform.pluginConnectionChanged(store: self)
        if Self.platform.settings.clearChatWindowOnExit { chatMessages.removeAll() }

        let server = activeBookmark?.name ?? ""
        let detail = client.disconnectReason()
        if wasConnected {
            post(StoreNotice(.disconnected, ServerActivity.withReason(String(localized: "Disconnected from \(server)"), detail), icon: "bolt.slash.fill", tone: .negative))
        } else if serverIdentityChallenge == nil {
            // An unknown certificate is a question for the user, not a failure.
            let failure = connectionFailure
            let text = failure.map { "\($0.title) \(detail)" } ?? detail
            logWarning(ServerActivity.withReason(String(localized: "Couldn't connect to \(server)"), text))
        }
        if willReconnect { scheduleAutoReconnect() } else { isReconnectPending = false }
    }

    nonisolated public func onConnectionError(kind: ConnectionErrorKind, message: String) {
        onMain { store in
            store.connectionFailure = ConnectionFailure(kind, detail: message, rejectType: store.client.rejectType())
        }
    }

    nonisolated public func onServerIdentityChallenge(challenge: ServerIdentityChallenge) {
        onMain { store in
            guard let bookmark = store.activeBookmark, bookmark.host == challenge.host, bookmark.port == challenge.port else { return }
            store.reconnectTimer?.invalidate()
            store.isReconnectPending = false
            store.connectionFailure = nil
            store.serverIdentityChallenge = challenge
        }
    }

    nonisolated public func onPingUpdated(tcpMs: Float, udpMs: Float, usingUdpTunnel: Bool) {
        onMain { store in
            // Observation notifies on every write; only write what changed (UDP replies keep
            // the TCP value, so views showing only that one are not invalidated by them).
            if store.tcpPingMs != tcpMs { store.tcpPingMs = tcpMs }
            if store.udpPingMs != udpMs { store.udpPingMs = udpMs }
            if store.usingUdpTunnel != usingUdpTunnel { store.usingUdpTunnel = usingUdpTunnel }
        }
    }

    nonisolated public func onServerConnectionInfoUpdated(info: ServerConnectionInfo) {
        onMain { store in
            if store.connectionInfo != info { store.connectionInfo = info }
            if !info.recordingAllowed && store.recorder.isRecording {
                // The server changed its policy mid-session: stop and keep what was recorded so far.
                store.logWarning(String(localized: "Recording stopped: the server no longer allows it."))
                store.stopRecordingAudio()
            }
        }
    }

    // MARK: - Users and channels

    nonisolated public func onChannelsUpdated(channels: [ChannelInfo]) {
        onMain { store in
            for ch in channels where !ch.canEnter { store.previouslyLockedChannelIds.insert(ch.id) }
            store.channels = channels
            store.refreshChannelPermissions()
            store.applyLocalMuteGate()
            if store.selectedChannelId == nil || !channels.contains(where: { $0.id == store.selectedChannelId }) {
                store.selectedChannelId = store.myChannelId ?? channels.first?.id
            }
            store.rebuildTree()
            store.finishJoining()
        }
    }

    nonisolated public func onUsersUpdated(users: [UserInfo]) {
        onMain { store in
            store.users = users
            if let me = store.myself {
                store.isSelfMuted = me.isSelfMuted
                store.isSelfDeafened = me.isSelfDeafened
                if !me.isSelfDeafened || !me.isSelfMuted { store.muteImpliedByDeafen = false }
            }
            store.applyLocalMuteGate()
            store.applyLocalVolumes()
            store.rebuildTree()
            store.finishJoining()
        }
    }

    nonisolated public func onUserTalkingChanged(sessionId: UInt32, isTalking: Bool, talkingState: TalkingState) {
        onMain { store in
            guard let idx = store.users.firstIndex(where: { $0.sessionId == sessionId }),
                  store.users[idx].isTalking != isTalking || store.users[idx].talkingState != talkingState else { return }
            let wasWhispering = store.users[idx].talkingState == .whisper
            store.users[idx].isTalking = isTalking
            store.users[idx].talkingState = talkingState
            store.updateTreeUser(store.users[idx])
            if isTalking && talkingState == .whisper && !wasWhispering && sessionId != store.mySessionId {
                Self.platform.playWhisperCue()
            }
        }
    }

    /// Something happened on the server; the lists above already show it.
    nonisolated public func onServerEvent(event: ServerEvent) {
        onMain { store in
            switch event.kind {
            case .permissionDenied:
                store.returnRefusedDraft(event.denial)
                if let denial = event.denial { store.failPendingRequests(ServerActivity.text(for: denial)) }
            case .prioritySpeaker where event.target?.isSelf == true:
                Self.platform.playPrioritySpeakerCue(isActive: event.enabled == true)
            case .userMoved where event.target?.isSelf == true:
                store.selectedChannelId = event.channelId ?? store.selectedChannelId
            default: break
            }
            if let notice = ServerActivity.notice(for: event) { store.post(notice) }
        }
    }

    // MARK: - Answers

    nonisolated public func onOperationFinished(result: OperationResult) {
        onMain { store in
            if let problem = store.operations.finished(result) { store.logWarning(problem) }
        }
    }

    nonisolated public func onCommandFailed(command: String, reason: String) {
        onMain { store in
            if store.connectionStatus != .connected { return }
            // Don't flood the chat when many commands fail together (e.g. a full queue).
            guard Date().timeIntervalSince(store.lastCommandFailureLog) > 2 else { return }
            store.lastCommandFailureLog = Date()
            store.logWarning(String(localized: "Couldn't send a request to the server (\(command): \(reason))."))
        }
    }

    nonisolated public func onChannelAclReceived(acl: ChannelAcl) {
        onMain { store in
            guard store.aclChannelId == acl.channelId else { return }
            store.channelAcl = acl
            store.aclState = .loaded
            store.queryUsers(ids: acl.groups.flatMap { $0.add + $0.remove + $0.inheritedMembers } + acl.entries.compactMap(\.userId))
        }
    }

    nonisolated public func onRegisteredUsersUpdated(users: [RegisteredUser]) {
        onMain { store in
            store.registeredUsers = users
            store.registeredUsersState = .loaded
            for user in users { store.resolvedUserNames[user.userId] = user.name }
        }
    }

    nonisolated public func onUsersResolved(users: [ResolvedUser]) {
        onMain { store in
            for user in users { store.resolvedUserNames[user.userId] = user.name }
        }
    }

    nonisolated public func onBanListUpdated(bans: [BanEntryInfo]) {
        onMain { store in
            store.banList = bans
            store.banListState = .loaded
        }
    }

    nonisolated public func onContextActionsUpdated(actions: [ContextActionInfo]) {
        onMain { $0.contextActions = actions }
    }

    nonisolated public func onUserStatsReceived(stats: UserStatsInfo) {
        onMain { store in
            store.currentUserStats = stats
            if store.activeModal != .userStats { store.activeModal = .userStats }
        }
    }

    nonisolated public func onUserTextureChanged(sessionId: UInt32) {
        onMain { $0.avatars.contentChanged(sessionId, fetch: $0.fetchAvatar) }
    }

    nonisolated public func onUserCommentChanged(sessionId: UInt32) {
        onMain { $0.comments.contentChanged(sessionId, fetch: $0.fetchComment) }
    }

    nonisolated public func onChannelDescriptionChanged(channelId: UInt32) {
        onMain { $0.descriptions.contentChanged(channelId, fetch: $0.fetchDescription) }
    }

    /// Audio worker thread; the engine applies it on the main actor.
    nonisolated public func onLocalTransmissionChanged(transmitting: Bool) {
        transmissionEdges.post(transmitting)
    }
}
