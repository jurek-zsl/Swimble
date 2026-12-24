import SwiftUI

/// The passwords for locked channels of the server we're connected to. Used by the
/// settings and by the access token dialog.
struct AccessTokenEditor: View {
    let store: MumbleStore
    @State private var newToken = ""
    @State private var shown: Set<Int> = []

    private var trimmed: String { newToken.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            LegacyTokensBanner(store: store)
            if store.activeBookmark == nil {
                ContentUnavailableView("Not Connected", systemImage: "key.slash", description: Text("Access tokens belong to a server. Connect to one to see and change its tokens."))
            } else {
                HStack {
                    SecureField("Token or channel password", text: $newToken).textFieldStyle(.roundedBorder).onSubmit(add)
                    Button("Add", action: add).disabled(trimmed.isEmpty)
                }
                if store.accessTokens.isEmpty {
                    Text("No tokens for this server. A channel with a password opens once its password is added here.").foregroundStyle(.secondary)
                }
                ForEach(Array(store.accessTokens.enumerated()), id: \.offset) { index, token in
                    HStack {
                        Image(systemName: "key.fill").foregroundStyle(store.accentTint).accessibilityHidden(true)
                        Text(verbatim: shown.contains(index) ? token : String(repeating: "•", count: 10)).monospaced()
                            .accessibilityLabel(shown.contains(index) ? Text(verbatim: token) : Text("Hidden token"))
                        Spacer()
                        Button { shown.formSymmetricDifference([index]) } label: { Image(systemName: shown.contains(index) ? "eye.slash" : "eye") }
                            .accessibilityLabel(shown.contains(index) ? "Hide token" : "Show token")
                        Button(role: .destructive) { shown = []; store.removeAccessToken(at: index) } label: { Image(systemName: "trash") }
                            .accessibilityLabel("Remove token")
                    }
                    .buttonStyle(.borderless)
                    .padding(.vertical, 3)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func add() {
        guard !trimmed.isEmpty else { return }
        store.addAccessToken(trimmed)
        newToken = ""
    }
}

/// Tokens saved before each server had its own. They are never sent anywhere until the user assigns them.
struct LegacyTokensBanner: View {
    let store: MumbleStore

    var body: some View {
        if !store.legacyUnassignedTokens.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                Text("\(store.legacyUnassignedTokens.count) tokens from an earlier version belong to no server yet.")
                HStack {
                    if let name = store.activeBookmark?.name { Button("Use for \(name)") { store.adoptLegacyTokensForCurrentServer() } }
                    Button("Discard", role: .destructive) { store.discardLegacyTokens() }
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.orange.opacity(0.12), in: .rect(cornerRadius: 8))
        }
    }
}
