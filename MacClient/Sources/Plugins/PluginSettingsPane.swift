import SwiftUI
import AppKit

// MARK: - Plugins Tab

/// Settings ▸ Plugins: installed plugins with enable/trust/grants, per-plugin
/// switches, binding policy, shortcuts, install/remove, "Found in Mumble"
/// and the safe-mode banner.
struct PluginSettingsPane: View {
    @Bindable var store: MumbleStore
    @AppStorage(PluginUpdateController.checkAtLaunchKey) private var checkUpdatesAtLaunch = true
    @AppStorage(PluginUpdateController.autoInstallKey) private var installUpdatesAutomatically = false
    private var center: PluginCenter { PluginCenter.shared }
    private var updates: PluginUpdateController { PluginUpdateController.shared }

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                if center.safeMode { safeModeBanner }

                SettingsCard {
                    SettingsSectionHeader(title: Text("Plugins"), systemImage: "puzzlepiece.extension.fill",
                                          subtitle: Text("Swimble loads Mumble plugins and its own extensions. \(PluginCenter.privilegeNotice)"))
                    HStack {
                        Button("Install Plugin…") { PluginInstallFlow.presentOpenPanel(origin: .settings) }
                            .buttonStyle(.borderedProminent)
                            .disabled(!center.isAvailable)
                        Spacer()
                        if !center.isBootstrapped && center.isAvailable { ProgressView().controlSize(.small) }
                    }
                    if !center.isAvailable {
                        Text("The plugin host is not running.").font(.caption).foregroundStyle(.secondary)
                    }
                    if let error = center.lastError {
                        Label(error, systemImage: "exclamationmark.triangle.fill")
                            .font(.caption)
                            .foregroundStyle(.red)
                            .textSelection(.enabled)
                    }
                }

