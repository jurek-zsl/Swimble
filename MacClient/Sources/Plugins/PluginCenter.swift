import Foundation
import AppKit
import AVFoundation
import Observation
import Security
import UserNotifications

// MARK: - Plugin Center

/// Swift side of the plugin host (`rust-core/src/plugin_host`). Owns the
/// `PluginManagerFfi`, keeps every piece of plugin state the UI renders
/// (plugin list, `sui/1` trees per slot, prompts, windows, chips, commands,
/// shortcuts) and answers the host through the FFI.
///
/// Rust reaches Swift only through `PluginUiBridge` (the `PluginUiDelegate`),
/// which is called on plugin-main or service threads and forwards everything
/// to the MainActor in call order.
@Observable
@MainActor
public final class PluginCenter {
    public static let shared = PluginCenter()

    /// `nil` until `startBootstrap` ran (never created while running tests).
    public private(set) var manager: PluginManagerFfi?
    public private(set) var isBootstrapped = false
    /// Option was held at launch: no plugin was auto-loaded.
    public private(set) var safeMode = false
    public var lastError: String?

    public private(set) var plugins: [PluginInfo] = []
    /// Every stored `sui/1` tree, indexed by slot. Each slot's entries live in
    /// their own observable object, so a view reading one slot is not
    /// invalidated by tree updates in other slots; this dictionary itself only
    /// changes when a slot is first used.
    public private(set) var slotTrees: [String: PluginSlotTrees] = [:]
    /// Bumped for every stored tree (`PluginSlotEntry.revision`).
    @ObservationIgnored private var treeRevision: UInt64 = 0
    /// Native settings schemas (`swimble.settings`) per plugin key.
    public private(set) var settingsSchemas: [String: PluginSettingsSchema] = [:]
    /// Declared shortcut actions per plugin key (bindings live in GlobalPTT).
    public private(set) var shortcutActions: [String: [PluginShortcutAction]] = [:]
    public private(set) var chatCommands: [ChatCommand] = []

    /// Open plugin windows (tree in slot `window:<id>`) with their options.
    public private(set) var windows: [PluginWindowID: PluginWindowOptions] = [:]
    /// Set when a plugin asked to open/raise a window; the window scene
    /// consumes it with `consumeWindowOpenRequest()`.
    public private(set) var pendingWindowOpen: PluginWindowID?
    /// How each open `"presentation": "stage"` window is shown right now
    /// (docked above the chat, in-window picture in picture, or its own window).
    public private(set) var stageModes: [PluginWindowID: PluginStageMode] = [:]
    /// Host connection whose server window shows a docked/PiP stage window
    /// (the plugin's bound connection, else the focused window's at open time).
    private var stageHosts: [PluginWindowID: StageHostRef] = [:]

    /// Pending "‹Plugin› asks" sheets (presented by PromptPresenter).
    public private(set) var prompts: [PluginPrompt] = []
    public private(set) var bindRequests: [PluginBindRequest] = []
    public private(set) var permissionRequests: [PluginPermissionRequest] = []

    /// "‹Plugin›: sharing [Stop]" chips for plugin-declared capture.
    public private(set) var captureChips: [PluginCaptureChip] = []
    /// Recent server actions performed by plugins (newest last).
    public private(set) var attributions: [PluginAttribution] = []

    /// The trust sheet currently shown (first enable or changed hash).
    public private(set) var pendingTrust: PluginTrustRequest?
    private var trustQueue: [PluginTrustRequest] = []

    /// Screen/camera capture and video surfaces (Build-2 media services).
    public var mediaHandler: any PluginMediaHandling = NoPluginMediaHandler()

    private var bridge: PluginUiBridge?
    private var appObservers: [NSObjectProtocol] = []

    static let migrationDefaultsKey = "Swimble_PluginPathsMigrated"
    /// Honest description of the security model, shown wherever grants are.
    public static var privilegeNotice: String { String(localized: "Plugins run inside Swimble with full privileges; permissions are a courtesy, not a sandbox.") }

    private init() {}

    // MARK: Bootstrap

    /// Create the host, install the delegate and load `plugins.json` on a
    /// helper thread. `safeMode` (Option held at launch) skips auto-loading.
    public func startBootstrap(safeMode: Bool) {
        guard manager == nil else { return }
        let manager = PluginManagerFfi()
        self.manager = manager
        self.safeMode = safeMode
        let bridge = PluginUiBridge()
        self.bridge = bridge
        manager.setDelegate(delegate: bridge)
        HostMirror.shared.attach(manager: manager)
        observeAppState()

        let preferences = ClientPreferences.shared
        let migrated = AppDefaults.standard.bool(forKey: Self.migrationDefaultsKey)
        let legacy = PluginMigration.legacyPathsForBootstrap(paths: preferences.pluginPaths, alreadyMigrated: migrated)
        Task { @MainActor in
            do {
                let list = try await manager.bootstrap(legacyPaths: legacy, safeMode: safeMode)
                if !migrated {
                    AppDefaults.standard.set(true, forKey: Self.migrationDefaultsKey)
                    if !preferences.pluginPaths.isEmpty { preferences.pluginPaths = [] }
                }
                self.plugins = list
                self.loadSnapshots()
                self.chatCommands = manager.chatCommands()
                self.queueMigratedTrust(paths: legacy)
                self.queueChangedTrust()
            } catch {
                self.lastError = Self.describe(error)
            }
            self.isBootstrapped = true
            self.pluginsDidChange()
            self.focusDidChange(to: GlobalPTT.shared.activeStore)
            for store in MumbleStore.activeStores { self.connectionChanged(store: store) }
            // Mumble asks plugins for updates once they are loaded (off the
            // main thread in Rust; skipped in safe mode or when turned off).
            PluginUpdateController.shared.checkAtLaunchIfEnabled()
        }
    }

