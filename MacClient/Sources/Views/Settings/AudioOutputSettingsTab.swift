import AppKit
import SwiftUI

struct AudioOutputSettingsTab: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared
    @Bindable private var preferences = ClientPreferences.shared
    private var devices: CoreAudioDeviceManager { .shared }

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        SettingsForm {
            Section("Speakers or Headphones") {
                AudioProblemView(engine: store.macAudioEngine)
                Picker("Device", selection: $state.audioOutputDevice) {
                    Text("System default").tag("")
                    ForEach(devices.outputDevices) { Text(verbatim: $0.name).tag($0.uid) }
                    if !state.audioOutputDevice.isEmpty, !devices.outputDevices.contains(where: { $0.uid == state.audioOutputDevice }) {
                        Text("Not connected").tag(state.audioOutputDevice)
                    }
                }
                SettingSlider("Volume", value: $state.outputVolumePercent, in: 0...200, step: 1, format: SettingText.percent)
                TestSoundButton(engine: store.macAudioEngine)
                SettingSwitch("Lower other apps while someone speaks", "Uses macOS voice processing, which then also runs for your microphone.", isOn: $state.audioDuckingEnabled)
            }
            Section {
                SettingSlider("Jitter buffer", value: $state.defaultJitterBufferMs, in: 10...100, step: 5, format: SettingText.milliseconds)
            } footer: { Text("A larger buffer evens out an unsteady network, with a little more delay.") }
            Section {
                Picker("Hear yourself", selection: $state.loopbackMode) {
                    ForEach(LoopbackMode.allCases) { Text(verbatim: $0.title).tag($0) }
                }
                .onChange(of: state.loopbackMode) { store.client.setLoopbackMode(mode: state.loopbackMode.coreMode) }
            } header: { Text("Test") } footer: { Text("“Through the server” needs a connection; nobody else hears it. The test ends when you leave this page.") }
            Section {
                SettingSwitch("Play whispers only from friends", "You still hear everyone in your channel.", isOn: $preferences.whispersOnlyFromFriends)
            } header: { Text("Whispers") }
            CaptionSettings()
            Section("Recordings") {
                Picker("Format", selection: $state.recordingFormat) { ForEach(RecordingFileFormat.allCases) { Text(verbatim: $0.title).tag($0) } }
                SettingSwitch("One file for each speaker", "Otherwise one file, with you on the left and everyone else on the right.", isOn: $state.recordsSpeakersSeparately)
                LabeledContent("Folder") {
                    HStack {
                        Text(verbatim: state.recordingDirectory.path(percentEncoded: false)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                        if !state.recordingFolderPath.isEmpty { Button("Use Default") { state.recordingFolderPath = "" } }
                        Button("Choose…", action: chooseFolder)
                    }
                }
            }
            PositionalAudioSettings(store: store)
        }
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        if panel.runModal() == .OK, let url = panel.url { state.recordingFolderPath = url.path(percentEncoded: false) }
    }
}

struct TestSoundButton: View {
    let engine: MacAudioEngine
    var body: some View {
        Button { engine.isPlayingTestSound ? engine.stopTestSound() : engine.playTestSound(seconds: 6) } label: {
            Label(engine.isPlayingTestSound ? "Stop Test Sound" : "Play Test Sound", systemImage: engine.isPlayingTestSound ? "stop.fill" : "play.fill")
        }
    }
}
