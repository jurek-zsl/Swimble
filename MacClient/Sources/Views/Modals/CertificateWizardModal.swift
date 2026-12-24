import SwiftUI

public struct CertificateWizardModal: View {
    let store: MumbleStore
    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        DialogFrame(title: "Certificate", subtitle: "Servers recognize you by this certificate instead of a password.", icon: "checkmark.seal.fill", tint: store.accentTint) {
            ScrollView { ClientCertificateView(store: store).padding(20) }
        }
        .frame(minWidth: 460, idealWidth: 540, minHeight: 380, idealHeight: 520)
    }
}
