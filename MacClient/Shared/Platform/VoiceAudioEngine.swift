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
    /// status change. For `.disconnected`/`.failed`, `willReconnect` is true only
    /// when the store schedules an automatic retry for this drop (never for a user
    /// disconnect, a kick/ban, auto-reconnect turned off, or a pending identity
    /// challenge).
    func connectionStatusDidChange(_ status: ConnectionStatus, willReconnect: Bool)
}

extension VoiceAudioEngine {
    public func connectionStatusDidChange(_ status: ConnectionStatus, willReconnect: Bool) {}
}
