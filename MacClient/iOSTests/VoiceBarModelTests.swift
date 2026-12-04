import AVFoundation
import SwiftUI
import XCTest
@testable import SwimbleMobile

@MainActor
final class VoiceBarModelTests: XCTestCase {
    private var suiteName = ""
    private var defaults: UserDefaults!
    private var settings: IOSSettings!
    private var platform: VoiceBarTestPlatform!
    private var store: MumbleStore!
    private var engine: FakeEngine!
    private var notifications: NotificationCenter!

    override func setUp() async throws {
        try await super.setUp()
        suiteName = "VoiceBarModelTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
        settings = IOSSettings(defaults: defaults)
        settings.transmitMode = .pushToTalk
        settings.pttStyle = .hold
        platform = VoiceBarTestPlatform(settings: settings)
        MumbleStore.platform = platform
        store = MumbleStore()
        engine = try XCTUnwrap(store.audioEngine as? FakeEngine)
        notifications = NotificationCenter()
    }

    override func tearDown() async throws {
        defaults.removePersistentDomain(forName: suiteName)
        try await super.tearDown()
    }

    private func makeModel(permission: MicPermissionState = .granted, autoAnswer: Bool? = nil)
        -> (VoiceBarModel, FakeMicPermission) {
        let fake = FakeMicPermission(permission, autoAnswer: autoAnswer)
        let model = VoiceBarModel(store: store, settings: settings, permission: fake,
                                  notificationCenter: notifications)
        return (model, fake)
    }

    /// Lets queued main-actor tasks run until `condition` holds (or gives up).
    private func waitUntil(_ condition: () -> Bool) async {
        for _ in 0..<200 where !condition() { await Task.yield() }
    }

    // MARK: Push-to-talk

    func testHoldPTTTransmitsOnlyWhileHeld() {
        let (model, _) = makeModel()

        model.pttPressed()
        XCTAssertTrue(engine.isPTTActive)
        XCTAssertTrue(model.isPTTActive)

        model.pttReleased()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
        XCTAssertEqual(engine.pttCalls, [true, false])
    }