    private func observeAppState() {
        let center = NotificationCenter.default
        appObservers.append(center.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in
            Task { @MainActor in PluginCenter.shared.manager?.setAppForeground(foreground: true) }
        })
        appObservers.append(center.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { _ in
            Task { @MainActor in PluginCenter.shared.manager?.setAppForeground(foreground: false) }
        })
    }

    /// Trees pushed before the delegate existed.
    private func loadSnapshots() {
        guard let manager else { return }
        for info in plugins where info.loaded {
            for tree in manager.uiSnapshot(pluginKey: info.key) {
                storeTree(PluginSlotKey(pluginKey: info.key, slot: tree.slot), json: tree.json)
            }
        }
    }

    /// Libraries migrated from `ClientPreferences.pluginPaths` were enabled
    /// before; ask once to trust them so they keep working.
    private func queueMigratedTrust(paths: [String]) {
        guard !paths.isEmpty else { return }
        for info in plugins where paths.contains(info.path) && info.enabled && !info.trusted {
            if let sha = info.sha256 { enqueueTrust(PluginTrustRequest(info: info, sha256: sha, origin: .mainWindow, enableAfterTrust: true)) }
        }
    }

    /// Enabled plugins whose library changed since it was trusted (typically
    /// an update installed before the last quit) ask to be trusted again at
    /// launch instead of staying off with only a row error.
    private func queueChangedTrust() {
        for info in plugins where info.enabled && !info.loaded && !info.trusted && info.trustOutdated {
            if let sha = info.sha256 { enqueueTrust(PluginTrustRequest(info: info, sha256: sha, origin: .mainWindow, enableAfterTrust: true)) }
        }
    }

    // MARK: Plugin list

    public var isAvailable: Bool { manager != nil }

    public func plugin(_ key: String) -> PluginInfo? { plugins.first { $0.key == key } }

    public func displayName(for key: String) -> String { plugin(key)?.name ?? key }

    /// Plugins listed in the main section of the Plugins tab.
    public var installedPlugins: [PluginInfo] { plugins.filter { !$0.foundInMumble || $0.enabled } }
    /// Libraries discovered in Mumble's own plugin folders and not enabled yet.
    public var foundInMumble: [PluginInfo] { plugins.filter { $0.foundInMumble && !$0.enabled } }
    /// Plugins that provide positional audio (Advanced audio list).
    public var positionalPlugins: [PluginInfo] { plugins.filter { $0.kind == .legacy || $0.features.contains("positional") } }

    /// Plugins that have a settings page (a `settings` tree or a native schema).
    public var pluginsWithSettingsPage: [PluginInfo] {
        plugins.filter { hasSettingsPage($0.key) }
    }

    public func hasSettingsPage(_ key: String) -> Bool {
        tree(pluginKey: key, slot: "settings") != nil || !(settingsSchemas[key]?.fields.isEmpty ?? true)
    }

    func refreshPlugins() {
        guard let manager else { return }
        plugins = manager.listPlugins()
        pluginsDidChange()
    }

    private func pluginsDidChange() {
        KeyEventBridge.shared.update(enabled: plugins.contains { $0.loaded && $0.keyboard })
        let known = Set(plugins.map(\.key))
        // State of plugins that are gone (removed records) is dropped here;
        // disabled plugins clear their trees through the delegate.
        // Display names may have changed too: re-sort, touching only slots whose order changed.
        let names = displayNames()
        for trees in slotTrees.values {
            let kept = PluginSlotEntry.sorted(trees.entries.filter { known.contains($0.key.pluginKey) }, names: names)
            if kept.map(\.key) != trees.entries.map(\.key) { trees.entries = kept }
        }
        windows = windows.filter { known.contains($0.key.pluginKey) }
        stageModes = stageModes.filter { windows[$0.key] != nil }
        stageHosts = stageHosts.filter { windows[$0.key] != nil }
        // Rust has no cancel for bind and permission requests: withdraw those
        // of plugins that are no longer running (disabled or removed).
        let loaded = Set(plugins.filter(\.loaded).map(\.key))
        bindRequests.removeAll { !loaded.contains($0.pluginKey) }
        permissionRequests.removeAll { !loaded.contains($0.pluginKey) }
    }

    // MARK: Lifecycle actions

    public func setEnabled(_ key: String, _ enabled: Bool, origin: PluginUIOrigin) async {
        guard let manager else { return }
        do {
            if enabled { try await manager.enable(key: key) } else { try await manager.disable(key: key) }
            lastError = nil
        } catch PluginError.TrustRequired(let sha) {
            refreshPlugins()
            if let info = plugin(key) {
                enqueueTrust(PluginTrustRequest(info: info, sha256: sha, origin: origin, enableAfterTrust: true))
            }
        } catch {
            lastError = Self.describe(error)
        }
        refreshPlugins()
    }

    /// Show the trust sheet for an enabled-but-untrusted plugin.
    public func reviewTrust(_ key: String, origin: PluginUIOrigin) {
        guard let info = plugin(key), let sha = info.sha256 else { return }
        enqueueTrust(PluginTrustRequest(info: info, sha256: sha, origin: origin, enableAfterTrust: true))
    }

    public func install(url: URL, origin: PluginUIOrigin) async {
        guard let manager else { lastError = "The plugin host is not running."; return }
        do {
            let info = try await manager.install(path: url.path)
            refreshPlugins()
            lastError = nil
            // An update of an enabled plugin was re-enabled by the host;
            // anything else is enabled now (which shows the trust sheet).
            if !(plugin(info.key)?.loaded ?? info.loaded) {
                await setEnabled(info.key, true, origin: origin)
            }
        } catch {
            lastError = String(localized: "Could not install \(url.lastPathComponent): \(Self.describe(error))")
        }
    }

    public func remove(_ key: String) async {
        guard let manager else { return }
        do { try await manager.remove(key: key); lastError = nil } catch { lastError = Self.describe(error) }
        settingsSchemas.removeValue(forKey: key)
        shortcutActions.removeValue(forKey: key)
        GlobalPTT.shared.removePluginShortcuts(pluginKey: key)
        refreshPlugins()
    }

    public func setSwitches(_ info: PluginInfo, positional: Bool? = nil, keyboard: Bool? = nil, audioHooks: Bool? = nil, extensionEnabled: Bool? = nil) {
        guard let manager else { return }
        do {
            try manager.setSwitches(key: info.key, positional: positional ?? info.positional, keyboard: keyboard ?? info.keyboard,
                                    audioHooks: audioHooks ?? info.audioHooks, extension: extensionEnabled ?? info.extensionEnabled)
        } catch { lastError = Self.describe(error) }
        refreshPlugins()
    }

    public func setBinding(_ info: PluginInfo, policy: PluginBinding, followFocus: Bool) {
        guard let manager else { return }
        do { try manager.setBinding(key: info.key, policy: policy, followFocus: followFocus) } catch { lastError = Self.describe(error) }
        refreshPlugins()
    }

    public func setGrant(_ info: PluginInfo, capability: String, granted: Bool) {
        var grants = Set(info.grantedCaps)
        if granted { grants.insert(capability) } else { grants.remove(capability) }
        setGrants(info.key, Array(grants).sorted())
    }

    public func setGrants(_ key: String, _ grants: [String]) {
        guard let manager else { return }
        do { try manager.setGrants(key: key, grants: grants) } catch { lastError = Self.describe(error) }
        refreshPlugins()
    }

    /// "Use ‹plugin› in this window".
    public func bindToWindow(_ key: String, store: MumbleStore?) {
        guard let manager, let conn = store?.client?.pluginConnectionId() else {
            lastError = String(localized: "Connect this window to a server first.")
            return
        }
        do { try manager.bindToConnection(key: key, connId: conn) } catch { lastError = Self.describe(error) }
        refreshPlugins()
    }

    // MARK: Trust

    private func enqueueTrust(_ request: PluginTrustRequest) {
        if pendingTrust?.id == request.id || trustQueue.contains(where: { $0.id == request.id }) { return }
        if pendingTrust == nil { pendingTrust = request } else { trustQueue.append(request) }
    }

    private func advanceTrustQueue() {
        pendingTrust = trustQueue.isEmpty ? nil : trustQueue.removeFirst()
    }

    /// The user trusted the library: record the hash and the grants chosen
    /// in the sheet, then enable it.
    public func confirmTrust(_ request: PluginTrustRequest, grants: [String]) async {
        guard let manager else { advanceTrustQueue(); return }
        advanceTrustQueue()
        do {
            try manager.trust(key: request.info.key, sha256: request.sha256)
            try manager.setGrants(key: request.info.key, grants: grants)
        } catch {
            lastError = Self.describe(error)
            refreshPlugins()
            return
        }
        refreshPlugins()
        if request.enableAfterTrust { await setEnabled(request.info.key, true, origin: request.origin) }
    }

    /// The user declined: the plugin stays disabled.
    public func declineTrust(_ request: PluginTrustRequest) async {
        advanceTrustQueue()
        if plugin(request.info.key)?.enabled == true { await setEnabled(request.info.key, false, origin: request.origin) }
    }

    /// Whether `store`'s window presents main-window sheets (the focused one).
    public func isPresenter(_ store: MumbleStore) -> Bool {
        (GlobalPTT.shared.activeStore ?? MumbleStore.activeStores.first) === store
    }

    // MARK: UI trees

    /// One plugin's tree for `slot` with its parsed document.
    public func entry(pluginKey: String, slot: String) -> PluginSlotEntry? {
        trees(forSlot: slot).first { $0.key.pluginKey == pluginKey }
    }

    public func tree(pluginKey: String, slot: String) -> UiTree? {
        entry(pluginKey: pluginKey, slot: slot)?.tree
    }

    /// Every plugin's tree for `slot` (e.g. `hud:3`, `user_menu`), ordered by plugin name.
    /// Reading it only observes that slot.
    public func trees(forSlot slot: String) -> [PluginSlotEntry] {
        slotTrees[slot]?.entries ?? []
    }

    private func displayNames() -> [String: String] {
        Dictionary(plugins.map { ($0.key, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    /// Store (non-empty `json`) or remove (`nil`) one tree, parsing it once
    /// here. Unchanged JSON leaves the slot untouched.
    private func storeTree(_ key: PluginSlotKey, json: String?) {
        let trees: PluginSlotTrees
        if let existing = slotTrees[key.slot] {
            trees = existing
        } else {
            guard json != nil else { return }
            trees = PluginSlotTrees()
            slotTrees[key.slot] = trees
        }
        var entries = trees.entries
        let index = entries.firstIndex { $0.key == key }
        if let json {
            if let index, entries[index].tree.json == json { return }
            treeRevision &+= 1
            let entry = PluginSlotEntry(key: key, tree: UiTree(slot: key.slot, json: json),
                                        document: SUIDocument.parse(json), revision: treeRevision)
            if let index {
                entries[index] = entry
            } else {
                entries = PluginSlotEntry.sorted(entries + [entry], names: displayNames())
            }
        } else {
            guard let index else { return }
            entries.remove(at: index)
        }
        trees.entries = entries
    }

    /// Forward a `sui/1` interaction (`{"slot","node","action","value","context"}`).
    public func sendUiEvent(pluginKey: String, json: String) {
        do { try manager?.uiEvent(pluginKey: pluginKey, json: json) } catch { print("[Plugins] ui_event for \(pluginKey) failed: \(error)") }
    }

    func treeChanged(pluginKey: String, slot: String, json: String) {
        let key = PluginSlotKey(pluginKey: pluginKey, slot: slot)
        if json.isEmpty {
            storeTree(key, json: nil)
            // A window whose tree is gone (plugin disabled) closes too.
            if let windowId = key.windowId { closeWindow(pluginKey: pluginKey, windowId: windowId) }
        } else {
            storeTree(key, json: json)
        }
    }

    // MARK: Windows

    func openWindow(pluginKey: String, windowId: String, optionsJSON: String) {
        let id = PluginWindowID(pluginKey: pluginKey, windowId: windowId)
        let options = PluginWindowOptions.parse(optionsJSON)
        windows[id] = options
        guard options.isStage else {
            stageModes.removeValue(forKey: id)
            stageHosts.removeValue(forKey: id)
            pendingWindowOpen = id
            return
        }
        // A stage window keeps its current mode when raised again; otherwise
        // it opens the way the user last left it (docked by default).
        var mode = stageModes[id] ?? Self.rememberedStageMode(id) ?? .docked
        if mode != .window {
            if stageModes[id] == nil { resolveStageHost(id) }
            // No server window to dock into: fall back to a plain window.
            if stageHostStore(for: id) == nil { mode = .window }
        }
        stageModes[id] = mode
        if mode == .window { pendingWindowOpen = id }
    }

    func closeWindow(pluginKey: String, windowId: String) {
        let id = PluginWindowID(pluginKey: pluginKey, windowId: windowId)
        windows.removeValue(forKey: id)
        stageModes.removeValue(forKey: id)
        stageHosts.removeValue(forKey: id)
        if pendingWindowOpen == id { pendingWindowOpen = nil }
    }

    /// The user closed a plugin window (any presentation). Forget it and tell
    /// the plugin with a `close` UI event on slot `window:<id>`, node `window`.
    public func userClosedWindow(_ id: PluginWindowID) {
        guard windows[id] != nil else { return }
        closeWindow(pluginKey: id.pluginKey, windowId: id.windowId)
        sendUiEvent(pluginKey: id.pluginKey,
                    json: SUIEvent.json(slot: id.slot, node: "window", action: SUIEvent.close, value: .null, context: [:]))
    }

    /// The next window the `plugin-window` WindowGroup must open (or raise).
    /// Docked and PiP stage windows never open a WindowGroup window.
    public func consumeWindowOpenRequest() -> PluginWindowID? {
        defer { pendingWindowOpen = nil }
        guard let id = pendingWindowOpen else { return nil }
        if windows[id]?.isStage == true, stageModes[id] != .window { return nil }
        return id
    }

    // MARK: Stage windows

    /// Whether `id` is an open stage window that should currently be shown
    /// as its own window (window mode), or a regular plugin window.
    public func showsAsWindow(_ id: PluginWindowID) -> Bool {
        guard let options = windows[id] else { return false }
        return !options.isStage || stageModes[id] == .window
    }

    /// Switch an open stage window between docked, PiP and window mode. The
    /// plugin is not told: only closing it is reported.
    public func setStageMode(_ id: PluginWindowID, _ mode: PluginStageMode) {
        guard windows[id]?.isStage == true, stageModes[id] != mode else { return }
        if mode != .window {
            resolveStageHost(id)
            guard stageHostStore(for: id) != nil else { return }
        }
        stageModes[id] = mode
        AppDefaults.standard.set(mode.rawValue, forKey: Self.stageModeDefaultsKey(id))
        if mode == .window {
            pendingWindowOpen = id
        } else if pendingWindowOpen == id {
            pendingWindowOpen = nil
        }
    }

    /// Stage windows `store`'s server window shows in `mode` (docked or PiP).
    public func stageWindows(for store: MumbleStore, mode: PluginStageMode) -> [PluginWindowID] {
        stageModes
            .filter { $0.value == mode && windows[$0.key] != nil && stageHostStore(for: $0.key) === store }
            .map(\.key)
            .sorted { ($0.pluginKey, $0.windowId) < ($1.pluginKey, $1.windowId) }
    }

    /// The server window hosting a docked/PiP stage window: the one of its
    /// recorded connection while that is still open, else the focused one.
    public func stageHostStore(for id: PluginWindowID) -> MumbleStore? {
        // Pinned to one server window (not to its connection, which goes away
        // while it reconnects), so the stage never follows focus around.
        if let store = stageHosts[id]?.store { return store }
        return MumbleStore.activeStores.first
    }

    /// A server window is going away: move its docked/PiP stage windows to
    /// another server window, or close them (telling the plugin, as a user
    /// close would) when none is left, so nothing keeps playing unseen.
    public func serverWindowWillClose(_ store: MumbleStore) {
        let hosted = stageModes.filter { $0.value != .window && stageHosts[$0.key]?.store === store }.map(\.key)
        guard !hosted.isEmpty else { return }
        let other = MumbleStore.activeStores.first { $0 !== store }
        for id in hosted {
            if let other {
                stageHosts[id] = StageHostRef(other)
            } else {
                userClosedWindow(id)
            }
        }
    }

    /// Record which connection's window hosts `id`: the plugin's bound
    /// connection, else the focused window's.
    private func resolveStageHost(_ id: PluginWindowID) {
        let stores = MumbleStore.activeStores
        let focused = GlobalPTT.shared.activeStore ?? stores.first
        let bound = plugin(id.pluginKey)?.boundConnection.flatMap { conn in
            stores.first { $0.pluginConnection == conn }
        }
        if let host = bound ?? focused {
            stageHosts[id] = StageHostRef(host)
        } else {
            stageHosts.removeValue(forKey: id)
        }
    }

    static func stageModeDefaultsKey(_ id: PluginWindowID) -> String {
        "Swimble_PluginStageMode.\(id.pluginKey).\(id.windowId)"
    }

    private static func rememberedStageMode(_ id: PluginWindowID) -> PluginStageMode? {
        AppDefaults.standard.string(forKey: stageModeDefaultsKey(id)).flatMap(PluginStageMode.init(rawValue:))
    }

    // MARK: Prompts, bind and permission requests

    func showPrompt(pluginKey: String, request: UInt64, json: String) {
        guard let prompt = PluginPrompt.parse(pluginKey: pluginKey, pluginName: displayName(for: pluginKey), request: request, json: json) else {
            try? manager?.promptResult(pluginKey: pluginKey, request: request, json: #"{"cancelled":true}"#)
            return
        }
        prompts.removeAll { $0.pluginKey == pluginKey }
        prompts.append(prompt)
    }

    func cancelPrompt(pluginKey: String, request: UInt64) {
        prompts.removeAll { $0.pluginKey == pluginKey && $0.request == request }
    }

    /// The user pressed `buttonId`; `fields` holds the field values by id.
    public func answerPrompt(_ prompt: PluginPrompt, buttonId: String, fields: [String: PluginJSON]) {
        prompts.removeAll { $0.id == prompt.id }
        let payload = PluginJSON.object(["button": .string(buttonId), "fields": .object(fields)])
        do { try manager?.promptResult(pluginKey: prompt.pluginKey, request: prompt.request, json: payload.jsonString) } catch { lastError = Self.describe(error) }
    }

    public func dismissPrompt(_ prompt: PluginPrompt) {
        prompts.removeAll { $0.id == prompt.id }
        try? manager?.promptResult(pluginKey: prompt.pluginKey, request: prompt.request, json: #"{"cancelled":true}"#)
    }

    func requestBind(pluginKey: String, conn: Int32) {
        let request = PluginBindRequest(pluginKey: pluginKey, pluginName: displayName(for: pluginKey), conn: conn)
        if !bindRequests.contains(request) { bindRequests.append(request) }
    }

    public func answerBind(_ request: PluginBindRequest, allow: Bool) {
        bindRequests.removeAll { $0 == request }
        guard allow else { return }
        do { try manager?.bindToConnection(key: request.pluginKey, connId: request.conn) } catch { lastError = Self.describe(error) }
        refreshPlugins()
    }

    func requestPermissions(pluginKey: String, request: UInt64, caps: [String], reason: String) {
        permissionRequests.append(PluginPermissionRequest(pluginKey: pluginKey, pluginName: displayName(for: pluginKey), request: request, caps: caps, reason: reason))
    }

    public func answerPermissions(_ request: PluginPermissionRequest, granted: [String]) {
        permissionRequests.removeAll { $0.id == request.id }
        let allowed = granted.filter(request.caps.contains)
        do { try manager?.permissionResult(pluginKey: request.pluginKey, request: request.request, granted: allowed) } catch { lastError = Self.describe(error) }
        refreshPlugins()
    }

    // MARK: Notifications

    func postNotification(pluginKey: String, json: String) {
        guard case .object(let obj)? = PluginJSON.parse(json) else { return }
        let center = UNUserNotificationCenter.current()
        let identifierBase = "swimble.plugin.\(pluginKey)."
        if obj["withdraw"]?.boolValue == true {
            guard let id = obj["id"]?.stringValue else { return }
            center.removeDeliveredNotifications(withIdentifiers: [identifierBase + id])
            center.removePendingNotificationRequests(withIdentifiers: [identifierBase + id])
            return
        }
        guard let title = obj["title"]?.stringValue else { return }
        EventNotificationManager.shared.requestNotificationPermissions()
        let content = UNMutableNotificationContent()
        content.title = title
        content.subtitle = displayName(for: pluginKey)
        content.body = obj["body"]?.stringValue ?? ""
        if obj["sound"]?.boolValue == true { content.sound = .default }
        let identifier = identifierBase + (obj["id"]?.stringValue ?? UUID().uuidString)
        center.add(UNNotificationRequest(identifier: identifier, content: content, trigger: nil)) { error in
            if let error { print("[Plugins] Failed to post notification: \(error)") }
        }
    }

    // MARK: Chat

    /// The store whose connection has host id `conn` (-1 = focused window).
    public func store(forConnection conn: Int32) -> MumbleStore? {
        if conn < 0 { return GlobalPTT.shared.activeStore ?? MumbleStore.shared }
        return MumbleStore.activeStores.first { $0.client?.pluginConnectionId() == conn }
    }

    func postChatLine(conn: Int32, pluginKey: String, html: String) {
        store(forConnection: conn)?.appendPluginChatLine(pluginName: displayName(for: pluginKey), html: html)
    }

    func postChatCard(conn: Int32, pluginKey: String, json: String) {
        guard let card = PluginChatCard.parse(pluginKey: pluginKey, pluginName: displayName(for: pluginKey), json: json) else { return }
        store(forConnection: conn)?.appendPluginChatCard(card)
    }

    func refreshChatCommands() {
        chatCommands = manager?.chatCommands() ?? []
    }

    /// Composer autocompletion for `/name` while the user types the name.
    public func commandSuggestions(for text: String) -> [ChatCommand] {
        PluginCommandMatcher.suggestions(for: text, commands: chatCommands)
    }

    /// Offer a composer line to plugin commands. Returns true when a plugin
    /// consumed it (it must not be sent to the server).
    public func runChatCommand(store: MumbleStore, channel: Int32, line: String) -> Bool {
        guard let manager, PluginCommandMatcher.matchingCommand(line: line, commands: chatCommands) != nil,
              let conn = store.client?.pluginConnectionId() else { return false }
        return manager.runChatCommand(connId: conn, channel: channel, line: line)
    }

    func actionAttributed(pluginKey: String, conn: Int32, summary: String) {
        let name = displayName(for: pluginKey)
        attributions.append(PluginAttribution(pluginKey: pluginKey, pluginName: name, conn: conn, summary: summary, date: Date()))
        if attributions.count > 50 { attributions.removeFirst(attributions.count - 50) }
        store(forConnection: conn)?.appendPluginChatLine(pluginName: name, html: summary.htmlEscapedForPlugins)
    }

    // MARK: Settings pages

    func settingsSchemaChanged(pluginKey: String, json: String) {
        if json.isEmpty { settingsSchemas.removeValue(forKey: pluginKey); return }
        if let schema = PluginSettingsSchema.parse(json) { settingsSchemas[pluginKey] = schema }
    }

    /// Current values of a plugin's settings (schema defaults for absent keys).
    public func settingsValues(_ pluginKey: String) -> [String: PluginJSON] {
        guard let json = try? manager?.settingsValues(pluginKey: pluginKey), case .object(let obj)? = PluginJSON.parse(json) else { return [:] }
        return obj
    }

    /// Persist a user edit from the native settings page (Rust validates).
    @discardableResult
    public func setSetting(_ pluginKey: String, key: String, value: PluginJSON) -> Bool {
        do {
            try manager?.settingsUserSet(pluginKey: pluginKey, key: key, valueJson: value.jsonString)
            return true
        } catch {
            lastError = Self.describe(error)
            return false
        }
    }

    /// `secret` fields live in the Keychain; the plugin is told the key changed.
    public func setSecret(_ pluginKey: String, key: String, value: String?) {
        let stored = KeychainHelper.setPluginSecret(service: PluginKeychain.service(for: pluginKey), account: key, value: (value?.isEmpty ?? true) ? nil : value)
        if !stored { lastError = String(localized: "The secret could not be saved to Keychain.") }
        try? manager?.settingsChanged(pluginKey: pluginKey, keys: [key])
    }

    public func hasSecret(_ pluginKey: String, key: String) -> Bool {
        KeychainHelper.pluginSecret(service: PluginKeychain.service(for: pluginKey), account: key) != nil
    }

    // MARK: Shortcuts

    func shortcutsChanged(pluginKey: String, json: String) {
        let actions = PluginShortcutAction.parseList(json)
        if actions.isEmpty { shortcutActions.removeValue(forKey: pluginKey) } else { shortcutActions[pluginKey] = actions }
        pushShortcutBindings(pluginKey: pluginKey)
    }

    /// Tell the host the user's bindings for a plugin's declared actions.
    public func pushShortcutBindings(pluginKey: String) {
        guard let manager, let declared = shortcutActions[pluginKey] else { return }
        let json = PluginShortcutMapping.bindingsJSON(declared: declared, bindings: GlobalPTT.shared.pluginShortcutBindings[pluginKey] ?? [:])
        try? manager.setShortcutBindings(pluginKey: pluginKey, json: json)
    }

    public func shortcutPressed(_ action: PluginActionRef, pressed: Bool) {
        guard shortcutActions[action.pluginKey]?.contains(where: { $0.id == action.actionId }) == true else { return }
        try? manager?.shortcutPressed(pluginKey: action.pluginKey, action: action.actionId, pressed: pressed)
    }

    // MARK: Capture chips & media

    func setCaptureChip(pluginKey: String, json: String, active: Bool) {
        guard case .object(let obj)? = PluginJSON.parse(json), let id = obj["id"]?.stringValue else { return }
        captureChips.removeAll { $0.pluginKey == pluginKey && $0.chipId == id }
        if active {
            captureChips.append(PluginCaptureChip(pluginKey: pluginKey, pluginName: displayName(for: pluginKey), chipId: id,
                                                  kind: obj["kind"]?.stringValue ?? "screen", label: obj["label"]?.stringValue))
        }
    }

    /// Capture chips merged per plugin: one HUD chip per plugin (its Stop
    /// already ends all of that plugin's capture), in first-declared order.
    public var captureChipGroups: [PluginCaptureChipGroup] {
        var order: [String] = []
        var byPlugin: [String: [PluginCaptureChip]] = [:]
        for chip in captureChips {
            if byPlugin[chip.pluginKey] == nil { order.append(chip.pluginKey) }
            byPlugin[chip.pluginKey, default: []].append(chip)
        }
        return order.compactMap { key in
            guard let chips = byPlugin[key], !chips.isEmpty else { return nil }
            return PluginCaptureChipGroup(chips: chips)
        }
    }

    /// [Stop] on a plugin-declared sharing chip.
    public func stopCaptureChip(_ chip: PluginCaptureChip) {
        captureChips.removeAll { $0.pluginKey == chip.pluginKey }
        try? manager?.captureEnded(pluginKey: chip.pluginKey, stream: 0, status: 0)
    }

    // MARK: Focus & connections

    /// The focused server window changed (GlobalPTT focus).
    public func focusDidChange(to store: MumbleStore?) {
        guard let manager else { return }
        manager.setFocusedConnection(connId: store?.client?.pluginConnectionId())
        if let store { HostMirror.shared.pushSelfState(from: store) }
    }

    /// A store connected or disconnected: refresh focus, local mutes and the title plugins see.
    public func connectionChanged(store: MumbleStore) {
        SystemPictureInPicture.shared.connectionChanged(store: store)
        guard let manager else { return }
        if GlobalPTT.shared.activeStore === store || GlobalPTT.shared.activeStore == nil { focusDidChange(to: store) }
        if let conn = store.client?.pluginConnectionId() {
            manager.replaceLocalMutes(connId: conn, sessions: store.users.filter { store.localSetting(for: $0).isMuted }.map(\.sessionId).sorted())
            store.client?.setPluginConnectionTitle(title: store.activeBookmark?.name ?? "Swimble")
        }
    }

    public func localMuteChanged(store: MumbleStore, session: UInt32, muted: Bool) {
        guard let manager, let conn = store.client?.pluginConnectionId() else { return }
        manager.setLocalMute(connId: conn, session: session, muted: muted)
    }

    public var micActivationOverride: Bool { manager?.micActivationOverride() ?? false }

    // MARK: Helpers

    nonisolated static func describe(_ error: Error) -> String {
        guard let error = error as? PluginError else { return error.localizedDescription }
        switch error {
        case .NotFound(let s): return String(localized: "Plugin not found: \(s)")
        case .InvalidArgument(let s): return String(localized: "Invalid argument: \(s)")
        case .LoadFailed(let s): return String(localized: "Could not load the plugin: \(s)")
        case .Denied(let s): return String(localized: "Denied: \(s)")
        case .TrustRequired: return String(localized: "The plugin library must be trusted first.")
        case .Io(let s): return String(localized: "File error: \(s)")
        case .Unimplemented(let s): return String(localized: "Not supported yet: \(s)")
        case .Internal(let s): return String(localized: "Internal error: \(s)")
        }
    }
}

// MARK: - Delegate bridge (Rust → Swift)

/// `PluginUiDelegate` implementation. Called from plugin-main or service
/// threads; it never blocks on the MainActor. Fire-and-forget calls are
/// forwarded with `DispatchQueue.main.async` (strict FIFO, so tree updates
/// and prompt/cancel pairs keep their order). Calls that return a value
/// (`play_sample`, `keychain_*`, `verify_code_signature`, `open_url`) answer
/// on the calling thread with thread-safe APIs.
final class PluginUiBridge: PluginUiDelegate, Sendable {
    private func onMain(_ work: @escaping @MainActor @Sendable () -> Void) {
        DispatchQueue.main.async { MainActor.assumeIsolated { work() } }
    }

    func pluginsChanged() { onMain { PluginCenter.shared.refreshPlugins() } }
    func uiTreeChanged(pluginKey: String, slot: String, json: String) {
        onMain { PluginCenter.shared.treeChanged(pluginKey: pluginKey, slot: slot, json: json) }
    }
    func openWindow(pluginKey: String, windowId: String, optionsJson: String) {
        onMain { PluginCenter.shared.openWindow(pluginKey: pluginKey, windowId: windowId, optionsJSON: optionsJson) }
    }
    func closeWindow(pluginKey: String, windowId: String) {
        onMain { PluginCenter.shared.closeWindow(pluginKey: pluginKey, windowId: windowId) }
    }
    func showPrompt(pluginKey: String, request: UInt64, json: String) {
        onMain { PluginCenter.shared.showPrompt(pluginKey: pluginKey, request: request, json: json) }
    }
    func cancelPrompt(pluginKey: String, request: UInt64) {
        onMain { PluginCenter.shared.cancelPrompt(pluginKey: pluginKey, request: request) }
    }
    func postNotification(pluginKey: String, json: String) {
        onMain { PluginCenter.shared.postNotification(pluginKey: pluginKey, json: json) }
    }
    func postChatLine(conn: Int32, pluginKey: String, html: String) {
        onMain { PluginCenter.shared.postChatLine(conn: conn, pluginKey: pluginKey, html: html) }
    }
    func postChatCard(conn: Int32, pluginKey: String, json: String) {
        onMain { PluginCenter.shared.postChatCard(conn: conn, pluginKey: pluginKey, json: json) }
    }
    func playSample(path: String, volume: Float) -> Bool {
        // Validate here (AVAudioFile is thread-safe); play on the MainActor.
        guard (try? AVAudioFile(forReading: URL(fileURLWithPath: path))) != nil else { return false }
        onMain { _ = SoundManager.shared.playSample(path: path, volume: volume) }
        return true
    }
    func keychainGet(service: String, account: String) -> String? {
        KeychainHelper.pluginSecret(service: service, account: account)
    }
    func keychainSet(service: String, account: String, value: String?) -> Bool {
        KeychainHelper.setPluginSecret(service: service, account: account, value: value)
    }
    func verifyCodeSignature(path: String) -> String? { PluginCodeSignature.identity(path: path) }
    func applySetting(key: String, valueJson: String) {
        onMain { HostMirror.shared.apply(key: key, valueJSON: valueJson) }
    }
    func settingsSchemaChanged(pluginKey: String, json: String) {
        onMain { PluginCenter.shared.settingsSchemaChanged(pluginKey: pluginKey, json: json) }
    }
    func shortcutsChanged(pluginKey: String, json: String) {
        onMain { PluginCenter.shared.shortcutsChanged(pluginKey: pluginKey, json: json) }
    }
    func captureRequest(pluginKey: String, stream: UInt64, json: String) {
        onMain { PluginCenter.shared.mediaHandler.captureRequested(pluginKey: pluginKey, stream: stream, requestJSON: json) }
    }
    func captureStop(pluginKey: String, stream: UInt64) {
        onMain { PluginCenter.shared.mediaHandler.captureStopRequested(pluginKey: pluginKey, stream: stream) }
    }
    func setCaptureChip(pluginKey: String, json: String, active: Bool) {
        onMain { PluginCenter.shared.setCaptureChip(pluginKey: pluginKey, json: json, active: active) }
    }
    func surfaceCreated(pluginKey: String, surface: UInt64, conn: Int32, json: String) {
        onMain { PluginCenter.shared.mediaHandler.surfaceCreated(pluginKey: pluginKey, surface: surface, conn: conn, json: json) }
    }
    func surfaceEnded(pluginKey: String, surface: UInt64) {
        onMain { PluginCenter.shared.mediaHandler.surfaceEnded(pluginKey: pluginKey, surface: surface) }
    }
    func pluginActionAttributed(pluginKey: String, conn: Int32, summary: String) {
        onMain { PluginCenter.shared.actionAttributed(pluginKey: pluginKey, conn: conn, summary: summary) }
    }
    func openUrl(url: String) -> Bool {
        guard let target = URL(string: url), let scheme = target.scheme?.lowercased(), ["http", "https", "mailto"].contains(scheme) else { return false }
        onMain { _ = NSWorkspace.shared.open(target) }
        return true
    }
    func chatCommandsChanged() { onMain { PluginCenter.shared.refreshChatCommands() } }
    func requestBind(pluginKey: String, conn: Int32) {
        onMain { PluginCenter.shared.requestBind(pluginKey: pluginKey, conn: conn) }
    }
    func requestPermissions(pluginKey: String, request: UInt64, caps: [String], reason: String) {
        onMain { PluginCenter.shared.requestPermissions(pluginKey: pluginKey, request: request, caps: caps, reason: reason) }
    }
}

// MARK: - Media (implemented by Build-2's capture/video services)

/// Screen/camera/system-audio capture and video surfaces. Build-2 installs
/// its implementation in `PluginCenter.shared.mediaHandler`.
@MainActor
public protocol PluginMediaHandling: AnyObject {
    /// Start capture stream `stream` (`json` per `swimble.capture`); report
    /// through `captureStarted` / `captureEnded` on the manager.
    func captureRequested(pluginKey: String, stream: UInt64, requestJSON: String)
    func captureStopRequested(pluginKey: String, stream: UInt64)
    func surfaceCreated(pluginKey: String, surface: UInt64, conn: Int32, json: String)
    func surfaceEnded(pluginKey: String, surface: UInt64)
}

/// Default until the media services exist: every capture request is refused
/// (`SWIMBLE_UNSUPPORTED`) so plugins are never left waiting.
@MainActor
public final class NoPluginMediaHandler: PluginMediaHandling {
    public static let unsupportedStatus: Int32 = -1
    public init() {}
    public func captureRequested(pluginKey: String, stream: UInt64, requestJSON: String) {
        try? PluginCenter.shared.manager?.captureEnded(pluginKey: pluginKey, stream: stream, status: Self.unsupportedStatus)
    }
    public func captureStopRequested(pluginKey: String, stream: UInt64) {
        try? PluginCenter.shared.manager?.captureEnded(pluginKey: pluginKey, stream: stream, status: 0)
    }
    public func surfaceCreated(pluginKey: String, surface: UInt64, conn: Int32, json: String) {}
    public func surfaceEnded(pluginKey: String, surface: UInt64) {}
}

// MARK: - Code signing

/// `SecStaticCode` identity of a plugin library, for the trust dialog.
enum PluginCodeSignature {
    /// "Developer ID Application: Name (TEAMID)", "Ad-hoc signature" or nil
    /// when the file is unsigned or its signature is invalid.
    static func identity(path: String) -> String? {
        var staticCode: SecStaticCode?
        guard SecStaticCodeCreateWithPath(URL(fileURLWithPath: path) as CFURL, SecCSFlags(), &staticCode) == errSecSuccess,
              let code = staticCode,
              SecStaticCodeCheckValidity(code, SecCSFlags(), nil) == errSecSuccess else { return nil }
        var information: CFDictionary?
        guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &information) == errSecSuccess,
              let dictionary = information else { return nil }
        let info = (dictionary as NSDictionary) as? [String: Any] ?? [:]
        let team = info[kSecCodeInfoTeamIdentifier as String] as? String
        let certificates = info[kSecCodeInfoCertificates as String] as? [SecCertificate] ?? []
        guard let leaf = certificates.first else { return String(localized: "Ad-hoc signature (no identity)") }
        let summary = SecCertificateCopySubjectSummary(leaf) as String? ?? String(localized: "Unknown signer")
        if let team, !summary.contains(team) { return "\(summary) (\(team))" }
        return summary
    }
}

/// Keychain service naming for plugin secrets (`swimble.settings`).
enum PluginKeychain {
    /// Must match `settings.rs` (`"Swimble Plugin <plugin_key>"`).
    static func service(for pluginKey: String) -> String { KeychainHelper.pluginServicePrefix + pluginKey }
}

// MARK: - Models

/// Minimal JSON value for plugin payloads.
public enum PluginJSON: Codable, Hashable, Sendable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([PluginJSON])
    case object([String: PluginJSON])

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() { self = .null }
        else if let value = try? container.decode(Bool.self) { self = .bool(value) }
        else if let value = try? container.decode(Double.self) { self = .number(value) }
        else if let value = try? container.decode(String.self) { self = .string(value) }
        else if let value = try? container.decode([PluginJSON].self) { self = .array(value) }
        else { self = .object(try container.decode([String: PluginJSON].self)) }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null: try container.encodeNil()
        case .bool(let value): try container.encode(value)
        case .number(let value): try container.encode(value)
        case .string(let value): try container.encode(value)
        case .array(let value): try container.encode(value)
        case .object(let value): try container.encode(value)
        }
    }

    public static func parse(_ json: String) -> PluginJSON? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(PluginJSON.self, from: data)
    }

    /// Compact JSON text (keys sorted).
    public var jsonString: String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        guard let data = try? encoder.encode(self), let text = String(data: data, encoding: .utf8) else { return "null" }
        return text
    }

    public var stringValue: String? { if case .string(let v) = self { return v }; return nil }
    public var boolValue: Bool? { if case .bool(let v) = self { return v }; return nil }
    public var doubleValue: Double? { if case .number(let v) = self { return v }; return nil }
    public var intValue: Int? { doubleValue.flatMap { $0.rounded() == $0 && abs($0) < 9e15 ? Int($0) : nil } }
    public var arrayValue: [PluginJSON]? { if case .array(let v) = self { return v }; return nil }
    public var objectValue: [String: PluginJSON]? { if case .object(let v) = self { return v }; return nil }
    public subscript(key: String) -> PluginJSON? { objectValue?[key] }

    /// Human-readable form for labels (choice options, values).
    public var displayText: String {
        switch self {
        case .null: return "—"
        case .bool(let v): return v ? "On" : "Off"
        case .number(let v): return v.rounded() == v && abs(v) < 1e15 ? String(Int(v)) : String(v)
        case .string(let v): return v
        case .array, .object: return jsonString
        }
    }
}

