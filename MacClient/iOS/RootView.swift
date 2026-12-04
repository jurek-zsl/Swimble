import SwiftUI

/// Server list while there is no session; the connected screen while there is.
/// Also hosts the prompts the connect flow raises (certificate trust, password,
/// server switch) so they appear wherever the user is.
struct RootView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow

    private var isInSession: Bool {
        store.connectionStatus == .connected || flow.isReconnecting
    }

    var body: some View {
        @Bindable var store = store
        @Bindable var flow = flow
        Group {
            if isInSession {
                ConnectedPlaceholderView()
            } else {
                NavigationStack {
                    ServerListView()
                }
            }
        }
        .sheet(item: $store.serverIdentityChallenge) { challenge in
            TrustCertificateSheet(challenge: challenge)
        }
        .sheet(item: $flow.passwordPrompt) { prompt in
            PasswordPromptSheet(prompt: prompt)
        }
        .alert(
            flow.pendingSwitch?.message ?? "",
            // Only the buttons answer, so dismissal order can't cancel a confirmed switch.
            isPresented: Binding(get: { flow.pendingSwitch != nil }, set: { _ in }),
            presenting: flow.pendingSwitch
        ) { _ in
            Button("Cancel", role: .cancel) { flow.cancelSwitch() }
            Button("Connect") { flow.confirmSwitch() }
        } message: { pending in
            let address = pending.target.port == 64738 ? pending.target.host : "\(pending.target.host):\(pending.target.port)"
            if address != pending.target.name {
                Text(verbatim: address)
            }
        }
        .onChange(of: store.connectionStatus) { _, status in
            flow.connectionStatusChanged(status)
        }
        .onOpenURL { url in
            flow.open(url: url)
        }
    }
}

/// Stand-in for the connected screen (channels, voice controls) that comes next.
private struct ConnectedPlaceholderView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow

    var body: some View {
        NavigationStack {
            VStack(spacing: 16) {
                Image(systemName: "waveform.circle.fill")
                    .font(.system(size: 64))
                    .foregroundStyle(.tint)
                    .accessibilityHidden(true)
                Text(flow.isReconnecting
                     ? "Reconnecting to \(store.activeBookmark?.name ?? "server")…"
                     : "Connected to \(store.activeBookmark?.name ?? "server")")
                    .font(.title2.bold())
                    .multilineTextAlignment(.center)
                if flow.isReconnecting {
                    Label("Connection lost. Retrying automatically.", systemImage: "arrow.clockwise")
                        .foregroundStyle(.secondary)
                }
                Button(role: .destructive) {
                    flow.disconnect()
                } label: {
                    Label("Disconnect", systemImage: "phone.down.fill")
                        .padding(.horizontal, 8)
                }
                .buttonStyle(.glassProminent)
                .tint(.red)
                .controlSize(.large)
            }
            .padding()
            .frame(maxWidth: .infinity, maxHeight: .infinity)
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
    }
}
