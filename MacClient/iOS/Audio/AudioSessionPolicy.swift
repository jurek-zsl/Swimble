import AVFoundation

/// Things that happen to the audio session or the server connection.
enum AudioSessionEvent {
    case interruptionBegan
    case interruptionEnded(shouldResume: Bool)
    case routeChanged(reason: AVAudioSession.RouteChangeReason)
    /// The app became active, or the store asked for audio again: a chance to
    /// leave an interruption whose "ended" never came or didn't say `.shouldResume`.
    case resumeOpportunity
    /// The engine tried `.resume`; `succeeded` is whether the graph runs again.
    case resumeFinished(succeeded: Bool)
    /// The connection closed. `willReconnect` is true only when the store has an
    /// automatic retry coming; user disconnects, kicks/bans, auto-reconnect off and
    /// pending identity challenges are all `false`.
    case connectionLost(at: Date, willReconnect: Bool)
    case reconnected
    case tick(now: Date)
}

/// What `IOSAudioEngine` must do in response to an `AudioSessionEvent`.
enum AudioSessionAction: Equatable {
    case releasePTT, muteTransmit, unmuteTransmit, pause, resume,
         restartEngine, stopEngine
}

/// Pure decision logic for the iOS audio session: interruptions never leave the
/// microphone transmitting (transmit returns only once the graph runs again),
/// lost routes restart the graph, and a dropped connection that the store will
/// retry keeps the engine (and so the app, in the background) alive for
/// `backgroundReconnectWindow` seconds so the store can reconnect. Giving up
/// only stops the engine: the store already announced the disconnect (and keeps
/// its own reconnect schedule), so the policy never notifies the user itself.
struct AudioSessionPolicy {
    static let backgroundReconnectWindow: TimeInterval = 120

    var isConnected: Bool
    var isPTTHeld: Bool
    /// Set by the engine just before `.interruptionBegan`, from its mute state.
    var wasMutedBeforeInterruption: Bool

    /// Between `.interruptionBegan` and a successful resume. Not tied to
    /// `.interruptionEnded`, which the system may never send.
    private(set) var isInterrupted = false

    private var connectionLostAt: Date?

    init(isConnected: Bool, isPTTHeld: Bool, wasMutedBeforeInterruption: Bool) {
        self.isConnected = isConnected
        self.isPTTHeld = isPTTHeld
        self.wasMutedBeforeInterruption = wasMutedBeforeInterruption
    }

    /// True while a dropped connection may still come back.
    var isInReconnectWindow: Bool { connectionLostAt != nil }

    /// When the reconnect window ends (`nil` outside it): the engine sends one
    /// `.tick` at this time instead of polling.
    var reconnectWindowDeadline: Date? {
        connectionLostAt.map { $0.addingTimeInterval(Self.backgroundReconnectWindow) }
    }

    mutating func handle(_ event: AudioSessionEvent) -> [AudioSessionAction] {
        switch event {
        case .interruptionBegan:
            isPTTHeld = false
            isInterrupted = true
            return [.releasePTT, .muteTransmit, .pause]

        case .interruptionEnded(let shouldResume):
            // Without `.shouldResume` the next `.resumeOpportunity` retries.
            return isInterrupted && shouldResume ? [.resume] : []

        case .resumeOpportunity:
            return isInterrupted ? [.resume] : []

        case .resumeFinished(let succeeded):
            guard isInterrupted, succeeded else { return [] }
            isInterrupted = false
            return wasMutedBeforeInterruption ? [] : [.unmuteTransmit]

        case .routeChanged(let reason):
            guard isConnected || isInReconnectWindow else { return [] }
            return reason == .oldDeviceUnavailable ? [.restartEngine] : []

        case .connectionLost(let date, let willReconnect):
            let wasConnected = isConnected
            isConnected = false
            guard willReconnect else {
                // Nothing will reconnect: release the mic and session now.
                connectionLostAt = nil
                return [.stopEngine]
            }
            // Only a live connection opens the window, and repeated failures of
            // reconnect attempts must not extend it.
            if wasConnected && connectionLostAt == nil { connectionLostAt = date }
            return []

        case .reconnected:
            isConnected = true
            connectionLostAt = nil
            return []

        case .tick(let now):
            guard let lostAt = connectionLostAt,
                  now.timeIntervalSince(lostAt) >= Self.backgroundReconnectWindow else { return [] }
            connectionLostAt = nil
            return [.stopEngine]
        }
    }
}
