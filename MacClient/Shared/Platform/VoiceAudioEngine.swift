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
    /// User-visible audio problems (the store posts them to the chat log).
    var onStatusMessage: ((String) -> Void)? { get set }
    /// The store hands over the gate that delivers Rust's local transmission
    /// edges (`onLocalTransmissionChanged`). The engine installs its handler
    /// and calls `invalidate()` whenever its graph stops.
    func bindTransmissionEdges(_ edges: TransmissionEdgeGate)
}

extension VoiceAudioEngine {
    public var onStatusMessage: ((String) -> Void)? {
        get { nil }
        set {}
    }

    public func connectionStatusDidChange(_ status: ConnectionStatus, willReconnect: Bool) {}

    public func bindTransmissionEdges(_ edges: TransmissionEdgeGate) {}
}

/// Carries Rust's local capture-gate edges (called on the audio worker thread)
/// to the engine on the main actor, in order. Each edge captures the gate's
/// generation when it is posted; `invalidate()` (the engine's graph stopped)
/// drops edges posted before it, so a late `true` cannot outlive a stop.
public final class TransmissionEdgeGate: @unchecked Sendable {
    private let lock = NSLock()
    private var generation: UInt64 = 0
    /// Touched only on the main actor.
    private var handler: (@MainActor @Sendable (Bool) -> Void)?

    public init() {}

    @MainActor
    public func setHandler(_ handler: @escaping @MainActor @Sendable (Bool) -> Void) {
        self.handler = handler
    }

    @MainActor
    public func invalidate() {
        lock.lock(); generation &+= 1; lock.unlock()
    }

    private var currentGeneration: UInt64 {
        lock.lock(); defer { lock.unlock() }
        return generation
    }

    /// Any thread. The main queue is FIFO, so edges arrive in the order posted.
    public func post(_ transmitting: Bool) {
        let posted = currentGeneration
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                guard posted == self.currentGeneration else { return }
                self.handler?(transmitting)
            }
        }
    }
}