                if center.installedPlugins.isEmpty && center.isBootstrapped {
                    SettingsCard {
                        Text("No plugins installed. Use Install Plugin… or drop a .mumble_plugin file onto a server window.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                }

                ForEach(center.installedPlugins, id: \.key) { info in
                    PluginRowCard(store: store, info: info)
                }

                updatesCard

                if !center.foundInMumble.isEmpty {
                    SettingsCard {
                        SettingsSectionHeader("Found in Mumble", systemImage: "folder",
                                              subtitle: "Plugins in Mumble's own plugin folders. Swimble only reads them; enabling one asks you to trust it first.")
                        ForEach(center.foundInMumble, id: \.key) { info in
                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(info.name).font(.subheadline.bold())
                                    Text(info.path).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                Button("Enable…") { Task { await center.setEnabled(info.key, true, origin: .settings) } }
                            }
                        }
                    }
                }
            }
            .padding(24)
        }
    }

    /// Mumble's "check for plugin updates" and "automatically download and
    /// install plugin updates" options, plus a manual check.
    private var updatesCard: some View {
        SettingsCard {
            SettingsSectionHeader("Updates", systemImage: "arrow.down.circle",
                                  subtitle: "Running plugins that offer updates are asked whether a newer version exists. Updates are downloaded over https only, must be trusted again and take effect after a restart.")
            SettingsToggleRow("Check for plugin updates at launch", isOn: $checkUpdatesAtLaunch)
            SettingsToggleRow("Install plugin updates automatically", subtitle: "Download and install updates without asking first.",
                              isOn: $installUpdatesAutomatically)
            HStack(spacing: 10) {
                Button("Check Now") { updates.checkNow(userInitiated: true, origin: .settings) }
                    .disabled(updates.isBusy || !center.isBootstrapped)
                if updates.checking || updates.phase == .installing { ProgressView().controlSize(.small) }
                if !updates.status.isEmpty {
                    Text(updates.status).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                }
                Spacer(minLength: 0)
            }
            // Automatic installs show no sheet until they finish: show progress here.
            if updates.phase == .installing && updates.presentedOrigin == nil {
                ForEach(updates.items) { item in
                    HStack {
                        Text(item.update.name).font(.caption)
                        Spacer()
                        Text(PluginUpdateController.stateText(item.state)).font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
        }
    }

    private var safeModeBanner: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "shield.lefthalf.filled").foregroundStyle(.orange).font(.title3)
            VStack(alignment: .leading, spacing: 3) {
                Text("Safe mode").font(.headline)
                Text("Option was held when Swimble started, so no plugin was loaded. Enabled plugins load again at the next normal launch, or enable them here now.")
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }
}

/// One plugin in the Plugins tab.
private struct PluginRowCard: View {
    @Bindable var store: MumbleStore
    let info: PluginInfo
    @State private var showDetails = false
    @State private var confirmRemove = false
    @State private var busy = false
    private var center: PluginCenter { PluginCenter.shared }
    private var updates: PluginUpdateController { PluginUpdateController.shared }

    private var needsTrust: Bool { info.enabled && !info.loaded && !info.trusted }
    /// Enabled and trusted but not running (safe mode, or a failed load):
    /// loading it must not go through switching the record off and on.
    private var canLoadNow: Bool { info.enabled && !info.loaded && info.trusted }
    private var isPositional: Bool { info.kind == .legacy || info.features.contains("positional") }
    private var hasAudioHooks: Bool { info.features.contains("audio") }
    private var isExtension: Bool { info.kind == .extension || !info.requestedCaps.isEmpty }

    var body: some View {
        SettingsCard {
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: info.loaded ? "puzzlepiece.extension.fill" : "puzzlepiece.extension")
                    .font(.title2)
                    .foregroundStyle(info.loaded ? store.accentTint : .secondary)
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(info.name).font(.headline)
                        if let version = info.version { Text(version).font(.caption).foregroundStyle(.secondary) }
                        badge(PluginKindText.title(info.kind))
                        if info.foundInMumble { badge(String(localized: "Mumble folder")) }
                        if updates.hasUpdate(info.key) { updateBadge }
                    }
                    if let description = info.description, !description.isEmpty {
                        Text(description).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    Text(signingText).font(.caption).foregroundStyle(info.signing == nil ? .orange : .secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if busy { ProgressView().controlSize(.small) }
                Toggle("", isOn: Binding(get: { info.enabled }, set: { on in
                    busy = true
                    Task { await center.setEnabled(info.key, on, origin: .settings); busy = false }
                }))
                .labelsHidden()
                .toggleStyle(.switch)
                .disabled(busy || !center.isAvailable)
            }

            if updates.hasUpdate(info.key) {
                HStack {
                    Text("A newer version of \(info.name) is available.").font(.caption).foregroundStyle(.secondary)
                    Spacer()
                    Button("Update") { updates.updatePlugin(info.key, origin: .settings) }
                        .disabled(updates.isBusy || !center.isAvailable)
                }
            }

            if let error = info.error {
                HStack {
                    Label(error, systemImage: "exclamationmark.triangle.fill").font(.caption).foregroundStyle(.red).textSelection(.enabled)
                    Spacer()
                    if needsTrust { Button("Review and Trust…") { center.reviewTrust(info.key, origin: .settings) } }
                    else if canLoadNow { loadNowButton }
                }
            } else if canLoadNow || needsTrust {
                HStack {
                    Text(center.safeMode ? "Not loaded (safe mode)." : "Not loaded.").font(.caption).foregroundStyle(.secondary)
                    Spacer()
                    if needsTrust { Button("Review and Trust…") { center.reviewTrust(info.key, origin: .settings) } }
                    else { loadNowButton }
                }
            }

            detailsToggle

            if showDetails {
                VStack(alignment: .leading, spacing: 12) {
                    details
                    Divider()
                    switches
                    if info.kind != .legacy && info.kind != .unknown {
                        Divider()
                        bindingControls
                    }
                    if isExtension {
                        Divider()
                        grantControls
                    }
                    if let actions = center.shortcutActions[info.key], !actions.isEmpty {
                        Divider()
                        shortcutControls(actions)
                    }
                    Divider()
                    HStack {
                        if center.hasSettingsPage(info.key) {
                            Button("Open Settings Page") { store.selectedSettingsTab = .pluginPage(info.key) }
                        }
                        Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: info.path)]) }
                        Spacer()
                        Button("Remove…", role: .destructive) { confirmRemove = true }
                    }
                }
                .padding(.top, 8)
                .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
        .alert("Remove \(info.name)?", isPresented: $confirmRemove) {
            Button("Remove", role: .destructive) { Task { await center.remove(info.key) } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(info.foundInMumble ? "Swimble forgets this plugin. The file in Mumble's folder is not touched." :
                    "The plugin is shut down and its installed files are deleted. It stays in memory until Swimble quits.")
        }
    }

    /// The "Details" disclosure. A macOS `DisclosureGroup` outside a `List`
    /// only reacts to its small triangle (the "Details" label is not a hit
    /// target), so the whole row is one plain button with a rotating chevron.
    private var detailsToggle: some View {
        Button {
            withAnimation(.snappy(duration: 0.2)) { showDetails.toggle() }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .rotationEffect(.degrees(showDetails ? 90 : 0))
                Text("Details")
                Spacer(minLength: 0)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Details")
        .accessibilityValue(showDetails ? "Expanded" : "Collapsed")
        .accessibilityHint("Shows the plugin's path, switches, capabilities and shortcuts.")
    }

    private var loadNowButton: some View {
        Button("Load Now") {
            busy = true
            Task { await center.setEnabled(info.key, true, origin: .settings); busy = false }
        }
        .disabled(busy || !center.isAvailable)
    }

    private var signingText: String {
        if let signing = info.signing { return String(localized: "Signed by \(signing)") }
        return info.loaded || info.sha256 != nil ? String(localized: "Not signed or signature not verified") : String(localized: "Not loaded")
    }

    private var updateBadge: some View {
        Text("Update available")
            .font(.caption2.bold())
            .foregroundStyle(.white)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Color.accentColor, in: Capsule())
    }

    private func badge(_ text: String) -> some View {
        Text(text)
            .font(.caption2.bold())
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Color.secondary.opacity(0.15), in: Capsule())
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 4) {
            row(String(localized: "Path"), info.path, mono: true)
            if let sha = info.sha256 { row(String(localized: "SHA-256"), sha, mono: true) }
            row(String(localized: "Trust"), info.trusted ? String(localized: "Trusted for this SHA-256") : info.trustOutdated ? String(localized: "Library changed since it was trusted") : String(localized: "Not trusted"))
            if let api = info.apiVersion { row(String(localized: "Mumble API"), api) }
            if let author = info.author, !author.isEmpty { row(String(localized: "Author"), author) }
            if let conn = info.boundConnection { row(String(localized: "Bound to"), String(localized: "connection \(conn)")) }
            if let update = info.updateUrl { row(String(localized: "Updates"), update, mono: true) }
        }
    }

    private func row(_ title: String, _ value: String, mono: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(title).font(.caption.bold()).frame(width: 90, alignment: .leading)
            Text(value).font(mono ? .caption.monospaced() : .caption).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder
    private var switches: some View {
        if isPositional {
            SettingsToggleRow("Positional audio", subtitle: "Read game positions for 3D voice. Applies the next time the plugin is enabled.",
                              isOn: Binding(get: { info.positional }, set: { center.setSwitches(info, positional: $0) }))
        }
        if info.kind != .legacy {
            SettingsToggleRow("Keyboard events", subtitle: "Let the plugin see key presses while a Swimble window is focused.",
                              isOn: Binding(get: { info.keyboard }, set: { center.setSwitches(info, keyboard: $0) }))
        }
        if hasAudioHooks || info.kind == .unknown {
            SettingsToggleRow("Audio processing", subtitle: "Let the plugin read and change microphone and received audio.",
                              isOn: Binding(get: { info.audioHooks }, set: { center.setSwitches(info, audioHooks: $0) }))
        }
        if isExtension {
            SettingsToggleRow("Swimble extension features", subtitle: "Native settings, windows, menus and media. Off: the plugin runs like in Mumble. Applies the next time the plugin is enabled.",
                              isOn: Binding(get: { info.extensionEnabled }, set: { center.setSwitches(info, extensionEnabled: $0) }))
        }
    }

    private var bindingControls: some View {
        VStack(alignment: .leading, spacing: 8) {
            Picker("Server windows", selection: Binding(get: { info.binding }, set: { center.setBinding(info, policy: $0, followFocus: info.followFocus) })) {
                Text("One window at a time").tag(PluginBinding.boundConnection)
                Text("All windows").tag(PluginBinding.allConnections)
            }
            .disabled(!info.grantedCaps.contains("multi_connection") && info.binding == .boundConnection)
            if info.binding == .boundConnection {
                SettingsToggleRow("Follow the focused window", subtitle: "Switch to whichever server window you use. Off: stay in the window you chose.",
                                  isOn: Binding(get: { info.followFocus }, set: { center.setBinding(info, policy: info.binding, followFocus: $0) }))
                Button("Use \(info.name) in This Window") { center.bindToWindow(info.key, store: store) }
                    .disabled(!info.loaded || store.connectionStatus != .connected)
            }
            if !info.grantedCaps.contains("multi_connection") {
                Text("Using all windows at once needs the “\(PluginCapabilityText.title("multi_connection"))” capability.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private var grantControls: some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsRowLabel(title: Text("Capabilities"), subtitle: Text(verbatim: PluginCenter.privilegeNotice))
            let capabilities = Array(Set(info.requestedCaps).union(info.grantedCaps)).sorted()
            if capabilities.isEmpty {
                Text("This plugin requests no Swimble capabilities.").font(.caption).foregroundStyle(.secondary)
            }
            ForEach(capabilities, id: \.self) { capability in
                Toggle(isOn: Binding(get: { info.grantedCaps.contains(capability) }, set: { center.setGrant(info, capability: capability, granted: $0) })) {
                    Label(PluginCapabilityText.title(capability), systemImage: PluginCapabilityText.icon(capability))
                }
                .toggleStyle(.switch)
            }
        }
    }

    private func shortcutControls(_ actions: [PluginShortcutAction]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsRowLabel(title: "Shortcuts", subtitle: "Bind the actions this plugin offers. They work like Swimble's global shortcuts.")
            ForEach(actions) { action in
                HStack {
                    Text(action.label).frame(maxWidth: .infinity, alignment: .leading)
                    if action.hold == true { Text("hold").font(.caption2).foregroundStyle(.secondary) }
                    ShortcutCaptureButton(shortcut: Binding(
                        get: { GlobalPTT.shared.pluginShortcutBindings[info.key]?[action.id] },
                        set: { GlobalPTT.shared.setPluginShortcut($0, pluginKey: info.key, actionId: action.id) }))
                    if GlobalPTT.shared.pluginShortcutBindings[info.key]?[action.id] != nil {
                        Button("Clear") { GlobalPTT.shared.setPluginShortcut(nil, pluginKey: info.key, actionId: action.id) }
                    }
                }
            }
        }
    }
}

// MARK: - Plugin Settings Page

/// Settings ▸ ‹Plugin›: the native form for the plugin's settings schema and
/// its `settings` slot tree.
struct PluginSettingsPageView: View {
    @Bindable var store: MumbleStore
    let pluginKey: String
    @State private var values: [String: PluginJSON] = [:]
    private var center: PluginCenter { PluginCenter.shared }

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                if let info = center.plugin(pluginKey) {
                    if !info.loaded {
                        SettingsCard {
                            Text("\(info.name) is not running. Enable it in the Plugins tab to change its settings.")
                                .font(.callout).foregroundStyle(.secondary)
                        }
                    }
                    if let schema = center.settingsSchemas[pluginKey], !schema.fields.isEmpty {
                        SettingsCard {
                            SettingsSectionHeader(title: Text(verbatim: info.name), systemImage: "slider.horizontal.3")
                            ForEach(schema.fields) { field in
                                PluginSettingsFieldRow(pluginKey: pluginKey, field: field, value: binding(for: field))
                            }
                        }
                    }
                    if center.tree(pluginKey: pluginKey, slot: "settings") != nil {
                        SettingsCard {
                            PluginSlotHost(pluginKey: pluginKey, slot: "settings")
                        }
                    }
                } else {
                    SettingsCard {
                        Text("This plugin is no longer installed.").font(.callout).foregroundStyle(.secondary)
                    }
                }
                if let error = center.lastError {
                    Text(error).font(.caption).foregroundStyle(.red).textSelection(.enabled)
                }
            }
            .padding(24)
        }
        .onAppear { values = center.settingsValues(pluginKey) }
        .onChange(of: pluginKey) { _, key in values = center.settingsValues(key) }
        .onChange(of: center.settingsSchemas[pluginKey]) { _, _ in values = center.settingsValues(pluginKey) }
    }

    private func binding(for field: PluginSettingsField) -> Binding<PluginJSON> {
        Binding(get: { values[field.key] ?? field.defaultValue ?? .null }, set: { newValue in
            if center.setSetting(pluginKey, key: field.key, value: newValue) { values[field.key] = newValue }
            else { values = center.settingsValues(pluginKey) }
        })
    }
}

