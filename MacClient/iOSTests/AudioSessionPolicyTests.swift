import AVFoundation
import XCTest
@testable import SwimbleMobile

final class AudioSessionPolicyTests: XCTestCase {
    private func connectedPolicy(pttHeld: Bool = false, wasMuted: Bool = false) -> AudioSessionPolicy {
        AudioSessionPolicy(isConnected: true, isPTTHeld: pttHeld, wasMutedBeforeInterruption: wasMuted)
    }

    func testInterruptionWhileHoldingPTTReleasesPTT() {
        var policy = connectedPolicy(pttHeld: true, wasMuted: true)

        let began = policy.handle(.interruptionBegan)
        XCTAssertTrue(began.contains(.releasePTT))
        XCTAssertTrue(began.contains(.muteTransmit))
        XCTAssertTrue(began.contains(.pause))
        XCTAssertFalse(policy.isPTTHeld)

        let ended = policy.handle(.interruptionEnded(shouldResume: true))
        XCTAssertTrue(ended.contains(.resume))
        XCTAssertFalse(ended.contains(.unmuteTransmit))
        XCTAssertFalse(policy.isPTTHeld)
    }

    func testInterruptionEndedRestoresUnmutedState() {
        var policy = connectedPolicy(wasMuted: false)

        _ = policy.handle(.interruptionBegan)
        let ended = policy.handle(.interruptionEnded(shouldResume: true))

        XCTAssertTrue(ended.contains(.unmuteTransmit))
        XCTAssertTrue(ended.contains(.resume))
    }

    func testRouteChangeOldDeviceUnavailableRestartsEngine() {
        var connected = connectedPolicy()
        XCTAssertEqual(connected.handle(.routeChanged(reason: .oldDeviceUnavailable)), [.restartEngine])

        var disconnected = AudioSessionPolicy(isConnected: false, isPTTHeld: false, wasMutedBeforeInterruption: false)
        XCTAssertEqual(disconnected.handle(.routeChanged(reason: .oldDeviceUnavailable)), [])
    }

    func testBackgroundReconnectGivesUpAfter120s() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        XCTAssertEqual(policy.handle(.connectionLost(at: t0)), [])
        XCTAssertTrue(policy.isInReconnectWindow)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(119))), [])
        // Only the engine stops: the store already dispatched "Disconnected" when the
        // connection dropped, so giving up must not announce it a second time.
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(120))), [.stopEngine])
        XCTAssertFalse(policy.isInReconnectWindow)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(121))), [])
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(500))), [])
    }

    func testReconnectWithinWindowKeepsEngine() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        XCTAssertEqual(policy.handle(.connectionLost(at: t0)), [])
        XCTAssertEqual(policy.handle(.reconnected), [])
        XCTAssertTrue(policy.isConnected)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(500))), [])
    }

    func testUserDisconnectStopsImmediately() {
        var policy = connectedPolicy()
        XCTAssertEqual(policy.handle(.userDisconnected), [.stopEngine])
        XCTAssertFalse(policy.isConnected)
    }

    func testRepeatedConnectionLossDoesNotExtendWindow() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        _ = policy.handle(.connectionLost(at: t0))
        // A failed reconnect attempt reports the loss again; the window keeps its start.
        XCTAssertEqual(policy.handle(.connectionLost(at: t0.addingTimeInterval(60))), [])
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(120))), [.stopEngine])
    }

    func testConnectionLossBeforeEverConnectingOpensNoWindow() {
        var policy = AudioSessionPolicy(isConnected: false, isPTTHeld: false, wasMutedBeforeInterruption: false)
        XCTAssertEqual(policy.handle(.connectionLost(at: Date())), [])
        XCTAssertFalse(policy.isInReconnectWindow)
    }

    func testSessionConfigurationFollowsSettings() {
        let voice = IOSAudioEngine.sessionConfiguration(voiceProcessing: true, preferSpeaker: false)
        XCTAssertEqual(voice.category, .playAndRecord)
        XCTAssertEqual(voice.mode, .voiceChat)
        XCTAssertEqual(voice.options, [.allowBluetoothHFP, .allowBluetoothA2DP])

        let speaker = IOSAudioEngine.sessionConfiguration(voiceProcessing: false, preferSpeaker: true)
        XCTAssertEqual(speaker.mode, .default)
        XCTAssertEqual(speaker.options, [.allowBluetoothHFP, .allowBluetoothA2DP, .defaultToSpeaker])
    }
}
