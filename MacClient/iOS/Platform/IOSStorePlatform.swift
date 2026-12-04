import UIKit
import UserNotifications

/// iOS implementation of `StorePlatform`. Event notifications and sound cues are
/// no-ops until the notification work lands.
@MainActor
final class IOSStorePlatform: StorePlatform {
    /// The concrete settings object, shared with the settings screen.
    let iosSettings = IOSSettings()
    var settings: any StoreSettings { iosSettings }
    private weak var focusedStore: MumbleStore?

    var isAppActive: Bool { UIApplication.shared.applicationState == .active }
    var pttFocusedStore: MumbleStore? { focusedStore }

    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine {
        IOSAudioEngine(client: client)
    }

    func focusPTT(on store: MumbleStore?) {
        focusedStore = store
    }

    func setUnreadBadge(_ count: Int?) {
        UNUserNotificationCenter.current().setBadgeCount(count ?? 0)
    }

    func performHaptic() {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
    }

    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?) {}
    func playWhisperCue() {}
    func playPrioritySpeakerCue(isActive: Bool) {}
    func speak(_ text: String) {}
}
