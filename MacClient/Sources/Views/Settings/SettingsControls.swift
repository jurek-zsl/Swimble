import AppKit
import SwiftUI

/// A settings page: grouped sections that scroll.
struct SettingsForm<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View { Form { content }.formStyle(.grouped) }
}

/// A switch with an explanation under its title.
struct SettingSwitch: View {
    let title: LocalizedStringKey
    let detail: LocalizedStringKey?
    @Binding var isOn: Bool

    init(_ title: LocalizedStringKey, _ detail: LocalizedStringKey? = nil, isOn: Binding<Bool>) {
        self.title = title
        self.detail = detail
        _isOn = isOn
    }

    var body: some View {
        Toggle(isOn: $isOn) {
            Text(title)
            if let detail { Text(detail) }
        }
    }
}

/// A slider with its value written next to it, and read aloud with it.
struct SettingSlider: View {
    let title: LocalizedStringKey
    @Binding var value: Double
    let range: ClosedRange<Double>
    let step: Double
    let format: (Double) -> String

    init(_ title: LocalizedStringKey, value: Binding<Double>, in range: ClosedRange<Double>, step: Double, format: @escaping (Double) -> String) {
        self.title = title
        _value = value
        self.range = range
        self.step = step
        self.format = format
    }

    var body: some View {
        LabeledContent {
            HStack {
                Slider(value: Binding(get: { value }, set: { value = ($0 / step).rounded() * step }), in: range) { Text(title) }
                    .labelsHidden()
                    .accessibilityValue(format(value))
                Text(verbatim: format(value)).monospacedDigit().foregroundStyle(.secondary).frame(minWidth: 64, alignment: .trailing)
                    .accessibilityHidden(true)
            }
        } label: { Text(title) }
    }
}

enum SettingText {
    static func percent(_ value: Double) -> String { (value / 100).formatted(.percent.precision(.fractionLength(0))) }
    static func decibels(_ value: Double) -> String { String(localized: "\(Int(value)) dB") }
    static func seconds(_ value: Double) -> String { Duration.milliseconds(Int(value * 1000)).formatted(.units(allowed: [.seconds], width: .abbreviated, fractionalPart: .show(length: 2))) }
    static func milliseconds(_ value: Double) -> String { String(localized: "\(Int(value)) ms") }
}

/// Chooses a sound file, or goes back to the built-in sound.
struct SoundFileRow: View {
    let title: LocalizedStringKey
    @Binding var path: String
    let builtIn: SoundManager.Cue?
    @State private var failed = false

    var body: some View {
        LabeledContent {
            HStack {
                Text(path.isEmpty ? String(localized: "Built-in sound") : (path as NSString).lastPathComponent)
                    .foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                if !path.isEmpty { Button("Use Built-in") { path = ""; failed = false } }
                Button("Choose…", action: choose)
                Button { failed = !play() } label: { Image(systemName: "play.fill") }
                    .accessibilityLabel("Play")
                    .disabled(path.isEmpty && builtIn == nil)
            }
        } label: { Text(title) }
        if failed { ProblemLabel(String(localized: "This sound file can't be played.")) }
    }

    private func play() -> Bool {
        if !path.isEmpty { return SoundManager.shared.playSound(filePath: path) }
        if let builtIn { SoundManager.shared.play(builtIn) }
        return true
    }

    private func choose() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.audio]
        if panel.runModal() == .OK, let url = panel.url { path = url.path; failed = false }
    }
}

/// The microphone level against the two voice activity thresholds.
struct VoiceLevelMeter: View {
    let engine: MacAudioEngine
    let silence: Double
    let speech: Double

    private static let floor = -60.0
    private func position(_ decibels: Double) -> Double { min(1, max(0, (decibels - Self.floor) / -Self.floor)) }

    var body: some View {
        let level = position(Double(engine.inputLevelDb))
        let quiet = position(silence), loud = max(quiet, position(speech))
        GeometryReader { geometry in
            let width = geometry.size.width
            ZStack(alignment: .leading) {
                HStack(spacing: 0) {
                    Color.red.opacity(0.25).frame(width: quiet * width)
                    Color.yellow.opacity(0.3).frame(width: (loud - quiet) * width)
                    Color.green.opacity(0.3)
                }
                (level >= loud ? Color.green : level >= quiet ? .yellow : .red).frame(width: level * width)
            }
            .clipShape(.rect(cornerRadius: 5))
        }
        .frame(height: 16)
        .levelMetering(engine)
        .accessibilityElement()
        .accessibilityLabel("Microphone level")
        .accessibilityValue(level >= loud ? Text("Speech") : level >= quiet ? Text("Between silence and speech") : Text("Silence"))
    }
}

/// The two thresholds. Silence never ends up above speech.
struct VoiceThresholdSliders: View {
    @Binding var silence: Double
    @Binding var speech: Double

    var body: some View {
        SettingSlider("Silence below", value: Binding(get: { silence }, set: { silence = $0; speech = max(speech, $0) }), in: -60 ... -10, step: 1, format: SettingText.decibels)
        SettingSlider("Speech above", value: Binding(get: { speech }, set: { speech = $0; silence = min(silence, $0) }), in: -60 ... 0, step: 1, format: SettingText.decibels)
    }
}

/// What keeps the user from hearing or being heard, with the way out.
struct AudioProblemView: View {
    let engine: MacAudioEngine

    var body: some View {
        if let problem = engine.problem {
            HStack {
                ProblemLabel(problem.text)
                Spacer()
                if problem.isMicrophoneAccess {
                    Button("Open System Settings") {
                        NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")!)
                    }
                }
                Button("Try Again") { engine.retry() }
            }
        } else if let note = engine.statusNote {
            Label { Text(verbatim: note) } icon: { Image(systemName: "info.circle") }.foregroundStyle(.secondary)
        }
    }
}

/// Bindings to settings, for controls that appear both in the settings window,
/// where Cancel undoes them, and in dialogs, where they are saved at once.
@MainActor struct SettingBindings {
    let state = SettingsState.shared
    let savesAtOnce: Bool

    subscript<Value: Equatable>(_ path: ReferenceWritableKeyPath<SettingsState, Value>) -> Binding<Value> {
        savesAtOnce ? state.saving(path) : Binding(get: { state[keyPath: path] }, set: { state[keyPath: path] = $0 })
    }
}
