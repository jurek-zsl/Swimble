import SwiftUI

/// Server list while there is no session; the connected screen while there is.
/// Also hosts the prompts the connect flow raises (certificate trust, password,
/// server switch) so they appear wherever the user is.
struct RootView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow
    @Environment(VoiceBarModel.self) private var voiceBar

    private var isInSession: Bool {
        store.connectionStatus == .connected || flow.isReconnecting
    }

    var body: some View {
        @Bindable var store = store
        @Bindable var flow = flow
        Group {
            if isInSession {
                ConnectedRootView()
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
            voiceBar.connectionStatusChanged(status)
        }
        .onOpenURL { url in
            flow.open(url: url)
        }
    }
}
