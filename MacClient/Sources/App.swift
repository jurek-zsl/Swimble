import SwiftUI
import AppKit

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        guard ProcessInfo.processInfo.environment["SWIMBLE_TESTING"] != "1" else { return }
        // Holding Option at launch starts the plugin host in safe mode (nothing auto-loads).
        PluginCenter.shared.startBootstrap(safeMode: NSEvent.modifierFlags.contains(.option))
        // Video bridge, capture services and device list (before any plugin loads).
        PluginMediaHandler.shared.install()
        LocalControl.shared.start()
        UpdateChecker.shared.checkAtLaunchIfEnabled()
        switch SettingsState.shared.uiTheme {
        case "Dark":
            NSApp.appearance = NSAppearance(named: .darkAqua)
        case "Light":
            NSApp.appearance = NSAppearance(named: .aqua)
        default:
            NSApp.appearance = nil
        }
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        for url in urls {
            MumbleURLHandler.shared.handle(url: url)
        }
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let anyConnected = MumbleStore.activeStores.contains(where: { $0.connectionStatus == .connected })
        if SettingsState.shared.displayQuitConfirmation && anyConnected {
            let alert = NSAlert()
            alert.messageText = "Quit Swimble?"
            alert.informativeText = "You are currently connected to a server. Are you sure you want to disconnect and quit?"
            alert.alertStyle = .warning
            alert.addButton(withTitle: "Quit")
            alert.addButton(withTitle: "Cancel")
            if alert.runModal() == .alertSecondButtonReturn {
                return .terminateCancel
            }
        }

        if SettingsState.shared.clearChatWindowOnExit {
            for s in MumbleStore.activeStores {
                s.chatMessages.removeAll()
            }
        }
        let stores = MumbleStore.activeStores
        let waitForFlush = SettingsState.shared.clearUserCommentsOnExit && stores.contains { $0.connectionStatus == .connected }
        for store in stores { store.shutdown() }
        if waitForFlush {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(2.1))
                NSApplication.shared.reply(toApplicationShouldTerminate: true)
            }
            return .terminateLater
        }
        return .terminateNow
    }
}

// MARK: - Focused Value for Active Window Store

struct FocusedMumbleStoreKey: FocusedValueKey {
    typealias Value = MumbleStore
}

extension FocusedValues {
    var mumbleStore: MumbleStore? {
        get { self[FocusedMumbleStoreKey.self] }
        set { self[FocusedMumbleStoreKey.self] = newValue }
    }
}

// MARK: - Main Application

