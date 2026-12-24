import XCTest
@testable import Swimble

@MainActor
final class SettingsAndNoticesTests: XCTestCase {
    private var state: SettingsState { .shared }

    override func setUp() async throws {
        try await super.setUp()
        state.beginEditing()
    }

    override func tearDown() async throws {
        state.restoreAllDefaults()
        state.applyToAll()
        state.endEditing()
        try await super.tearDown()
    }

    // MARK: Settings

    func testCancelBringsEverythingBack() {
        let volume = state.outputVolumePercent, host = state.proxyHost
        state.outputVolumePercent = 33
        state.proxyHost = "proxy.example"
        XCTAssertTrue(state.hasChanges)
        state.revert()
        XCTAssertFalse(state.hasChanges)
        XCTAssertEqual(state.outputVolumePercent, volume)
        XCTAssertEqual(state.proxyHost, host)
    }

    func testAControlOutsideTheWindowSavesAtOnceAndSurvivesCancel() {
        state.silenceBelowDb = -44 // an unsaved draft
        state.saving(\.outputVolumePercent).wrappedValue = 70
        state.revert()
        XCTAssertEqual(state.outputVolumePercent, 70)
        XCTAssertNotEqual(state.silenceBelowDb, -44)
    }

    func testDefaultsOfOnePageLeaveTheOthersAlone() {
        state.outputVolumePercent = 42
        state.useTcpCompatibilityMode = true
        state.restoreDefaults(for: .network)
        XCTAssertFalse(state.useTcpCompatibilityMode)
        XCTAssertEqual(state.outputVolumePercent, 42)
    }

    // MARK: Calibration

    func testCalibrationPutsTheThresholdsBetweenRoomAndVoice() throws {
        let room = (0..<60).map { -52 + Double($0 % 3) }
        let speech: [Double] = (0..<100).map { (i: Int) -> Double in i % 4 == 0 ? -48 : Double(i % 5) - 22 }
        let result = try VoiceCalibration.thresholds(room: room, speech: speech).get()
        XCTAssertGreaterThan(result.silenceBelow, -50)
        XCTAssertGreaterThan(result.speechAbove, result.silenceBelow)
        XCTAssertLessThan(result.speechAbove, -22)
    }

    func testCalibrationRefusesToGuess() {
        let quiet = Array(repeating: -90.0, count: 60), room = Array(repeating: -30.0, count: 60)
        XCTAssertEqual(VoiceCalibration.thresholds(room: quiet, speech: quiet), .failure(.noSignal))
        XCTAssertEqual(VoiceCalibration.thresholds(room: room, speech: Array(repeating: -26, count: 60)), .failure(.tooSimilar))
        XCTAssertEqual(VoiceCalibration.thresholds(room: [], speech: []), .failure(.noSignal))
    }

    // MARK: Speech

    func testSpeechFollowsItsSettings() {
        let message = StoreNotice.message(sender: "Ann", body: "hello there", isPrivate: false)
        let joined = StoreNotice(.userConnected, "Ann connected.")
        func spoken(_ notice: StoreNotice) -> String? { EventNotificationManager.speech(for: notice, settings: state) }

        state.ttsEnabled = false
        XCTAssertNil(spoken(message))
        state.ttsEnabled = true
        state.ttsReadsMessages = true
        state.ttsReadMessageText = true
        XCTAssertTrue(spoken(message)?.contains("hello there") == true)
        state.ttsReadMessageText = false
        XCTAssertFalse(spoken(message)?.contains("hello there") == true)
        XCTAssertTrue(spoken(message)?.contains("Ann") == true)

        state.ttsReadMessageText = true
        state.ttsLengthThreshold = 50
        XCTAssertFalse(spoken(.message(sender: "Ann", body: String(repeating: "long ", count: 40), isPrivate: false))?.contains("long") == true)

        state.ttsReadsActivity = false
        XCTAssertNil(spoken(joined))
        state.ttsReadsActivity = true
        XCTAssertEqual(spoken(joined), "Ann connected.")

        var ignored = message
        ignored.isSilent = true
        XCTAssertNil(spoken(ignored))
    }

    func testSpeechSaysAsMuchAboutAMessageAsChosen() {
        let message = StoreNotice.message(sender: "Ann", body: "hello there", isPrivate: true)
        func spoken() -> String { EventNotificationManager.speech(for: message, settings: state) ?? "" }
        state.ttsEnabled = true
        XCTAssertTrue(spoken().contains("Ann") && !spoken().contains("private"))
        state.ttsSaysWhenPrivate = true
        XCTAssertTrue(spoken().contains("Ann") && spoken().contains("private"))
        state.ttsSaysWhoWrote = false
        XCTAssertFalse(spoken().contains("Ann"))
        state.ttsSaysWhenPrivate = false
        XCTAssertEqual(spoken(), "hello there")
    }

