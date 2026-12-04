import Foundation

/// Stub `VoiceAudioEngine`; the AVAudioEngine implementation replaces it later.
@MainActor
final class IOSAudioEngine: VoiceAudioEngine {
    private let client: MumbleClient
    var isMuted = false
    var activeVoiceTargetId: UInt8?
    private(set) var isTransmitting = false
    var onTransmissionChanged: (@Sendable (Bool) -> Void)?

    init(client: MumbleClient) { self.client = client }

    func start() throws {}
    func stop() {}
    func setPushToTalkActive(_ active: Bool) {}
    func setTemporaryMute(_ muted: Bool) {}
}