/// A `sui/1` tree's address: plugin key plus slot (`settings`, `hud:3`, `window:main`, ...).
public struct PluginSlotKey: Hashable, Sendable, CustomStringConvertible {
    public let pluginKey: String
    public let slot: String

    public init(pluginKey: String, slot: String) {
        self.pluginKey = pluginKey
        self.slot = slot
    }

    /// Slots that carry a connection id after the colon.
    public static let connectionSlotKinds: Set<String> = ["hud", "inspector", "stage", "toolbar"]

    /// `hud` for `hud:3`, `settings` for `settings`.
    public var slotKind: String { String(slot.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false).first ?? Substring(slot)) }

    /// The connection of a per-connection slot (`hud:3` → 3).
    public var connection: Int32? {
        let parts = slot.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2, Self.connectionSlotKinds.contains(String(parts[0])) else { return nil }
        return Int32(parts[1])
    }

    /// The window id of a `window:<id>` slot.
    public var windowId: String? {
        let parts = slot.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2, parts[0] == "window", !parts[1].isEmpty else { return nil }
        return String(parts[1])
    }

    public static func connectionSlot(_ kind: String, conn: Int32) -> String { "\(kind):\(conn)" }
    public static func windowSlot(_ id: String) -> String { "window:\(id)" }

    public var description: String { "\(pluginKey)/\(slot)" }
}

