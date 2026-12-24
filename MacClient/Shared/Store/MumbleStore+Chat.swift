import Foundation

extension MumbleStore {
    // MARK: - Sending

    /// Sends a message, or returns why it can't be sent; the caller keeps the
    /// text then. The core reports what was really sent, after plugin filters,
    /// so nothing is added to the chat here. `typed` is what the user wrote, before
    /// it became HTML; plugin commands get that.
    @discardableResult
    public func send(_ message: String, to destination: MessageDestination, typed: String? = nil) -> MessageProblem? {
        guard !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        recordUserActivity()
        if case .channel(let channel) = destination,
           // `/name args` lines matching a plugin command never reach the server. They are
           // not offered in private messages, where a reply would go to the channel.
           Self.platform.runPluginChatCommand(store: self, channel: Int32(clamping: channel), line: typed ?? message) { return nil }
        guard connectionStatus == .connected else { return .notConnected }
        if let problem = MessageProblem(client.checkMessage(message: message)) { return problem }
        lastSentDraft = (message, Date())
        switch destination {
        case .channel(let id): client.sendMessageTo(channelIds: [id], treeIds: [], sessions: [], message: message)
        case .tree(let id): client.sendMessageTo(channelIds: [], treeIds: [id], sessions: [], message: message)
        case .users(let sessions): client.sendMessageTo(channelIds: [], treeIds: [], sessions: sessions, message: message)
        }
        return nil
    }

    @discardableResult
    public func sendChatMessage(channelId: UInt32?, message: String) -> MessageProblem? {
        send(message, to: .channel(channelId ?? selectedChannelId ?? 0))
    }

    @discardableResult
    public func sendUserMessage(sessionId: UInt32, message: String) -> MessageProblem? {
        send(message, to: .users([sessionId]))
    }

    /// The server refused the message we just sent: give the text back.
    func returnRefusedDraft(_ denial: Denial?) {
        guard let denial, let sent = lastSentDraft, Date().timeIntervalSince(sent.date) < 5,
              denial.kind == .textTooLong || (denial.permission ?? 0) & ChannelPermission.textMessage.rawValue != 0 else { return }
        refusedDraft = sent.text
        lastSentDraft = nil
    }

    /// "to Lobby", "to Lobby and below", "to Ann and Bob": where a message went, when
    /// that isn't obvious.
    public func destinationText(of message: ChatMessage) -> String? {
        var parts = message.channelIds.map { channelName(for: $0) }
        parts += message.treeIds.map { String(localized: "\(channelName(for: $0)) and its subchannels") }
        parts += message.recipientSessions.map { session in
            session == mySessionId ? String(localized: "you") : userName(session)
        }
        return parts.isEmpty ? nil : parts.formatted(.list(type: .and))
    }

    /// The name of someone in this session, also after they left.
    public func userName(_ session: UInt32) -> String {
        users.first { $0.sessionId == session }.map(displayName) ?? seenNames[session] ?? String(localized: "someone who left")
    }

    // MARK: - The composer

    /// Where the composer sends: what was chosen, else the channel being looked at.
    public var composerDestination: MessageDestination? {
        composerTarget ?? (selectedChannelId ?? myChannelId).map(MessageDestination.channel)
    }

    /// Whom a private reply to this message goes to; nil for our own, the server's,
    /// and people who left. After a reconnect the number may be someone else's.
    public func replyTarget(for message: ChatMessage) -> UInt32? {
        guard !message.fromServer, message.senderSession != 0, message.senderSession != mySessionId,
              users.contains(where: { $0.sessionId == message.senderSession && $0.name == message.senderName }) else { return nil }
        return message.senderSession
    }

    /// Answers a message where it was written: privately, or in its channel.
    /// Returns why that isn't possible.
    public func reply(_ text: String, to message: ChatMessage) -> String? {
        let destination: MessageDestination
        if message.isPrivate {
            guard let sender = replyTarget(for: message) else { return String(localized: "\(message.senderName) left the server.") }
            destination = .users([sender])
        } else {
            guard let channel = message.channelIds.first ?? message.treeIds.first ?? myChannelId else { return String(localized: "You aren't in a channel yet.") }
            destination = .channel(channel)
        }
        return problem(with: destination) ?? send(ChatOutgoingText.html(from: text), to: destination, typed: text)?.text
    }

    /// Opens the composer for a private message (or a channel).
    public func compose(to destination: MessageDestination?) {
        composerTarget = destination
        composerFocusRequests += 1
    }

    /// "Lobby", "Lobby and below", "Ann and Bob".
    public func name(of destination: MessageDestination) -> String {
        switch destination {
        case .channel(let id): channelName(for: id)
        case .tree(let id): String(localized: "\(channelName(for: id)) and its subchannels")
        case .users(let sessions): sessions.map(userName).formatted(.list(type: .and))
        }
    }

