import SwiftUI

/// The most used audio settings, next to the voice controls. Saved at once.
struct AudioSettingsPopover: View {
    let store: MumbleStore
    private let bindings = SettingBindings(savesAtOnce: true)
    private var state: SettingsState { bindings.state }

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        Form {
            AudioProblemView(engine: store.macAudioEngine)
            Picker("Transmit", selection: bindings[\.transmitMode]) { ForEach(TransmitMode.allCases) { Text(verbatim: $0.title).tag($0) } }
            VoiceLevelMeter(engine: store.macAudioEngine, silence: state.silenceBelowDb, speech: state.speechAboveDb)
            switch state.transmitMode {
            case .voiceActivity:
                VoiceThresholdSliders(silence: bindings[\.silenceBelowDb], speech: bindings[\.speechAboveDb])
            case .pushToTalk:
                LabeledContent("Push-to-talk") { Text(verbatim: GlobalPTT.shared.currentKeybind.displayString) }
                if !GlobalPTT.shared.isAccessibilityTrusted {
                    Button("Allow in Other Apps…") { GlobalPTT.shared.requestAccessibility() }
                }
            case .continuous: EmptyView()
            }
            SettingSlider("Volume", value: bindings[\.outputVolumePercent], in: 0...200, step: 1, format: SettingText.percent)
            SettingSwitch("Echo cancellation", isOn: bindings[\.echoCancellation])
            SettingSwitch("Lower other apps while someone speaks", isOn: bindings[\.audioDuckingEnabled])
        }
        .formStyle(.grouped)
        .scrollDisabled(true)
        .frame(width: 400)
        .fixedSize(horizontal: false, vertical: true)
    }
}
