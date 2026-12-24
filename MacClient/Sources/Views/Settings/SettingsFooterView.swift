import SwiftUI

/// The buttons under every settings page.
struct SettingsFooterView: View {
    let store: MumbleStore
    let currentTab: SettingsTab
    let onDismiss: () -> Void
    @State private var isAskingRestoreAll = false
    private var state: SettingsState { .shared }

    var body: some View {
        HStack(spacing: 10) {
            Menu("Restore Defaults") {
                Button("For “\(currentTab.title)”") { state.restoreDefaults(for: currentTab) }.disabled(!currentTab.hasDefaults)
                Button("For All Settings…") { isAskingRestoreAll = true }
            }
            .fixedSize()
            Button("Revert") { state.revert() }.disabled(!state.hasChanges).help("Undo everything changed since the last save.")
            if let problem = state.problem { ProblemLabel(problem) }
            Spacer()
            Button("Cancel") { state.revert(); onDismiss() }.keyboardShortcut(.cancelAction)
            Button("Apply") { state.applyToAll() }.disabled(!state.hasChanges)
            Button("OK") {
                state.applyToAll()
                if state.problem == nil { onDismiss() }
            }
            .keyboardShortcut(.defaultAction)
            .buttonStyle(.borderedProminent)
            .tint(store.accentTint)
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 12)
        .confirmationDialog("Restore the defaults of all settings?", isPresented: $isAskingRestoreAll) {
            Button("Restore Defaults", role: .destructive) { state.restoreAllDefaults() }
        } message: { Text("Servers, access tokens and your certificate stay as they are. Cancel still brings the old settings back.") }
    }
}