@main
struct SwimbleApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var appDelegate
    @FocusedValue(\.mumbleStore) private var focusedStore: MumbleStore?

    init() {
        // Must run before any scene builds a MumbleStore.
        MumbleStore.platform = MacStorePlatform()
    }

    private var activeStore: MumbleStore? {
        focusedStore ?? GlobalPTT.shared.activeStore ?? MumbleStore.shared
    }

    var body: some Scene {
        // Main Application Window (Multi-Server Tab / Window Support)
        WindowGroup("Swimble") {
            if ProcessInfo.processInfo.environment["SWIMBLE_TESTING"] == "1" { Text("Swimble regression tests") }
            else { ServerWindowView() }
        }
        .windowStyle(.titleBar)
        .windowToolbarStyle(.unified)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Server Tab") {
                    NSApp.sendAction(#selector(NSWindow.newWindowForTab(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("t", modifiers: .command)

                Button("New Server Window") {
                    NSApp.sendAction(#selector(NSDocumentController.newDocument(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("n", modifiers: .command)
            }

            CommandMenu("Server") {
                Button("Connect...") {
                    activeStore?.activeModal = .serverConnect
                }
                .keyboardShortcut("o", modifiers: [.command])

                Button("Open Mumble Link...") {
                    activeStore?.activeModal = .openMumbleLink
                }
                .keyboardShortcut("l", modifiers: [.command])

                Button("Disconnect") {
                    activeStore?.disconnect()
                }
                .keyboardShortcut("d", modifiers: [.command])
                .disabled(activeStore?.connectionStatus != .connected)

                Divider()

                Button("Information") {
                    activeStore?.activeModal = .serverInfo
                }
                .keyboardShortcut("i", modifiers: [.command])
                .disabled(activeStore?.connectionStatus != .connected)

                Button("Access Tokens...") {
                    activeStore?.activeModal = .accessTokens
                }
                .disabled(activeStore?.connectionStatus != .connected)

                Button("Registered Users...") {
                    activeStore?.activeModal = .registeredUsers
                }
                .disabled(activeStore?.connectionStatus != .connected)

                Button("Ban List...") {
                    activeStore?.activeModal = .banList
                }
                .disabled(activeStore?.connectionStatus != .connected)
            }

            CommandMenu("Self") {
                Button(activeStore?.isSelfMuted == true ? "Unmute Self" : "Mute Self") {
                    activeStore?.toggleSelfMute()
                }
                .keyboardShortcut("m", modifiers: [.command, .shift])

                Button(activeStore?.isSelfDeafened == true ? "Undeafen Self" : "Deafen Self") {
                    activeStore?.toggleSelfDeaf()
                }
                .keyboardShortcut("d", modifiers: [.command, .shift])

                Divider()

                Button(activeStore?.isMyPrioritySpeaker == true ? "Disable Priority Speaker" : "Enable Priority Speaker") {
                    activeStore?.toggleSelfPrioritySpeaker()
                }
                .disabled(activeStore?.connectionStatus != .connected)

                Button(activeStore?.isRecordingAudio == true ? "Stop Recording" : "Start Recording") {
                    activeStore?.toggleAudioRecording()
                }
                .disabled(activeStore?.recordingAllowed == false && activeStore?.isRecordingAudio != true)
                .help(activeStore?.recordingBlockedReason ?? "")
                .keyboardShortcut("r", modifiers: [.command, .shift])

                Divider()

                Button("Change Comment...") {
                    activeStore?.activeModal = .changeComment
                }
                .disabled(activeStore?.connectionStatus != .connected)

                Button("Remove Avatar") {
                    activeStore?.removeAvatar()
                }
                .disabled(activeStore?.connectionStatus != .connected)

                Button(activeStore?.isSelfRegistered == true ? "Registered" : "Register...") {
                    activeStore?.registerSelf()
                }
                .disabled(activeStore?.connectionStatus != .connected || activeStore?.isSelfRegistered == true)

                Divider()

                Button("Audio Statistics...") {
                    activeStore?.activeModal = .audioStatistics
                }
                .keyboardShortcut("s", modifiers: [.command, .option])
            }

            CommandMenu("Plugins") {
                Button("Install Plugin…") {
                    PluginInstallFlow.presentOpenPanel(origin: .mainWindow)
                }
                .disabled(!PluginCenter.shared.isAvailable)

                Button("Check for Plugin Updates…") {
                    PluginUpdateController.shared.checkNow(userInitiated: true, origin: .mainWindow)
                }
                .disabled(!PluginCenter.shared.isBootstrapped || PluginUpdateController.shared.isBusy)

                OpenSettingsButton(title: "Plugin Settings…", store: activeStore, tab: .plugins)

                if PluginCenter.shared.safeMode {
                    Divider()
                    Text("Safe Mode: plugins were not loaded")
                }

                let bindable = PluginCenter.shared.plugins.filter { $0.loaded && $0.kind != .legacy && $0.binding == .boundConnection }
                if !bindable.isEmpty {
                    Divider()
                    Menu("Use in This Window") {
                        let windowConn = activeStore?.client?.pluginConnectionId()
                        ForEach(bindable, id: \.key) { info in
                            Toggle(info.name, isOn: Binding(
                                get: { windowConn != nil && info.boundConnection == windowConn },
                                set: { isOn in
                                    // Already bound here: nothing to undo (a plugin is always bound somewhere).
                                    guard isOn else { return }
                                    PluginCenter.shared.lastError = nil
                                    PluginCenter.shared.bindToWindow(info.key, store: activeStore)
                                    if let message = PluginCenter.shared.lastError {
                                        PluginInstallFlow.presentError(title: "Could not use \(info.name) in this window", message: message)
                                    }
                                }
                            ))
                        }
                    }
                    .disabled(activeStore?.connectionStatus != .connected)
                }

                let pages = PluginCenter.shared.pluginsWithSettingsPage
                if !pages.isEmpty {
                    Divider()
                    ForEach(pages, id: \.key) { info in
                        OpenSettingsButton(title: "\(info.name) Settings…", store: activeStore, tab: .pluginPage(info.key))
                    }
                }

                // Plugin items (`app_menu` slot).
                PluginMenuSlotView(slot: "app_menu")
            }

            CommandMenu("Configure") {
                Button("Audio Wizard...") {
                    activeStore?.activeModal = .audioWizard
                }

                Button("Certificate Wizard...") {
                    activeStore?.activeModal = .certificateWizard
                }

                Button("Text-to-Speech (TTS)...") {
                    activeStore?.activeModal = .ttsSettings
                }

                Button("Overlay...") {
                    activeStore?.activeModal = .overlaySettings
                }

                Divider()

                // ⌘, belongs to the system "Settings…" item in the app menu.
                OpenSettingsButton(title: "Settings...", store: activeStore)
            }
        }

        // Native Dedicated Settings Window (Cmd+,)
        Settings {
            if let store = activeStore {
                SettingsView(store: store)
            } else {
                Text("No active session")
                    .padding(40)
            }
        }

        // Plugin windows (`ui->open_window`, slot `window:<id>`)
        PluginWindowScene()

        // Menu Bar Companion for Gaming & Background Control
        MenuBarExtra {
            MenuBarContent(store: activeStore)
        } label: {
            TrayIconLabel(store: activeStore)
        }
    }
}

