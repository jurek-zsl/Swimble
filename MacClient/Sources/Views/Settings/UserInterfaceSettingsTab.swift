import SwiftUI

struct UserInterfaceSettingsTab: View {
    let store: MumbleStore
    @Bindable private var state = SettingsState.shared

    init(store: MumbleStore) { self.store = store }

    /// Saved names and what they are called on screen.
    private static let accents: [(String, LocalizedStringKey)] = [
        ("Cyan", "Cyan"), ("Emerald", "Emerald"), ("Sapphire", "Sapphire"), ("Amethyst", "Amethyst"), ("Amber", "Amber"), ("Ruby", "Ruby"),
    ]

    var body: some View {
        SettingsForm {
            Section("Appearance") {
                Picker("Theme", selection: $state.uiTheme) {
                    Text("As in macOS").tag("System Default")
                    Text("Light").tag("Light")
                    Text("Dark").tag("Dark")
                }
                .onChange(of: state.uiTheme) { state.applyTheme() }
                LabeledContent("Accent color") {
                    HStack(spacing: 8) {
                        ForEach(Self.accents, id: \.0) { name, title in
                            let isSelected = state.accentColorName == name
                            Button { state.accentColorName = name } label: {
                                Circle().fill(MumbleStore.colorFromName(name)).frame(width: 20, height: 20)
                                    .overlay { if isSelected { Image(systemName: "checkmark").font(.caption.bold()).foregroundStyle(.white) } }
                            }
                            .buttonStyle(.plain)
                            .help(title)
                            .accessibilityLabel(title)
                            .accessibilityAddTraits(isSelected ? .isSelected : [])
                        }
                    }
                }
            }
            Section("Channels and Users") {
                Picker("Sort users", selection: $state.userSort) { ForEach(UserSortMode.allCases) { Text(verbatim: $0.title).tag($0) } }
                    .pickerStyle(.radioGroup)
                SettingSwitch("Show how many people are in a channel", isOn: $state.alwaysShowChannelUserCount)
                SettingSwitch("Filter channels", "Hides empty channels and those you chose to hide. Pinned channels stay.", isOn: $state.filterHidesEmptyChannels)
                SettingSwitch("Show only the nickname of people you gave one", "Otherwise their name on the server follows it.", isOn: $state.showsNicknamesOnly)
                SettingSwitch("Show a volume slider when pointing at a user", isOn: $state.hoverUserShowsVolume)
                SettingSwitch("Trackpad feedback", "A light tap when you join a channel, mute or deafen.", isOn: $state.hapticFeedbackEnabled)
            }
            Section("Menu Bar and Dock") {
                SettingSwitch("Show in the menu bar icon when someone talks", isOn: $state.showTalkingStatusInTray)
                SettingSwitch("Show who is talking in the menu bar", isOn: $state.showUserNameWhenTalking)
                SettingSwitch("Show the number of unread messages in the Dock", isOn: $state.includeUnreadCountInTaskbar)
            }
            Section("Servers and Windows") {
                LoginItemSwitch()
                CloudSyncSwitch()
                SettingSwitch("Minimal window", "Only the channels and the voice controls, without the chat.", isOn: $state.usesMinimalWindow)
                if state.usesMinimalWindow { SettingSwitch("Keep the minimal window in front of other apps", isOn: $state.keepsMinimalWindowInFront) }
                SettingSwitch("List favorite servers first", isOn: $state.highlightFavoriteEntriesOnTop)
                SettingSwitch("Ask before quitting while connected", "Also asks before closing a connected window.", isOn: $state.displayQuitConfirmation)
            }
        }
    }
}

/// Starts at once, like opening at login.
private struct CloudSyncSwitch: View {
    private let sync = CloudSync.shared

    var body: some View {
        SettingSwitch("Sync servers, friends and nicknames", "Between your Macs, through the folder “Swimble” in iCloud Drive. Passwords and certificates stay on this Mac.",
                      isOn: Binding(get: { sync.isOn }, set: { sync.set($0) }))
        if let problem = sync.problem { ProblemLabel(problem) }
    }
}

/// macOS keeps this one, so it takes effect at once.
private struct LoginItemSwitch: View {
    private let item = LoginItem.shared

    var body: some View {
        SettingSwitch("Open at login", isOn: Binding(get: { item.isOn }, set: { item.set($0) }))
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in item.refresh() }
        if let problem = item.problem { ProblemLabel(problem) }
        if item.needsApproval {
            LabeledContent {
                Button("Open System Settings") { item.openSystemSettings() }
            } label: {
                ProblemLabel(String(localized: "macOS has to allow this first, under Login Items."))
            }
        }
    }
}
