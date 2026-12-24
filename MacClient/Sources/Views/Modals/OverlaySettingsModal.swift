import SwiftUI

public struct OverlaySettingsModal: View {
    let store: MumbleStore
    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        DialogFrame(title: "Overlay", subtitle: "Shows who is talking while you play or work.", icon: "pip.fill", tint: store.accentTint) {
            SettingsForm { OverlaySettings(bindings: SettingBindings(savesAtOnce: true), tint: store.accentTint) }
        }
        .frame(minWidth: 440, idealWidth: 480, minHeight: 380, idealHeight: 440)
    }
}