    func testEventsAndOwnActionsHaveTheirOwnVolume() {
        let shared = SettingsState.shared, before = (shared.eventVolumePercent, shared.cueVolumePercent)
        var played: [Float] = []
        SoundManager.shared.output = { played.append($1) }
        defer { SoundManager.shared.output = nil; (shared.eventVolumePercent, shared.cueVolumePercent) = before }
        (shared.eventVolumePercent, shared.cueVolumePercent) = (20, 60)
        SoundManager.shared.play(for: StoreNotice(.userJoinedChannel, "Ann joined."), settings: state)
        SoundManager.shared.play(for: StoreNotice(.youMuted, "Muted.", isOn: true), settings: state)
        SoundManager.shared.play(.on)
        XCTAssertEqual(played, [0.2, 0.6, 0.6])
    }

    func testShortcutsChangeVolumeAndTransmitMode() {
        let shared = SettingsState.shared, before = (shared.outputVolumePercent, shared.transmitMode)
        let store = MumbleStore()
        defer { shared.set(\.outputVolumePercent, to: before.0); shared.set(\.transmitMode, to: before.1); store.shutdown() }
        func press(_ command: ShortcutCommand) { ActionShortcut(command: command).perform(in: store) }
        shared.set(\.outputVolumePercent, to: 195)
        press(.volumeUp)
        XCTAssertEqual(shared.outputVolumePercent, 200)
        press(.volumeDown)
        XCTAssertEqual(shared.outputVolumePercent, 190)
        press(.usePushToTalk)
        XCTAssertEqual(shared.transmitMode, .pushToTalk)
        for _ in TransmitMode.allCases { press(.nextTransmitMode) }
        XCTAssertEqual(shared.transmitMode, .pushToTalk)
        press(.useContinuous)
        XCTAssertEqual(shared.transmitMode, .continuous)
        ActionShortcut(command: .sendText, text: "hi").perform(in: store) // Not connected: nothing happens.
    }

    func testRecordingNamesFollowTheOptions() {
        func name(_ format: RecordingFormat, separate: Bool) -> String {
            AudioRecorder.fileName(for: .now, options: RecordingOptions(format: format, separateSpeakers: separate))
        }
        XCTAssertTrue(name(.wav, separate: false).hasSuffix(".wav"))
        XCTAssertTrue(name(.flac, separate: false).hasSuffix(".flac"))
        XCTAssertFalse(name(.flac, separate: true).contains("."))
    }

    func testVoiceOverHearsMessagesAndWhatHappensToTheUser() {
        XCTAssertEqual(StoreNotice(.youWereMuted, "Bob muted you.").announcement, "Bob muted you.")
        XCTAssertTrue(StoreNotice.message(sender: "Ann", body: "hello", isPrivate: true).announcement?.contains("hello") == true)
        XCTAssertNil(StoreNotice(.userConnected, "Ann connected.").announcement)
        var ignored = StoreNotice.message(sender: "Ann", body: "hello", isPrivate: false)
        ignored.isSilent = true
        XCTAssertNil(ignored.announcement)
    }

    func testNotificationsFollowTheEventMatrix() {
        var shown: [String] = []
        let manager = EventNotificationManager.shared
        manager.output = { _, body in shown.append(body) }
        defer { manager.output = nil }
        let store = MumbleStore()
        defer { store.shutdown() }
        guard let index = state.eventsMatrix.firstIndex(where: { $0.id == StoreEvent.userConnected.rawValue }) else { return XCTFail("no such event") }
        state.eventsMatrix[index].notification = false
        manager.dispatch(StoreNotice(.userConnected, "one"), store: store)
        state.eventsMatrix[index].notification = true
        manager.dispatch(StoreNotice(.userConnected, "two"), store: store)
        XCTAssertEqual(shown, ["two"])
    }

    // MARK: Certificates

    func testCertificateErrorsSayWhatHappened() throws {
        let identity = generateClientIdentity(commonName: "test")
        let file = try exportIdentityToPkcs12(certPem: identity.certPem, keyPem: identity.keyPem, password: "right")
        XCTAssertThrowsError(try CertificateActions.importP12(data: file, password: "wrong")) { XCTAssertEqual($0 as? CertificateActionError, .wrongPassword) }
        XCTAssertThrowsError(try CertificateActions.importP12(data: Data("hello".utf8), password: "")) { XCTAssertEqual($0 as? CertificateActionError, .notPKCS12) }
        XCTAssertEqual(try CertificateActions.importP12(data: file, password: "right").certPem, identity.certPem)
    }
}
