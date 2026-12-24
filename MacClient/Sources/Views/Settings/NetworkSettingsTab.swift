import SwiftUI

struct NetworkSettingsTab: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared

    init(store: MumbleStore) { self.store = store }

    var body: some View {
        SettingsForm {
            Section("Connection") {
                SettingSwitch("Reconnect when the connection is lost", isOn: $state.reconnectAutomatically)
                SettingSwitch("Connect to the last server when Swimble opens", isOn: $state.autoConnectLastUsedServer)
                SettingSwitch("Send voice through TCP", "Works in networks that block UDP, but voice can lag behind.", isOn: $state.useTcpCompatibilityMode)
                SettingSwitch("Ask the network to deliver voice first", "Used from the next connection on. Many networks ignore it.", isOn: $state.prioritizesVoice)
            }
            Section {
                Picker("Proxy", selection: $state.proxyKind) { ForEach(ProxyChoice.allCases) { Text(verbatim: $0.title).tag($0) } }
                if state.proxyKind != .none {
                    TextField("Address", text: $state.proxyHost, prompt: Text(verbatim: "proxy.example.com"))
                    TextField("Port", value: $state.proxyPort, format: .number.grouping(.never))
                    if state.proxyHost.trimmingCharacters(in: .whitespaces).isEmpty {
                        ProblemLabel(String(localized: "Without an address, no proxy is used."))
                    } else if !(1...65535).contains(state.proxyPort) {
                        ProblemLabel(String(localized: "The port must be a number from 1 to 65535."))
                    }
                    TextField("Username", text: $state.proxyUsername, prompt: Text("Optional"))
                    SecureField("Password", text: $state.proxyPassword, prompt: Text("Optional"))
                }
            } header: { Text("Proxy") } footer: {
                Text("Used from the next connection on. Voice then goes through TCP, and servers aren't pinged directly.")
            }
            Section {
                SettingSwitch("Don't load pictures from the internet", "Pictures inside a message still show. A picture that is loaded tells its website your address.", isOn: $state.doNotEmbedExternalImages)
                SettingSwitch("Hide my macOS version from servers", isOn: $state.hideOsInfoFromServers)
                SettingSwitch("Clear the chat when disconnecting", isOn: $state.clearChatWindowOnExit)
                SettingSwitch("Remove my comment when disconnecting", isOn: $state.clearUserCommentsOnExit)
            } header: { Text("Privacy") } footer: {
                Text("Swimble checks every server's certificate. If one can't be verified or has changed, you are asked before anything is sent.")
            }
            Section("Updates") {
                SettingSwitch("Look for a new version when Swimble opens", "Asks GitHub for the latest release.", isOn: $state.checkForUpdatesOnStartup)
                HStack {
                    Button("Check Now") { Task { await UpdateChecker.shared.check() } }.disabled(UpdateChecker.shared.checking)
                    Text(verbatim: UpdateChecker.shared.status).foregroundStyle(.secondary)
                    if UpdateChecker.shared.available != nil { Button("Show…") { UpdateChecker.shared.show() } }
                }
            }
        }
    }
}