/// One plugin's tree in a shared slot, parsed once when it arrived.
public struct PluginSlotEntry: Identifiable, Hashable, Sendable {
    public let key: PluginSlotKey
    public let tree: UiTree
    /// `nil` when the JSON is not a valid `sui/1` document.
    public let document: SUIDocument?
    /// Changes whenever this entry's tree does (unique across all trees).
    public let revision: UInt64
    public var id: PluginSlotKey { key }

    public static func == (lhs: PluginSlotEntry, rhs: PluginSlotEntry) -> Bool {
        lhs.key == rhs.key && lhs.revision == rhs.revision
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(key)
        hasher.combine(revision)
    }

    /// Ordered by plugin display name (`names`, falling back to the key).
    static func sorted(_ entries: [PluginSlotEntry], names: [String: String]) -> [PluginSlotEntry] {
        entries.sorted {
            (names[$0.key.pluginKey] ?? $0.key.pluginKey)
                .localizedStandardCompare(names[$1.key.pluginKey] ?? $1.key.pluginKey) == .orderedAscending
        }
    }
}

/// The trees of one slot (`PluginCenter.slotTrees`), observed separately per slot.
@Observable
@MainActor
public final class PluginSlotTrees {
    /// Sorted by plugin display name.
    public internal(set) var entries: [PluginSlotEntry] = []
}

