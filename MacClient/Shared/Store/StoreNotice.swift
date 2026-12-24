import Foundation

/// The user-facing categories of server activity. Each one is a row of the Mac
/// notification matrix; the raw value is its saved key and never shown as is.
public enum StoreEvent: String, CaseIterable, Identifiable, Sendable, Codable {
    case connected = "Connected"
    case disconnected = "Disconnected"
    case youWereKicked = "You were kicked"
    case youWereMuted = "You were muted/deafened (by admin)"
    case youMuted = "You muted/deafened yourself"
    case textMessage = "Text message received"
    case privateMessage = "Private text message received"
    case userJoinedChannel = "User joined channel"
    case userLeftChannel = "User left channel"
    case userMoved = "User moved (between other channels)"
    case userKicked = "User kicked (you or by you)"
    case permissionDenied = "Permission denied"
    case recording = "Recording state changed"
    case userConnected = "User connected"
    case userDisconnected = "User disconnected"
    case userStateChanged = "User state changed"
    case serverSuggestion = "Server suggestion"
    case information = "Information"
    case warning = "Warning"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .connected: String(localized: "Connected")
        case .disconnected: String(localized: "Disconnected")
        case .youWereKicked: String(localized: "You were kicked or banned")
        case .youWereMuted: String(localized: "You were muted or deafened by someone")
        case .youMuted: String(localized: "You muted or deafened yourself")
        case .textMessage: String(localized: "Text message received")
        case .privateMessage: String(localized: "Private message received")
        case .userJoinedChannel: String(localized: "User joined your channel")
        case .userLeftChannel: String(localized: "User left your channel")
        case .userMoved: String(localized: "User moved between other channels")
        case .userKicked: String(localized: "Someone else was kicked or banned")
        case .permissionDenied: String(localized: "Permission denied")
        case .recording: String(localized: "Recording started or stopped")
        case .userConnected: String(localized: "User connected to the server")
        case .userDisconnected: String(localized: "User disconnected from the server")
        case .userStateChanged: String(localized: "User muted, deafened or changed")
        case .serverSuggestion: String(localized: "Server suggested a setting")
        case .information: String(localized: "Other information")
        case .warning: String(localized: "Problems and warnings")
        }
    }

    public var isTextMessage: Bool { self == .textMessage || self == .privateMessage }
}

/// How a notice is colored in the activity log.
public enum NoticeTone: Sendable, Equatable {
    case neutral, positive, caution, negative, highlight
}

/// One thing that happened, rendered once. The log, notifications, speech and
/// sounds all use the same text.
public struct StoreNotice: Sendable, Equatable {
    public var event: StoreEvent
    /// Plain text. For text messages: "sender: body".
    public var text: String
    public var icon: String
    public var tone: NoticeTone
    /// What speech says when it may read message bodies; `text` when nil.
    public var spoken: String?
    /// What speech says instead when message bodies must not be read.
    public var spokenWithoutBody: String?
    /// A text message, for speech that is told how much of it to say.
    public var message: Message?
    /// For a mute or deafen: whether it was turned on.
    public var isOn: Bool?
    /// A deafen rather than a mute.
    public var isDeafen = false
    /// The user chose never to hear this person's messages read out.
    public var isSilent = false

    public struct Message: Sendable, Equatable {
        public var sender: String
        public var body: String
        public var isPrivate: Bool
        /// The message itself, for replying to it.
        public var original: ChatMessage?
    }

    public init(_ event: StoreEvent, _ text: String, icon: String = "info.circle.fill", tone: NoticeTone = .neutral,
                spoken: String? = nil, spokenWithoutBody: String? = nil, isOn: Bool? = nil) {
        self.event = event
        self.text = text
        self.icon = icon
        self.tone = tone
        self.spoken = spoken
        self.spokenWithoutBody = spokenWithoutBody
        self.isOn = isOn
    }

    /// What VoiceOver says at once: messages and what happens to the user. Other
    /// people coming and going can be read in the log.
    public var announcement: String? {
        if isSilent { return nil }
        switch event {
        case .connected, .disconnected, .youWereKicked, .youWereMuted, .youMuted, .textMessage, .privateMessage,
             .permissionDenied, .recording, .warning: return spoken ?? text
        default: return nil
        }
    }

    public static func message(sender: String, body: String, isPrivate: Bool) -> StoreNotice {
        var notice = StoreNotice(isPrivate ? .privateMessage : .textMessage, "\(sender): \(body)", icon: "text.bubble.fill",
                    spoken: String(localized: "\(sender) says: \(body)"),
                    spokenWithoutBody: isPrivate
                        ? String(localized: "Private message from \(sender)")
                        : String(localized: "Message from \(sender)"))
        notice.message = Message(sender: sender, body: body, isPrivate: isPrivate)
        return notice
    }
}

