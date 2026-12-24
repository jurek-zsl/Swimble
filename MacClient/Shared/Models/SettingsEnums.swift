import Foundation

// Settings enums shared by the macOS and iOS apps.

public enum TransmitMode: String, CaseIterable, Identifiable, Sendable {
    case voiceActivity = "Voice Activity"
    case continuous = "Continuous"
    case pushToTalk = "Push To Talk"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .voiceActivity: String(localized: "Voice activity")
        case .continuous: String(localized: "Continuous")
        case .pushToTalk: String(localized: "Push-to-talk")
        }
    }
}

public enum IdleActionType: String, CaseIterable, Identifiable, Sendable {
    case doNothing = "Do nothing"
    case muteSelf = "Mute Self"
    case deafenSelf = "Deafen Self"
    /// Mute and move to the channel named in the settings.
    case setAfk = "Set AFK"

    public var id: String { rawValue }

    /// Raw values are saved; this is what the user sees.
    public var title: String {
        switch self {
        case .doNothing: String(localized: "Do nothing")
        case .muteSelf: String(localized: "Mute myself")
        case .deafenSelf: String(localized: "Deafen myself")
        case .setAfk: String(localized: "Mute and move to the AFK channel")
        }
    }
}

public enum UserSortMode: String, CaseIterable, Identifiable, Sendable {
    case alphabetically = "Alphabetically"
    case byId = "By ID"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .alphabetically: String(localized: "Alphabetically")
        case .byId: String(localized: "By connection order")
        }
    }
}
