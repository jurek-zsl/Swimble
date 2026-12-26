import AVFoundation
import XCTest
@testable import Swimble

/// A Mac mini or Mac Studio has no microphone of its own. Building the audio graph
/// anyway raises an Objective-C exception, which ends the app.
@MainActor
final class MissingMicrophoneTests: XCTestCase {
    private var client: MumbleClient!
    private var audio: MacAudioEngine!
    private let missing = String(localized: "No microphone detected. You can hear others, but they can't hear you.")

    override func setUp() async throws {
        try await super.setUp()
        client = MumbleClient(handler: SilentEvents())
        audio = MacAudioEngine(client: client)
        audio.isMuted = true
    }

    override func tearDown() async throws {
        audio.stop()
        audio = nil
        client = nil
        try await super.tearDown()
    }

    /// What an input node reports on a Mac without an input device.
    func testAnInputNodeWithoutADeviceIsRefused() throws {
        let stereo = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 2))
        var nothing = stereo.streamDescription.pointee
        nothing.mSampleRate = 0
        nothing.mChannelsPerFrame = 0
        let noHardware = try XCTUnwrap(AVAudioFormat(streamDescription: &nothing))
        XCTAssertThrowsError(try MacAudioEngine.captureFormat(client: stereo, hardware: noHardware))
        XCTAssertEqual(try MacAudioEngine.captureFormat(client: stereo, hardware: stereo), stereo)
    }

    func testWithoutAMicrophoneOnlyPlaybackStarts() async throws {
        try skipWithoutSpeakers()
        audio.hasMicrophone = { false }
        audio.beginPreview()
        XCTAssertTrue(audio.isRunning, audio.problem?.text ?? "")
        XCTAssertEqual(audio.problem, AudioProblem(text: missing, isMicrophoneAccess: false))
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(client.audioMetrics().micFramesProcessed, 0)
    }

    func testAMicrophoneConnectedLaterIsUsed() throws {
        try skipWithoutSpeakers()
        audio.hasMicrophone = { false }
        audio.beginPreview()
        audio.devicesChanged()
        XCTAssertEqual(audio.problem?.text, missing, "still none")
        audio.hasMicrophone = { true }
        audio.devicesChanged()
        XCTAssertNotEqual(audio.problem?.text, missing)
    }

    /// The whole way with the real device list, on a Mac that has no input device.
    func testPreviewOnAMacWithoutInputDevices() throws {
        let devices = CoreAudioDeviceManager.shared
        devices.refreshDevices()
        try XCTSkipUnless(devices.inputDevices.isEmpty, "This Mac has a microphone.")
        try skipWithoutSpeakers()
        audio.beginPreview()
        XCTAssertTrue(audio.isRunning, audio.problem?.text ?? "")
        XCTAssertEqual(audio.problem?.text, missing)
        audio.playTestSound(seconds: 0.6)
        XCTAssertTrue(audio.isPlayingTestSound)
    }

    private func skipWithoutSpeakers() throws {
        try XCTSkipIf(CoreAudioDeviceManager.shared.outputDevices.isEmpty, "This Mac has no audio output.")
    }
}