    /// Why nothing can be sent there now. A private message never falls back to the channel.
    public func problem(with destination: MessageDestination?) -> String? {
        guard connectionStatus == .connected else { return MessageProblem.notConnected.text }
        switch destination {
        case nil: return String(localized: "You aren't in a channel yet.")
        case .channel(let id), .tree(let id):
            guard let channel = channels.first(where: { $0.id == id }) else { return String(localized: "This channel no longer exists.") }
            // Until the server told us our permissions there, let it decide.
            return channel.permissions == nil || may(.textMessage, in: id) ? nil : String(localized: "You may not send messages to \(channel.name).")
        case .users(let sessions):
            let gone = sessions.filter { session in !users.contains { $0.sessionId == session } }
            guard gone.isEmpty else { return String(localized: "\(gone.map(userName).formatted(.list(type: .and))) left the server.") }
            return nil
        }
    }

    /// The whole conversation as plain text, for saving.
    public func chatLog() -> String {
        chatEntries.map { entry in
            let time = Date(timeIntervalSince1970: Double(entry.message.timestamp) / 1000).formatted(date: .numeric, time: .standard)
            if let notice = entry.notice { return "[\(time)] \(notice.text)" }
            let target = entry.destination.map { " → \($0)" } ?? ""
            return "[\(time)] \(entry.message.senderName)\(target): \(plainChatText(fromHTML: entry.message.htmlBody))"
        }.joined(separator: "\n")
    }

    public func markChatRead() {
        guard isChatBeingRead else { return }
        unreadMessageCount = 0
        updateDockBadge()
    }

    private var isChatBeingRead: Bool {
        chatVisible && Self.platform.isAppActive && Self.platform.pttFocusedStore === self
    }

    // MARK: - Receiving

    nonisolated public func onChatMessage(message: ChatMessage) {
        let epoch = connectionEpoch.value
        Task { @MainActor [weak self] in
            guard let self, epoch == self.connectionEpoch.value else { return }
            let isMine = message.senderSession == self.mySessionId && !message.fromServer
            let sender = message.fromServer ? LocalUserSetting() : self.localSetting(sessionId: message.senderSession)
            if sender.ignoresText && !isMine { return }
            self.appendMessage(message)
            if message.fromServer {
                // The server's own CELT warning reads as if Swimble were broken;
                // explain what it means for this client right under it.
                if message.htmlBody.contains("support the CELT codec") {
                    self.logSystemMessage(String(localized: "Swimble uses the Opus codec, the standard in current Mumble clients. Only people whose clients send the old CELT codec can't be heard, and can't hear you; everyone using Opus is unaffected."))
                }
                return
            }
            guard !isMine else { Self.platform.ownMessageSent(plainChatText(fromHTML: message.htmlBody)); return }
            if self.isChatBeingRead { self.unreadMessageCount = 0 } else { self.unreadMessageCount += 1 }
            self.updateDockBadge()
            let name = self.users.first { $0.sessionId == message.senderSession }.map(self.displayName) ?? message.senderName
            var notice = StoreNotice.message(sender: name, body: plainChatText(fromHTML: message.htmlBody), isPrivate: message.isPrivate)
            notice.isSilent = sender.ignoresSpeech
            notice.message?.original = message
            self.post(notice)
        }
    }

    // MARK: - Plugin lines and cards

    /// A unique, increasing timestamp so plugin cards can be found by their line.
    private func nextPluginLineTimestamp() -> UInt64 {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        lastPluginLineTimestamp = max(now, lastPluginLineTimestamp + 1)
        return lastPluginLineTimestamp
    }

    /// A plugin line in this window's chat (Mumble API `log`, server-action attribution).
    @discardableResult
    public func appendPluginChatLine(pluginName: String, html: String) -> UInt64 {
        let timestamp = nextPluginLineTimestamp()
        chatMessages.append(ChatMessage(
            senderSession: 0, senderName: pluginName, channelId: selectedChannelId ?? myChannelId, recipientSession: nil,
            htmlBody: html, timestamp: timestamp, channelIds: [], treeIds: [], recipientSessions: [], isPrivate: false, fromServer: false))
        return timestamp
    }

    /// A local-only plugin card; the chat shows its title until a renderer looks it up by timestamp.
    public func appendPluginChatCard(_ card: PluginChatCard) {
        let timestamp = appendPluginChatLine(pluginName: card.pluginName, html: escapedChatHTML(card.title ?? String(localized: "Message card")))
        pluginChatCards[timestamp] = card
        if pluginChatCards.count > 200, let oldest = pluginChatCards.keys.min() { pluginChatCards.removeValue(forKey: oldest) }
    }
}