/// Mumble's channel permission bits.
public enum ChannelPermission: UInt32, CaseIterable, Sendable {
    case write = 0x1
    case traverse = 0x2
    case enter = 0x4
    case speak = 0x8
    case muteDeafen = 0x10
    case move = 0x20
    case makeChannel = 0x40
    case linkChannel = 0x80
    case whisper = 0x100
    case textMessage = 0x200
    case makeTempChannel = 0x400
    case listen = 0x800
    // Root channel only.
    case kick = 0x10000
    case ban = 0x20000
    case register = 0x40000
    case selfRegister = 0x80000
    case resetUserContent = 0x100000

    public var title: String {
        switch self {
        case .write: String(localized: "Write ACL", comment: "Mumble permission")
        case .traverse: String(localized: "Traverse", comment: "Mumble permission")
        case .enter: String(localized: "Enter", comment: "Mumble permission")
        case .speak: String(localized: "Speak", comment: "Mumble permission")
        case .muteDeafen: String(localized: "Mute/Deafen", comment: "Mumble permission")
        case .move: String(localized: "Move", comment: "Mumble permission")
        case .makeChannel: String(localized: "Make channel", comment: "Mumble permission")
        case .linkChannel: String(localized: "Link channel", comment: "Mumble permission")
        case .whisper: String(localized: "Whisper", comment: "Mumble permission")
        case .textMessage: String(localized: "Text message", comment: "Mumble permission")
        case .makeTempChannel: String(localized: "Make temporary channel", comment: "Mumble permission")
        case .listen: String(localized: "Listen", comment: "Mumble permission")
        case .kick: String(localized: "Kick", comment: "Mumble permission")
        case .ban: String(localized: "Ban", comment: "Mumble permission")
        case .register: String(localized: "Register user", comment: "Mumble permission")
        case .selfRegister: String(localized: "Register self", comment: "Mumble permission")
        case .resetUserContent: String(localized: "Reset user content", comment: "Mumble permission")
        }
    }

    public static func titles(in mask: UInt32) -> String {
        let names = allCases.filter { mask & $0.rawValue != 0 }.map(\.title)
        return names.isEmpty ? String(localized: "Unknown permission") : names.formatted(.list(type: .and))
    }
}