/// Where a plugin flow was started, so its sheet appears in that window.
public enum PluginUIOrigin: Sendable, Hashable {
    case settings
    case mainWindow
}

/// The trust dialog: shown on first enable and whenever the library hash changes.
public struct PluginTrustRequest: Identifiable, Hashable, Sendable {
    public let info: PluginInfo
    public let sha256: String
    public let origin: PluginUIOrigin
    public let enableAfterTrust: Bool
    public var id: String { "\(info.key)#\(sha256)" }
}

public struct PluginPromptButton: Codable, Hashable, Sendable, Identifiable {
    public let id: String
    public let label: String
    /// "default", "cancel", "destructive" (optional).
    public let role: String?
}

public struct PluginPromptField: Codable, Hashable, Sendable, Identifiable {
    public let id: String
    /// "text", "secure" or "toggle".
    public let type: String
    public let label: String?
    public let value: PluginJSON?
}

/// A "‹Plugin› asks" sheet (`swimble.prompts`), answered with `answerPrompt`/`dismissPrompt`.
public struct PluginPrompt: Identifiable, Hashable, Sendable {
    public let pluginKey: String
    public let pluginName: String
    public let request: UInt64
    public let title: String
    public let message: String?
    public let buttons: [PluginPromptButton]
    public let fields: [PluginPromptField]
    public let conn: Int32?
    public var id: String { "\(pluginKey)#\(request)" }

