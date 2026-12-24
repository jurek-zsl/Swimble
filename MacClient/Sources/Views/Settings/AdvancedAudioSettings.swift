import SwiftUI

struct PositionalAudioSettings: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared
    @Bindable private var preferences = ClientPreferences.shared
    @State private var diagnostics = ""

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        Section {
            SettingSwitch("Spread voices across left and right", "Gives everyone in your channel their own place.", isOn: $state.spatialAudioEnabled)
            SettingSwitch("Use positions from games", "Games with Mumble Link support tell Swimble where you are. Your position goes to the server, so that players in the same game hear you from the right direction.", isOn: $state.mumbleLinkEnabled)
        } header: { Text("Positional Audio") } footer: { Text("Needs stereo headphones or speakers.") }
        if state.mumbleLinkEnabled || preferences.manualPositionEnabled {
            Section("Distances") {
                TextField("Full volume up to (meters)", value: $preferences.minimumDistance, format: .number)
                TextField("Quietest from (meters)", value: $preferences.maximumDistance, format: .number)
                SettingSlider("Volume when far away", value: percent(\.farVolume), in: 0...100, step: 5, format: SettingText.percent)
                SettingSlider("Width of close voices", value: percent(\.positionalBloom), in: 0...100, step: 5, format: SettingText.percent)
            }
        }
        Section {
            let center = PluginCenter.shared
            if center.positionalPlugins.isEmpty { Text("No positional plugins are installed.").foregroundStyle(.secondary) }
            ForEach(center.positionalPlugins, id: \.key) { info in
                Toggle(isOn: Binding(get: { info.enabled }, set: { on in Task { await center.setEnabled(info.key, on, origin: .settings) } })) {
                    Text(verbatim: info.name)
                    if let error = info.error { Text(verbatim: error).foregroundStyle(.red) } else { Text(info.loaded ? "Running" : info.enabled ? "On" : "Off") }
                }
            }
            Button("Manage Plugins…") { store.selectedSettingsTab = .plugins }
        } header: { Text("Game Plugins") }
        Section {
            DisclosureGroup("Set the position by hand") {
                Toggle("Use this position", isOn: $preferences.manualPositionEnabled)
                TextField("Context (the same for everyone in one world)", text: $preferences.manualContext)
                TextField("X", value: $preferences.manualX, format: .number)
                TextField("Y", value: $preferences.manualY, format: .number)
                TextField("Z", value: $preferences.manualZ, format: .number)
                TextField("Heading in degrees", value: $preferences.manualHeading, format: .number)
                Button("Show Diagnostics") { diagnostics = store.client.positioningDiagnostics() }
                if !diagnostics.isEmpty { Text(verbatim: diagnostics).font(.callout.monospaced()).textSelection(.enabled) }
            }
        }
    }

    private func percent(_ path: ReferenceWritableKeyPath<ClientPreferences, Double>) -> Binding<Double> {
        Binding(get: { preferences[keyPath: path] * 100 }, set: { preferences[keyPath: path] = $0 / 100 })
    }
}
