import SwiftUI

@main
struct SwimbleMobileApp: App {
    @State private var store: MumbleStore
    @State private var settings: IOSSettings
    @State private var connectFlow: ConnectFlow
    @State private var voiceBar: VoiceBarModel
    @State private var chatVisibility: ChatVisibilityTracker
    @State private var textEntryFocus: TextEntryFocusTracker

    init() {
        let platform = IOSStorePlatform()
        MumbleStore.platform = platform
        _settings = State(initialValue: platform.iosSettings)
        let store = MumbleStore()
        _store = State(initialValue: store)
        _connectFlow = State(initialValue: ConnectFlow(store: store))
        let voiceBar = VoiceBarModel(store: store, settings: platform.iosSettings)
        _voiceBar = State(initialValue: voiceBar)
        _chatVisibility = State(initialValue: ChatVisibilityTracker(store: store))
        _textEntryFocus = State(initialValue: TextEntryFocusTracker(voiceBar: voiceBar))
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
                .environment(chatVisibility)
                .environment(\.textEntryFocus, textEntryFocus)
        }
    }
}
