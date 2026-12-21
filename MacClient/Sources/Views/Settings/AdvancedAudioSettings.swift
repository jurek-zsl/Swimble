import SwiftUI
import AppKit

struct AudioQualitySettings: View {
    @Bindable private var preferences = ClientPreferences.shared
    var body: some View {
        SettingsCard {
            SettingsSectionHeader("Encoding Quality", systemImage: "waveform", subtitle: "Swimble lowers the bitrate when required by the server's bandwidth limit.")
            HStack { Text("Opus bitrate"); Spacer(); Text("\(preferences.bitrateKbps) kbit/s") }
            Slider(value: Binding(get: { Double(preferences.bitrateKbps) }, set: { preferences.bitrateKbps = Int($0) }), in: 6...128, step: 2)
            Picker("Audio per packet", selection: $preferences.packetDurationMs) {
                ForEach([10, 20, 40, 60], id: \.self) { Text("\($0) ms").tag($0) }
            }
            Toggle("Opus forward error correction", isOn: $preferences.forwardErrorCorrection)
            Text("Shorter packets reduce latency. Longer packets reduce transport overhead. FEC helps recover isolated lost packets.").font(.caption).foregroundStyle(.secondary)
        }
    }
}
struct PositionalAudioSettings: View {
    @Bindable var store: MumbleStore
    @Bindable private var preferences = ClientPreferences.shared
    @State private var diagnostics = ""
    var body: some View {
        SettingsCard {
            SettingsSectionHeader("Positional Audio Controls", systemImage: "location.circle", subtitle: "Distances use game-world meters. Stereo rendering does not use head tracking.")
            HStack {
                TextField("Near distance", value: $preferences.minimumDistance, format: .number)
                TextField("Far distance", value: $preferences.maximumDistance, format: .number)
            }
            HStack { Text("Volume at far distance"); Slider(value: $preferences.farVolume, in: 0...1) }
            HStack { Text("Near-field stereo spread"); Slider(value: $preferences.positionalBloom, in: 0...1) }
            DisclosureGroup("Manual positioning") {
                Toggle("Use manual game position", isOn: $preferences.manualPositionEnabled)
                TextField("Shared context (same world/server)", text: $preferences.manualContext)
                HStack {
                    TextField("X", value: $preferences.manualX, format: .number)
                    TextField("Y", value: $preferences.manualY, format: .number)
                    TextField("Z", value: $preferences.manualZ, format: .number)
                    TextField("Heading °", value: $preferences.manualHeading, format: .number)
                }
            }
            DisclosureGroup("Native game plugins") {
                let center = PluginCenter.shared
                if center.positionalPlugins.isEmpty {
                    Text("No positional plugins installed.").font(.caption).foregroundStyle(.secondary)
                }
                ForEach(center.positionalPlugins, id: \.key) { info in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(info.name)
                            if let error = info.error {
                                Text(error).font(.caption).foregroundStyle(.red).lineLimit(2)
                            } else {
                                Text(info.loaded ? "Running" : (info.enabled ? "Enabled" : "Off")).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        Spacer()
                        Toggle("Enabled", isOn: Binding(get: { info.enabled }, set: { on in
                            Task { await center.setEnabled(info.key, on, origin: .settings) }
                        }))
                        .toggleStyle(.switch)
                        .labelsHidden()
                    }
                }
                HStack {
                    Button("Add Plugin…") { PluginInstallFlow.presentOpenPanel(origin: .settings) }
                        .disabled(!center.isAvailable)
                    Button("Manage Plugins…") { store.selectedSettingsTab = .plugins }
                }
                Text("Positional plugins are managed with all other plugins in Settings ▸ Plugins. Windows binaries and game processes that macOS does not permit reading cannot be used.").font(.caption).foregroundStyle(.secondary)
            }
            Button("Refresh Positioning Diagnostics") { diagnostics = store.client.positioningDiagnostics() }
            if !diagnostics.isEmpty { Text(diagnostics).font(.caption.monospaced()).textSelection(.enabled) }
        }
    }
}
