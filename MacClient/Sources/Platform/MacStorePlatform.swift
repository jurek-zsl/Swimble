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

    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?) {
        EventNotificationManager.shared.dispatch(eventName: eventName, detail: detail, store: store,
                                                 ttsOverride: ttsOverride, soundNameOverride: soundNameOverride)
    }

    func playWhisperCue() {
        SoundManager.shared.playWhisper()
    }

    func playPrioritySpeakerCue(isActive: Bool) {
        SoundManager.shared.playPrioritySpeaker(isActive: isActive)
    }

    func speak(_ text: String) {
        TTSEngine.shared.speakEvent(text)
    }
}

extension MacAudioEngine: VoiceAudioEngine {}

extension MumbleStore {
    /// The Mac engine behind `audioEngine`, for Mac-only members (preview, spectrum, devices, test tone).
    var macAudioEngine: MacAudioEngine { audioEngine as! MacAudioEngine }
}