// MARK: - Menu Bar Extra

/// Menu bar icon. A separate view so only it, not the whole App scene, observes talk state.
struct TrayIconLabel: View {
    let store: MumbleStore?

    private var trayIcon: String {
        if SettingsState.shared.showTalkingStatusInTray && (store?.audioEngine?.isTransmitting == true || store?.users.contains(where: { $0.isTalking }) == true) {
            return "mic.fill"
        } else if store?.isSelfMuted == true {
            return "mic.slash.fill"
        } else if store?.connectionStatus == .connected {
            return "waveform.circle.fill"
        } else {
            return "waveform.circle"
        }
    }

    var body: some View {
        Label("Swimble", systemImage: trayIcon)
    }
}

/// Menu bar menu. A separate view so its store reads are tracked here, not by the App scene.
struct MenuBarContent: View {
    let store: MumbleStore?

    var body: some View {
        if let store {
            // Connection & Channel Status
            if store.connectionStatus == .connected {
                Text(store.activeBookmark?.name ?? "Connected")
                if let channelId = store.myChannelId {
                    Text("#\(store.channelName(for: channelId))")
                }
            } else if store.connectionStatus == .connecting {
                Text("Connecting...")
            } else {
                Text("Disconnected")
            }

            if SettingsState.shared.showUserNameWhenTalking {
                let talkingUsers = store.users.filter { $0.isTalking }.map { $0.name }
                if !talkingUsers.isEmpty {
                    Text("🗣️ " + talkingUsers.joined(separator: ", "))
                        .font(.caption)
                }
            }

            Divider()

            // Server Submenu
            Menu("Server") {
                if store.connectionStatus == .connected {
                    Button("Disconnect") {
                        store.disconnect()
                    }
                } else if let firstBm = store.bookmarks.first {
                    Button("Connect to \(firstBm.name)") {
                        store.connect(bookmark: firstBm)
                    }
                }

                Button("Server List...") {
                    store.activeModal = .serverConnect
                }

                Divider()

                Button("Information") {
                    store.activeModal = .serverInfo
                }
                .disabled(store.connectionStatus != .connected)

                Button("Access Tokens...") {
                    store.activeModal = .accessTokens
                }
                .disabled(store.connectionStatus != .connected)

                Button("Registered Users...") {
                    store.activeModal = .registeredUsers
                }
                .disabled(store.connectionStatus != .connected)

                Button("Ban List...") {
                    store.activeModal = .banList
                }
                .disabled(store.connectionStatus != .connected)
            }

            // Self Submenu
            Menu("Self") {
                Button(store.isSelfMuted ? "Unmute Self" : "Mute Self") {
                    store.toggleSelfMute()
                }

                Button(store.isSelfDeafened ? "Undeafen Self" : "Deafen Self") {
                    store.toggleSelfDeaf()
                }

                Divider()

                Button(store.isMyPrioritySpeaker ? "Disable Priority Speaker" : "Enable Priority Speaker") {
                    store.toggleSelfPrioritySpeaker()
                }
                .disabled(store.connectionStatus != .connected)

                Button(store.isRecordingAudio ? "Stop Recording" : "Start Recording") {
                    store.toggleAudioRecording()
                }
                .disabled(!store.recordingAllowed && !store.isRecordingAudio)
                .help(store.recordingBlockedReason ?? "")

                Divider()

                Button("Change Comment...") {
                    store.activeModal = .changeComment
                }
                .disabled(store.connectionStatus != .connected)

                Button("Remove Avatar") {
                    store.removeAvatar()
                }
                .disabled(store.connectionStatus != .connected)

                Button(store.isSelfRegistered ? "Registered" : "Register...") {
                    store.registerSelf()
                }
                .disabled(store.connectionStatus != .connected || store.isSelfRegistered)

                Divider()

                Button("Audio Statistics...") {
                    store.activeModal = .audioStatistics
                }
            }

            // Configure Submenu
            Menu("Configure") {
                Button("Audio Wizard...") {
                    store.activeModal = .audioWizard
                }

                Button("Certificate Wizard...") {
                    store.activeModal = .certificateWizard
                }

                Button("Text-to-Speech (TTS)...") {
                    store.activeModal = .ttsSettings
                }

                Button("Overlay...") {
                    store.activeModal = .overlaySettings
                }

                Divider()

                OpenSettingsButton(title: "Settings...", store: store)
            }

            Divider()

            // Quick Voice Toggles
            Button(store.isSelfMuted ? "Unmute Microphone" : "Mute Microphone") {
                store.toggleSelfMute()
            }
            .keyboardShortcut("m", modifiers: [.command, .shift])

            Button(store.isSelfDeafened ? "Undeafen Audio" : "Deafen Audio") {
                store.toggleSelfDeaf()
            }
            .keyboardShortcut("d", modifiers: [.command, .shift])

            Button("Toggle 'Who's Talking' Overlay") {
                FloatingOverlayManager.shared.toggle(store: store)
            }
            .keyboardShortcut("o", modifiers: [.command, .shift])
        }

        // Plugin items (`menubar` slot)
        PluginMenuSlotView(slot: "menubar")

        Divider()

        Button("Quit Swimble") {
            let anyConnected = MumbleStore.activeStores.contains(where: { $0.connectionStatus == .connected })
            if SettingsState.shared.displayQuitConfirmation && anyConnected {
                let alert = NSAlert()
                alert.messageText = "Quit Swimble?"
                alert.informativeText = "You are currently connected to a server. Are you sure you want to disconnect and quit?"
                alert.alertStyle = .warning
                alert.addButton(withTitle: "Quit")
                alert.addButton(withTitle: "Cancel")
                if alert.runModal() == .alertFirstButtonReturn {
                    NSApplication.shared.terminate(nil)
                }
            } else {
                NSApplication.shared.terminate(nil)
            }
        }
        .keyboardShortcut("q", modifiers: [.command])
    }
}

