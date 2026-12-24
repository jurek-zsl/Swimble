import SwiftUI

/// The message field, pinned above the keyboard: a target picker (your channel,
/// or one user privately), the text field and a send button, in Liquid Glass.
struct ChatComposer: View {
    let store: MumbleStore
    @Environment(ChatComposerState.self) private var composer
    @Environment(\.textEntryFocus) private var textEntryFocus
    @Environment(\.restoreKeyboardFocus) private var restoreKeyboardFocus
    @Environment(\.voiceBarClearance) private var voiceBarClearance
    @FocusState private var fieldFocused: Bool
    /// Identifies this field to the focus tracker.
    @State private var fieldID = UUID()
    @Namespace private var glassNamespace

    private var onlineSessions: Set<UInt32> { Set(store.users.map(\.sessionId)) }

    private var destination: ChatDestination {
        composer.target.destination(myChannelId: store.myChannelId, onlineSessions: onlineSessions)
    }

    private var unavailableReason: String? {
        if case .unavailable(let reason) = destination { reason } else { nil }
    }

    private var canSend: Bool {
        composer.canSend(myChannelId: store.myChannelId, onlineSessions: onlineSessions)
    }

    private var channelName: String {
        store.myChannelId.map(store.channelName(for:)) ?? String(localized: "Channel")
    }

    private var isPrivate: Bool {
        if case .user = composer.target { return true }
        return false
    }

    private var placeholder: String {
        switch composer.target {
        case .currentChannel: String(localized: "Message \(channelName)")
        case .user(_, let name): String(localized: "Message \(name) privately")
        }
    }

    var body: some View {
        @Bindable var composer = composer
        VStack(alignment: .leading, spacing: 6) {
            if let reason = composer.problem ?? unavailableReason {
                Label(reason, systemImage: "exclamationmark.circle")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 8)
            }
            GlassEffectContainer(spacing: 14) {
                HStack(spacing: 8) {
                    targetMenu
                    TextField(placeholder, text: $composer.draft)
                        .focused($fieldFocused)
                        .submitLabel(.send)
                        .onSubmit(send)
                        .textInputAutocapitalization(.sentences)
                        .padding(.horizontal, 16)
                        .frame(minHeight: 44)
                        // A tap anywhere on the capsule edits; interactive glass
                        // would swallow taps meant for the field.
                        .contentShape(.capsule)
                        .onTapGesture { fieldFocused = true }
                        .glassEffect(.regular, in: .capsule)
                        .glassEffectID("field", in: glassNamespace)
                    sendButton
                }
            }
        }
        .frame(maxWidth: 720)
        .padding(.horizontal, 16)
        .padding(.top, 6)
        .padding(.bottom, 8 + voiceBarClearance)
        .animation(.spring(response: 0.28, dampingFraction: 0.8), value: canSend)
        .animation(.spring(response: 0.28, dampingFraction: 0.8), value: composer.target)
        .onChange(of: fieldFocused) { _, focused in
            focusChanged(focused)
        }
        .onChange(of: composer.focusPending) { _, pending in
            if pending, composer.consumeFocusRequest() { fieldFocused = true }
        }
        .task {
            // A "Send Private Message…" that pushed this screen: focus once it's up.
            if composer.consumeFocusRequest() {
                // Gone before the push finished: leave focus alone.
                guard (try? await Task.sleep(for: .milliseconds(400))) != nil else { return }
                fieldFocused = true
            }
        }
        .onDisappear {
            // The field can leave while focused (a pop, a layout change); its
            // focus change may never be reported.
            if fieldFocused { focusChanged(false) }
            textEntryFocus?.setFocused(false, for: fieldID)
        }
    }

    private var targetMenu: some View {
        @Bindable var composer = composer
        return Menu {
            Picker("Send To", selection: $composer.target) {
                Label(channelName, systemImage: "number")
                    .tag(ChatTarget.currentChannel)
                Section("Privately") {
                    // Keep a target who left selectable so the picker shows it.
                    if case .user(let sessionId, let name) = composer.target,
                       !onlineSessions.contains(sessionId) {
                        Label(name, systemImage: "person.slash")
                            .tag(composer.target)
                    }
                    ForEach(store.users.filter { $0.sessionId != store.mySessionId }, id: \.sessionId) { user in
                        Label(store.displayName(user), systemImage: "person")
                            .tag(ChatTarget.user(sessionId: user.sessionId, name: store.displayName(user)))
                    }
                }
            }
        } label: {
            Image(systemName: isPrivate ? "lock.fill" : "number")
                .font(.body.weight(.semibold))
                .foregroundStyle(isPrivate ? Color.white : Color.primary)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: 44, height: 44)
                .contentShape(.circle)
        }
        .glassEffect(.regular.tint(isPrivate ? .purple : nil).interactive(), in: .circle)
        .glassEffectID("target", in: glassNamespace)
        .accessibilityLabel("Send to")
        .accessibilityValue(isPrivate ? placeholder : channelName)
    }

    private var sendButton: some View {
        Button(action: send) {
            Image(systemName: "arrow.up")
                .font(.body.weight(.bold))
                .foregroundStyle(canSend ? Color.white : Color.secondary)
                .frame(width: 44, height: 44)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .disabled(!canSend)
        .glassEffect(.regular.tint(canSend ? store.accentTint : nil).interactive(), in: .circle)
        .glassEffectID("send", in: glassNamespace)
        .accessibilityLabel("Send")
    }

    private func send() {
        let sent = composer.send(via: store, myChannelId: store.myChannelId, onlineSessions: onlineSessions)
        // Return ends editing; keep typing after a send like a messaging app.
        if sent { fieldFocused = true }
    }

    private func focusChanged(_ focused: Bool) {
        textEntryFocus?.setFocused(focused, for: fieldID)
        composer.isFieldFocused = focused
        // Hand the hardware keyboard back to the screen so Space talks again.
        if !focused { restoreKeyboardFocus() }
    }
}
