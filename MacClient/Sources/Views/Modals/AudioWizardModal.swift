import SwiftUI

/// Sets up sound step by step. Every choice is saved at once.
public struct AudioWizardModal: View {
    let store: MumbleStore
    @State private var step = Step.output

    private enum Step: Int, CaseIterable { case output, input, activation, processing }
    private let bindings = SettingBindings(savesAtOnce: true)
    private var state: SettingsState { bindings.state }
    private var engine: MacAudioEngine { store.macAudioEngine }
    private var devices: CoreAudioDeviceManager { .shared }
    @Environment(\.dismiss) private var dismiss

    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        DialogFrame(title: "Audio Setup", subtitle: "Step \(step.rawValue + 1) of \(Step.allCases.count)", icon: "wand.and.stars", tint: store.accentTint) {
            VStack(spacing: 0) {
                SettingsForm {
                    AudioProblemView(engine: engine)
                    switch step {
                    case .output: output
                    case .input: input
                    case .activation: activation
                    case .processing: processing
                    }
                }
                Divider()
                HStack {
                    Button("Back") { move(-1) }.disabled(step == .output)
                    Spacer()
                    if step == .processing {
                        Button("Finish") { dismiss() }.buttonStyle(.borderedProminent).keyboardShortcut(.defaultAction)
                    } else {
                        Button("Next") { move(1) }.buttonStyle(.borderedProminent).keyboardShortcut(.defaultAction)
                    }
                }
                .padding(16)
            }
        }
        .frame(minWidth: 500, idealWidth: 540, minHeight: 440, idealHeight: 500)
        .onAppear { engine.beginPreview() }
        .onDisappear { engine.stopTestSound(); engine.endPreview() }
    }

    private func move(_ offset: Int) {
        engine.stopTestSound()
        if let next = Step(rawValue: step.rawValue + offset) { step = next }
    }

    @ViewBuilder private var output: some View {
        Section {
            Picker("Speakers or headphones", selection: bindings[\.audioOutputDevice]) {
                Text("System default").tag("")
                ForEach(devices.outputDevices) { Text(verbatim: $0.name).tag($0.uid) }
            }
            SettingSlider("Volume", value: bindings[\.outputVolumePercent], in: 0...200, step: 1, format: SettingText.percent)
            TestSoundButton(engine: engine)
        } header: { Text("Can you hear the test sound?") } footer: { Text("Headphones keep others from hearing themselves through your microphone.") }
    }

    @ViewBuilder private var input: some View {
        Section {
            Picker("Microphone", selection: bindings[\.audioInputDevice]) {
                Text("System default").tag("")
                ForEach(devices.inputDevices) { Text(verbatim: $0.name).tag($0.uid) }
            }
            VoiceLevelMeter(engine: engine, silence: state.silenceBelowDb, speech: state.speechAboveDb)
            SettingSlider("Amplification", value: bindings[\.maxAmplification], in: 1...5, step: 0.1) { "\($0.formatted(.number.precision(.fractionLength(1))))×" }
        } header: { Text("Does the bar move when you speak?") }
    }

    @ViewBuilder private var activation: some View {
        Section("When should others hear you?") {
            Picker("Transmit", selection: bindings[\.transmitMode]) { ForEach(TransmitMode.allCases) { Text(verbatim: $0.title).tag($0) } }
            switch state.transmitMode {
            case .voiceActivity:
                VoiceLevelMeter(engine: engine, silence: state.silenceBelowDb, speech: state.speechAboveDb)
                VoiceThresholdSliders(silence: bindings[\.silenceBelowDb], speech: bindings[\.speechAboveDb])
                CalibrationRow(engine: engine) { result in
                    bindings[\.silenceBelowDb].wrappedValue = result.silenceBelow
                    bindings[\.speechAboveDb].wrappedValue = result.speechAbove
                }
            case .pushToTalk:
                LabeledContent("Key") {
                    ShortcutCaptureButton(shortcut: Binding(get: { GlobalPTT.shared.keybinds.pushToTalk }, set: { if let key = $0 { GlobalPTT.shared.keybinds.pushToTalk = key } }))
                }
                if !GlobalPTT.shared.isAccessibilityTrusted {
                    ProblemLabel(String(localized: "The key only works in other apps with the Accessibility permission."))
                    Button("Open System Settings") { GlobalPTT.shared.openAccessibilitySettings() }
                }
            case .continuous:
                Text("Everything your microphone hears is sent.").foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder private var processing: some View {
        Section("Sound Processing") {
            SettingSwitch("Echo cancellation", "Removes what your speakers play from what your microphone sends.", isOn: bindings[\.echoCancellation])
            SettingSwitch("Lower other apps while someone speaks", isOn: bindings[\.audioDuckingEnabled])
            SettingSwitch("Keep Bluetooth headphones in high quality", "Uses the Mac's own microphone while Bluetooth headphones play.", isOn: bindings[\.airPodsAudioLockEnabled])
        }
    }
}

/// Measures the room, then the voice, and sets the thresholds between them.
private struct CalibrationRow: View {
    let engine: MacAudioEngine
    let done: (VoiceCalibration) -> Void
    @State private var phase = Phase.idle
    @State private var problem: String?
    @State private var measurement: Task<Void, Never>?

    private enum Phase { case idle, room, speech, finished }

    var body: some View {
        Group {
            HStack {
                switch phase {
                case .idle, .finished:
                    Button("Measure for Me") { problem = nil; measurement = Task { await measure() } }
                    if phase == .finished { Label("Saved", systemImage: "checkmark.circle.fill").foregroundStyle(.green) }
                case .room:
                    ProgressView().controlSize(.small)
                    Text("Be quiet for a moment…")
                case .speech:
                    ProgressView().controlSize(.small)
                    Text("Now speak as you normally do…").bold()
                }
            }
            if let problem { ProblemLabel(problem) }
        }
        .levelMetering(engine)
        .onDisappear { measurement?.cancel() }
    }

    private func levels(seconds: Double) async throws -> [Double] {
        var levels: [Double] = []
        for _ in 0..<Int(seconds * 20) {
            try await Task.sleep(for: .milliseconds(50))
            levels.append(Double(engine.inputLevelDb))
        }
        return levels
    }

    private func measure() async {
        phase = .room
        guard let room = try? await levels(seconds: 3) else { phase = .idle; return }
        phase = .speech
        guard let speech = try? await levels(seconds: 5) else { phase = .idle; return }
        switch VoiceCalibration.thresholds(room: room, speech: speech) {
        case .success(let result):
            done(result)
            phase = .finished
        case .failure(let reason):
            phase = .idle
            problem = reason == .noSignal ? String(localized: "The microphone picked up nothing. Check that the right one is chosen.")
                : String(localized: "Your voice was hardly louder than the room. Move closer to the microphone, or use push-to-talk.")
        }
    }
}
