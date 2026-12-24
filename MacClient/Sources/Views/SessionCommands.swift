import SwiftUI

// The commands for a server session. The menu bar, the menu bar extra and the
// window's toolbar menu all use these, so they can't come to differ.

private extension View {
    /// Only the main menu declares key equivalents; elsewhere they'd be duplicates.
    func shortcut(_ key: KeyEquivalent, _ modifiers: EventModifiers, _ enabled: Bool) -> some View {
        keyboardShortcut(enabled ? KeyboardShortcut(key, modifiers: modifiers) : nil)
    }
}

struct ServerCommands: View {
    let store: MumbleStore?
    var withShortcuts = false

    private var isConnected: Bool { store?.connectionStatus == .connected }

    private func open(_ modal: ActiveModal) {
        if let store { SessionWindows.present(modal, in: store) } else { SessionWindows.openNew?() }
    }

    var body: some View {
        Button("Connect…") { open(.serverConnect) }
            .shortcut("o", .command, withShortcuts)
        Button("Open Mumble Link…") { open(.openMumbleLink) }
            .shortcut("l", .command, withShortcuts)
            .disabled(store == nil)
        Button(store?.connectionStatus == .connecting || store?.isReconnectPending == true ? "Stop Connecting" : "Disconnect") { store?.disconnect() }
            .shortcut("d", .command, withShortcuts)
            .disabled(store?.connectionStatus != .connected && store?.connectionStatus != .connecting && store?.isReconnectPending != true)

        Divider()

        Group {
            Button("Server Information") { open(.serverInfo) }
                .shortcut("i", .command, withShortcuts)
            Button("Copy Link to This Channel") { if let store, let channel = store.myChannelId { copyLink(to: channel, in: store) } }
            Button("Access Tokens…") { open(.accessTokens) }
            Button("Registered Users…") { open(.registeredUsers) }
                .disabled(store?.may(.register, in: 0) == false)
            Button("Ban List…") { open(.banList) }
                .disabled(store?.may(.ban, in: 0) == false)
            if let store { ContextActionItems(store: store) }
        }
        .disabled(!isConnected)
    }
}

struct SelfCommands: View {
    let store: MumbleStore?
    var withShortcuts = false

    private var isConnected: Bool { store?.connectionStatus == .connected }

    var body: some View {
        Button(store?.isSelfMuted == true ? "Unmute Yourself" : "Mute Yourself") { store?.toggleSelfMute() }
            .shortcut("m", [.command, .shift], withShortcuts)
            .disabled(store == nil)
        Button(store?.isSelfDeafened == true ? "Undeafen Yourself" : "Deafen Yourself") { store?.toggleSelfDeaf() }
            .shortcut("d", [.command, .shift], withShortcuts)
            .disabled(store == nil)

        Divider()

        Button(store?.isMyPrioritySpeaker == true ? "Stop Being Priority Speaker" : "Become Priority Speaker") { store?.toggleSelfPrioritySpeaker() }
            .disabled(!isConnected || !(store?.mayBePrioritySpeaker ?? false))
        RecordingButton(store: store)
            .shortcut("r", [.command, .shift], withShortcuts)

        Divider()

        Button("Change Comment and Avatar…") { if let store { SessionWindows.present(.changeComment, in: store) } }
            .disabled(!isConnected)
        Button("Remove Avatar") { store?.removeAvatar() }
            .disabled(!isConnected || store?.myself?.textureHash == nil)
        Button(store?.isSelfRegistered == true ? "Registered on This Server" : "Register on This Server") { store?.registerSelf() }
            .disabled(!isConnected || store?.isSelfRegistered == true || store?.maySelfRegister == false)

        Divider()

        Toggle("Live Captions", isOn: SettingsState.shared.saving(\.liveCaptions))
        Button("Audio Statistics…") { if let store { SessionWindows.present(.audioStatistics, in: store) } }
            .shortcut("s", [.command, .option], withShortcuts)
            .disabled(store == nil)
    }
}

/// Starts or stops a recording; says why when it can't.
struct RecordingButton: View {
    let store: MumbleStore?

    var body: some View {
        let reason = store?.recordingBlockedReason
        Button {
            store?.toggleAudioRecording()
        } label: {
            Label(store?.isRecordingAudio == true ? "Stop Recording" : "Start Recording",
                  systemImage: store?.isRecordingAudio == true ? "stop.circle.fill" : "record.circle")
        }
        .disabled(store == nil || (reason != nil && store?.isRecordingAudio != true))
        .help(reason ?? String(localized: "Records everyone in this conversation, and tells them."))
    }
}

struct ConfigureCommands: View {
    let store: MumbleStore?

    var body: some View {
        Group {
            Button("Audio Wizard…") { if let store { SessionWindows.present(.audioWizard, in: store) } }
            Button("Certificate Wizard…") { if let store { SessionWindows.present(.certificateWizard, in: store) } }
            Button("Text-to-Speech…") { if let store { SessionWindows.present(.ttsSettings, in: store) } }
            Button("Overlay…") { if let store { SessionWindows.present(.overlaySettings, in: store) } }
        }
        .disabled(store == nil)
        Divider()
        // ⌘, belongs to the system "Settings…" item in the app menu.
        OpenSettingsButton(title: String(localized: "Settings…"), store: store)
    }
}

/// The actions the server added for one kind of target (nothing, a channel or a user).
struct ContextActionItems: View {
    let store: MumbleStore
    var user: UserInfo?
    var channel: ChannelInfo?

    private var actions: [ContextActionInfo] {
        store.contextActions.filter { user != nil ? $0.forUser : channel != nil ? $0.forChannel : $0.forServer }
    }

    var body: some View {
        if !actions.isEmpty {
            Divider()
            ForEach(actions, id: \.action) { action in
                Button { store.triggerContextAction(action, session: user?.sessionId, channel: channel?.id) } label: { Text(verbatim: action.title) }
            }
        }
    }
}

private extension MumbleStore {
    var windowId: ObjectIdentifier { ObjectIdentifier(self) }
}

/// Chooses which server the shortcuts, the overlay and this menu control.
struct ActiveSessionPicker: View {
    var body: some View {
        let stores = SessionWindows.openStores
        if stores.count > 1 {
            Menu("Control Server") {
                ForEach(stores, id: \.windowId) { store in
                    Toggle(isOn: Binding(get: { GlobalPTT.shared.activeStore === store }, set: { _ in GlobalPTT.shared.focus(store: store) })) {
                        Text(verbatim: store.sessionTitle)
                    }
                }
            }
        }
    }
}
