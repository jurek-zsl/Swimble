import Foundation

// Changing channels, users, access rules, registrations and bans. Each change is
// a request: the server answers, and only then does anything here say it worked.
extension MumbleStore {
    /// Remembers a request the core just sent, so its result can be shown.
    @discardableResult
    func track(_ id: UInt64, _ label: String) -> UInt64 {
        operations.started(id, label: label)
        return id
    }

    /// How the request ended. Call it right after making the request.
    public func outcome(of id: UInt64) async -> OperationOutcome { await operations.outcome(of: id) }

    // MARK: - Channels

    @discardableResult
    public func joinChannel(channelId: UInt32) -> UInt64 {
        performHaptic()
        recordUserActivity()
        selectedChannelId = channelId
        return track(client.joinChannel(channelId: channelId), String(localized: "join \(channelName(for: channelId))"))
    }

    /// Joins, or says why the channel is closed to us.
    public func tryJoin(_ channel: ChannelInfo) {
        guard channel.canEnter else {
            post(StoreNotice(.permissionDenied, String(localized: "You can't enter \(channel.name): it is locked."), icon: "lock.fill", tone: .negative))
            return
        }
        joinChannel(channelId: channel.id)
    }

    @discardableResult
    public func createChannel(parentId: UInt32, name: String, description: String = "", position: Int32 = 0, isTemporary: Bool = false) -> UInt64 {
        track(client.createChannel(parentId: parentId, name: name, description: description, position: position, isTemporary: isTemporary),
              String(localized: "create \(name)"))
    }

    @discardableResult
    public func editChannel(_ channel: ChannelInfo, name: String, parent: UInt32?, position: Int32, maxUsers: UInt32) -> UInt64 {
        track(client.editChannel(channelId: channel.id, name: name, parent: parent, position: position, maxUsers: maxUsers),
              String(localized: "edit \(channel.name)"))
    }

    @discardableResult
    public func setChannelDescription(channelId: UInt32, description: String) -> UInt64 {
        track(client.setChannelDescription(channelId: channelId, description: description), String(localized: "change the description"))
    }

    @discardableResult
    public func removeChannel(channelId: UInt32) -> UInt64 {
        track(client.removeChannel(channelId: channelId), String(localized: "remove \(channelName(for: channelId))"))
    }

    public func setChannelLink(channelId: UInt32, otherId: UInt32, linked: Bool) {
        track(client.setChannelLink(channelId: channelId, otherId: otherId, linked: linked),
              linked ? String(localized: "link channels") : String(localized: "unlink channels"))
    }

    public func unlinkChannel(channelId: UInt32) {
        track(client.unlinkChannel(channelId: channelId), String(localized: "unlink channels"))
    }

    // MARK: - Our own profile

    public var isSelfRegistered: Bool { myself.map { ($0.userId ?? 0) > 0 } ?? false }

    @discardableResult
    public func registerUser(sessionId: UInt32? = nil) -> UInt64 {
        track(client.registerUser(sessionId: sessionId), String(localized: "register a user"))
    }

    public func registerSelf() { registerUser(sessionId: nil) }

    @discardableResult
    public func setComment(comment: String) -> UInt64 {
        track(client.setComment(comment: comment), String(localized: "change your comment"))
    }

    @discardableResult
    public func setAvatar(data: Data) -> UInt64 { report(client.setAvatar(texture: data), String(localized: "change your avatar"), done: String(localized: "Your avatar was updated.")) }

    @discardableResult
    public func removeAvatar() -> UInt64 { report(client.removeAvatar(), String(localized: "remove your avatar"), done: String(localized: "Your avatar was removed.")) }

    /// Logs `done` once the server accepted the change.
    private func report(_ id: UInt64, _ label: String, done: String) -> UInt64 {
        track(id, label)
        Task {
            let outcome = await outcome(of: id)
            if outcome.succeeded { logSystemMessage(done, icon: "checkmark.circle.fill") } else if case .failed(let problem) = outcome { logWarning(problem) }
        }
        return id
    }

    // MARK: - Other users

    public var isMyPrioritySpeaker: Bool { myself?.isPrioritySpeaker ?? false }

    public func toggleSelfPrioritySpeaker() {
        guard let myId = mySessionId else { return }
        setUserPrioritySpeaker(sessionId: myId, priority: !isMyPrioritySpeaker)
    }

    public func setUserPrioritySpeaker(sessionId: UInt32, priority: Bool) {
        track(client.setUserPrioritySpeaker(sessionId: sessionId, priority: priority), String(localized: "change priority speaker"))
    }

    public func setUserServerMuteDeaf(sessionId: UInt32, mute: Bool, deaf: Bool) {
        track(client.setUserServerMuteDeaf(sessionId: sessionId, mute: mute, deaf: deaf), String(localized: "mute or deafen a user"))
    }

    public func moveUser(sessionId: UInt32, channelId: UInt32) {
        track(client.moveUser(sessionId: sessionId, channelId: channelId), String(localized: "move a user"))
    }

