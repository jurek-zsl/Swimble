import Foundation

/// Minimal `StoreSettings` backing for iOS: defaults only.
@MainActor
final class IOSSettings: StoreSettings {
    var autoConnectLastUsedServer = false
    var maxChatBlockCount = 5000
    var userSort: UserSortMode = .alphabetically
    var filterHidesEmptyChannels = false
    var reconnectAutomatically = true
    var includeUnreadCountInTaskbar = true
    var idleActionType: IdleActionType = .doNothing
    var idleActionTimeoutMinutes = 5
    var undoIdleActionOnActivity = true
    var hapticFeedbackEnabled = true
    var clearUserCommentsOnExit = false
    var clearChatWindowOnExit = false

    func saveToUserDefaults() {}
    func apply(to store: MumbleStore) {}
}
