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
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow
    /// Takes hardware-keyboard focus so Space reaches the push-to-talk handler.
    @FocusState private var hasKeyboardFocus: Bool
    /// This window's chat draft and target, kept across layout changes.
    @State private var composer = ChatComposerState()
    /// Takes focus back after anything borrowed it, and checks that it stuck.
    @State private var focusRestorer = KeyboardFocusRestorer()

    private var focusHooks: KeyboardFocusRestorer.Hooks {
        KeyboardFocusRestorer.Hooks(
            isFocused: { hasKeyboardFocus },
            // The chat field (in any window), or any other text field being typed in.
            isTextEntryFocused: { [voiceBar] in voiceBar.isTextEntryFocused || TextInputResponder.isEditing },
            requestFocus: { hasKeyboardFocus = true })
    }

    /// A prompt RootView raises over this screen (server switch, certificate, password).
    private var rootPromptShowing: Bool {
        flow.pendingSwitch != nil || flow.passwordPrompt != nil || store.serverIdentityChallenge != nil
    }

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
        .environment(composer)
        .environment(\.restoreKeyboardFocus, RestoreKeyboardFocusAction { [focusRestorer, focusHooks] in
            focusRestorer.restore(focusHooks)
        })
        .onChange(of: hasKeyboardFocus) { _, focused in
            guard !focused else { return }
            // A sheet, alert or text field took focus mid-hold: the Space key-up
            // won't reach the handler above, so end the hold now.
            voiceBar.keyboardFocusLost()
            // Whatever took it (including menus, dialogs and prompts added
            // later), get it back once it lets go, unless someone is typing.
            focusRestorer.restore(focusHooks)
        }
        .onChange(of: rootPromptShowing) { _, showing in
            if !showing { focusRestorer.restore(focusHooks) }
        }
        .onChange(of: scenePhase) { _, phase in
            voiceBar.scenePhaseChanged(phase)
            if phase == .active { focusRestorer.restore(focusHooks) }
        }
        .onChange(of: store.users, initial: true) {
            composer.remember(names: store.users.map { ($0.sessionId, store.displayName($0)) })
        }
        .onChange(of: settings.transmitMode) { voiceBar.pttSettingsChanged() }
        .onChange(of: settings.pttStyle) { voiceBar.pttSettingsChanged() }
        .onDisappear {
            focusRestorer.cancel()
            voiceBar.pttControlDisappeared()
        }
    }
}

/// Where the compact stack can go.
private enum ConnectedDestination: Hashable {
    case chat
    case settings
}

private struct CompactConnectedLayout: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ChatComposerState.self) private var composer
    @Environment(\.restoreKeyboardFocus) private var restoreKeyboardFocus
    @State private var path: [ConnectedDestination] = []
    @State private var voiceBarHeight: CGFloat = 0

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
                    case .chat: ChatView(store: store)
                    case .settings: SettingsView()
                    }
                }
        }
        // On the stack, not the root, so it stays (and keeps its state) on pushed screens.
        // Hidden while typing on a phone: the keyboard leaves no room, and
        // the chat composer sits right above it.
        .safeAreaInset(edge: .bottom) {
            if !composer.isFieldFocused { MeasuredVoiceBarArea(height: $voiceBarHeight) }
        }
        // Pushed screens don't get the stack's inset; chat keeps its composer clear of the bar.
        .environment(\.voiceBarClearance, composer.isFieldFocused ? 0 : voiceBarHeight)
        // "Send Private Message…" on a user: show chat with them as the target.
        .onChange(of: composer.openRequest) {
            if path.last != .chat { path = [.chat] }
        }
        .onChange(of: path) { restoreKeyboardFocus() }
    }
}

private struct RegularConnectedLayout: View {
    @Environment(MumbleStore.self) private var store
    @Environment(\.restoreKeyboardFocus) private var restoreKeyboardFocus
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
                ChatView(store: store)
            }
            // The stack's root (chat) gets this inset; no extra clearance needed.
            .safeAreaInset(edge: .bottom) { VoiceBarArea() }
        }
        .sheet(isPresented: $showingSettings, onDismiss: { restoreKeyboardFocus() }) {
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

/// The voice bar, reporting its height so chat can keep its composer above it.
private struct MeasuredVoiceBarArea: View {
    @Binding var height: CGFloat

    var body: some View {
        VoiceBarArea()
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
            .onDisappear { height = 0 }
    }
}

extension EnvironmentValues {
    /// How far the floating voice bar reaches into the bottom of a screen
    /// that the bar's safe-area inset doesn't cover (a pushed screen).
    @Entry var voiceBarClearance: CGFloat = 0
}
