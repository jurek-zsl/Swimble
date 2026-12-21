import SwiftUI

/// Main application view container hosting the ChannelTreeSidebar, ChatAndActivityView,
/// and the overlaid FloatingVoiceHUD.
public struct ServerSplitView: View {
    @Bindable public var store: MumbleStore
    @State private var showConnectSheet: Bool = false
    @State private var columnVisibility: NavigationSplitViewVisibility = .all
    /// The user's choice for the plugin inspector (shown only when a plugin fills it).
    @State private var showPluginInspector = true
    /// Size of the detail column (docked stage height, PiP placement).
    @State private var detailSize: CGSize = .zero
    @Environment(\.openSettings) private var openSettings

    public init(store: MumbleStore) {
        self.store = store
    }

    /// This window's host connection id, nil while disconnected.
    private var pluginConn: Int32? { store.pluginConnection }

    /// Whether every `status` tree is display-only (no controls, links or menus).
    private var statusSlotIsPassive: Bool {
        PluginCenter.shared.trees(forSlot: "status").allSatisfy { entry in
            entry.document?.root.containsInteractive != true
        }
    }

    private func openPluginSettings() {
        store.selectedSettingsTab = .plugins
        openSettings()
    }

    private func pluginSlot(_ kind: String) -> String? {
        pluginConn.map { PluginSlotKey.connectionSlot(kind, conn: $0) }
    }

    private func hasPluginContent(_ kind: String) -> Bool {
        guard let slot = pluginSlot(kind) else { return false }
        return !PluginCenter.shared.trees(forSlot: slot).isEmpty
    }

    /// Plugin stage windows docked above this window's chat.
    private var dockedStageWindows: [PluginWindowID] {
        PluginCenter.shared.stageWindows(for: store, mode: .docked)
    }

    /// Plugin stage windows minimized to PiP inside this window.
    private var pipStageWindows: [PluginWindowID] {
        PluginCenter.shared.stageWindows(for: store, mode: .pip)
    }

    private func formatDuration(_ duration: TimeInterval) -> String {
        let minutes = Int(duration) / 60
        let seconds = Int(duration) % 60
        return String(format: "%02d:%02d", minutes, seconds)
    }

