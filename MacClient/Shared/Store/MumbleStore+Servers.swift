import Foundation

extension MumbleStore {
    // MARK: - Server Ping Operations

    /// Status pings are UDP and would go around a proxy, showing the user's
    /// address to every saved server, so there are none while one is set.
    public static var pingsDirectly: Bool { platform.settings.proxyConfiguration.kind == .none }

    nonisolated public static func cleanServerHost(_ host: String) -> String {
        let value = host.trimmingCharacters(in: .whitespacesAndNewlines)
        if let components = URLComponents(string: value.contains("://") ? value : "mumble://\(value)"),
           let hostname = components.host, !hostname.isEmpty {
            return hostname.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        }
        return value.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
    }

    public static func pingKey(host: String, port: UInt16) -> String {
        let cleanHost = cleanServerHost(host).lowercased()
        return "\(cleanHost):\(port)"
    }

    public func pingKey(for bookmark: ServerBookmark) -> String {
        Self.pingKey(host: bookmark.host, port: bookmark.port)
    }

    public func pingBookmark(_ bookmark: ServerBookmark) async {
        let cleanHost = Self.cleanServerHost(bookmark.host)
        guard !cleanHost.isEmpty, Self.pingsDirectly else { return }
        let key = pingKey(for: bookmark)

        do {
            let info = try await pingMumbleServer(host: cleanHost, port: bookmark.port, timeoutMs: 3000)
            self.serverPingResults[key] = info
            self.serverPingFailed[key] = false
        } catch is CancellationError {
            // Task was cancelled (e.g. view disappeared or refresh triggered); do not mark as failed
        } catch {
            if !Task.isCancelled {
                self.serverPingResults[key] = nil
                self.serverPingFailed[key] = true
            }
        }
    }

    public func pingAllBookmarks() {
        guard !isPingingServers, Self.pingsDirectly else { return }
        isPingingServers = true
        var list = self.bookmarks
        if let last = self.lastUsedBookmark, let idx = list.firstIndex(where: { $0.id == last.id }), idx > 0 {
            list.remove(at: idx)
            list.insert(last, at: 0)
        }
        Task { [weak self] in
            await withTaskGroup(of: (String, ServerPingInfo?).self) { group in
                for bookmark in list {
                    let cleanHost = Self.cleanServerHost(bookmark.host)
                    guard !cleanHost.isEmpty else { continue }
                    let port = bookmark.port
                    let key = Self.pingKey(host: cleanHost, port: port)
                    group.addTask {
                        do {
                            let info = try await pingMumbleServer(host: cleanHost, port: port, timeoutMs: 3000)
                            return (key, info)
                        } catch {
                            return (key, nil)
                        }
                    }
                }
                for await (key, info) in group {
                    await MainActor.run { [weak self] in
                        guard let self = self else { return }
                        if let info = info {
                            self.serverPingResults[key] = info
                            self.serverPingFailed[key] = false
                        } else {
                            self.serverPingResults[key] = nil
                            self.serverPingFailed[key] = true
                        }
                    }
                }
            }
            await MainActor.run { [weak self] in
                self?.isPingingServers = false
            }
        }
    }

