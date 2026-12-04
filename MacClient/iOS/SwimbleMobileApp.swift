import SwiftUI

@main
struct SwimbleMobileApp: App {
    @State private var store: MumbleStore
    @State private var settings: IOSSettings

    init() {
        let platform = IOSStorePlatform()
        MumbleStore.platform = platform
        _settings = State(initialValue: platform.iosSettings)
        _store = State(initialValue: MumbleStore())
    }

    var body: some Scene {
        WindowGroup {
            // Placeholder root; the real navigation replaces it.
            NavigationStack {
                Text("Swimble")
                    .font(.largeTitle.bold())
                    .toolbar {
                        ToolbarItem(placement: .topBarTrailing) {
                            NavigationLink {
                                SettingsView()
                            } label: {
                                Image(systemName: "gearshape")
                            }
                            .accessibilityLabel("Settings")
                        }
                    }
            }
            .preferredColorScheme(settings.appearance.colorScheme)
            .environment(store)
            .environment(settings)
#if DEBUG
            .debugAutoConnect(store)
#endif
        }
    }
}
