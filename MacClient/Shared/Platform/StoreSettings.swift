import Foundation

/// The user settings `MumbleStore` reads. Each app backs this with its own settings store.
@MainActor
public protocol StoreSettings: AnyObject {
    var autoConnectLastUsedServer: Bool { get set }
    var maxChatBlockCount: Int { get }
    var userSort: UserSortMode { get }
    var filterHidesEmptyChannels: Bool { get }
    var reconnectAutomatically: Bool { get }
    var includeUnreadCountInTaskbar: Bool { get }
    var idleActionType: IdleActionType { get }
    var idleActionTimeoutMinutes: Int { get }
    var undoIdleActionOnActivity: Bool { get }
    var hapticFeedbackEnabled: Bool { get }
    var clearUserCommentsOnExit: Bool { get }
    var clearChatWindowOnExit: Bool { get }
    func saveToUserDefaults()
    func apply(to store: MumbleStore)
}
