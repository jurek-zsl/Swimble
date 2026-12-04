import SwiftUI

extension ServerIdentityChallenge: Identifiable {
    public var id: String { "\(host):\(port):\(fingerprint)" }
}

/// Shown when a server presents a certificate that isn't trusted yet (self-signed,
/// or changed since last time). Nothing was sent to the server before the answer.
struct TrustCertificateSheet: View {
    @Environment(MumbleStore.self) private var store
    let challenge: ServerIdentityChallenge

    private var isChanged: Bool { challenge.previousFingerprint != nil }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    VStack(alignment: .leading, spacing: 8) {
                        Image(systemName: isChanged ? "exclamationmark.shield.fill" : "lock.shield")
                            .font(.system(size: 44))
                            .foregroundStyle(isChanged ? .orange : .accentColor)
                            .accessibilityHidden(true)
                        Text(isChanged ? "Server Certificate Changed" : "Verify Server Identity")
                            .font(.title2.bold())
                        Text(verbatim: "\(challenge.host):\(challenge.port)")
                            .font(.headline)
                            .foregroundStyle(.secondary)
                    }

                    Text("Swimble paused the connection before sending your name, password or voice. Check this fingerprint with the server's administrator, then trust it to continue.")

                    if !challenge.reason.isEmpty {
                        Text(challenge.reason)
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }

                    if let previous = challenge.previousFingerprint {
                        fingerprintBox(title: "Previously trusted", value: previous)
                    }
                    fingerprintBox(title: "Certificate fingerprint (SHA-256)", value: challenge.fingerprint)
                }
                .padding()
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .safeAreaInset(edge: .bottom) {
                VStack(spacing: 12) {
                    Button {
                        store.acceptServerIdentity(remember: true)
                    } label: {
                        Text("Trust").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.glassProminent)
                    .controlSize(.large)

                    Button(role: .cancel) {
                        store.rejectServerIdentity()
                    } label: {
                        Text("Cancel").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.glass)
                    .controlSize(.large)
                }
                .padding()
            }
            .navigationBarTitleDisplayMode(.inline)
        }
        .interactiveDismissDisabled()
    }

    private func fingerprintBox(title: LocalizedStringKey, value: String) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.caption.bold())
                .foregroundStyle(.secondary)
            Text(verbatim: value)
                .font(.system(.callout, design: .monospaced))
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(12)
                .background(.quaternary, in: .rect(cornerRadius: 12))
        }
    }
}
