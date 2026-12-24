import AppKit
import SwiftUI

struct MessagesSettingsTab: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        SettingsForm {
            Section("What Happens When") {
                HStack(spacing: 0) {
                    Text("Event").frame(maxWidth: .infinity, alignment: .leading)
                    ForEach(Self.columns, id: \.path) { Text($0.title).lineLimit(1).minimumScaleFactor(0.7).frame(width: Self.columnWidth) }
                }
                .font(.callout)
                .foregroundStyle(.secondary)
                ForEach($state.eventsMatrix) { $item in
                    HStack(spacing: 0) {
                        Text(verbatim: item.title).frame(maxWidth: .infinity, alignment: .leading)
                        ForEach(Self.columns, id: \.path) { column in
                            Toggle(isOn: $item[dynamicMember: column.path]) { Text("\(item.title): \(Text(column.title))") }
                                .labelsHidden()
                                .toggleStyle(.checkbox)
                                .frame(width: Self.columnWidth)
                        }
                    }
                }
            }
            Section("Sounds") {
                SettingSwitch("Play sounds", isOn: $state.soundCuesEnabled)
                if state.soundCuesEnabled {
                    SettingSlider("Volume of events", value: $state.eventVolumePercent, in: 0...100, step: 5, format: SettingText.percent)
                    SettingSlider("Volume of your own actions", value: $state.cueVolumePercent, in: 0...100, step: 5, format: SettingText.percent)
                    SettingSwitch("Play a sound when someone whispers to me", isOn: $state.whisperCueEnabled)
                    Picker("Events use", selection: $state.soundfileMode) { ForEach(SoundfileMode.allCases) { Text(verbatim: $0.title).tag($0) } }
                        .pickerStyle(.radioGroup)
                    if state.soundfileMode == .customSound { SoundFileRow(title: "Sound file", path: $state.customSoundFilePath, builtIn: nil) }
                }
            }
            SpeechSettings(bindings: SettingBindings(savesAtOnce: false))
            Section("Chat") {
                Stepper(value: $state.maxChatBlockCount, in: 500...20_000, step: 500) { Text("Keep the last \(state.maxChatBlockCount) entries") }
                SettingSwitch("Save messages on this Mac", "Shows them again the next time you connect, private ones too. They aren't encrypted, and pictures are left out.", isOn: $state.savesChatHistory)
                SavedMessagesRow()
            }
        }
    }

    private static let columnWidth: CGFloat = 82
    private static let columns: [(title: LocalizedStringKey, path: WritableKeyPath<EventNotificationItem, Bool>)] = [
        ("Chat", \.console), ("Notification", \.notification), ("Speech", \.tts), ("Sound", \.soundfile),
    ]
}

/// Also shown after saving was turned off, while there is something to delete.
private struct SavedMessagesRow: View {
    @State private var isEmpty = true
    @State private var asks = false
    @State private var problem: String?

    var body: some View {
        Group {
            if !isEmpty {
                LabeledContent("Saved messages") {
                    Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([ChatHistory.shared.folder]) }
                    Button("Delete All…", role: .destructive) { asks = true }
                }
            }
            if let problem { ProblemLabel(problem) }
        }
        .onAppear { isEmpty = ChatHistory.shared.isEmpty }
        .confirmationDialog("Delete all saved messages?", isPresented: $asks) {
            Button("Delete", role: .destructive) {
                do { try ChatHistory.shared.deleteAll(); problem = nil } catch { problem = error.localizedDescription }
                isEmpty = ChatHistory.shared.isEmpty
            }
        } message: { Text("This can't be undone.") }
    }
}
