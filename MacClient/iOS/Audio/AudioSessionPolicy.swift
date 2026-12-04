import AVFoundation

/// Things that happen to the audio session or the server connection.
enum AudioSessionEvent {
    case interruptionBegan
    case interruptionEnded(shouldResume: Bool)
    case routeChanged(reason: AVAudioSession.RouteChangeReason)
    case connectionLost(at: Date)
    case reconnected
    case userDisconnected
    case tick(now: Date)
}

/// What `IOSAudioEngine` must do in response to an `AudioSessionEvent`.
enum AudioSessionAction: Equatable {
    case releasePTT, muteTransmit, unmuteTransmit, pause, resume,
         restartEngine, stopEngine
}

/// Pure decision logic for the iOS audio session: interruptions never leave the
/// microphone transmitting, lost routes restart the graph, and a dropped
/// connection keeps the engine (and so the app, in the background) alive for
/// `backgroundReconnectWindow` seconds so the store can reconnect. Giving up
/// only stops the engine: the store already announced the disconnect (and keeps
/// its own reconnect schedule), so the policy never notifies the user itself.
struct AudioSessionPolicy {
    static let backgroundReconnectWindow: TimeInterval = 120

    var isConnected: Bool
    var isPTTHeld: Bool
    /// Set by the engine just before `.interruptionBegan`, from its mute state.
    var wasMutedBeforeInterruption: Bool

    private var connectionLostAt: Date?

    init(isConnected: Bool, isPTTHeld: Bool, wasMutedBeforeInterruption: Bool) {
        self.isConnected = isConnected
        self.isPTTHeld = isPTTHeld
        self.wasMutedBeforeInterruption = wasMutedBeforeInterruption
    }

    /// True while a dropped connection may still come back; the engine runs a
    /// 1-second `.tick` timer only in this state.
    var isInReconnectWindow: Bool { connectionLostAt != nil }

    mutating func handle(_ event: AudioSessionEvent) -> [AudioSessionAction] {
        switch event {
        case .interruptionBegan:
            isPTTHeld = false
            return [.releasePTT, .muteTransmit, .pause]

        case .interruptionEnded(let shouldResume):
            var actions: [AudioSessionAction] = []
            if !wasMutedBeforeInterruption { actions.append(.unmuteTransmit) }
            if shouldResume { actions.append(.resume) }
            return actions

        case .routeChanged(let reason):
            guard isConnected || isInReconnectWindow else { return [] }
            return reason == .oldDeviceUnavailable ? [.restartEngine] : []

        case .connectionLost(let date):
            // Only a live connection opens the window, and repeated failures of
            // reconnect attempts must not extend it.
            if isConnected && connectionLostAt == nil { connectionLostAt = date }
            isConnected = false
            return []

        case .reconnected:
            isConnected = true
            connectionLostAt = nil
            return []

        case .userDisconnected:
            isConnected = false
            connectionLostAt = nil
            return [.stopEngine]

        case .tick(let now):
            guard let lostAt = connectionLostAt,
                  now.timeIntervalSince(lostAt) >= Self.backgroundReconnectWindow else { return [] }
            connectionLostAt = nil
            return [.stopEngine]
        }
    }
}