    private struct Payload: Decodable {
        let title: String
        let message: String?
        let buttons: [PluginPromptButton]
        let fields: [PluginPromptField]?
        let conn: Int32?
    }

    public static func parse(pluginKey: String, pluginName: String, request: UInt64, json: String) -> PluginPrompt? {
        guard let data = json.data(using: .utf8), let p = try? JSONDecoder().decode(Payload.self, from: data), !p.buttons.isEmpty else { return nil }
        return PluginPrompt(pluginKey: pluginKey, pluginName: pluginName, request: request, title: p.title, message: p.message,
                            buttons: p.buttons, fields: p.fields ?? [], conn: p.conn)
    }
}

/// "Use ‹plugin› in this window" asked by the plugin itself.
public struct PluginBindRequest: Identifiable, Hashable, Sendable {
    public let pluginKey: String
    public let pluginName: String
    public let conn: Int32
    public var id: String { "\(pluginKey)@\(conn)" }
}

/// A plugin asks for more capabilities (`swimble.permissions`).
public struct PluginPermissionRequest: Identifiable, Hashable, Sendable {
    public let pluginKey: String
    public let pluginName: String
    public let request: UInt64
    public let caps: [String]
    public let reason: String
    public var id: String { "\(pluginKey)#\(request)" }
}

