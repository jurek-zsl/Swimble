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
        XCTAssertEqual(ended, [.resume])
        XCTAssertEqual(policy.handle(.resumeFinished(succeeded: true)), [])
        XCTAssertFalse(policy.isPTTHeld)
        XCTAssertFalse(policy.isInterrupted)
    }

    func testInterruptionEndedRestoresUnmutedState() {
        var policy = connectedPolicy(wasMuted: false)

        _ = policy.handle(.interruptionBegan)
        XCTAssertEqual(policy.handle(.interruptionEnded(shouldResume: true)), [.resume])
        // Transmit comes back only after the graph is running again.
        XCTAssertEqual(policy.handle(.resumeFinished(succeeded: true)), [.unmuteTransmit])
        XCTAssertFalse(policy.isInterrupted)
    }

    func testInterruptionEndedWithoutShouldResumeWaitsForNextOpportunity() {
        var policy = connectedPolicy(wasMuted: false)

        _ = policy.handle(.interruptionBegan)
        XCTAssertEqual(policy.handle(.interruptionEnded(shouldResume: false)), [])
        XCTAssertTrue(policy.isInterrupted)
        XCTAssertEqual(policy.handle(.resumeOpportunity), [.resume])
        XCTAssertEqual(policy.handle(.resumeFinished(succeeded: true)), [.unmuteTransmit])
    }

    /// Apple doesn't guarantee an "ended" after "began". Foregrounding or the store
    /// starting audio again must retry instead of leaving the engine silent.
    func testStaleInterruptionIsRetriedOnNextOpportunity() {
        var policy = connectedPolicy(pttHeld: true, wasMuted: false)

        _ = policy.handle(.interruptionBegan)
        // No .interruptionEnded ever arrives.
        XCTAssertEqual(policy.handle(.resumeOpportunity), [.resume])
        XCTAssertTrue(policy.isInterrupted, "still interrupted until the resume succeeds")
        XCTAssertEqual(policy.handle(.resumeFinished(succeeded: true)), [.unmuteTransmit])
        XCTAssertFalse(policy.isInterrupted)
        XCTAssertFalse(policy.isPTTHeld)
        XCTAssertEqual(policy.handle(.resumeOpportunity), [])
    }

    func testFailedResumeKeepsTransmitMutedAndRetriesLater() {
        var policy = connectedPolicy(wasMuted: false)

        _ = policy.handle(.interruptionBegan)
        XCTAssertEqual(policy.handle(.resumeOpportunity), [.resume])
        XCTAssertEqual(policy.handle(.resumeFinished(succeeded: false)), [])
        XCTAssertTrue(policy.isInterrupted)
        XCTAssertEqual(policy.handle(.resumeOpportunity), [.resume])
    }

    func testResumeOpportunityWithoutInterruptionDoesNothing() {
        var policy = connectedPolicy()
        XCTAssertEqual(policy.handle(.resumeOpportunity), [])
        XCTAssertEqual(policy.handle(.resumeFinished(succeeded: true)), [])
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

        XCTAssertEqual(policy.handle(.connectionLost(at: t0, willReconnect: true)), [])
        XCTAssertTrue(policy.isInReconnectWindow)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(119))), [])
        // Only the engine stops: the store already dispatched "Disconnected" when the
        // connection dropped, so giving up must not announce it a second time.
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(120))), [.stopEngine])
        XCTAssertFalse(policy.isInReconnectWindow)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(121))), [])
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(500))), [])
    }

    /// The engine arms one timer at this deadline instead of ticking every second.
    func testReconnectWindowDeadlineTracksTheWindow() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)
        XCTAssertNil(policy.reconnectWindowDeadline)

        _ = policy.handle(.connectionLost(at: t0, willReconnect: true))
        XCTAssertEqual(policy.reconnectWindowDeadline, t0.addingTimeInterval(120))
        // A failed retry does not move it.
        _ = policy.handle(.connectionLost(at: t0.addingTimeInterval(60), willReconnect: true))
        XCTAssertEqual(policy.reconnectWindowDeadline, t0.addingTimeInterval(120))
        // A tick at the deadline closes the window.
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(120))), [.stopEngine])
        XCTAssertNil(policy.reconnectWindowDeadline)

        var reconnected = connectedPolicy()
        _ = reconnected.handle(.connectionLost(at: t0, willReconnect: true))
        _ = reconnected.handle(.reconnected)
        XCTAssertNil(reconnected.reconnectWindowDeadline)
    }

    func testReconnectWithinWindowKeepsEngine() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        XCTAssertEqual(policy.handle(.connectionLost(at: t0, willReconnect: true)), [])
        XCTAssertEqual(policy.handle(.reconnected), [])
        XCTAssertTrue(policy.isConnected)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(500))), [])
    }

    func testUserDisconnectStopsImmediately() {
        var policy = connectedPolicy()
        XCTAssertEqual(policy.handle(.connectionLost(at: Date(), willReconnect: false)), [.stopEngine])
        XCTAssertFalse(policy.isConnected)
        XCTAssertFalse(policy.isInReconnectWindow)
    }

    /// Kicked/banned, auto-reconnect off, or an identity challenge pending: the store
    /// schedules no retry, so the mic and background session must not stay up.
    func testDropWithoutScheduledRetryNeverOpensWindow() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        XCTAssertEqual(policy.handle(.connectionLost(at: t0, willReconnect: false)), [.stopEngine])
        XCTAssertFalse(policy.isInReconnectWindow)
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(500))), [])
    }

    func testRetryThatEndsReconnectingClosesWindowAtOnce() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        _ = policy.handle(.connectionLost(at: t0, willReconnect: true))
        XCTAssertTrue(policy.isInReconnectWindow)
        // A retry fails and the store gives up (e.g. now banned).
        XCTAssertEqual(policy.handle(.connectionLost(at: t0.addingTimeInterval(30), willReconnect: false)), [.stopEngine])
        XCTAssertFalse(policy.isInReconnectWindow)
    }

    func testRepeatedConnectionLossDoesNotExtendWindow() {
        var policy = connectedPolicy()
        let t0 = Date(timeIntervalSinceReferenceDate: 1_000_000)

        _ = policy.handle(.connectionLost(at: t0, willReconnect: true))
        // A failed reconnect attempt reports the loss again; the window keeps its start.
        XCTAssertEqual(policy.handle(.connectionLost(at: t0.addingTimeInterval(60), willReconnect: true)), [])
        XCTAssertEqual(policy.handle(.tick(now: t0.addingTimeInterval(120))), [.stopEngine])
    }

    func testConnectionLossBeforeEverConnectingOpensNoWindow() {
        var policy = AudioSessionPolicy(isConnected: false, isPTTHeld: false, wasMutedBeforeInterruption: false)
        XCTAssertEqual(policy.handle(.connectionLost(at: Date(), willReconnect: true)), [])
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

    func testSessionConfigurationDucksOthersOnlyWhenAsked() {
        XCTAssertFalse(IOSAudioEngine.sessionConfiguration(voiceProcessing: true, preferSpeaker: true).options.contains(.duckOthers))
        let ducked = IOSAudioEngine.sessionConfiguration(voiceProcessing: true, preferSpeaker: false, duckOthers: true)
        XCTAssertEqual(ducked.options, [.allowBluetoothHFP, .allowBluetoothA2DP, .duckOthers])
    }
}
