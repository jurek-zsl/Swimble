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
                SettingSwitch("Hide empty channels", isOn: $state.filterHidesEmptyChannels)
                SettingSwitch("Show a volume slider when pointing at a user", isOn: $state.hoverUserShowsVolume)
                SettingSwitch("Trackpad feedback", "A light tap when you join a channel, mute or deafen.", isOn: $state.hapticFeedbackEnabled)
            }
            Section("Menu Bar and Dock") {
                SettingSwitch("Show in the menu bar icon when someone talks", isOn: $state.showTalkingStatusInTray)
                SettingSwitch("Show who is talking in the menu bar", isOn: $state.showUserNameWhenTalking)
                SettingSwitch("Show the number of unread messages in the Dock", isOn: $state.includeUnreadCountInTaskbar)
            }
            Section("Servers and Windows") {
                SettingSwitch("List favorite servers first", isOn: $state.highlightFavoriteEntriesOnTop)
                SettingSwitch("Ask before quitting while connected", isOn: $state.displayQuitConfirmation)
            }
        }
    }
}