/// One schema field rendered as a native control.
private struct PluginSettingsFieldRow: View {
    let pluginKey: String
    let field: PluginSettingsField
    @Binding var value: PluginJSON
    @State private var text = ""
    @State private var secret = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            control
            if let help = field.help { Text(help).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true) }
        }
    }

    @ViewBuilder
    private var control: some View {
        switch field.type {
        case "bool":
            Toggle(isOn: Binding(get: { value.boolValue ?? false }, set: { value = .bool($0) })) { Text(verbatim: field.label) }.toggleStyle(.switch)
        case "choice":
            Picker(field.label, selection: Binding(get: { value }, set: { value = $0 })) {
                ForEach(field.options, id: \.value) { option in Text(option.label).tag(option.value) }
            }
        case "int", "double":
            HStack {
                Text(field.label)
                Spacer()
                if let low = field.min, let high = field.max, high > low {
                    Slider(value: Binding(get: { value.doubleValue ?? low }, set: { number in
                        value = .number(field.type == "int" ? number.rounded() : number)
                    }), in: low...high)
                    .frame(width: 200)
                    Text(value.displayText).monospacedDigit().frame(width: 60, alignment: .trailing)
                } else {
                    TextField("", text: $text)
                        .frame(width: 120)
                        .onAppear { text = value.displayText == "—" ? "" : value.displayText }
                        .onSubmit {
                            if let number = Double(text) { value = .number(field.type == "int" ? number.rounded() : number) }
                        }
                }
            }
        case "secret":
            HStack {
                Text(field.label)
                Spacer()
                SecureField(PluginCenter.shared.hasSecret(pluginKey, key: field.key) ? "Saved in Keychain" : "Not set", text: $secret)
                    .frame(width: 220)
                    .onSubmit { PluginCenter.shared.setSecret(pluginKey, key: field.key, value: secret); secret = "" }
                Button("Clear") { PluginCenter.shared.setSecret(pluginKey, key: field.key, value: nil) }
            }
        default:
            HStack {
                Text(field.label)
                Spacer()
                TextField("", text: $text)
                    .frame(width: 260)
                    .onAppear { text = value.stringValue ?? "" }
                    .onSubmit { value = .string(text) }
            }
        }
    }
}
