import Foundation

/// Everything platform-specific `MumbleStore` needs: settings, audio engine,
/// push-to-talk focus, badges, haptics, event notifications and sound cues.
@MainActor
public protocol StorePlatform: AnyObject {
    var settings: any StoreSettings { get }
    var isAppActive: Bool { get }
    var pttFocusedStore: MumbleStore? { get }
    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine
    func focusPTT(on store: MumbleStore?)
    func setUnreadBadge(_ count: Int?)
    func performHaptic()
    /// Notifications, speech and sounds for something that happened, each as the
    /// user set it for that kind of event. The store writes the log line itself.
    func dispatchEvent(_ notice: StoreNotice, store: MumbleStore)
    /// The user's own chat message was sent.
    func ownMessageSent(_ body: String)
    /// A message someone wrote was added to the chat, and what was kept of earlier ones.
    func keepMessage(_ message: SavedChatMessage, of server: ServerBookmark)
    func earlierMessages(of server: ServerBookmark) -> [SavedChatMessage]
    func playWhisperCue()
    func playPrioritySpeakerCue(isActive: Bool)
    /// Time since the last key, click or movement anywhere on this device; nil when unknown.
    var secondsSinceUserInput: TimeInterval? { get }

    // Plugin host hooks. Plugins exist on macOS only; the defaults do nothing.
    /// The store connected, synchronized or disconnected.
    func pluginConnectionChanged(store: MumbleStore)
    /// A plugin slash command in the chat composer; true when it was handled.
    func runPluginChatCommand(store: MumbleStore, channel: Int32, line: String) -> Bool
    /// The store's own mute/deaf state changed.
    func pluginSelfStateChanged(store: MumbleStore)
    /// The user locally muted or unmuted another user.
    func pluginLocalMuteChanged(store: MumbleStore, session: UInt32, muted: Bool)
}

extension StorePlatform {
    public var secondsSinceUserInput: TimeInterval? { nil }
    public func ownMessageSent(_ body: String) {}
    public func keepMessage(_ message: SavedChatMessage, of server: ServerBookmark) {}
    public func earlierMessages(of server: ServerBookmark) -> [SavedChatMessage] { [] }
    public func pluginConnectionChanged(store: MumbleStore) {}
    public func runPluginChatCommand(store: MumbleStore, channel: Int32, line: String) -> Bool { false }
    public func pluginSelfStateChanged(store: MumbleStore) {}
    public func pluginLocalMuteChanged(store: MumbleStore, session: UInt32, muted: Bool) {}
}

extension MumbleStore {
    /// Set once at launch, before any store exists.
    public static var platform: (any StorePlatform)!
}
