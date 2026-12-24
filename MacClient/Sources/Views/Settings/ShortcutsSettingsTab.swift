import SwiftUI

struct ShortcutsSettingsTab: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared
    @Bindable private var keys = GlobalPTT.shared

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        SettingsForm {
            Section {
                SettingSwitch("Use shortcuts while other apps are in front", isOn: $state.enableGlobalShortcuts)
                SettingSwitch("Use the side buttons of the mouse", isOn: $state.handleSideMouseButtons)
                if !keys.isAccessibilityTrusted {
                    ProblemLabel(String(localized: "macOS only lets Swimble see keys in other apps with your permission."))
                    HStack {
                        Button("Open System Settings") { keys.openAccessibilitySettings() }
                        Button("Check Again") { keys.refreshAccessibilityStatus() }
                    }
                }
            } footer: { Text("Shortcuts control the server window you used last. They can be keys, mouse buttons or buttons of a game controller.") }
            Section("Shortcuts") {
                ShortcutRow(title: "Push-to-talk", action: .ptt, keybind: Binding(get: { keys.keybinds.pushToTalk }, set: { keys.keybinds.pushToTalk = $0 ?? .defaultGrave }), standard: .defaultGrave)
                ShortcutRow(title: "Push-to-whisper", action: .whisper, keybind: $keys.keybinds.whisper)
                ShortcutRow(title: "Mute or unmute", action: .mute, keybind: $keys.keybinds.mute)
                ShortcutRow(title: "Deafen or undeafen", action: .deafen, keybind: $keys.keybinds.deafen)
                ShortcutRow(title: "Show or hide the overlay", action: .overlay, keybind: $keys.keybinds.overlay)
                ForEach(conflicts, id: \.self) { ProblemLabel(String(localized: "\($0) is used for more than one action.")) }
            }
            AdvancedShortcutsSettings(store: store)
        }
    }

    /// Keys that would do two things at once.
    private var conflicts: [String] {
        let all = [keys.keybinds.pushToTalk, keys.keybinds.whisper, keys.keybinds.mute, keys.keybinds.deafen, keys.keybinds.overlay].compactMap(\.self)
            + ClientPreferences.shared.shortcuts.compactMap(\.shortcut) + ClientPreferences.shared.whisperPresets.compactMap(\.shortcut)
        return Dictionary(grouping: all.map(\.displayString), by: \.self).filter { $0.value.count > 1 }.keys.sorted()
    }
}

private struct ShortcutRow: View {
    let title: LocalizedStringKey
    let action: KeybindAction
    @Binding var keybind: PTTKeybind?
    var standard: PTTKeybind?

    var body: some View {
        let keys = GlobalPTT.shared
        let isRecording = keys.activeRecordingAction == action
        LabeledContent {
            HStack {
                if keybind != standard { Button(standard == nil ? "Clear" : "Reset") { keybind = standard } }
                Button { keys.activeRecordingAction = isRecording ? nil : action } label: {
                    Text(verbatim: isRecording ? keys.recordingPreviewString(for: action) : keybind?.displayString ?? String(localized: "None"))
                        .frame(minWidth: 130)
                }
                .tint(isRecording ? .orange : nil)
                .accessibilityHint("Press, then press the key, mouse button or controller button to use.")
            }
        } label: { Text(title) }
    }
}
