import SwiftUI

extension ServerIdentityChallenge: Identifiable {
    public var id: String { "\(host):\(port):\(fingerprint)" }
}

/// Asks before trusting a server whose certificate can't be verified or changed.
struct ServerIdentityReview: View {
    let store: MumbleStore
    let challenge: ServerIdentityChallenge

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label(challenge.previousFingerprint == nil ? "Is This the Right Server?" : "This Server's Certificate Changed", systemImage: "exclamationmark.shield")
                .font(.title2.bold())
            Text(verbatim: "\(challenge.host):\(challenge.port)").font(.headline)
            Text("Nothing was sent yet, neither your password nor your voice. Compare the SHA-256 fingerprint with one you got from the server's owner in another way.")
                .fixedSize(horizontal: false, vertical: true)
            Text(verbatim: challenge.reason).font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if let previous = challenge.previousFingerprint {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Trusted until now (SHA-256)").font(.headline)
                            Text(verbatim: previous).font(.callout.monospaced()).textSelection(.enabled)
                        }
                    }
                    if challenge.chain.isEmpty {
                        Text(verbatim: challenge.fingerprint).font(.callout.monospaced()).textSelection(.enabled)
                    } else {
                        CertificateChainView(certificates: challenge.chain)
                    }
                }
                .padding(12)
            }
            .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 10))
            HStack {
                Button("Cancel", role: .cancel) { store.rejectServerIdentity() }.keyboardShortcut(.cancelAction)
                Spacer()
                Button("Trust Once") { store.acceptServerIdentity(remember: false) }
                Button("Always Trust") { store.acceptServerIdentity(remember: true) }
            }
        }
        .padding(24)
        .frame(width: 560, height: 540)
        .interactiveDismissDisabled()
    }
}