    public func kickUser(sessionId: UInt32, reason: String? = nil) {
        track(client.kickUser(sessionId: sessionId, reason: reason), String(localized: "kick a user"))
    }

    /// Banning only the certificate or only the address needs a 1.6 server
    /// (`connectionInfo.selectiveBans`).
    public func banUser(sessionId: UInt32, reason: String? = nil, certificate: Bool = true, address: Bool = true) {
        do {
            track(try client.banUser(sessionId: sessionId, reason: reason, banCertificate: certificate, banAddress: address), String(localized: "ban a user"))
        } catch {
            logWarning(MumbleErrorText.text(for: error))
        }
    }

    public func resetUserComment(sessionId: UInt32) {
        track(client.resetUserComment(sessionId: sessionId), String(localized: "remove a comment"))
    }

    public func resetUserAvatar(sessionId: UInt32) {
        track(client.resetUserAvatar(sessionId: sessionId), String(localized: "remove an avatar"))
    }

    /// Tells the server that one of its own menu items was chosen.
    public func triggerContextAction(_ action: ContextActionInfo, session: UInt32? = nil, channel: UInt32? = nil) {
        track(client.triggerContextAction(action: action.action, sessionId: session, channelId: channel), action.title)
    }

    public func requestUserStats(sessionId: UInt32, statsOnly: Bool = false) {
        client.requestUserStats(sessionId: sessionId, statsOnly: statsOnly)
    }

    // MARK: - Lists that arrive later

    /// How long a list may take. Murmur answers at once or not at all.
    private static let answerTimeout = Duration.seconds(10)

    private func expectAnswer(_ state: ReferenceWritableKeyPath<MumbleStore, RequestState>) {
        self[keyPath: state] = .loading
        let epoch = connectionEpoch.value
        Task { [weak self] in
            try? await Task.sleep(for: Self.answerTimeout)
            guard let self, epoch == self.connectionEpoch.value, self[keyPath: state] == .loading else { return }
            self[keyPath: state] = .failed(String(localized: "The server didn't answer. You may not be allowed to see this."))
        }
    }

    /// A denial isn't tied to a request by the protocol; whatever is still
    /// loading is what it refers to.
    func failPendingRequests(_ reason: String) {
        for state in [\MumbleStore.aclState, \.registeredUsersState, \.banListState] where self[keyPath: state] == .loading {
            self[keyPath: state] = .failed(reason)
        }
    }

    public func requestChannelAcl(channelId: UInt32) {
        channelAcl = nil
        aclChannelId = channelId
        expectAnswer(\.aclState)
        client.requestChannelAcl(channelId: channelId)
    }

    /// Why these rules can't be saved, if so. Newer servers stop working when a
    /// rule names a group that doesn't exist, so such rules are never sent.
    public func problem(with acl: ChannelAcl) -> String? {
        let missing = client.undefinedAclGroups(acl: acl)
        guard !missing.isEmpty else { return nil }
        return String(localized: "Some rules are for groups that don't exist: \(missing.formatted(.list(type: .and))). Add them under Groups, or change the rules.")
    }

    @discardableResult
    public func setChannelAcl(_ acl: ChannelAcl) -> UInt64 {
        track(client.setChannelAcl(acl: acl), String(localized: "change access rules"))
    }

    /// Asks for the names of registered users and for the numbers of names;
    /// answers arrive in `resolvedUserNames`.
    public func queryUsers(ids: [UInt32], names: [String] = []) {
        let unknown = ids.filter { resolvedUserNames[$0] == nil }
        if !unknown.isEmpty || !names.isEmpty { client.queryUsers(ids: unknown, names: names) }
    }

    public func requestRegisteredUsers() {
        guard connectionStatus == .connected else { return }
        expectAnswer(\.registeredUsersState)
        client.requestRegisteredUsers()
    }

    @discardableResult
    public func removeRegisteredUser(userId: UInt32) -> UInt64 {
        track(client.removeRegisteredUser(userId: userId), String(localized: "remove a registration"))
    }

    @discardableResult
    public func renameRegisteredUser(userId: UInt32, newName: String) -> UInt64 {
        track(client.renameRegisteredUser(userId: userId, newName: newName.trimmingCharacters(in: .whitespacesAndNewlines)),
              String(localized: "rename a registered user"))
    }

    public func requestBanList() {
        guard connectionStatus == .connected else { return }
        expectAnswer(\.banListState)
        client.requestBanList()
    }

    /// Replaces the server's list with `bans`. `base` is the list the edit started
    /// from; if the server's changed since, nothing is written.
    public func updateBanList(from base: [BanEntryInfo], to bans: [BanEntryInfo]) async -> OperationOutcome {
        do {
            let id = track(try client.updateBanList(base: base, bans: bans), String(localized: "change the ban list"))
            return await outcome(of: id)
        } catch {
            return .failed(MumbleErrorText.text(for: error))
        }
    }
}
