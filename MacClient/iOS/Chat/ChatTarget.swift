import Foundation
import Observation

/// Who the chat composer sends to.
enum ChatTarget: Hashable, Sendable {
    /// The channel you are in.
    case currentChannel
    /// One user, privately.
    case user(sessionId: UInt32, name: String)

    /// Where a message would go now. A private target whose user has left stays
    /// unavailable rather than falling back to the channel, so nothing meant
    /// for one person is ever posted to everyone.
    func destination(myChannelId: UInt32?, onlineSessions: Set<UInt32>) -> ChatDestination {
        switch self {
        case .currentChannel:
            guard let myChannelId else { return .unavailable(String(localized: "You aren't in a channel yet.")) }
            return .channel(id: myChannelId)
        case .user(let sessionId, let name):
            guard onlineSessions.contains(sessionId) else { return .unavailable(String(localized: "\(name) left the server.")) }
            return .user(sessionId: sessionId)
        }
    }

    /// The private-reply target for a message: its sender, unless that's you or the server.
    static func reply(to message: ChatMessage, mySessionId: UInt32?) -> ChatTarget? {
        guard !message.fromServer, message.senderSession != 0, message.senderSession != mySessionId else { return nil }
        return .user(sessionId: message.senderSession, name: message.senderName)
    }
}

enum ChatDestination: Equatable {
    case channel(id: UInt32)
    case user(sessionId: UInt32)
    /// Nothing to send to; the reason is shown in the composer.
    case unavailable(String)
}

/// How a chat line is presented.
enum ChatMessageKind: Equatable {
    /// Swimble's own notices and server refusals.
    case system
    /// Server text such as the welcome message.
    case server
    case channel
    case privateIncoming
    case privateOutgoing(recipient: UInt32)

    init(_ entry: ChatEntry, mySessionId: UInt32?) {
        let message = entry.message
        if entry.notice != nil {
            self = .system
        } else if message.fromServer {
            self = .server
        } else if message.isPrivate {
            if message.senderSession == mySessionId, let recipient = message.recipientSession ?? message.recipientSessions.first {
                self = .privateOutgoing(recipient: recipient)
            } else {
                self = .privateIncoming
            }
        } else {
            self = .channel
        }
    }
}

/// What the composer needs from the store (a fake in tests).
@MainActor
protocol ChatSending: AnyObject {
    /// nil once it was sent.
    func sendChatMessage(channelId: UInt32?, message: String) -> MessageProblem?
    func sendUserMessage(sessionId: UInt32, message: String) -> MessageProblem?
}

extension MumbleStore: ChatSending {}

/// One window's chat composer: the draft, the target, and requests from
/// elsewhere in the window (a user's "Send Private Message…") to show chat and
/// focus the field.
@Observable
@MainActor
final class ChatComposerState {
    var target: ChatTarget = .currentChannel
    var draft = "" {
        didSet { if draft != oldValue { problem = nil } }
    }
    /// Why the draft couldn't be sent, until it is changed.
    private(set) var problem: String?
    /// The chat field is being edited in this window.
    var isFieldFocused = false
    /// Names of everyone seen while connected, so a private message still
    /// says who it went to after they leave.
    @ObservationIgnored private(set) var knownNames: [UInt32: String] = [:]
    /// Bumped when something asks this window to show chat.
    private(set) var openRequest = 0
    /// Something asked this window to focus the chat field; the composer
    /// takes it (now, or when it next appears).
    private(set) var focusPending = false

    func remember(names: [(sessionId: UInt32, name: String)]) {
        for entry in names { knownNames[entry.sessionId] = entry.name }
    }

    /// Starts a private message to a user (the long-press "Message" action).
    func message(sessionId: UInt32, name: String) {
        target = .user(sessionId: sessionId, name: name)
        openRequest += 1
        focusPending = true
    }

    /// Switches to a target already chosen elsewhere (a reply) and focuses the field.
    func reply(to target: ChatTarget) {
        self.target = target
        focusPending = true
    }

    /// Takes a pending focus request; true once per request.
    func consumeFocusRequest() -> Bool {
        defer { focusPending = false }
        return focusPending
    }

    func canSend(myChannelId: UInt32?, onlineSessions: Set<UInt32>) -> Bool {
        guard !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return false }
        if case .unavailable = target.destination(myChannelId: myChannelId, onlineSessions: onlineSessions) {
            return false
        }
        return true
    }

    /// Sends the draft and clears it; a draft that can't be sent stays. Returns whether anything was sent.
    @discardableResult
    func send(via sender: some ChatSending, myChannelId: UInt32?, onlineSessions: Set<UInt32>) -> Bool {
        guard canSend(myChannelId: myChannelId, onlineSessions: onlineSessions) else { return false }
        let html = ChatOutgoingText.html(from: draft)
        let refusal: MessageProblem? = switch target.destination(myChannelId: myChannelId, onlineSessions: onlineSessions) {
        case .channel(let id): sender.sendChatMessage(channelId: id, message: html)
        case .user(let sessionId): sender.sendUserMessage(sessionId: sessionId, message: html)
        case .unavailable: .notConnected
        }
        if let refusal { problem = refusal.text; return false }
        draft = ""
        return true
    }
}