    func testTogglePTTStyle() {
        settings.pttStyle = .toggle
        let (model, _) = makeModel()

        model.pttPressed()
        model.pttReleased()
        XCTAssertTrue(engine.isPTTActive, "a toggle stays on after the finger lifts")
        XCTAssertTrue(model.isPTTActive)

        model.pttPressed()
        XCTAssertFalse(engine.isPTTActive)
        model.pttReleased()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testScenePhaseInactiveReleasesPTT() {
        let (model, _) = makeModel()
        model.pttPressed()

        model.scenePhaseChanged(.inactive)
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)

        // A toggled-on transmission also ends when the app goes to the background.
        settings.pttStyle = .toggle
        model.pttPressed()
        XCTAssertTrue(engine.isPTTActive)
        model.scenePhaseChanged(.background)
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testPTTIgnoredOutsidePushToTalkMode() {
        settings.transmitMode = .voiceActivity
        let (model, _) = makeModel()
        XCTAssertFalse(model.showsPTTButton)

        model.pttPressed()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testSwitchingAwayFromPushToTalkReleasesPTT() {
        settings.pttStyle = .toggle
        let (model, _) = makeModel()
        model.pttPressed()
        XCTAssertTrue(engine.isPTTActive)

        settings.transmitMode = .continuous
        model.pttSettingsChanged()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testConnectionLossReleasesPTT() {
        settings.pttStyle = .toggle
        let (model, _) = makeModel()
        model.pttPressed()
        XCTAssertTrue(engine.isPTTActive)

        model.connectionStatusChanged(.failed)
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testAudioInterruptionReleasesPTT() {
        settings.pttStyle = .toggle
        let (model, _) = makeModel()
        model.pttPressed()
        XCTAssertTrue(engine.isPTTActive)

        notifications.post(name: AVAudioSession.interruptionNotification, object: AVAudioSession.sharedInstance(),
                           userInfo: [AVAudioSessionInterruptionTypeKey: AVAudioSession.InterruptionType.began.rawValue])
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testControlDisappearingReleasesHeldPTT() {
        let (model, _) = makeModel()
        model.pttPressed()
        XCTAssertTrue(engine.isPTTActive)

        model.pttControlDisappeared()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testHapticOnPressAndReleaseOnlyWhenEnabled() {
        let (model, _) = makeModel()
        model.pttPressed()
        model.pttReleased()
        XCTAssertEqual(platform.hapticCount, 2)

        settings.hapticFeedbackEnabled = false
        model.pttPressed()
        model.pttReleased()
        XCTAssertEqual(platform.hapticCount, 2)
    }

    func testSpaceKeyTalksUnlessTextEntryIsFocused() {
        let (model, _) = makeModel()

        XCTAssertTrue(model.spaceKey(isDown: true))
        XCTAssertTrue(engine.isPTTActive)
        XCTAssertTrue(model.spaceKey(isDown: false))
        XCTAssertFalse(engine.isPTTActive)

        model.isTextEntryFocused = true
        XCTAssertFalse(model.spaceKey(isDown: true), "space belongs to the text field")
        XCTAssertFalse(engine.isPTTActive)

        model.isTextEntryFocused = false
        settings.transmitMode = .voiceActivity
        XCTAssertFalse(model.spaceKey(isDown: true))
        XCTAssertFalse(engine.isPTTActive)
    }

    // MARK: Mute and deafen

    func testToggleMuteAndDeafenDriveTheStore() {
        let (model, _) = makeModel()

        model.toggleMute()
        XCTAssertTrue(store.isSelfMuted)
        model.toggleMute()
        XCTAssertFalse(store.isSelfMuted)

        model.toggleDeafen()
        XCTAssertTrue(store.isSelfDeafened)
        XCTAssertTrue(store.isSelfMuted, "deafening also mutes")
        model.toggleDeafen()
        XCTAssertFalse(store.isSelfDeafened)
        XCTAssertFalse(store.isSelfMuted)
    }

    // MARK: Microphone permission

    func testMicDeniedShowsBannerAndStillConnects() async {
        let (model, permission) = makeModel(permission: .denied)
        store.connectionStatus = .connecting

        model.connectionStatusChanged(.connecting)
        await model.permissionCheck?.value

        XCTAssertEqual(model.micPermission, .denied)
        XCTAssertTrue(model.showsMicBanner)
        XCTAssertEqual(permission.requestCount, 0, "a denial is final; only Settings can change it")
        // The connection goes ahead (listen-only).
        XCTAssertEqual(store.connectionStatus, .connecting)
        XCTAssertFalse(store.isUserInitiatedDisconnect)
        XCTAssertEqual(engine.stopCount, 0)
    }

    func testUndeterminedMicIsRequestedWithoutHoldingUpTheConnection() async {
        let (model, permission) = makeModel(permission: .undetermined)
        store.connectionStatus = .connecting

        model.connectionStatusChanged(.connecting)
        await waitUntil { permission.requestCount == 1 }
        XCTAssertEqual(permission.requestCount, 1)
        // While the system prompt is up the connection carries on.
        XCTAssertEqual(store.connectionStatus, .connecting)
        XCTAssertFalse(model.showsMicBanner)

        // Another status change while the prompt is up doesn't ask twice.
        model.connectionStatusChanged(.connected)
        await Task.yield()
        XCTAssertEqual(permission.requestCount, 1)

        permission.answer(true)
        await model.permissionCheck?.value
        XCTAssertEqual(model.micPermission, .granted)
        XCTAssertFalse(model.showsMicBanner)
    }

    func testUndeterminedMicDeniedAtThePromptShowsBanner() async {
        let (model, _) = makeModel(permission: .undetermined, autoAnswer: false)

        model.connectionStatusChanged(.connecting)
        await model.permissionCheck?.value
        XCTAssertTrue(model.showsMicBanner)
    }

    func testMicGrantedLaterRestartsAudioOnce() async {
        let (model, permission) = makeModel(permission: .denied)
        store.connectionStatus = .connected
        model.connectionStatusChanged(.connected)
        await model.permissionCheck?.value
        XCTAssertTrue(model.showsMicBanner)
        XCTAssertEqual(engine.restartCount, 0)

        // The user turns the microphone on in Settings and comes back.
        permission.current = .granted
        model.scenePhaseChanged(.active)
        await model.permissionCheck?.value
        XCTAssertFalse(model.showsMicBanner)
        XCTAssertEqual(engine.restartCount, 1, "the graph restarts so the new microphone is captured")

        model.scenePhaseChanged(.active)
        await model.permissionCheck?.value
        XCTAssertEqual(engine.restartCount, 1)
    }

    func testReturningToTheAppDoesNotPromptWhileIdle() async {
        let (model, permission) = makeModel(permission: .undetermined)
        model.scenePhaseChanged(.active)
        await model.permissionCheck?.value
        XCTAssertEqual(permission.requestCount, 0)
        XCTAssertFalse(model.showsMicBanner)
    }
}
