import SwiftUI

public struct TTSModal: View {
    let store: MumbleStore
    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        DialogFrame(title: "Speech", subtitle: "Has messages and events read aloud.", icon: "speaker.wave.3.fill", tint: store.accentTint) {
            SettingsForm { SpeechSettings(bindings: SettingBindings(savesAtOnce: true)) }
        }
        .frame(minWidth: 460, idealWidth: 520, minHeight: 380, idealHeight: 480)
    }
}
