import Foundation
import Observation

/// UI lifetime for the Rust writer. A single playback sample clock aligns the
/// microphone and remote mix; recording never writes from a CoreAudio callback.
@Observable @MainActor
public final class AudioRecorder {
    public private(set) var isRecording = false
    public private(set) var durationSeconds: TimeInterval = 0
    public private(set) var currentRecordingUrl: URL?
    @ObservationIgnored private var client: MumbleClient?
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var startTime = Date.distantPast

    public init() {}

    /// Starts a new file in `directory`, creating the folder if needed. With
    /// separate speakers it is a folder with a file for each.
    func start(client: MumbleClient, directory: URL, options: RecordingOptions) throws -> URL {
        if isRecording, let currentRecordingUrl { return currentRecordingUrl }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent(Self.fileName(for: Date(), options: options))
        try client.startRecording(path: url.path(percentEncoded: false), options: options)
        self.client = client
        currentRecordingUrl = url
        startTime = Date()
        durationSeconds = 0
        isRecording = true
        timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.durationSeconds = Date().timeIntervalSince(self.startTime)
            }
        }
        return url
    }

    /// Asks the writer to complete the file; it reports when that is done.
    func stop() {
        guard isRecording else { return }
        client?.stopRecording()
        finished()
    }

    /// The writer ended, by itself (an error) or because it was asked to.
    func finished() {
        timer?.invalidate()
        timer = nil
        client = nil
        isRecording = false
    }

    static func fileName(for date: Date, options: RecordingOptions) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd HH-mm-ss"
        let name = "Swimble \(formatter.string(from: date)) \(UUID().uuidString.prefix(4))"
        if options.separateSpeakers { return name }
        return name + (options.format == .flac ? ".flac" : ".wav")
    }
}