    /// Re-pings the bookmarks every 25 s. The pings are only used while disconnected, so
    /// the timer only exists then (armed and disarmed from `connectionStatus` changes).
    func startBackgroundPingTimer() {
        guard connectionStatus == .disconnected, !isShutDown else {
            backgroundPingTimer?.invalidate(); backgroundPingTimer = nil
            return
        }
        guard backgroundPingTimer == nil else { return }
        let timer = Timer.scheduledTimer(withTimeInterval: 25.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self = self, self.connectionStatus == .disconnected, !self.bookmarks.isEmpty else { return }
                self.pingAllBookmarks()
            }
        }
        timer.tolerance = 2.5
        backgroundPingTimer = timer
    }

    /// Timers that only run in some connection states.
    func updateStatusTimers() {
        startBackgroundPingTimer()
        rearmIdleTimer()
    }

    // MARK: - Server Access Tokens Management

    /// Tokens belong to one server. Nothing is stored or sent while no server is active.
    private var accessTokenServerKey: String? { activeBookmark.map { _ in serverPreferenceKey } }

    public func addAccessToken(_ token: String) {
        let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let key = accessTokenServerKey else { return }
        accessTokens = KeychainHelper.updateAccessTokens(serverKey: key) { if !$0.contains(trimmed) { $0.append(trimmed) } }
        client.setTokens(tokens: accessTokens)
    }

    public func removeAccessToken(_ token: String) {
        guard let key = accessTokenServerKey else { return }
        accessTokens = KeychainHelper.updateAccessTokens(serverKey: key) { $0.removeAll { $0 == token } }
        client.setTokens(tokens: accessTokens)
    }

    public func removeAccessToken(at index: Int) {
        guard index >= 0 && index < accessTokens.count else { return }
        removeAccessToken(accessTokens[index])
    }

    /// Explicit, user-confirmed assignment of pre-update global tokens to the current server.
    public func adoptLegacyTokensForCurrentServer() {
        guard let key = accessTokenServerKey, !legacyUnassignedTokens.isEmpty else { return }
        let legacy = legacyUnassignedTokens
        accessTokens = KeychainHelper.updateAccessTokens(serverKey: key) { list in
            for t in legacy where !list.contains(t) { list.append(t) }
        }
        KeychainHelper.clearLegacyUnassignedTokens()
        legacyUnassignedTokens = []
        client.setTokens(tokens: accessTokens)
    }

    public func discardLegacyTokens() {
        KeychainHelper.clearLegacyUnassignedTokens()
        legacyUnassignedTokens = []
    }

    func loadAccessTokens() {
        KeychainHelper.migrateLegacyAccessTokens()
        legacyUnassignedTokens = KeychainHelper.loadLegacyUnassignedTokens()
        accessTokens = []
    }

    /// Reloads the active server's tokens (or none) and pushes exactly that list to the client.
    func syncAccessTokensToClient() {
        accessTokens = accessTokenServerKey.map { KeychainHelper.loadAccessTokens(serverKey: $0) } ?? []
        client.setTokens(tokens: accessTokens)
    }

    // MARK: - Saved servers

    /// Runs an edit of the shared list and reports a failure in this window's log.
    @discardableResult
    private func editBookmarks(_ edit: (BookmarkStore) throws -> Void) -> Bool {
        do { try edit(.shared); return true } catch { logWarning(error.localizedDescription); return false }
    }

    @discardableResult
    public func addBookmark(_ bookmark: ServerBookmark) -> Bool { editBookmarks { try $0.add(bookmark) } }
    @discardableResult
    public func saveBookmark(_ bookmark: ServerBookmark) -> Bool { editBookmarks { try $0.update(bookmark) } }
    public func deleteBookmark(_ bookmark: ServerBookmark) { editBookmarks { try $0.delete(bookmark.id) } }
    public func toggleFavoriteBookmark(_ bookmark: ServerBookmark) {
        editBookmarks { try $0.setFavorite(bookmark.id, !($0.bookmark(id: bookmark.id)?.isFavorite ?? bookmark.isFavorite)) }
    }

    /// Uses this certificate for every connection opened from now on, in all windows.
    public func updateClientIdentity(_ newIdentity: ClientIdentity) async throws {
        try await IdentityStore.shared.replace(with: newIdentity)
    }

    // MARK: - mumble:// links

    public func handleMumbleLink(_ linkInfo: MumbleLinkInfo) {
        pendingTargetChannelPath = linkInfo.channelPath.isEmpty ? nil : linkInfo.channelPath
        let isSameServer = connectionStatus == .connected
            && activeBookmark?.host.caseInsensitiveCompare(linkInfo.host) == .orderedSame
            && activeBookmark?.port == linkInfo.port
        if isSameServer { followPendingPath(); return }

        let fallbackUser = bookmarks.first?.username ?? "User"
        let bookmark: ServerBookmark
        if let existing = bookmarks.first(where: { $0.host.caseInsensitiveCompare(linkInfo.host) == .orderedSame && $0.port == linkInfo.port }) {
            var merged = existing
            if let u = linkInfo.username, !u.isEmpty { merged.username = u }
            if let p = linkInfo.password, !p.isEmpty { merged.password = p }
            bookmark = merged
        } else {
            let newBm = linkInfo.makeBookmark(fallbackUsername: fallbackUser)
            addBookmark(newBm)
            bookmark = newBm
        }
        connect(bookmark: bookmark)
    }

    /// Goes to the channel a link names, or says why it can't.
    func followPendingPath() {
        guard let path = pendingTargetChannelPath, !path.isEmpty else { return }
        navigateToChannel(path: path)
    }

    public func navigateToChannel(path: [String]) {
        guard !path.isEmpty else { return }
        pendingTargetChannelPath = nil
        let shown = path.joined(separator: " › ")
        switch ChannelPath.resolve(path, in: channels) {
        case .found(let channel):
            if channel.id == myChannelId { selectedChannelId = channel.id } else { joinChannel(channelId: channel.id) }
        case .missing(let name):
            logWarning(String(localized: "The link leads to “\(shown)”, but there is no channel “\(name)” there. You weren't moved."))
        case .ambiguous(let name):
            logWarning(String(localized: "The link leads to “\(shown)”, but several channels are called “\(name)”. You weren't moved."))
        }
    }

    public func findChannel(byPath components: [String]) -> ChannelInfo? {
        if case .found(let channel) = ChannelPath.resolve(components, in: channels) { channel } else { nil }
    }
}
