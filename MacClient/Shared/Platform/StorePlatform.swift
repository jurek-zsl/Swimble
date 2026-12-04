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
}

extension StorePlatform {
    /// Convenience for the common case with no TTS or sound override.
    public func dispatchEvent(eventName: String, detail: String, store: MumbleStore) {
        dispatchEvent(eventName: eventName, detail: detail, store: store, ttsOverride: nil, soundNameOverride: nil)
    }
}

extension MumbleStore {
    /// Set once at launch, before any store exists.
    public static var platform: (any StorePlatform)!
}
