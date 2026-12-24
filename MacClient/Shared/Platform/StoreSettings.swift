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
    /// Where `.setAfk` moves the user: a channel name or a path from the root.
    var afkChannelName: String { get }
    /// The proxy for connections to servers, with its password from the Keychain.
    var proxyConfiguration: ProxyConfig { get }
    var recordingDirectory: URL { get }
    var recordingOptions: RecordingOptions { get }
    /// Whether this kind of event gets a line in the activity log.
    func logsToConsole(_ event: StoreEvent) -> Bool
    func saveToUserDefaults()
    func apply(to store: MumbleStore)
}

extension StoreSettings {
    public var afkChannelName: String { "AFK" }
    public var proxyConfiguration: ProxyConfig { ProxyConfig(kind: .none, host: "", port: 0, username: "", password: "") }
    public var recordingDirectory: URL { Self.defaultRecordingDirectory }
    public var recordingOptions: RecordingOptions { RecordingOptions(format: .wav, separateSpeakers: false) }
    public func logsToConsole(_ event: StoreEvent) -> Bool { true }

    /// The Music folder on the Mac, the app's documents elsewhere.
    public static var defaultRecordingDirectory: URL {
        let files = FileManager.default
        #if os(macOS)
        let root = files.urls(for: .musicDirectory, in: .userDomainMask).first
        #else
        let root = files.urls(for: .documentDirectory, in: .userDomainMask).first
        #endif
        return (root ?? files.temporaryDirectory).appendingPathComponent("Swimble", isDirectory: true)
    }
}
