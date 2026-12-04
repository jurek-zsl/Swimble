import SwiftUI

@main
struct SwimbleMobileApp: App {
    @State private var store: MumbleStore
    @State private var settings: IOSSettings
    @State private var connectFlow: ConnectFlow
    @State private var voiceBar: VoiceBarModel

    init() {
        let platform = IOSStorePlatform()
        MumbleStore.platform = platform
        _settings = State(initialValue: platform.iosSettings)
        let store = MumbleStore()
        _store = State(initialValue: store)
        _connectFlow = State(initialValue: ConnectFlow(store: store))
        _voiceBar = State(initialValue: VoiceBarModel(store: store, settings: platform.iosSettings))
        // The one store is always the focused one (unread counts clear while chat is shown).
        platform.focusPTT(on: store)
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .preferredColorScheme(settings.appearance.colorScheme)
                .environment(store)
                .environment(settings)
                .environment(connectFlow)
                .environment(voiceBar)
        }
    }
}