/// Value of the `plugin-window` WindowGroup.
public struct PluginWindowID: Codable, Hashable, Sendable {
    public let pluginKey: String
    public let windowId: String
    public var slot: String { PluginSlotKey.windowSlot(windowId) }
}

/// Weak pin of the server window hosting a docked/PiP stage window.
final class StageHostRef {
    weak var store: MumbleStore?
    init(_ store: MumbleStore) { self.store = store }
}

public struct PluginWindowOptions: Codable, Hashable, Sendable {
    public var title: String?
    public var width: Double?
    public var height: Double?
    public var resizable: Bool?
    public var floating: Bool?
    /// `"window"` (default) or `"stage"` (dockable in the server window).
    public var presentation: String?

    /// A dockable stage window (`"presentation": "stage"`).
    public var isStage: Bool { presentation == "stage" }

    public static func parse(_ json: String) -> PluginWindowOptions {
        guard !json.isEmpty, let data = json.data(using: .utf8), let value = try? JSONDecoder().decode(PluginWindowOptions.self, from: data) else {
            return PluginWindowOptions()
        }
        return value
    }
}

/// How a stage window (`"presentation": "stage"`) is shown; the user picks it
/// and the host remembers it per plugin window id.
public enum PluginStageMode: String, Codable, Hashable, Sendable {
    /// Docked above the chat of the hosting server window.
    case docked
    /// Small floating panel inside the hosting server window.
    case pip
    /// Its own window (the `plugin-window` WindowGroup).
    case window
}

