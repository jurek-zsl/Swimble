import AVFoundation
import SwiftUI

struct AudioInputSettingsTab: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared
    @Bindable private var preferences = ClientPreferences.shared
    private var devices: CoreAudioDeviceManager { .shared }

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        SettingsForm {
            Section("Microphone") {
                AudioProblemView(engine: store.macAudioEngine)
                Picker("Device", selection: $state.audioInputDevice) {
                    Text("System default").tag("")
                    ForEach(devices.inputDevices) { Text(verbatim: $0.name).tag($0.uid) }
                    if !state.audioInputDevice.isEmpty, !devices.inputDevices.contains(where: { $0.uid == state.audioInputDevice }) {
                        Text("Not connected").tag(state.audioInputDevice)
                    }
                }
                VoiceLevelMeter(engine: store.macAudioEngine, silence: state.silenceBelowDb, speech: state.speechAboveDb)
                SettingSlider("Amplification", value: $state.maxAmplification, in: 1...5, step: 0.1) { "\($0.formatted(.number.precision(.fractionLength(1))))×" }
                SettingSwitch("Echo cancellation", "Removes what your speakers play from what your microphone sends.", isOn: $state.echoCancellation)
                if state.echoCancellation { MicrophoneModeRow() }
                SettingSwitch("Keep Bluetooth headphones in high quality", "Uses the Mac's own microphone while Bluetooth headphones play, because using theirs turns stereo sound into telephone quality. Turn this off to mute by pressing the stem of your AirPods.", isOn: $state.airPodsAudioLockEnabled)
            }
            Section("Transmission") {
                Picker("Transmit", selection: $state.transmitMode) {
                    ForEach(TransmitMode.allCases) { Text(verbatim: $0.title).tag($0) }
                }
                switch state.transmitMode {
                case .voiceActivity:
                    VoiceThresholdSliders(silence: $state.silenceBelowDb, speech: $state.speechAboveDb)
                    SettingSlider("Keep transmitting after speech", value: $state.voiceHold, in: 0...1, step: 0.05, format: SettingText.seconds)
                case .pushToTalk:
                    SettingSlider("Keep transmitting after release", value: $state.pttHoldTime, in: 0...0.5, step: 0.01, format: SettingText.seconds)
                    SettingSlider("Double-press to lock", value: $state.pttDoublePushTime, in: 0...1, step: 0.05) {
                        $0 <= 0 ? String(localized: "Off") : SettingText.milliseconds($0 * 1000)
                    }
                    Text("Press the key twice within this time to keep transmitting until you press it again.").font(.callout).foregroundStyle(.secondary)
                    SettingSwitch("Play a sound when transmission starts and stops", isOn: $state.pttAudioCue)
                    if state.pttAudioCue {
                        SoundFileRow(title: "Start sound", path: $state.pttOnCuePath, builtIn: .on)
                        SoundFileRow(title: "Stop sound", path: $state.pttOffCuePath, builtIn: .joined)
                    }
                case .continuous:
                    Text("Everything your microphone hears is sent.").foregroundStyle(.secondary)
                }
            }
            Section {
                SettingSlider("Bitrate", value: Binding(get: { Double(preferences.bitrateKbps) }, set: { preferences.bitrateKbps = Int($0) }), in: 8...128, step: 8) { String(localized: "\(Int($0)) kbit/s") }
                Picker("Audio per packet", selection: $preferences.packetDurationMs) {
                    ForEach([10, 20, 40, 60], id: \.self) { Text("\($0) ms").tag($0) }
                }
                SettingSwitch("Forward error correction", "Lets others hear you through single lost packets.", isOn: $preferences.forwardErrorCorrection)
            } header: { Text("Quality") } footer: {
                Text("Short packets have less delay, long ones need less bandwidth. The bitrate is lowered when the server allows less.")
            }
            Section("When Muting") {
                SettingSwitch("Play a sound when you mute or unmute", isOn: $state.muteMicrophoneCue)
                if state.muteMicrophoneCue { SoundFileRow(title: "Sound", path: $state.muteCuePath, builtIn: .off) }
                SettingSwitch("Highlight the microphone while it transmits", isOn: $state.highlightMicIconWhenOpen)
            }
            Section("When You Are Away") {
                Picker("After a while without activity", selection: $state.idleActionType) {
                    ForEach(IdleActionType.allCases) { Text(verbatim: $0.title).tag($0) }
                }
                if state.idleActionType != .doNothing {
                    Stepper(value: $state.idleActionTimeoutMinutes, in: 1...240) { Text("After \(state.idleActionTimeoutMinutes) minutes") }
                    if state.idleActionType == .setAfk {
                        TextField("AFK channel", text: $state.afkChannelName, prompt: Text(verbatim: "Lobby/AFK"))
                    }
                    SettingSwitch("Undo it when you come back", isOn: $state.undoIdleActionOnActivity)
                }
            }
        }
    }
}

/// Voice Isolation and the like. Only macOS can change it, in its own menu.
private struct MicrophoneModeRow: View {
    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            LabeledContent {
                HStack {
                    Text(verbatim: Self.name(of: AVCaptureDevice.preferredMicrophoneMode)).foregroundStyle(.secondary)
                    Button("Change…") { AVCaptureDevice.showSystemUserInterface(.microphoneModes) }
                }
            } label: {
                Text("Microphone mode")
                Text("Voice Isolation removes noise around you. It can be changed while you are in a call.")
            }
        }
    }

    private static func name(of mode: AVCaptureDevice.MicrophoneMode) -> String {
        switch mode {
        case .voiceIsolation: String(localized: "Voice Isolation")
        case .wideSpectrum: String(localized: "Wide Spectrum")
        case .standard: String(localized: "Standard")
        default: String(localized: "Automatic")
        }
    }
}