// MARK: - Server Window View (Native Tab Container)

struct ServerWindowView: View {
    @State private var store = MumbleStore()
    @State private var didPromptInitialConnect = false

    var body: some View {
        ServerSplitView(store: store)
            .background(SessionFocusObserver(store: store).frame(width: 0, height: 0))
            .frame(minWidth: 820, minHeight: 540)
            .focusedValue(\.mumbleStore, store)
            .navigationTitle(store.activeBookmark?.name ?? (store.connectionStatus == .connected ? "Connected" : "Swimble"))
            .onOpenURL { url in
                MumbleURLHandler.shared.handle(url: url)
            }
            // Dropping a .mumble_plugin (or .dylib) onto the window installs it.
            .dropDestination(for: URL.self) { urls, _ in
                PluginInstallFlow.handleDrop(urls)
            }
            .pluginTrustSheet(origin: .mainWindow, store: store)
            .pluginUpdateSheet(origin: .mainWindow, store: store)
            // "‹Plugin› asks" sheets and plugin windows requested by the host.
            .pluginPrompts(store: store)
            .pluginWindowOpener()
            .onAppear {
                if let pending = MumbleURLHandler.shared.consumePendingLink() {
                    didPromptInitialConnect = true
                    store.activeModal = nil
                    store.handleMumbleLink(pending)
                } else if store.connectionStatus == .disconnected && !didPromptInitialConnect {
                    didPromptInitialConnect = true
                    store.activeModal = .serverConnect
                }
            }
            .onDisappear {
                store.shutdown()
            }
    }
}
