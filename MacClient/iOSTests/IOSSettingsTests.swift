import XCTest
@testable import SwimbleMobile

@MainActor
final class IOSSettingsTests: XCTestCase {
    private var suiteName = ""
    private var defaults: UserDefaults!

    override func setUp() async throws {
        try await super.setUp()
        suiteName = "SwimbleMobileTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
    }

    override func tearDown() async throws {
        defaults.removePersistentDomain(forName: suiteName)
        defaults = nil
        try await super.tearDown()
    }

    func testDefaults() {
        let s = IOSSettings(defaults: defaults)
        XCTAssertEqual(s.transmitMode, .pushToTalk)
        XCTAssertEqual(s.pttStyle, .hold)
        XCTAssertEqual(s.vadThresholdDb, -45)
        XCTAssertEqual(s.micGain, 1.0)
        XCTAssertTrue(s.voiceProcessingEnabled)
        XCTAssertEqual(s.outputVolume, 1.0)
        XCTAssertTrue(s.preferSpeaker)
        XCTAssertFalse(s.duckOtherAudio)
        XCTAssertTrue(s.notifyMessages)
        XCTAssertFalse(s.notifyMentionsOnly)
        XCTAssertTrue(s.playJoinLeaveSounds)
        XCTAssertEqual(s.appearance, .system)
        XCTAssertTrue(s.reconnectAutomatically)
        XCTAssertFalse(s.forceTCP)
        // StoreSettings members the iOS client also persists.
        XCTAssertFalse(s.autoConnectLastUsedServer)
        XCTAssertEqual(s.userSort, .alphabetically)
        XCTAssertFalse(s.filterHidesEmptyChannels)
        XCTAssertTrue(s.hapticFeedbackEnabled)
    }

    func testCorruptStoredGainsFallBackOrClamp() {
        defaults.set("loud", forKey: "Swimble_iOS_MicGain")
        defaults.set(50.0, forKey: "Swimble_iOS_OutputVolume")
        var s = IOSSettings(defaults: defaults)
        XCTAssertEqual(s.micGain, 1.0)
        XCTAssertEqual(s.outputVolume, 2.0)
        defaults.set(-3.0, forKey: "Swimble_iOS_MicGain")
        s = IOSSettings(defaults: defaults)
        XCTAssertEqual(s.micGain, 0.0)
    }

    func testRoundTrip() {
        let a = IOSSettings(defaults: defaults)
        a.transmitMode = .voiceActivity
        a.pttStyle = .toggle
        a.vadThresholdDb = -30
        a.micGain = 1.75
        a.voiceProcessingEnabled = false
        a.outputVolume = 0.4
        a.preferSpeaker = false
        a.duckOtherAudio = true
        a.notifyMessages = false
        a.notifyMentionsOnly = true
        a.playJoinLeaveSounds = false
        a.appearance = .dark
        a.reconnectAutomatically = false
        a.forceTCP = true
        a.autoConnectLastUsedServer = true
        a.userSort = .byId
        a.filterHidesEmptyChannels = true
        a.hapticFeedbackEnabled = false

        let b = IOSSettings(defaults: defaults)
        XCTAssertEqual(b.transmitMode, .voiceActivity)
        XCTAssertEqual(b.pttStyle, .toggle)
        XCTAssertEqual(b.vadThresholdDb, -30)
        XCTAssertEqual(b.micGain, 1.75)
        XCTAssertFalse(b.voiceProcessingEnabled)
        XCTAssertEqual(b.outputVolume, 0.4)
        XCTAssertFalse(b.preferSpeaker)
        XCTAssertTrue(b.duckOtherAudio)
        XCTAssertFalse(b.notifyMessages)
        XCTAssertTrue(b.notifyMentionsOnly)
        XCTAssertFalse(b.playJoinLeaveSounds)
        XCTAssertEqual(b.appearance, .dark)
        XCTAssertFalse(b.reconnectAutomatically)
        XCTAssertTrue(b.forceTCP)
        XCTAssertTrue(b.autoConnectLastUsedServer)
        XCTAssertEqual(b.userSort, .byId)
        XCTAssertTrue(b.filterHidesEmptyChannels)
        XCTAssertFalse(b.hapticFeedbackEnabled)
    }

    func testKeysArePrefixedAndIsolatedFromStandard() {
        let s = IOSSettings(defaults: defaults)
        s.forceTCP = true
        let keys = defaults.dictionaryRepresentation().keys.filter { $0.hasPrefix("Swimble_iOS_") }
        XCTAssertTrue(keys.contains("Swimble_iOS_ForceTCP"))
    }

    func testCorruptStoredEnumFallsBackToDefault() {
        defaults.set("bogus", forKey: "Swimble_iOS_TransmitMode")
        defaults.set("bogus", forKey: "Swimble_iOS_Appearance")
        let s = IOSSettings(defaults: defaults)
        XCTAssertEqual(s.transmitMode, .pushToTalk)
        XCTAssertEqual(s.appearance, .system)
    }

    func testApplyPushesAudioValuesIntoEngine() throws {
        MumbleStore.platform = IOSStorePlatform()
        let store = MumbleStore()
        let engine = try XCTUnwrap(store.audioEngine as? IOSAudioEngine)
        let s = IOSSettings(defaults: defaults)
        s.transmitMode = .continuous
        s.vadThresholdDb = -20
        s.micGain = 1.5
        s.outputVolume = 0.5
        s.preferSpeaker = false
        s.voiceProcessingEnabled = false
        s.duckOtherAudio = true
        s.apply(to: store)
        XCTAssertEqual(engine.transmitMode, .continuous)
        XCTAssertEqual(engine.vadThresholdDb, -20)
        XCTAssertEqual(engine.micGain, 1.5)
        XCTAssertEqual(engine.outputVolume, 0.5)
        XCTAssertFalse(engine.preferSpeaker)
        XCTAssertFalse(engine.voiceProcessingEnabled)
        XCTAssertTrue(engine.duckOtherAudio)
    }
}
