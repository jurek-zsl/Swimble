import Foundation

/// Everything platform-specific `MumbleStore` needs: settings, audio engine,
/// push-to-talk focus, badges, haptics, event notifications, sound cues and speech.
@MainActor
public protocol StorePlatform: AnyObject {
    var settings: any StoreSettings { get }
    var isAppActive: Bool { get }
    var pttFocusedStore: MumbleStore? { get }
    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine
    func focusPTT(on store: MumbleStore?)
    func setUnreadBadge(_ count: Int?)
    func performHaptic()
    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?)
    func playWhisperCue()
    func playPrioritySpeakerCue(isActive: Bool)
    func speak(_ text: String)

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
    /// Convenience for the common case with no TTS or sound override.
    public func dispatchEvent(eventName: String, detail: String, store: MumbleStore) {
        dispatchEvent(eventName: eventName, detail: detail, store: store, ttsOverride: nil, soundNameOverride: nil)
    }

    public func pluginConnectionChanged(store: MumbleStore) {}
    public func runPluginChatCommand(store: MumbleStore, channel: Int32, line: String) -> Bool { false }
    public func pluginSelfStateChanged(store: MumbleStore) {}
    public func pluginLocalMuteChanged(store: MumbleStore, session: UInt32, muted: Bool) {}
}

extension MumbleStore {
    /// Set once at launch, before any store exists.
    public static var platform: (any StorePlatform)!
}