/// Turns typed server events into localized notices. Nothing in the app looks
/// at wording to decide what happened.
public enum ServerActivity {
    /// nil: shown elsewhere (connection status) or not worth a line.
    public static func notice(for event: ServerEvent) -> StoreNotice? {
        let target = event.target
        let isMe = target?.isSelf == true
        let name = displayName(target)
        let actorIsMe = event.actor?.isSelf == true
        // An actor different from the target did it to them.
        let actor = event.actor.flatMap { $0.sessionId == target?.sessionId ? nil : displayName($0) }
        let on = event.enabled == true
        let channel = event.channelName ?? String(localized: "another channel")
        let nearby = event.proximity != .elsewhere

        switch event.kind {
        // The connection handler reports these with the server name and reason.
        case .connected, .disconnected, .connectionRejected: return nil
        case .channelCreated, .channelRenamed, .channelRemoved: return nil
        case .avatarChanged, .commentChanged: return nil

        case .userConnected:
            return event.proximity == .enteredMyChannel
                ? StoreNotice(.userJoinedChannel, String(localized: "\(name) connected and entered your channel."), icon: "person.badge.plus", tone: .positive)
                : StoreNotice(.userConnected, String(localized: "\(name) connected."), icon: "person.badge.plus", tone: .positive)
        case .userDisconnected:
            return event.proximity == .leftMyChannel
                ? StoreNotice(.userLeftChannel, String(localized: "\(name) left your channel and disconnected."), icon: "person.badge.minus")
                : StoreNotice(.userDisconnected, String(localized: "\(name) disconnected."), icon: "person.badge.minus")
        case .userMoved:
            if isMe {
                let text = actor.map { String(localized: "\($0) moved you to \(channel).") } ?? String(localized: "You joined \(channel).")
                return StoreNotice(.information, text, icon: "arrow.right.circle.fill", tone: .highlight)
            }
            if event.proximity == .enteredMyChannel {
                let text = actor.map { String(localized: "\($0) moved \(name) to your channel.") } ?? String(localized: "\(name) entered your channel.")
                return StoreNotice(.userJoinedChannel, text, icon: "arrow.right.circle.fill", tone: .positive)
            }
            if event.proximity == .leftMyChannel {
                let text = actor.map { String(localized: "\($0) moved \(name) to \(channel).") } ?? String(localized: "\(name) moved to \(channel).")
                return StoreNotice(.userLeftChannel, text, icon: "arrow.turn.down.right")
            }
            let text = actor.map { String(localized: "\($0) moved \(name) to \(channel).") } ?? String(localized: "\(name) moved to \(channel).")
            return StoreNotice(.userMoved, text, icon: "arrow.turn.down.right")
        case .userRenamed:
            return StoreNotice(.userStateChanged, String(localized: "\(event.previousName ?? "?") is now called \(name)."), icon: "pencil")

        case .serverMute, .serverDeafen, .serverMuteDeafen:
            guard isMe || actorIsMe || nearby else { return nil }
            return serverMuteNotice(event, name: name, actor: actor, isMe: isMe, on: on)
        case .suppressed:
            guard isMe else { return nil }
            return StoreNotice(.youWereMuted, on ? String(localized: "You can't speak in this channel.") : String(localized: "You can speak in this channel again."),
                               icon: on ? "mic.slash.fill" : "mic.fill", tone: on ? .caution : .positive, isOn: on)
        case .selfMute:
            guard nearby else { return nil }
            return StoreNotice(.userStateChanged, on ? String(localized: "\(name) is now muted.") : String(localized: "\(name) is now unmuted."),
                               icon: on ? "mic.slash.fill" : "mic.fill", tone: on ? .negative : .positive, isOn: on)
        case .selfDeafen:
            guard nearby else { return nil }
            return StoreNotice(.userStateChanged, on ? String(localized: "\(name) is now deafened.") : String(localized: "\(name) is now undeafened."),
                               icon: on ? "speaker.slash.fill" : "speaker.wave.2.fill", tone: on ? .negative : .positive, isOn: on)
        case .registered:
            return StoreNotice(.information, isMe ? String(localized: "You are now registered on this server.") : String(localized: "\(name) is now registered."),
                               icon: "checkmark.seal.fill", tone: .positive)
        case .recording:
            // Our own recording is reported with its file by the store.
            guard !isMe, nearby else { return nil }
            return StoreNotice(.recording, on ? String(localized: "\(name) started recording.") : String(localized: "\(name) stopped recording."),
                               icon: "record.circle.fill", tone: .caution, isOn: on)
        case .prioritySpeaker:
            guard isMe || actorIsMe || nearby else { return nil }
            let text = switch (isMe, on) {
            case (true, true): String(localized: "You are now a priority speaker.")
            case (true, false): String(localized: "You are no longer a priority speaker.")
            case (false, true): String(localized: "\(name) is now a priority speaker.")
            case (false, false): String(localized: "\(name) is no longer a priority speaker.")
            }
            return StoreNotice(.userStateChanged, text, icon: on ? "star.fill" : "star.slash", tone: .highlight, isOn: on)
        case .channelListening:
            guard isMe || event.proximity == .myChannel else { return nil }
            let text = switch (isMe, on) {
            case (true, true): String(localized: "You are now listening to \(channel).")
            case (true, false): String(localized: "You stopped listening to \(channel).")
            case (false, true): String(localized: "\(name) started listening to your channel.")
            case (false, false): String(localized: "\(name) stopped listening to your channel.")
            }
            return StoreNotice(.userStateChanged, text, icon: "ear", isOn: on)

        case .userKicked, .userBanned:
            return removalNotice(event, name: name, actor: actor, isMe: isMe)
        case .permissionDenied:
            return StoreNotice(.permissionDenied, event.denial.map(text(for:)) ?? String(localized: "Permission denied."),
                               icon: "hand.raised.fill", tone: .negative)
        case .suggestedVersion:
            return StoreNotice(.serverSuggestion, String(localized: "The server suggests Mumble \(event.text ?? "?") or newer. Some server features may not work."),
                               icon: "lightbulb.fill", tone: .caution)
        case .suggestedPositional:
            return StoreNotice(.serverSuggestion, on
                ? String(localized: "The server suggests turning positional audio on (Settings › Audio Output).")
                : String(localized: "The server suggests turning positional audio off (Settings › Audio Output)."),
                               icon: "lightbulb.fill", tone: .caution)
        case .suggestedPushToTalk:
            return StoreNotice(.serverSuggestion, on
                ? String(localized: "The server suggests using push-to-talk (Settings › Audio Input).")
                : String(localized: "The server suggests not using push-to-talk (Settings › Audio Input)."),
                               icon: "lightbulb.fill", tone: .caution)
        case .codecIncompatible:
            return StoreNotice(.warning, String(localized: "This server requires an old voice codec (CELT). Swimble only supports Opus, so it disconnected."),
                               icon: "waveform.slash", tone: .negative)
        }
    }

    static func displayName(_ user: EventUser?) -> String {
        guard let user, !user.name.isEmpty else { return String(localized: "Someone") }
        return user.name
    }

