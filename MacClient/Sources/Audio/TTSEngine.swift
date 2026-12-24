import AVFoundation
import Foundation

/// Speaks text aloud, one item after another. What is spoken at all is decided by
/// `EventNotificationManager`; voice, speed and volume come from the settings.
@MainActor
public final class TTSEngine: NSObject {
    public static let shared = TTSEngine()

    /// More than this many waiting items means nobody is following anymore:
    /// the oldest are dropped so speech stays close to what is happening.
    static let longestQueue = 5

    private let synthesizer = AVSpeechSynthesizer()
    private(set) var waiting: [String] = []
    private var isSpeaking = false
    /// Takes the text instead of the synthesizer, in tests.
    var output: ((String) -> Void)?

    override init() {
        super.init()
        synthesizer.delegate = self
    }

    public func speak(_ text: String) {
        let clean = Self.speakable(text)
        guard !clean.isEmpty else { return }
        waiting.append(clean)
        if waiting.count > Self.longestQueue { waiting.removeFirst(waiting.count - Self.longestQueue) }
        speakNext()
    }

    public func stop() {
        waiting.removeAll()
        synthesizer.stopSpeaking(at: .immediate)
        isSpeaking = false
    }

    private func speakNext() {
        guard !isSpeaking, !waiting.isEmpty else { return }
        isSpeaking = true
        let text = waiting.removeFirst()
        if let output { output(text); return }
        let settings = SettingsState.shared
        let utterance = AVSpeechUtterance(string: text)
        utterance.rate = Float(min(Double(AVSpeechUtteranceMaximumSpeechRate), max(Double(AVSpeechUtteranceMinimumSpeechRate), settings.ttsRate)))
        utterance.volume = Float(min(1, max(0, settings.ttsVolumePercent / 100)))
        // Without a chosen voice macOS picks the one for the system language.
        utterance.voice = AVSpeechSynthesisVoice(identifier: settings.ttsVoiceIdentifier)
        synthesizer.speak(utterance)
    }

    func finishedSpeaking() {
        isSpeaking = false
        speakNext()
    }

    /// Links are unbearable to listen to, and line breaks mean nothing to a voice.
    static func speakable(_ text: String) -> String {
        text.replacingOccurrences(of: #"(?i)\b[a-z][a-z0-9+.-]*://\S+"#, with: String(localized: "link"), options: .regularExpression)
            .split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }
}

extension TTSEngine: AVSpeechSynthesizerDelegate {
    nonisolated public func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor in self.finishedSpeaking() }
    }
}