public struct PluginCaptureChip: Identifiable, Hashable, Sendable {
    public let pluginKey: String
    public let pluginName: String
    public let chipId: String
    /// "screen", "camera" or "audio".
    public let kind: String
    public let label: String?
    public var id: String { "\(pluginKey)#\(chipId)" }
}

/// All active capture chips of one plugin, shown as a single HUD chip.
public struct PluginCaptureChipGroup: Identifiable, Hashable, Sendable {
    public let chips: [PluginCaptureChip]
    public var id: String { chip.pluginKey }

    /// The chip that sets the icon: video beats audio.
    public var chip: PluginCaptureChip {
        chips.first { $0.kind != "audio" } ?? chips[0]
    }

    /// "Screen, Computer audio" style list for the tooltip.
    public var summary: String {
        chips.map { chip in
            if let label = chip.label, !label.isEmpty { return label }
            switch chip.kind {
            case "camera": return String(localized: "Camera")
            case "audio": return String(localized: "Audio")
            default: return String(localized: "Screen")
            }
        }.joined(separator: ", ")
    }
}

public struct PluginAttribution: Identifiable, Sendable {
    public let id = UUID()
    public let pluginKey: String
    public let pluginName: String
    public let conn: Int32
    public let summary: String
    public let date: Date
}

/// A declared plugin shortcut action (`swimble.shortcuts`).
public struct PluginShortcutAction: Codable, Hashable, Sendable, Identifiable {
    public let id: String
    public let label: String
    public let hold: Bool?

    public static func parseList(_ json: String) -> [PluginShortcutAction] {
        guard let data = json.data(using: .utf8) else { return [] }
        return (try? JSONDecoder().decode([PluginShortcutAction].self, from: data)) ?? []
    }
}

/// One plugin action as GlobalPTT sees it.
public struct PluginActionRef: Hashable, Sendable {
    public let pluginKey: String
    public let actionId: String
}

public struct PluginSettingsOption: Hashable, Sendable {
    public let value: PluginJSON
    public let label: String
}

public struct PluginSettingsField: Identifiable, Hashable, Sendable {
    public let key: String
    /// "bool", "int", "double", "string", "secret" or "choice".
    public let type: String
    public let label: String
    public let help: String?
    public let defaultValue: PluginJSON?
    public let min: Double?
    public let max: Double?
    public let options: [PluginSettingsOption]
    public var id: String { key }
}

/// Native settings page schema (`{"v":1,"fields":[...]}`).
public struct PluginSettingsSchema: Hashable, Sendable {
    public let fields: [PluginSettingsField]

    public static func parse(_ json: String) -> PluginSettingsSchema? {
        guard let root = PluginJSON.parse(json)?.objectValue, let list = root["fields"]?.arrayValue else { return nil }
        let fields: [PluginSettingsField] = list.compactMap { item in
            guard let f = item.objectValue, let key = f["key"]?.stringValue, let type = f["type"]?.stringValue else { return nil }
            let options: [PluginSettingsOption] = (f["options"]?.arrayValue ?? []).map { option in
                if let o = option.objectValue, let value = o["value"] {
                    return PluginSettingsOption(value: value, label: o["label"]?.stringValue ?? value.displayText)
                }
                return PluginSettingsOption(value: option, label: option.displayText)
            }
            return PluginSettingsField(key: key, type: type, label: f["label"]?.stringValue ?? key,
                                       help: f["help"]?.stringValue ?? f["description"]?.stringValue,
                                       defaultValue: f["default"], min: f["min"]?.doubleValue, max: f["max"]?.doubleValue, options: options)
        }
        return PluginSettingsSchema(fields: fields)
    }
}

/// Composer slash-command matching (`/name args`).
public enum PluginCommandMatcher {
    /// The command a composer line invokes, if any (names match case-insensitively).
    public static func matchingCommand(line: String, commands: [ChatCommand]) -> ChatCommand? {
        // Leading whitespace is skipped, as Rust's `split_command` does.
        let trimmed = line.drop { $0.isWhitespace }
        guard trimmed.hasPrefix("/") else { return nil }
        let name = trimmed.dropFirst().prefix { !$0.isWhitespace }.lowercased()
        guard !name.isEmpty else { return nil }
        return commands.first { $0.name.lowercased() == name }
    }

    /// Commands whose name starts with what the user typed after `/`.
    public static func suggestions(for text: String, commands: [ChatCommand]) -> [ChatCommand] {
        guard text.hasPrefix("/"), !text.contains(where: \.isWhitespace) else { return [] }
        let typed = text.dropFirst().lowercased()
        return commands.filter { typed.isEmpty || $0.name.lowercased().hasPrefix(typed) }.sorted { $0.name < $1.name }
    }
}

/// One-time migration of `ClientPreferences.pluginPaths` into plugin records.
public enum PluginMigration {
    /// Paths to hand to `bootstrap` (empty once migrated), deduplicated, in order.
    public static func legacyPathsForBootstrap(paths: [String], alreadyMigrated: Bool) -> [String] {
        guard !alreadyMigrated else { return [] }
        var seen = Set<String>()
        return paths.compactMap { raw in
            let path = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !path.isEmpty, seen.insert(path).inserted else { return nil }
            return path
        }
    }
}

