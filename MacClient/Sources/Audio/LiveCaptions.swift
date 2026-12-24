import AVFoundation
import Observation
import Speech

/// Writes down what others say, on this Mac only. Nothing is kept.
@Observable @MainActor
final class LiveCaptions {
    static let shared = LiveCaptions()

    enum State: Equatable {
        case off, preparing, ready
        case failed(String)
    }

    struct Line: Identifiable, Equatable {
        let id = UUID()
        let session: UInt32
        var name: String
        /// Won't change any more, and what is still being understood.
        var settled = ""
        var draft = ""
        var changed = Date.now
        var text: String { (settled + draft).trimmingCharacters(in: .whitespaces) }
    }

    private(set) var state: State = .off
    private(set) var languages: [Locale] = []
    /// The newest lines of each server window.
    private var lines: [ObjectIdentifier: [Line]] = [:]
    @ObservationIgnored private var listeners: [ObjectIdentifier: (store: Weak, writer: CaptionWriter)] = [:]
    @ObservationIgnored private var preparation: Task<Void, Never>?
    @ObservationIgnored private var locale: Locale?
    @ObservationIgnored private var language: String?

    private struct Weak { weak var store: MumbleStore? }

    func lines(of store: MumbleStore) -> [Line] { lines[ObjectIdentifier(store)] ?? [] }

    func loadLanguages() async {
        guard languages.isEmpty else { return }
        languages = await SpeechTranscriber.supportedLocales.sorted { Self.name($0) < Self.name($1) }
    }

    static func name(_ locale: Locale) -> String { Locale.current.localizedString(forIdentifier: locale.identifier) ?? locale.identifier }

    /// After a change of the settings or of a connection.
    func update() {
        guard !AppDefaults.isTesting else { return }
        let settings = SettingsState.shared
        if !settings.liveCaptions || language != settings.captionLanguage {
            preparation?.cancel()
            preparation = nil
            stopListening()
            state = .off
            language = nil
        }
        guard settings.liveCaptions else { return }
        if language == nil {
            language = settings.captionLanguage
            prepare(settings.captionLanguage.isEmpty ? .current : Locale(identifier: settings.captionLanguage))
        }
        listen()
    }

    private func prepare(_ wanted: Locale) {
        state = .preparing
        preparation = Task {
            do {
                let locale = try await CaptionWriter.prepare(wanted)
                guard !Task.isCancelled else { return }
                self.locale = locale
                state = .ready
                listen()
            } catch { if !Task.isCancelled { state = .failed(error.localizedDescription) } }
        }
    }

    private func listen() {
        guard state == .ready, let locale else { return }
        let connected = MumbleStore.activeStores.filter { $0.connectionStatus == .connected && !$0.isShutDown }
        for (id, listener) in listeners where !connected.contains(where: { ObjectIdentifier($0) == id }) {
            listener.store.store?.client.setSpeechListener(listener: nil)
            listener.writer.stop()
            listeners[id] = nil
            lines[id] = nil
        }
        for store in connected where listeners[ObjectIdentifier(store)] == nil {
            let id = ObjectIdentifier(store)
            let writer = CaptionWriter(locale: locale) { [weak self, weak store] session, text, isFinal in
                guard let store else { return }
                self?.wrote(text, isFinal: isFinal, by: session, name: store.userName(session), in: id)
            }
            listeners[id] = (Weak(store: store), writer)
            store.client.setSpeechListener(listener: writer)
        }
    }

    private func stopListening() {
        for listener in listeners.values {
            listener.store.store?.client.setSpeechListener(listener: nil)
            listener.writer.stop()
        }
        listeners = [:]
        lines = [:]
    }

    func wrote(_ text: String, isFinal: Bool, by session: UInt32, name: String, in window: ObjectIdentifier) {
        var all = lines[window] ?? []
        // Someone goes on in their own line until they pause or it gets long.
        let goesOn = all.lastIndex { $0.session == session && (!$0.draft.isEmpty || ($0.settled.count < 160 && $0.changed.timeIntervalSinceNow > -3)) }
        // The full stop of the last sentence sometimes comes with the next one.
        var text = text
        if goesOn.map({ all[$0].settled.last?.isPunctuation ?? true }) ?? true { text = String(text.drop { $0.isWhitespace || ".,!?".contains($0) }) }
        guard goesOn != nil || !text.trimmingCharacters(in: .whitespaces).isEmpty else { return }
        if goesOn == nil { all.append(Line(session: session, name: name)) }
        let index = goesOn ?? all.count - 1
        if isFinal {
            if !all[index].settled.isEmpty, all[index].settled.last?.isWhitespace == false, text.first?.isWhitespace == false { all[index].settled += " " }
            all[index].settled += text
            all[index].draft = ""
        } else {
            all[index].draft = all[index].settled.isEmpty || text.first?.isWhitespace == true ? text : " " + text
        }
        all[index].changed = .now
        lines[window] = all.filter { !$0.text.isEmpty }.suffix(4)
        let id = all[index].id
        Task {
            try? await Task.sleep(for: .seconds(8))
            if lines[window]?.first(where: { $0.id == id })?.changed.timeIntervalSinceNow ?? 0 <= -7.9 { lines[window]?.removeAll { $0.id == id } }
        }
    }
}

/// Turns the speech of everyone on one server into text. The core calls `onSpeech`
/// on its audio thread; everything else happens in one background task.
final class CaptionWriter: SpeechListener, Sendable {
    typealias Report = @MainActor @Sendable (_ session: UInt32, _ text: String, _ isFinal: Bool) -> Void
    private struct Sound: Sendable { let session: UInt32; let samples: [Int16]; let ended: Bool }
    private let sounds: AsyncStream<Sound>.Continuation

