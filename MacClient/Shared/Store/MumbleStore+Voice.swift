import Foundation

// Our own mute state, how loud others are, where our voice goes, and recording.
extension MumbleStore {
    // MARK: - Mute and deafen

    /// The microphone is closed while anything says we may not or don't want to speak.
    func applyLocalMuteGate() {
        var closed = isSelfMuted || isSelfDeafened
        if let me = myself {
            closed = closed || me.isMuted || me.isSuppressed || me.isDeafened || me.isSelfMuted || me.isSelfDeafened || !canSpeak(in: me.channelId)
        }
        audioEngine.isMuted = closed
    }

    public func setSelfMute(_ muted: Bool) {
        if muted != isSelfMuted { performHaptic() }
        isSelfMuted = muted
        muteImpliedByDeafen = false
        // Un-muting also un-deafens; the core sends both in one UserState.
        if !muted { isSelfDeafened = false }
        selfStateChangedLocally()
        client.setSelfMute(muted: muted)
        Self.platform.pluginSelfStateChanged(store: self)
        post(StoreNotice(.youMuted, muted ? String(localized: "You are now muted.") : String(localized: "You are now unmuted."),
                         icon: muted ? "mic.slash.fill" : "mic.fill", tone: muted ? .negative : .positive, isOn: muted))
    }

    public func setSelfDeaf(_ deafened: Bool) {
        if deafened != isSelfDeafened { performHaptic() }
        let unmute: Bool
        if deafened {
            // Mumble convention: deafening also mutes.
            if !isSelfDeafened { muteImpliedByDeafen = !isSelfMuted }
            isSelfMuted = true
            unmute = false
        } else {
            unmute = muteImpliedByDeafen
            muteImpliedByDeafen = false
            if unmute { isSelfMuted = false }
        }
        isSelfDeafened = deafened
        selfStateChangedLocally()
        // Murmur never lifts the implied mute on un-deafen. setSelfMute(false)
        // sends self_mute=false and self_deaf=false in a single UserState.
        if unmute { client.setSelfMute(muted: false) } else { client.setSelfDeaf(deafened: deafened) }
        Self.platform.pluginSelfStateChanged(store: self)
        var notice = StoreNotice(.youMuted, deafened ? String(localized: "You are now deafened.") : String(localized: "You are now undeafened."),
                                 icon: deafened ? "speaker.slash.fill" : "speaker.wave.2.fill", tone: deafened ? .negative : .positive, isOn: deafened)
        notice.isDeafen = true
        post(notice)
    }

    /// Applies our own choice at once: the server's copy of our state arrives later,
    /// and until then it must not keep the microphone closed or open.
    private func selfStateChangedLocally() {
        if let index = users.firstIndex(where: { $0.sessionId == mySessionId }) {
            users[index].isSelfMuted = isSelfMuted
            users[index].isSelfDeafened = isSelfDeafened
            updateTreeUser(users[index])
        }
        applyLocalMuteGate()
    }

    public func toggleSelfMute() {
        let wanted = !isSelfMuted
        recordUserActivity()
        // Coming back from an idle mute may already have done it.
        if isSelfMuted != wanted { setSelfMute(wanted) }
    }

    public func toggleSelfDeaf() {
        let wanted = !isSelfDeafened
        recordUserActivity()
        if isSelfDeafened != wanted { setSelfDeaf(wanted) }
    }

    // MARK: - Local settings for other people

    public func localSetting(for user: UserInfo) -> LocalUserSetting {
        if let hash = user.certHash, !hash.isEmpty { return LocalUserSettings.shared[hash] }
        return sessionUserSettings[user.sessionId] ?? LocalUserSetting()
    }

    public func localSetting(sessionId: UInt32) -> LocalUserSetting {
        users.first { $0.sessionId == sessionId }.map(localSetting(for:)) ?? sessionUserSettings[sessionId] ?? LocalUserSetting()
    }

    /// Changes them for the person, not the session: someone with a certificate keeps
    /// them on every server and after a restart.
    public func changeLocalSetting(sessionId: UInt32, _ change: (inout LocalUserSetting) -> Void) {
        var setting = localSetting(sessionId: sessionId)
        change(&setting)
        setting.volume = max(0, min(2, setting.volume.isFinite ? setting.volume : 1))
        if let hash = users.first(where: { $0.sessionId == sessionId })?.certHash, !hash.isEmpty {
            LocalUserSettings.shared[hash] = setting
            for store in MumbleStore.activeStores { store.applyLocalVolumes() }
        } else {
            sessionUserSettings[sessionId] = setting.isDefault ? nil : setting
            applyLocalVolumes()
        }
    }

