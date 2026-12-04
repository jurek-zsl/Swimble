import Foundation

/// The audio engine surface `MumbleStore` drives. Each app supplies its own
/// implementation through `StorePlatform.makeAudioEngine(client:)`.
@MainActor
public protocol VoiceAudioEngine: AnyObject {
    var isMuted: Bool { get set }
    var activeVoiceTargetId: UInt8? { get set }
    var isTransmitting: Bool { get }
    var onTransmissionChanged: (@Sendable (Bool) -> Void)? { get set }
    func start() throws
    func stop()
    func setPushToTalkActive(_ active: Bool)
    func setTemporaryMute(_ muted: Bool)
}
