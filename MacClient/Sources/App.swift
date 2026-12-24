import SwiftUI
import AppKit

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationWillFinishLaunching(_ notification: Notification) {
        // Before launching ends, so a reply that started Swimble is delivered.
        if !AppDefaults.isTesting { NotificationReplies.shared.start() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard !AppDefaults.isTesting else { return }
        // Holding Option at launch starts the plugin host in safe mode (nothing auto-loads).
        PluginCenter.shared.startBootstrap(safeMode: NSEvent.modifierFlags.contains(.option))
        // Video bridge, capture services and device list (before any plugin loads).
        PluginMediaHandler.shared.install()
        LocalControl.shared.start()
        NetworkWatcher.shared.start()
        FocusFilterState.shared.start()
        CallPublisher.shared.start()
        CloudSync.shared.start()
        UpdateChecker.shared.checkAtLaunchIfEnabled()
        SettingsState.shared.applyTheme()
        if SettingsState.shared.overlayEnabled { FloatingOverlayManager.shared.show() }
    }

    func applicationDockMenu(_ sender: NSApplication) -> NSMenu? { NSMenu(entries: DockMenu.entries()) }

    func application(_ application: NSApplication, open urls: [URL]) {
        for url in urls {
            MumbleURLHandler.shared.handle(url: url)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        CallPublisher.shared.quitting()
        UpdateChecker.shared.quitting()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let anyConnected = MumbleStore.activeStores.contains { $0.connectionStatus == .connected }
        if SettingsState.shared.displayQuitConfirmation && anyConnected {
            let alert = NSAlert()
            alert.messageText = String(localized: "Quit Swimble?")
            alert.informativeText = String(localized: "You are connected to a server. Quitting ends the connection.")
            alert.alertStyle = .warning
            alert.addButton(withTitle: String(localized: "Quit"))
            alert.addButton(withTitle: String(localized: "Cancel"))
            if alert.runModal() == .alertSecondButtonReturn { return .terminateCancel }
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

// MARK: - Main Application

@main
struct SwimbleApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var appDelegate

    init() {
        #if DEBUG
        if AppDefaults.isTesting {
            KeychainHelper.useMemoryForTests()
            // Every text twice, as long as in a wordy language (see ScreenTests).
            if ProcessInfo.processInfo.environment["SWIMBLE_LONG_TEXT"] == "1" {
                UserDefaults.standard.setVolatileDomain(["NSDoubleLocalizedStrings": true], forName: UserDefaults.argumentDomain)
            }
        }
        #endif
        // Must run before any scene builds a MumbleStore.
        MumbleStore.platform = MacStorePlatform()
    }

    /// The one session that menus, shortcuts, the overlay and `swimble-rpc` control.
    private var activeStore: MumbleStore? { GlobalPTT.shared.activeStore }

    var body: some Scene {
        // Main Application Window (Multi-Server Tab / Window Support)
        WindowGroup("Swimble", id: ServerWindowView.sceneID) {
            if AppDefaults.isTesting, !AppDefaults.showsWindowsInTests { Text(verbatim: "Swimble regression tests") }
            else { ServerWindowView().respectsReduceMotion() }
        }
        .windowStyle(.titleBar)
        .windowToolbarStyle(.unified)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Server Tab") { SessionWindows.newTab() }
                    .keyboardShortcut("t", modifiers: .command)
                Button("New Server Window") { SessionWindows.openNew?() }
                    .keyboardShortcut("n", modifiers: .command)
            }

            CommandGroup(after: .appInfo) {
                Button("Check for Updates…") { UpdateChecker.shared.checkFromMenu() }
                    .disabled(UpdateChecker.shared.checking)
            }

            CommandMenu("Server") {
                ServerCommands(store: activeStore, withShortcuts: true)
                Divider()
                ActiveSessionPicker()
            }

            CommandMenu("Self") { SelfCommands(store: activeStore, withShortcuts: true) }

            CommandGroup(after: .toolbar) {
                Button(FloatingOverlayManager.shared.isVisible ? "Hide Who's Talking Overlay" : "Show Who's Talking Overlay") {
                    FloatingOverlayManager.shared.toggle()
                }
                .keyboardShortcut("o", modifiers: [.command, .shift])
                Toggle("Minimal Window", isOn: Binding(get: { SettingsState.shared.usesMinimalWindow }, set: { SettingsState.shared.set(\.usesMinimalWindow, to: $0) }))
                    .keyboardShortcut("m", modifiers: [.command, .option])
                Toggle("Filter Channels", isOn: SettingsState.shared.saving(\.filterHidesEmptyChannels))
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
                                        PluginInstallFlow.presentError(title: String(localized: "Could not use \(info.name) in this window"), message: message)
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
                        OpenSettingsButton(title: String(localized: "\(info.name) Settings…"), store: activeStore, tab: .pluginPage(info.key))
                    }
                }

                // Plugin items (`app_menu` slot).
                PluginMenuSlotView(slot: "app_menu")
            }

            CommandMenu("Configure") { ConfigureCommands(store: activeStore) }

            CommandGroup(replacing: .help) {
                Link("Swimble Help", destination: URL(string: "https://github.com/jurek-zsl/Swimble#readme")!)
                Button("Acknowledgments") { Acknowledgments.show() }
                Divider()
                DeveloperConsoleButton()
            }
        }

        // Native Dedicated Settings Window (Cmd+,)
        Settings {
            if let store = activeStore {
                SettingsView(store: store).respectsReduceMotion()
            } else {
                ContentUnavailableView("No Server Window", systemImage: "macwindow", description: Text("Open a server window to change the settings."))
                    .frame(width: 420, height: 240)
            }
        }

        Window("Developer Console", id: DeveloperConsole.sceneID) { DeveloperConsole() }
            .defaultSize(width: 760, height: 420)
            .restorationBehavior(.disabled)
            .commandsRemoved()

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
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings

    private var trayIcon: String {
        if SettingsState.shared.showTalkingStatusInTray && (store?.audioEngine?.isTransmitting == true || store?.talking.sessions.isEmpty == false) {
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
            .onAppear {
                SessionWindows.openNew = { NSApp.activate(); openWindow(id: ServerWindowView.sceneID) }
                SessionWindows.openSettings = { openSettings() }
            }
    }
}

/// Menu bar menu. A separate view so its store reads are tracked here, not by the App scene.
struct MenuBarContent: View {
    let store: MumbleStore?

    var body: some View {
        if let store {
            Text(verbatim: store.sessionTitle)
            switch store.connectionStatus {
            case .connected: if let channel = store.myChannel { Text(verbatim: "#\(channel.name)") }
            case .connecting: Text("Connecting…")
            default: Text("Not connected")
            }

            if SettingsState.shared.showUserNameWhenTalking {
                let talking = store.users.filter { store.talking.sessions.contains($0.sessionId) }.map(store.displayName)
                if !talking.isEmpty { Text("Talking: \(talking.formatted(.list(type: .and)))") }
            }

            ActiveSessionPicker()
            Button("Show Window") { SessionWindows.bringForward(store) }

            Divider()

            Button(store.isSelfMuted ? "Unmute Yourself" : "Mute Yourself") { store.toggleSelfMute() }
            Button(store.isSelfDeafened ? "Undeafen Yourself" : "Deafen Yourself") { store.toggleSelfDeaf() }
            Button(FloatingOverlayManager.shared.isVisible ? "Hide Who's Talking Overlay" : "Show Who's Talking Overlay") {
                FloatingOverlayManager.shared.toggle()
            }

            Divider()

            if store.connectionStatus != .connected, let server = store.lastUsedBookmark ?? store.bookmarks.first {
                Button("Connect to \(server.name)") { store.connect(bookmark: server) }
            }
            Menu("Server") { ServerCommands(store: store) }
            Menu("Self") { SelfCommands(store: store) }
            Menu("Configure") { ConfigureCommands(store: store) }
        } else {
            Button("New Server Window") { SessionWindows.openNew?() }
        }

        // Plugin items (`menubar` slot)
        PluginMenuSlotView(slot: "menubar")

        Divider()

        // `applicationShouldTerminate` asks for confirmation.
        Button("Quit Swimble") { NSApplication.shared.terminate(nil) }
    }
}

// MARK: - Server Window View (Native Tab Container)

struct ServerWindowView: View {
    static let sceneID = "server"
    @Environment(\.openWindow) private var openWindow
    @State private var store = MumbleStore()
    @State private var didPromptInitialConnect = false
    private var settings: SettingsState { .shared }
    private var minimumSize: CGSize { settings.usesMinimalWindow ? SessionWindows.minimalSize : SessionWindows.fullSize }

    var body: some View {
        ServerSplitView(store: store)
            .background(SessionFocusObserver(store: store).frame(width: 0, height: 0))
            .frame(minWidth: minimumSize.width, minHeight: minimumSize.height)
            .onChange(of: settings.usesMinimalWindow) {
                // After the new minimum size took effect.
                Task { SessionWindows.adapt(store, resizing: true) }
            }
            .onChange(of: settings.keepsMinimalWindowInFront) { SessionWindows.adapt(store, resizing: false) }
            .navigationTitle(Text(verbatim: store.sessionTitle))
            .onOpenURL { url in
                MumbleURLHandler.shared.handle(url: url)
            }
            // Dropping a .mumble_plugin (or .dylib) onto the window installs it.
            .dropDestination(for: URL.self) { urls, _ in
                _ = PluginInstallFlow.handleDrop(urls)
            }
            .pluginTrustSheet(origin: .mainWindow, store: store)
            .pluginUpdateSheet(origin: .mainWindow, store: store)
            // "‹Plugin› asks" sheets and plugin windows requested by the host.
            .pluginPrompts(store: store)
            .pluginWindowOpener()
            .onAppear {
                SessionWindows.openNew = { NSApp.activate(); openWindow(id: Self.sceneID) }
                // The window was closed and is shown again: its session has ended.
                if store.isShutDown { store = MumbleStore() }
                if let pending = MumbleURLHandler.shared.consumePendingLink() {
                    didPromptInitialConnect = true
                    store.activeModal = nil
                    store.handleMumbleLink(pending)
                } else if let server = SessionWindows.takePendingServer() {
                    didPromptInitialConnect = true
                    store.activeModal = nil
                    store.connect(bookmark: server)
                } else if store.connectionStatus == .disconnected && !didPromptInitialConnect {
                    didPromptInitialConnect = true
                    store.activeModal = .serverConnect
                }
            }
    }
}
