import AppKit

/// macOS implementation of `StorePlatform`: forwards each requirement to the
/// existing Mac singletons with unchanged behavior.
@MainActor
final class MacStorePlatform: StorePlatform {
    var settings: any StoreSettings { SettingsState.shared }
    var isAppActive: Bool { NSApp.isActive }
    var pttFocusedStore: MumbleStore? { GlobalPTT.shared.activeStore }

    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine {
        MacAudioEngine(client: client)
    }

    func focusPTT(on store: MumbleStore?) {
        GlobalPTT.shared.focus(store: store)
    }

    func setUnreadBadge(_ count: Int?) {
        NSApp.dockTile.badgeLabel = count.map { "\($0)" }
    }

    func performHaptic() {
        NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now)
    }

    func dispatchEvent(_ notice: StoreNotice, store: MumbleStore) {
        EventNotificationManager.shared.dispatch(notice, store: store)
    }

    /// Any app's keyboard, mouse or trackpad; needs no permission.
    var secondsSinceUserInput: TimeInterval? {
        guard !AppDefaults.isTesting, let anyInput = CGEventType(rawValue: ~0) else { return nil }
        return CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: anyInput)
    }

    func ownMessageSent(_ body: String) {
        EventNotificationManager.shared.speakOwnMessage(body)
    }

    func keepMessage(_ message: SavedChatMessage, of server: ServerBookmark) {
        if SettingsState.shared.savesChatHistory { ChatHistory.shared.add(message, of: server) }
    }

    func earlierMessages(of server: ServerBookmark) -> [SavedChatMessage] {
        SettingsState.shared.savesChatHistory ? ChatHistory.shared.recent(of: server) : []
    }

    func playWhisperCue() {
        SoundManager.shared.playWhisper()
    }

    func playPrioritySpeakerCue(isActive: Bool) {
        SoundManager.shared.playPrioritySpeaker(isActive: isActive)
    }

    func pluginConnectionChanged(store: MumbleStore) {
        PluginCenter.shared.connectionChanged(store: store)
        HeadphoneMute.shared.sync()
        LiveCaptions.shared.update()
    }

    func runPluginChatCommand(store: MumbleStore, channel: Int32, line: String) -> Bool {
        PluginCenter.shared.runChatCommand(store: store, channel: channel, line: line)
    }

    /// Plugins see one global self mute/deaf: the focused window's.
    func pluginSelfStateChanged(store: MumbleStore) {
        let focused = GlobalPTT.shared.activeStore
        if focused === store || focused == nil { HostMirror.shared.pushSelfState(from: store) }
        HeadphoneMute.shared.sync()
    }

    func pluginLocalMuteChanged(store: MumbleStore, session: UInt32, muted: Bool) {
        PluginCenter.shared.localMuteChanged(store: store, session: session, muted: muted)
    }
}

extension MacAudioEngine: VoiceAudioEngine {}

extension MumbleStore {
    /// The Mac engine behind `audioEngine`, for Mac-only members (preview, spectrum, devices, test tone).
    var macAudioEngine: MacAudioEngine { audioEngine as! MacAudioEngine }
}
