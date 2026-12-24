import AVFoundation
import SwiftUI

/// Speech output, in the settings and in its own dialog.
struct SpeechSettings: View {
    let bindings: SettingBindings
    /// Asking macOS for its voices is slow, so once per appearance.
    @State private var voices: [AVSpeechSynthesisVoice] = []

    private var state: SettingsState { bindings.state }

    var body: some View {
        Section("Speech") {
            SettingSwitch("Read events aloud", isOn: bindings[\.ttsEnabled])
            if state.ttsEnabled {
                SettingSwitch("Messages", isOn: bindings[\.ttsReadsMessages])
                if state.ttsReadsMessages {
                    SettingSwitch("Say who wrote", isOn: bindings[\.ttsSaysWhoWrote])
                    SettingSwitch("Say when a message is private", isOn: bindings[\.ttsSaysWhenPrivate])
                    SettingSwitch("Read my own messages too", isOn: bindings[\.ttsReadsOwnMessages])
                    SettingSwitch("Read the text of messages", "Otherwise only who wrote.", isOn: bindings[\.ttsReadMessageText])
                    Stepper(value: bindings[\.ttsLengthThreshold], in: 50...500, step: 25) { Text("Skip messages longer than \(state.ttsLengthThreshold) characters") }
                }
                SettingSwitch("People joining and leaving, and other activity", isOn: bindings[\.ttsReadsActivity])
                Picker("Voice", selection: bindings[\.ttsVoiceIdentifier]) {
                    Text("Voice of the system language").tag("")
                    ForEach(voices, id: \.identifier) { voice in
                        Text(verbatim: "\(voice.name) (\(Locale.current.localizedString(forIdentifier: voice.language) ?? voice.language))").tag(voice.identifier)
                    }
                }
                SettingSlider("Speed", value: bindings[\.ttsRate], in: 0.25...0.75, step: 0.05) { "\(($0 * 2).formatted(.number.precision(.fractionLength(1))))×" }
                SettingSlider("Volume", value: bindings[\.ttsVolumePercent], in: 0...100, step: 5, format: SettingText.percent)
                Button { TTSEngine.shared.speak(String(localized: "This is how Swimble sounds.")) } label: { Label("Play Example", systemImage: "play.fill") }
            }
        }
        .task {
            voices = await Task.detached { AVSpeechSynthesisVoice.speechVoices() }.value
                .sorted { ($0.language, $0.name) < ($1.language, $1.name) }
        }
    }
}
