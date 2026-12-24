import SwiftUI

/// Shortcuts for channels, and prepared whisper targets.
struct AdvancedShortcutsSettings: View {
    let store: MumbleStore
    @Bindable private var preferences = ClientPreferences.shared

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        Section("More Actions") {
            ForEach($preferences.shortcuts) { $item in
                HStack {
                    Picker("Action", selection: $item.command) { ForEach(ShortcutCommand.allCases) { Text(verbatim: $0.title).tag($0) } }.labelsHidden()
                    if item.command.needsChannel {
                        Picker("Channel", selection: $item.channelId) {
                            ForEach(store.channels, id: \.id) { Text(verbatim: $0.name).tag($0.id) }
                            if !store.channels.contains(where: { $0.id == item.channelId }) { Text("Channel \(Int(item.channelId))").tag(item.channelId) }
                        }
                        .labelsHidden()
                    }
                    if item.command == .sendText {
                        TextField("Text", text: Binding(get: { item.text ?? "" }, set: { item.text = $0 }), prompt: Text("Text to send")).labelsHidden()
                    }
                    ShortcutCaptureButton(shortcut: $item.shortcut)
                    Button { preferences.shortcuts.removeAll { $0.id == item.id } } label: { Image(systemName: "minus.circle") }
                        .buttonStyle(.borderless)
                        .accessibilityLabel("Remove action")
                }
            }
            Button("Add Action") {
                var item = ActionShortcut()
                item.serverKey = store.serverPreferenceKey
                preferences.shortcuts.append(item)
            }
        }
        Section {
            ForEach($preferences.whisperPresets) { $preset in
                DisclosureGroup {
                    TextField("Name", text: $preset.name)
                    LabeledContent("Server") { Text(verbatim: preset.serverKey) }
                    Picker("Channel", selection: $preset.channelId) {
                        Text("Only the chosen users").tag(UInt32?.none)
                        ForEach(store.channels, id: \.id) { Text(verbatim: $0.name).tag(Optional($0.id)) }
                    }
                    if preset.channelId != nil {
                        TextField("Only this group", text: $preset.group, prompt: Text("Optional"))
                        Toggle("Subchannels too", isOn: $preset.children)
                        Toggle("Linked channels too", isOn: $preset.links)
                    }
                    ForEach(store.users.filter { $0.certHash != nil }, id: \.sessionId) { user in
                        Toggle(isOn: includes(user.certHash ?? "", in: $preset)) { Text(verbatim: store.displayName(user)) }
                    }
                    LabeledContent("Shortcut") { ShortcutCaptureButton(shortcut: $preset.shortcut) }
                    Button("Remove Preset", role: .destructive) { preferences.whisperPresets.removeAll { $0.id == preset.id } }
                } label: { Text(verbatim: preset.name) }
            }
            Button("Add Whisper Preset") {
                var preset = WhisperPreset()
                preset.serverKey = store.serverPreferenceKey
                preferences.whisperPresets.append(preset)
            }
            // Mumble has 30 voice targets; two are used for whispering from the menus.
            .disabled(preferences.whisperPresets.count >= 28 || store.activeBookmark == nil)
        } header: { Text("Whisper Presets") } footer: { Text("Hold a preset's shortcut to talk only to its users or channel. Connect to a server to add one.") }
    }

    private func includes(_ hash: String, in preset: Binding<WhisperPreset>) -> Binding<Bool> {
        Binding(get: { preset.wrappedValue.userHashes.contains(hash) }, set: { selected in
            preset.wrappedValue.userHashes.removeAll { $0 == hash }
            if selected { preset.wrappedValue.userHashes.append(hash) }
        })
    }
}

struct ShortcutCaptureButton: View {
    @Binding var shortcut: PTTKeybind?
    @State private var isRecording = false

    var body: some View {
        Button {
            isRecording = true
            GlobalPTT.shared.customRecorder = { value in shortcut = value; isRecording = false }
            GlobalPTT.shared.activeRecordingAction = .custom
        } label: {
            Text(verbatim: isRecording ? String(localized: "Press a key or mouse button…") : shortcut?.displayString ?? String(localized: "Record Shortcut"))
        }
        .onChange(of: GlobalPTT.shared.activeRecordingAction) { _, action in
            if action != .custom { isRecording = false }
        }
        .onDisappear { if isRecording { GlobalPTT.shared.customRecorder = nil; GlobalPTT.shared.activeRecordingAction = nil } }
    }
}
