import SwiftUI

public struct AccessTokensModal: View {
    let store: MumbleStore
    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        DialogFrame(title: "Access Tokens", subtitle: "Passwords for locked channels on this server", icon: "key.fill", tint: store.accentTint) {
            ScrollView { AccessTokenEditor(store: store).padding(20) }
        }
        .frame(minWidth: 420, idealWidth: 480, minHeight: 320, idealHeight: 400)
    }
}
