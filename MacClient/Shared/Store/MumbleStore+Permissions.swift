import Foundation

/// Something a user may want to do to another user (or to themself).
public enum UserAction: CaseIterable, Sendable {
    case message, muteOrDeafen, prioritySpeaker, move, kick, ban, register, resetContent
}

// The only place that decides which commands are offered. Menus, toolbars, dialogs
// and drag and drop all ask here; the server still has the last word.
extension MumbleStore {
    /// Whether the server gave us `permission` in the channel. False until it told us.
    public func may(_ permission: ChannelPermission, in channelId: UInt32) -> Bool {
        guard connectionStatus == .connected,
              let granted = channels.first(where: { $0.id == channelId })?.permissions else { return false }
        return granted & permission.rawValue != 0
    }

    /// Mirrors what Murmur checks for the message each action sends.
    public func may(_ action: UserAction, _ user: UserInfo) -> Bool {
        guard connectionStatus == .connected else { return false }
        let isMe = user.sessionId == mySessionId
        // The SuperUser account can't be kicked, banned or reset.
        let isSuperUser = user.userId == 0
        switch action {
        case .message: return !isMe
        case .muteOrDeafen, .prioritySpeaker: return may(.muteDeafen, in: user.channelId)
        case .move: return isMe || may(.move, in: user.channelId)
        case .kick: return !isMe && !isSuperUser && (may(.kick, in: 0) || may(.ban, in: 0))
        case .ban: return !isMe && !isSuperUser && may(.ban, in: 0)
        case .register: return user.userId == nil && user.certHash != nil && may(isMe ? .selfRegister : .register, in: 0)
        case .resetContent: return !isMe && may(.resetUserContent, in: 0)
        }
    }

    public func mayMove(_ user: UserInfo, to channel: ChannelInfo) -> Bool {
        guard user.channelId != channel.id, may(.move, user) else { return false }
        return user.sessionId == mySessionId ? channel.canEnter : true
    }

    public var maySelfRegister: Bool { myself.map { may(.register, $0) } ?? false }
    public var mayBePrioritySpeaker: Bool { myself.map { may(.prioritySpeaker, $0) } ?? false }

    /// Reading and changing a channel's access rules.
    public func mayEditAccessRules(in channelId: UInt32) -> Bool { may(.write, in: channelId) || may(.write, in: 0) }

    public func mayCreateSubchannel(in channelId: UInt32, temporary: Bool) -> Bool {
        may(temporary ? .makeTempChannel : .makeChannel, in: channelId)
    }

    public func mayLinkWithOwnChannel(_ channelId: UInt32) -> Bool {
        guard let own = myChannelId, own != channelId else { return false }
        return may(.linkChannel, in: channelId) && may(.linkChannel, in: own)
    }

    // MARK: - Dragging users

    /// Identifies a dragged user for as long as this connection lasts.
    public func dragItem(for user: UserInfo) -> DraggedUser {
        DraggedUser(window: instanceID, connection: connectionEpoch.value, sessionId: user.sessionId)
    }

    /// Moves a dropped user. Session numbers mean nothing on another server, so
    /// a user dragged from another window, or from before a reconnect, is refused.
    @discardableResult
    public func drop(_ item: DraggedUser, into channel: ChannelInfo) -> Bool {
        guard item.window == instanceID, item.connection == connectionEpoch.value,
              let user = users.first(where: { $0.sessionId == item.sessionId }) else {
            logWarning(String(localized: "That user belongs to another server, so nobody was moved."))
            return false
        }
        guard user.channelId != channel.id else { return false }
        guard mayMove(user, to: channel) else {
            post(StoreNotice(.permissionDenied, String(localized: "You may not move \(displayName(user)) to \(channel.name)."), icon: "lock.fill", tone: .negative))
            return false
        }
        if user.sessionId == mySessionId { joinChannel(channelId: channel.id) } else { moveUser(sessionId: user.sessionId, channelId: channel.id) }
        return true
    }

    // MARK: - Naming the session

    /// What to call this window: the server's name, or the app's without one.
    public var sessionTitle: String {
        if let server = activeBookmark { return server.name.isEmpty ? server.host : server.name }
        return "Swimble"
    }

    /// A `mumble://` link to a channel, without any user name or password.
    public func link(toChannel id: UInt32) -> URL? {
        guard let server = activeBookmark else { return nil }
        var parts = URLComponents()
        parts.scheme = "mumble"
        parts.host = server.host
        if server.port != 64738 { parts.port = Int(server.port) }
        let names = ChannelPath.components(of: id, in: channels).map { name in
            name.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))) ?? name
        }
        parts.percentEncodedPath = "/" + names.joined(separator: "/")
        parts.queryItems = [URLQueryItem(name: "version", value: "1.2.0")]
        return parts.url
    }
}

/// A user being dragged within one server window.
public struct DraggedUser: Codable, Equatable, Sendable {
    public let window: UUID
    public let connection: UInt64
    public let sessionId: UInt32
}