    private static func serverMuteNotice(_ event: ServerEvent, name: String, actor: String?, isMe: Bool, on: Bool) -> StoreNotice {
        let by = actor ?? String(localized: "The server")
        let text: String
        switch (event.kind, on, isMe) {
        case (.serverMute, true, true): text = String(localized: "\(by) muted you.")
        case (.serverMute, false, true): text = String(localized: "\(by) unmuted you.")
        case (.serverMute, true, false): text = String(localized: "\(by) muted \(name).")
        case (.serverMute, false, false): text = String(localized: "\(by) unmuted \(name).")
        case (.serverDeafen, true, true): text = String(localized: "\(by) deafened you.")
        case (.serverDeafen, false, true): text = String(localized: "\(by) undeafened you.")
        case (.serverDeafen, true, false): text = String(localized: "\(by) deafened \(name).")
        case (.serverDeafen, false, false): text = String(localized: "\(by) undeafened \(name).")
        case (_, true, true): text = String(localized: "\(by) muted and deafened you.")
        case (_, false, true): text = String(localized: "\(by) unmuted and undeafened you.")
        case (_, true, false): text = String(localized: "\(by) muted and deafened \(name).")
        case (_, false, false): text = String(localized: "\(by) unmuted and undeafened \(name).")
        }
        let deafOnly = event.kind == .serverDeafen
        let icon = on ? (deafOnly ? "speaker.slash.fill" : "mic.slash.fill") : (deafOnly ? "speaker.wave.2.fill" : "mic.fill")
        return StoreNotice(isMe ? .youWereMuted : .userStateChanged, text, icon: icon, tone: on ? .negative : .positive, isOn: on)
    }

    private static func removalNotice(_ event: ServerEvent, name: String, actor: String?, isMe: Bool) -> StoreNotice {
        let banned = event.kind == .userBanned
        let by = actor ?? String(localized: "The server")
        var text = switch (banned, isMe) {
        case (true, true): String(localized: "\(by) banned you from the server")
        case (false, true): String(localized: "\(by) kicked you from the server")
        case (true, false): String(localized: "\(by) banned \(name) from the server")
        case (false, false): String(localized: "\(by) kicked \(name) from the server")
        }
        text = withReason(text, event.text)
        return StoreNotice(isMe ? .youWereKicked : .userKicked, text,
                           icon: banned ? "person.crop.circle.badge.xmark" : "person.fill.xmark", tone: banned ? .negative : .caution)
    }

    /// "sentence: reason" or "sentence." The reason is server text, shown as plain text.
    static func withReason(_ sentence: String, _ reason: String?) -> String {
        guard let reason = reason?.trimmingCharacters(in: .whitespacesAndNewlines), !reason.isEmpty else { return sentence + "." }
        return "\(sentence): \(reason)"
    }

    /// Why the server refused something.
    public static func text(for denial: Denial) -> String {
        let channel = denial.channelName
        switch denial.kind {
        case .permission:
            let permission = ChannelPermission.titles(in: denial.permission ?? 0)
            if let user = denial.user, !user.isSelf {
                return channel.map { String(localized: "\(displayName(user)) doesn't have the \(permission) permission in \($0).") }
                    ?? String(localized: "\(displayName(user)) doesn't have the \(permission) permission.")
            }
            return channel.map { String(localized: "You don't have the \(permission) permission in \($0).") }
                ?? String(localized: "You don't have the \(permission) permission.")
        case .superUser: return String(localized: "The SuperUser account can't be changed this way.")
        case .channelName: return String(localized: "The server doesn't accept this channel name.")
        case .textTooLong: return String(localized: "The text is too long for this server.")
        case .temporaryChannel: return String(localized: "This isn't possible in a temporary channel.")
        case .missingCertificate:
            return denial.user.map { $0.isSelf } ?? true
                ? String(localized: "You need a certificate to do this.")
                : String(localized: "\(displayName(denial.user)) has no certificate, which this needs.")
        case .userName: return denial.name.map { String(localized: "The server doesn't accept the name “\($0)”.") } ?? String(localized: "The server doesn't accept this name.")
        case .channelFull: return channel.map { String(localized: "\($0) is full.") } ?? String(localized: "The channel is full.")
        case .nestingLimit: return String(localized: "Channels can't be nested any deeper on this server.")
        case .channelCountLimit: return String(localized: "The server has reached its channel limit.")
        case .channelListenerLimit: return String(localized: "This channel has reached its listener limit.")
        case .userListenerLimit: return String(localized: "You can't listen to more channels on this server.")
        case .other: return denial.reason.map { String(localized: "The server refused: \($0)") } ?? String(localized: "The server refused this.")
        }
    }
}