    /// Tells the core about every volume that differs from what it was last told.
    func applyLocalVolumes() {
        let present = Set(users.map(\.sessionId))
        for session in appliedVolumes.keys where !present.contains(session) { appliedVolumes[session] = nil }
        for session in sessionUserSettings.keys where !present.contains(session) { sessionUserSettings[session] = nil }
        for user in users where user.sessionId != mySessionId {
            let setting = localSetting(for: user), volume = setting.effectiveVolume
            let previous = appliedVolumes[user.sessionId] ?? 1
            guard volume != previous else { continue }
            appliedVolumes[user.sessionId] = volume
            if (volume == 0) != (previous == 0) { Self.platform.pluginLocalMuteChanged(store: self, session: user.sessionId, muted: setting.isMuted) }
            client.setUserLocalVolume(sessionId: user.sessionId, volumeMultiplier: volume)
        }
    }

    public func getUserVolume(sessionId: UInt32) -> Float { localSetting(sessionId: sessionId).effectiveVolume }
    public func setUserVolume(sessionId: UInt32, volume: Float) { changeLocalSetting(sessionId: sessionId) { $0.volume = volume } }
    public func isUserLocallyMuted(sessionId: UInt32) -> Bool { localSetting(sessionId: sessionId).isMuted }
    public func setUserLocallyMuted(sessionId: UInt32, muted: Bool) { changeLocalSetting(sessionId: sessionId) { $0.isMuted = muted } }
    public func isUserTextIgnored(sessionId: UInt32) -> Bool { localSetting(sessionId: sessionId).ignoresText }
    public func toggleIgnoreTextMessages(sessionId: UInt32) { changeLocalSetting(sessionId: sessionId) { $0.ignoresText.toggle() } }
    public func isUserSpeechIgnored(sessionId: UInt32) -> Bool { localSetting(sessionId: sessionId).ignoresSpeech }
    public func toggleIgnoreSpeech(sessionId: UInt32) { changeLocalSetting(sessionId: sessionId) { $0.ignoresSpeech.toggle() } }

    // MARK: - Listening to other channels

    public func setListening(channelId: UInt32, _ listening: Bool) {
        let server = serverPreferenceKey
        let saved = ListenerPreferences.shared
        let before = saved.listeners(server: server)
        var wanted = before
        wanted[channelId] = listening ? (before[channelId] ?? 1) : nil
        saved.set(wanted, server: server)
        let id = track(client.setChannelListening(channelId: channelId, listening: listening),
                       listening ? String(localized: "listen to a channel") : String(localized: "stop listening to a channel"))
        Task {
            // A refused listener isn't asked for again after the next reconnect.
            guard case .refused = await operations.outcome(of: id) else { return }
            var now = saved.listeners(server: server)
            now[channelId] = before[channelId]
            saved.set(now, server: server)
        }
    }

    /// How loud a channel we listen to is: 1 is normal.
    public func listeningVolume(channelId: UInt32) -> Float {
        myself?.listeningVolumes.first { $0.channelId == channelId }?.volume
            ?? ListenerPreferences.shared.listeners(server: serverPreferenceKey)[channelId] ?? 1
    }

    public func setListeningVolume(channelId: UInt32, volume: Float) {
        let volume = max(0, min(2, volume))
        var wanted = ListenerPreferences.shared.listeners(server: serverPreferenceKey)
        wanted[channelId] = volume
        ListenerPreferences.shared.set(wanted, server: serverPreferenceKey)
        client.setChannelListeningVolume(channelId: channelId, volume: volume)
    }

    /// Murmur forgets the listeners of unregistered users, so they are asked for again.
    func restoreListeners() {
        let server = serverPreferenceKey
        var wanted = ListenerPreferences.shared.listeners(server: server)
        let known = Set(channels.map(\.id))
        for (channel, volume) in wanted.sorted(by: { $0.key < $1.key }) where known.contains(channel) {
            if !myListeningChannels.contains(channel) {
                track(client.setChannelListening(channelId: channel, listening: true), String(localized: "listen to a channel again"))
            }
            if volume != 1 { client.setChannelListeningVolume(channelId: channel, volume: volume) }
        }
        // The server remembers them for registered users; keep those too.
        for channel in myListeningChannels where wanted[channel] == nil {
            wanted[channel] = myself?.listeningVolumes.first { $0.channelId == channel }?.volume ?? 1
        }
        ListenerPreferences.shared.set(wanted, server: server)
    }

    // MARK: - Whisper targets and push-to-talk

    public func setupVoiceTarget(config: VoiceTargetConfig) {
        whisperTargetConfig = config
        client.setVoiceTarget(config: config)
    }

    /// Sends our voice to a target until turned off, however the microphone is opened.
    public func setWhispering(_ active: Bool, targetId: UInt8 = 1) {
        chosenTarget = active ? targetId : nil
        applyTransmission()
    }

