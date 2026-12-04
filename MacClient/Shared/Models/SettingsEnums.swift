import Foundation

// Settings enums shared by the macOS and iOS apps.

public enum TransmitMode: String, CaseIterable, Identifiable, Sendable {
    case voiceActivity = "Voice Activity"
    case continuous = "Continuous"
    case pushToTalk = "Push To Talk"

    public var id: String { rawValue }
}

public enum IdleActionType: String, CaseIterable, Identifiable, Sendable {
    case doNothing = "Do nothing"
    case muteSelf = "Mute Self"
    case deafenSelf = "Deafen Self"
    case setAfk = "Set AFK"

    public var id: String { rawValue }
}

public enum UserSortMode: String, CaseIterable, Identifiable, Sendable {
    case alphabetically = "Alphabetically"
    case byId = "By ID"

    public var id: String { rawValue }
}
