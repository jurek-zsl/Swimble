import SwiftUI

/// The connected screen. Compact width: a navigation stack with the channel tree
/// and chat pushed on top. Regular width: a split view with the channel tree in
/// the sidebar and chat in the detail. The voice bar floats at the bottom of both.
/// Every iPad window renders this view against the one shared store.
struct ConnectedRootView: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.scenePhase) private var scenePhase
    @Environment(IOSSettings.self) private var settings
    @Environment(VoiceBarModel.self) private var voiceBar
    /// Takes hardware-keyboard focus so Space reaches the push-to-talk handler.
    @FocusState private var hasKeyboardFocus: Bool

    var body: some View {
        Group {
            if sizeClass == .regular {
                RegularConnectedLayout()
            } else {
                CompactConnectedLayout()
            }
        }
        // iPad hardware keyboard: hold Space to talk. A focused text field gets
        // Space first; `isTextEntryFocused` covers the chat field explicitly.
        .focusable()
        .focusEffectDisabled()
        .focused($hasKeyboardFocus)
        .onKeyPress(.space, phases: [.down, .up]) { press in
            voiceBar.spaceKey(isDown: press.phase == .down) ? .handled : .ignored
        }
        .onAppear { hasKeyboardFocus = true }
        // A sheet, alert or text field took focus mid-hold: the Space key-up
        // won't reach the handler above, so end the hold now.
        .onChange(of: hasKeyboardFocus) { _, focused in
            if !focused { voiceBar.keyboardFocusLost() }
        }
        .onChange(of: scenePhase) { _, phase in voiceBar.scenePhaseChanged(phase) }
        .onChange(of: settings.transmitMode) { voiceBar.pttSettingsChanged() }
        .onChange(of: settings.pttStyle) { voiceBar.pttSettingsChanged() }
        .onDisappear { voiceBar.pttControlDisappeared() }
    }
}

/// Where the compact stack can go.
private enum ConnectedDestination: Hashable {
    case chat
    case settings
}

private struct CompactConnectedLayout: View {
    @Environment(MumbleStore.self) private var store
    @State private var path: [ConnectedDestination] = []

    var body: some View {
        NavigationStack(path: $path) {
            ChannelTreeView()
                .navigationTitle(store.activeBookmark?.name ?? "Server")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button {
                            path.append(.chat)
                        } label: {
                            ChatButtonLabel(unread: store.unreadMessageCount)
                        }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button {
                            path.append(.settings)
                        } label: {
                            Image(systemName: "gearshape")
                        }
                        .accessibilityLabel("Settings")
                    }
                }
                .navigationDestination(for: ConnectedDestination.self) { destination in
                    switch destination {
                    case .chat: ChatPlaceholderView()
                    case .settings: SettingsView()
                    }
                }
        }
        // On the stack, not the root, so it stays (and keeps its state) on pushed screens.
        .safeAreaInset(edge: .bottom) { VoiceBarArea() }
    }
}

private struct RegularConnectedLayout: View {
    @Environment(MumbleStore.self) private var store
    @State private var showingSettings = false

    var body: some View {
        NavigationSplitView {
            ChannelTreeView()
                .navigationTitle(store.activeBookmark?.name ?? "Server")
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button {
                            showingSettings = true
                        } label: {
                            Image(systemName: "gearshape")
                        }
                        .accessibilityLabel("Settings")
                    }
                }
        } detail: {
            NavigationStack {
                ChatPlaceholderView()
            }
            .safeAreaInset(edge: .bottom) { VoiceBarArea() }
        }
        .sheet(isPresented: $showingSettings) {
            NavigationStack {
                SettingsView()
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Done") { showingSettings = false }
                        }
                    }
            }
        }
    }
}

/// Chat icon with an unread count badge.
private struct ChatButtonLabel: View {
    let unread: Int

    var body: some View {
        Image(systemName: "bubble.left.and.bubble.right")
            .overlay(alignment: .topTrailing) {
                if unread > 0 {
                    Text(unread > 99 ? "99+" : "\(unread)")
                        .font(.caption2.bold())
                        .monospacedDigit()
                        .foregroundStyle(.white)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(.red, in: .capsule)
                        .offset(x: 10, y: -8)
                        .fixedSize()
                }
            }
            .accessibilityElement()
            .accessibilityLabel(unread > 0 ? "Chat, \(unread) unread" : "Chat")
    }
}
