import Foundation

/// What to go back to when the user returns from an idle action.
struct IdleRestore {
    var wasMuted: Bool
    var wasDeafened: Bool
    /// Only set when the idle action moved the user.
    var channel: (from: UInt32, to: UInt32)?
}

// Idle means: nothing said, no key, click or movement on this device, and nothing
// done in the app for the chosen time. The action runs once; coming back undoes it
// if the user chose so.
extension MumbleStore {
    public func recordUserActivity() {
        lastActivityDate = Date()
        guard idleRestore != nil else { return }
        if Self.platform.settings.undoIdleActionOnActivity { endIdleAction() } else { idleRestore = nil }
        rearmIdleTimer()
    }

    /// Back to how things were before the idle action.
    func endIdleAction() {
        guard let restore = idleRestore else { return }
        idleRestore = nil
        guard connectionStatus == .connected else {
            isSelfMuted = restore.wasMuted
            isSelfDeafened = restore.wasDeafened
            return
        }
        if isSelfDeafened != restore.wasDeafened { setSelfDeaf(restore.wasDeafened) }
        if isSelfMuted != restore.wasMuted { setSelfMute(restore.wasMuted) }
        // Someone who was moved on, or whose channel is gone, stays where they are.
        if let channel = restore.channel, myChannelId == channel.to, channels.contains(where: { $0.id == channel.from }) {
            track(client.joinChannel(channelId: channel.from), String(localized: "return from the AFK channel"))
        }
    }

    private var idleSeconds: TimeInterval {
        min(Date().timeIntervalSince(lastActivityDate), Self.platform.secondsSinceUserInput ?? .infinity)
    }

    /// One-shot timer at the earliest moment the user can be idle. Activity just moves the
    /// deadline: a timer that fires too early re-arms itself. While the idle action is in
    /// effect it looks for the user's return instead.
    public func rearmIdleTimer() {
        idleTimer?.invalidate(); idleTimer = nil
        guard !isShutDown, connectionStatus == .connected else { return }
        let timeout = Double(Self.platform.settings.idleActionTimeoutMinutes * 60)
        guard timeout > 0, Self.platform.settings.idleActionType != .doNothing else { return }
        let wait: TimeInterval
        if idleRestore != nil {
            // Without system-wide input times, only actions in the app end it.
            guard Self.platform.secondsSinceUserInput != nil else { return }
            wait = 3
        } else {
            wait = max(1, timeout - idleSeconds)
        }
        let timer = Timer(timeInterval: wait, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.idleTimer = nil
                self.checkIdle(timeout: timeout)
                self.rearmIdleTimer()
            }
        }
        timer.tolerance = min(5, wait / 4)
        RunLoop.main.add(timer, forMode: .common)
        idleTimer = timer
    }

    func checkIdle(timeout: TimeInterval) {
        guard connectionStatus == .connected else { return }
        if idleRestore != nil {
            if let since = Self.platform.secondsSinceUserInput, since < 4 { recordUserActivity() }
            return
        }
        guard idleSeconds >= timeout else { return }
        beginIdleAction(minutes: Int(timeout / 60))
    }

    private func beginIdleAction(minutes: Int) {
        var restore = IdleRestore(wasMuted: isSelfMuted, wasDeafened: isSelfDeafened)
        switch Self.platform.settings.idleActionType {
        case .doNothing: return
        case .muteSelf:
            if !isSelfMuted { setSelfMute(true) }
            logSystemMessage(String(localized: "Muted after \(minutes) minutes without activity."), icon: "mic.slash.fill")
        case .deafenSelf:
            if !isSelfDeafened { setSelfDeaf(true) }
            logSystemMessage(String(localized: "Deafened after \(minutes) minutes without activity."), icon: "speaker.slash.fill")
        case .setAfk:
            if !isSelfMuted { setSelfMute(true) }
            let name = Self.platform.settings.afkChannelName.trimmingCharacters(in: .whitespacesAndNewlines)
            if let channel = afkChannel(named: name), channel.canEnter, let from = myChannelId {
                if channel.id != from {
                    restore.channel = (from, channel.id)
                    track(client.joinChannel(channelId: channel.id), String(localized: "move to the AFK channel"))
                }
                logSystemMessage(String(localized: "Muted and moved to \(channel.name) after \(minutes) minutes without activity."), icon: "moon.fill")
            } else {
                logSystemMessage(String(localized: "Muted after \(minutes) minutes without activity. This server has no channel “\(name)” you can enter."), icon: "moon.fill")
            }
        }
        idleRestore = restore
    }

    /// The user names it in the settings: a path from the root ("Lobby/AFK"), or
    /// a name that only one channel has.
    func afkChannel(named name: String) -> ChannelInfo? {
        guard !name.isEmpty else { return nil }
        let path = name.split(separator: "/").map { $0.trimmingCharacters(in: .whitespaces) }
        if case .found(let channel) = ChannelPath.resolve(path, in: channels), channel.id != 0 { return channel }
        let matches = channels.filter { $0.id != 0 && $0.name.caseInsensitiveCompare(name) == .orderedSame }
        return matches.count == 1 ? matches[0] : nil
    }
}