    /// Whispers to one person until turned off.
    public func whisper(toUser session: UInt32) {
        setupVoiceTarget(config: VoiceTargetConfig(id: 1, sessions: [session], channelId: nil, group: nil, links: false, children: false))
        setWhispering(true, targetId: 1)
    }

    /// Shouts to a channel until turned off.
    public func shout(toChannel id: UInt32, links: Bool = false, children: Bool = false) {
        setupVoiceTarget(config: VoiceTargetConfig(id: 2, sessions: [], channelId: id, group: nil, links: links, children: children))
        setWhispering(true, targetId: 2)
    }

    /// Who hears us while whispering, or nil when it's the channel as usual.
    public var whisperTargetName: String? {
        guard isWhispering, let target = whisperTargetConfig else { return nil }
        if let channel = target.channelId { return channelName(for: channel) }
        return target.sessions.map(userName).formatted(.list(type: .and))
    }

    /// Opens the microphone for one input. `target` is a target set up before.
    public func holdTransmission(_ source: TransmissionSource, target: UInt8? = nil) {
        transmission.hold(source, target: target)
        recordUserActivity()
        applyTransmission()
    }

    public func releaseTransmission(_ source: TransmissionSource) {
        transmission.release(source)
        applyTransmission()
    }

    /// For when key releases can no longer be seen (another window, lost permission).
    public func releaseAllTransmission() {
        transmission.releaseAll()
        applyTransmission()
    }

    public func isTransmissionHeld(_ source: TransmissionSource) -> Bool { transmission.isHeld(source) }

    func applyTransmission() {
        let target = transmission.target ?? chosenTarget
        let active = transmission.isActive
        // Close first when stopping, so nothing said to the old target is sent to the channel.
        if !active && transmissionActive { transmissionActive = false; audioEngine.setPushToTalkActive(false) }
        if target != audioEngine.activeVoiceTargetId {
            audioEngine.activeVoiceTargetId = target
            client.setActiveVoiceTargetId(targetId: target ?? 0)
        }
        if isWhispering != (target != nil) { isWhispering = target != nil }
        if active && !transmissionActive { transmissionActive = true; audioEngine.setPushToTalkActive(true) }
    }

    // MARK: - Recording

    public var isRecordingAudio: Bool { recorder.isRecording }
    public var recordingDuration: TimeInterval { recorder.durationSeconds }

    /// Server policy (ServerConfig.recording_allowed). Until the server says otherwise, recording is allowed.
    public var recordingAllowed: Bool { connectionInfo?.recordingAllowed ?? true }

    /// Why a recording can't start now.
    public var recordingBlockedReason: String? {
        if !recordingAllowed { return String(localized: "This server doesn't allow recording.") }
        if connectionStatus != .connected { return String(localized: "Connect to a server first.") }
        return nil
    }

    public func toggleAudioRecording() {
        if recorder.isRecording { stopRecordingAudio() } else { startRecordingAudio() }
    }

    public func startRecordingAudio() {
        if let reason = recordingBlockedReason {
            logWarning(String(localized: "Can't start recording: \(reason)"))
            return
        }
        do {
            let settings = Self.platform.settings
            let file = try recorder.start(client: client, directory: settings.recordingDirectory, options: settings.recordingOptions)
            client.setRecordingState(recording: true)
            post(StoreNotice(.recording, String(localized: "Recording to \(file.path(percentEncoded: false))."), icon: "record.circle.fill", tone: .caution, isOn: true))
        } catch {
            logWarning(String(localized: "Can't start recording: \(MumbleErrorText.text(for: error))"))
        }
    }

    /// The file is complete when `onRecordingFinished` reports it.
    public func stopRecordingAudio() {
        guard recorder.isRecording else { return }
        recorder.stop()
        client.setRecordingState(recording: false)
    }

    func finishRecordingBeforeSessionEnds() { stopRecordingAudio() }

    /// Also arrives after a disconnect, so it isn't tied to a session.
    nonisolated public func onRecordingFinished(result: RecordingResult) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            let file = URL(fileURLWithPath: result.path)
            self.recorder.finished()
            if let error = result.error {
                self.logWarning(String(localized: "Recording stopped early: \(error). \(file.lastPathComponent) holds what was recorded until then."))
                return
            }
            let length = Duration.seconds(Double(result.frames) / 48_000).formatted(.time(pattern: .minuteSecond))
            var text = String(localized: "Saved recording \(file.lastPathComponent) (\(length)) in \(file.deletingLastPathComponent().path(percentEncoded: false)).")
            if result.droppedFrames > 0 {
                let lost = (Double(result.droppedFrames) / 48_000).formatted(.number.precision(.fractionLength(1)))
                text += " " + String(localized: "The disk was too slow: \(lost) seconds are silent.")
            }
            self.post(StoreNotice(.recording, text, icon: "checkmark.circle.fill", tone: .positive, isOn: false))
        }
    }
}
