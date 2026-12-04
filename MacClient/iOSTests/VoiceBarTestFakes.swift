import AVFoundation
import SwiftUI
@testable import SwimbleMobile

/// Records what the voice bar asks of the audio engine.
@MainActor
final class FakeEngine: VoiceAudioEngine, MicrophoneAccessRestarting {
    var isMuted = false
    var activeVoiceTargetId: UInt8?
    var isTransmitting = false
    var onTransmissionChanged: (@Sendable (Bool) -> Void)?

    private(set) var pttCalls: [Bool] = []
    private(set) var stopCount = 0
    private(set) var restartCount = 0
    /// The push-to-talk state the engine was last given.
    var isPTTActive: Bool { pttCalls.last ?? false }

    func start() throws {}
    func stop() { stopCount += 1 }
    func setPushToTalkActive(_ active: Bool) { pttCalls.append(active) }
    func setTemporaryMute(_ muted: Bool) {}
    func restartForMicrophoneAccess() { restartCount += 1 }
}

/// Microphone permission the test controls. With `autoAnswer == nil` a request
/// stays pending until `answer(_:)`.
@MainActor
final class FakeMicPermission: MicrophonePermissionProviding {
    var current: MicPermissionState
    var autoAnswer: Bool?
    private(set) var requestCount = 0
    private var pending: CheckedContinuation<Bool, Never>?

    init(_ current: MicPermissionState, autoAnswer: Bool? = nil) {
        self.current = current
        self.autoAnswer = autoAnswer
    }

    func request() async -> Bool {
        requestCount += 1
        if let autoAnswer {
            current = autoAnswer ? .granted : .denied
            return autoAnswer
        }
        return await withCheckedContinuation { pending = $0 }
    }

    func answer(_ granted: Bool) {
        current = granted ? .granted : .denied
        pending?.resume(returning: granted)
        pending = nil
    }
}

/// A store platform whose engine is a `FakeEngine` and whose haptics are counted.
@MainActor
final class VoiceBarTestPlatform: StorePlatform {
    let iosSettings: IOSSettings
    var settings: any StoreSettings { iosSettings }
    var isAppActive: Bool { true }
    var pttFocusedStore: MumbleStore? { nil }
    private(set) var engines: [FakeEngine] = []
    private(set) var hapticCount = 0

    init(settings: IOSSettings) { iosSettings = settings }

    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine {
        let engine = FakeEngine()
        engines.append(engine)
        return engine
    }
    func focusPTT(on store: MumbleStore?) {}
    func setUnreadBadge(_ count: Int?) {}
    func performHaptic() { hapticCount += 1 }
    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?) {}
    func playWhisperCue() {}
    func playPrioritySpeakerCue(isActive: Bool) {}
    func speak(_ text: String) {}
}
