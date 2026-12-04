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
    /// Called by the store before it starts or stops the engine for a connection
    /// status change. `userInitiated` is true when the user chose to disconnect.
    func connectionStatusDidChange(_ status: ConnectionStatus, userInitiated: Bool)
}

extension VoiceAudioEngine {
    public func connectionStatusDidChange(_ status: ConnectionStatus, userInitiated: Bool) {}
}