    enum Problem: LocalizedError {
        case notOnThisMac, noLanguage
        var errorDescription: String? {
            switch self {
            case .notOnThisMac: String(localized: "This Mac can't write captions; it needs Apple silicon.")
            case .noLanguage: String(localized: "macOS can't write captions in this language. Choose another one.")
            }
        }
    }

    /// Finds the language, and downloads it when macOS doesn't have it yet.
    static func prepare(_ wanted: Locale) async throws -> Locale {
        guard SpeechTranscriber.isAvailable else { throw Problem.notOnThisMac }
        guard let locale = await SpeechTranscriber.supportedLocale(equivalentTo: wanted) else { throw Problem.noLanguage }
        // Without a reservation macOS treats a language it already has as missing.
        // An app may only reserve a few.
        for other in await AssetInventory.reservedLocales where other.identifier != locale.identifier { await AssetInventory.release(reservedLocale: other) }
        try await AssetInventory.reserve(locale: locale)
        let transcriber = SpeechTranscriber(locale: locale, preset: .progressiveTranscription)
        guard await AssetInventory.status(forModules: [transcriber]) != .installed else { return locale }
        if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) { try await request.downloadAndInstall() }
        return locale
    }

    init(locale: Locale, report: @escaping Report) {
        // Two minutes of one person; older sound is dropped if the Mac can't keep up.
        let (stream, continuation) = AsyncStream.makeStream(of: Sound.self, bufferingPolicy: .bufferingNewest(1200))
        sounds = continuation
        Task.detached(priority: .utility) {
            var speakers: [UInt32: Speaker] = [:]
            for await sound in stream {
                // Each one costs memory, so only the last few people have one.
                for (session, speaker) in speakers where speaker.lastHeard.timeIntervalSinceNow < -60 { speaker.finish(); speakers[session] = nil }
                if speakers[sound.session] == nil {
                    guard !sound.samples.isEmpty else { continue }
                    if speakers.count >= 4, let oldest = speakers.min(by: { $0.value.lastHeard < $1.value.lastHeard }) { oldest.value.finish(); speakers[oldest.key] = nil }
                    let session = sound.session
                    speakers[session] = await Speaker(locale: locale) { text, isFinal in await report(session, text, isFinal) }
                }
                speakers[sound.session]?.hear(sound.samples, ended: sound.ended)
            }
            for speaker in speakers.values { speaker.finish() }
        }
    }

    func onSpeech(sessionId: UInt32, samples: [Int16], ended: Bool) { sounds.yield(Sound(session: sessionId, samples: samples, ended: ended)) }
    func stop() { sounds.finish() }

    /// One person's transcription. Used by the task above only.
    private final class Speaker {
        private(set) var lastHeard = Date.now
        private let analyzer: SpeechAnalyzer
        private let input: AsyncStream<AnalyzerInput>.Continuation
        private let converter: AVAudioConverter
        private let source: AVAudioFormat
        private let target: AVAudioFormat
        /// How much sound went in, in the analyzer's own format.
        private var length: CMTimeValue = 0

        init?(locale: Locale, report: @escaping @Sendable (String, Bool) async -> Void) async {
            let transcriber = SpeechTranscriber(locale: locale, preset: .progressiveTranscription)
            guard let target = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]),
                  let source = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 48_000, channels: 1, interleaved: true),
                  let converter = AVAudioConverter(from: source, to: target) else { return nil }
            converter.primeMethod = .none
            let (stream, continuation) = AsyncStream.makeStream(of: AnalyzerInput.self)
            analyzer = SpeechAnalyzer(modules: [transcriber], options: .init(priority: .utility, modelRetention: .lingering))
            input = continuation
            (self.source, self.target, self.converter) = (source, target, converter)
            Task.detached(priority: .utility) {
                do { for try await result in transcriber.results { await report(String(result.text.characters), result.isFinal) } } catch {
                    NSLog("Captions stopped: %@", error.localizedDescription)
                }
            }
            do { try await analyzer.start(inputSequence: stream) } catch { return nil }
        }

        func hear(_ samples: [Int16], ended: Bool) {
            lastHeard = .now
            append(samples)
            guard ended else { return }
            // Silence, so that the last word counts as finished. The analyzer only
            // settles what lies before a point once it has sound from after it.
            let silence = [Int16](repeating: 0, count: 24_000)
            append(silence)
            let end = CMTime(value: length, timescale: CMTimeScale(target.sampleRate))
            append(silence)
            Task { [analyzer] in try? await analyzer.finalize(through: end) }
        }

        private func append(_ samples: [Int16]) {
            guard !samples.isEmpty, let sound = AVAudioPCMBuffer(pcmFormat: source, frameCapacity: AVAudioFrameCount(samples.count)),
                  let converted = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: AVAudioFrameCount(Double(samples.count) * target.sampleRate / source.sampleRate) + 64) else { return }
            sound.frameLength = sound.frameCapacity
            samples.withUnsafeBufferPointer { sound.int16ChannelData![0].update(from: $0.baseAddress!, count: samples.count) }
            nonisolated(unsafe) var next: AVAudioPCMBuffer? = sound
            converter.convert(to: converted, error: nil) { _, status in
                defer { next = nil }
                status.pointee = next == nil ? .noDataNow : .haveData
                return next
            }
            length += CMTimeValue(converted.frameLength)
            if converted.frameLength > 0 { input.yield(AnalyzerInput(buffer: converted)) }
        }

        func finish() {
            input.finish()
            Task { [analyzer] in try? await analyzer.finalizeAndFinishThroughEndOfInput() }
        }
    }
}