    public var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            ChannelTreeSidebar(store: store, showConnectSheet: $showConnectSheet)
                .frame(minWidth: 220, idealWidth: 260)
        } detail: {
            VStack(spacing: 0) {
                // Plugin stage (`stage:<conn>`): e.g. video tiles above the chat.
                if let slot = pluginSlot("stage"), hasPluginContent("stage") {
                    ScrollView(.vertical) {
                        PluginSlotStack(slot: slot, spacing: 10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(12)
                    }
                    .frame(maxHeight: 360)
                    .fixedSize(horizontal: false, vertical: true)
                    Divider()
                }
                // Dockable plugin windows (`"presentation": "stage"`), docked mode.
                // Sized from the height the window offers (a GeometryReader
                // takes the proposed size, it never grows with its content),
                // so a tall dock can't push the column past the window.
                GeometryReader { proxy in
                    VStack(spacing: 0) {
                        let docked = dockedStageWindows
                        if !docked.isEmpty {
                            PluginStageDock(windows: docked, columnHeight: proxy.size.height)
                        }
                        ChatAndActivityView(store: store, showConnectSheet: $showConnectSheet)
                    }
                    .frame(width: proxy.size.width, height: proxy.size.height)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .onGeometryChange(for: CGSize.self) { proxy in
                proxy.size
            } action: { size in
                detailSize = size
            }
            // Dockable plugin windows minimized to picture in picture.
            .overlay(alignment: .topLeading) {
                let pip = pipStageWindows
                if !pip.isEmpty {
                    PluginStagePiPLayer(windows: pip, containerSize: detailSize)
                }
            }
        }
        // Plugin side panel (`inspector:<conn>`).
        .inspector(isPresented: Binding(
            get: { showPluginInspector && hasPluginContent("inspector") },
            set: { showPluginInspector = $0 }
        )) {
            ScrollView {
                if let slot = pluginSlot("inspector") {
                    PluginSlotStack(slot: slot, spacing: 16)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(14)
                }
            }
            .inspectorColumnWidth(min: 200, ideal: 260, max: 420)
        }
        .sheet(isPresented: $showConnectSheet) {
            ServerConnectSheet(store: store)
        }
        .sheet(item: $store.activeModal) { modal in
            Group {
                switch modal {
                case .serverConnect:
                    ServerConnectSheet(store: store)
                case .serverInfo:
                    ServerInformationModal(store: store)
                case .accessTokens:
                    AccessTokensModal(store: store)
                case .registeredUsers:
                    RegisteredUsersModal(store: store)
                case .banList:
                    BanListModal(store: store)
                case .changeComment:
                    ChangeCommentModal(store: store)
                case .audioStatistics:
                    AudioStatisticsModal(store: store)
                case .audioWizard:
                    AudioWizardModal(store: store)
                case .certificateWizard:
                    CertificateWizardModal(store: store)
                case .ttsSettings:
                    TTSModal(store: store)
                case .overlaySettings:
                    OverlaySettingsModal(store: store)
                case .userStats:
                    UserStatsModal(store: store)
                case .openMumbleLink:
                    OpenMumbleLinkModal(store: store)
                }
            }
        }
        .sheet(item: $store.serverIdentityChallenge) { challenge in
            ServerIdentityReview(store: store, challenge: challenge)
        }
        .onDisappear {
            // Docked/PiP plugin stage windows move to another server window
            // (or close) instead of playing on in a window that is gone.
            PluginCenter.shared.serverWindowWillClose(store)
        }
        .toolbar {
            // Plugin status chips (`status` slot).
            if !PluginCenter.shared.trees(forSlot: "status").isEmpty {
                ToolbarItem(placement: .status) {
                    if statusSlotIsPassive {
                        // Badges and labels do nothing on their own; clicking
                        // the chip opens Settings ▸ Plugins so it never looks dead.
                        Button(action: openPluginSettings) {
                            PluginSlotStack(slot: "status", axis: .horizontal, spacing: 6)
                                .contentShape(.capsule)
                        }
                        .buttonStyle(.plain)
                        .help("Plugin settings")
                    } else {
                        // Plugin controls keep their own clicks.
                        PluginSlotStack(slot: "status", axis: .horizontal, spacing: 6)
                            .contextMenu {
                                Button("Plugin Settings…", action: openPluginSettings)
                            }
                    }
                }
                .sharedBackgroundVisibility(.hidden)
            }

            // Plugin toolbar items (`toolbar:<conn>`).
            if let slot = pluginSlot("toolbar"), hasPluginContent("toolbar") {
                ToolbarItem(placement: .automatic) {
                    PluginSlotStack(slot: slot, axis: .horizontal, spacing: 6)
                }
            }

            if hasPluginContent("inspector") {
                ToolbarItem(placement: .automatic) {
                    Button(action: { showPluginInspector.toggle() }) {
                        Image(systemName: "sidebar.trailing")
                    }
                    .help(showPluginInspector ? "Hide Plugin Panel" : "Show Plugin Panel")
                }
            }

            if store.isRecordingAudio {
                ToolbarItem(placement: .status) {
                    Button(action: {
                        store.toggleAudioRecording()
                    }) {
                        HStack(spacing: 6) {
                            Circle()
                                .fill(Color.red)
                                .frame(width: 8, height: 8)
                            Text("REC \(formatDuration(store.recordingDuration))")
                                .font(.caption.monospacedDigit().bold())
                                .foregroundStyle(.red)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(Color.red.opacity(0.12))
                        .clipShape(Capsule())
                    }
                    .buttonStyle(.plain)
                    .help("Voice chat recording in progress. Click to stop and save.")
                }
            }

            ToolbarItem(placement: .automatic) {
                Menu {
                    Button(action: { store.activeModal = .serverInfo }) {
                        Label("Server Information", systemImage: "info.circle")
                    }
                    .disabled(store.connectionStatus != .connected)

                    Button(action: { store.activeModal = .accessTokens }) {
                        Label("Access Tokens...", systemImage: "key.fill")
                    }
                    .disabled(store.connectionStatus != .connected)

                    Button(action: { store.activeModal = .registeredUsers }) {
                        Label("Registered Users...", systemImage: "person.2.fill")
                    }
                    .disabled(store.connectionStatus != .connected)

                    Button(action: { store.activeModal = .banList }) {
                        Label("Ban List...", systemImage: "slash.circle.fill")
                    }
                    .disabled(store.connectionStatus != .connected)

                    Divider()

                    Button(action: {
                        store.toggleAudioRecording()
                    }) {
                        Label(
                            store.isRecordingAudio ? "Stop Recording Audio" : "Record Audio",
                            systemImage: store.isRecordingAudio ? "stop.circle.fill" : "record.circle"
                        )
                    }
                    .keyboardShortcut("r", modifiers: [.command, .shift])

                    Button(action: { store.activeModal = .audioStatistics }) {
                        Label("Audio Statistics...", systemImage: "waveform.path.ecg")
                    }

                    Button(action: { store.activeModal = .audioWizard }) {
                        Label("Audio Wizard...", systemImage: "wand.and.stars")
                    }

                    Button(action: { store.activeModal = .certificateWizard }) {
                        Label("Certificate Wizard...", systemImage: "lock.shield")
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .help("Server & Audio Actions")
            }

            ToolbarItem(placement: .automatic) {
                Button(action: {
                    FloatingOverlayManager.shared.toggle(store: store)
                }) {
                    Image(systemName: "pip.fill")
                }
                .help("Toggle 'Who's Talking' Game Overlay (Cmd+Shift+O)")
            }

            ToolbarItem(placement: .automatic) {
                Button(action: {
                    showConnectSheet = true
                }) {
                    Image(systemName: "server.rack")
                }
                .help("Manage Servers & Bookmarks")
            }

            ToolbarItem(placement: .automatic) {
                Button(action: {
                    store.selectedSettingsTab = .general
                    openSettings()
                }) {
                    Image(systemName: "gearshape")
                }
                .help("Settings (Cmd+,)")
            }
        }
    }
}
