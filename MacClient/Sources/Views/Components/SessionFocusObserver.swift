import SwiftUI
import AppKit

/// Which AppKit window shows which server session.
@MainActor
enum SessionWindows {
    private static let windows = NSMapTable<MumbleStore, NSWindow>.weakToWeakObjects()
    /// Opens a new server window; set by a view, since only views can open scenes.
    static var openNew: (() -> Void)?
    static var openSettings: (() -> Void)?

    /// Sizes of the window with and without the chat. Each keeps its own.
    static let fullSize = CGSize(width: 820, height: 540), minimalSize = CGSize(width: 340, height: 360)

    /// Fits the session's window to the minimal or the full layout.
    static func adapt(_ store: MumbleStore, resizing: Bool) {
        guard let window = window(of: store) else { return }
        let settings = SettingsState.shared, isMinimal = settings.usesMinimalWindow
        window.level = isMinimal && settings.keepsMinimalWindowInFront ? .floating : .normal
        guard resizing, !window.styleMask.contains(.fullScreen) else { return }
        let key = { (minimal: Bool) in minimal ? "Swimble_MinimalWindowSize" : "Swimble_FullWindowSize" }
        AppDefaults.standard.set(NSStringFromSize(window.frame.size), forKey: key(!isMinimal))
        let saved = AppDefaults.standard.string(forKey: key(isMinimal)).map(NSSizeFromString)
        let size = saved ?? (isMinimal ? CGSize(width: 360, height: 560) : CGSize(width: 1100, height: 720))
        // The title bar stays where it is.
        let frame = CGRect(x: window.frame.minX, y: window.frame.maxY - size.height, width: size.width, height: size.height)
        window.setFrame(window.constrainFrameRect(frame, to: window.screen), display: true)
    }

    static func window(of store: MumbleStore) -> NSWindow? { windows.object(forKey: store) }
    fileprivate static func set(_ window: NSWindow?, for store: MumbleStore) { windows.setObject(window, forKey: store) }

    /// Sessions that have an open window, front to back.
    static var openStores: [MumbleStore] {
        MumbleStore.activeStores.filter { !$0.isShutDown && window(of: $0) != nil }
            .sorted { (window(of: $0)?.orderedIndex ?? .max) < (window(of: $1)?.orderedIndex ?? .max) }
    }

    /// Whether closing the session's window asks first: that ends the connection, like quitting.
    static func asksBeforeClosing(_ store: MumbleStore) -> Bool {
        SettingsState.shared.displayQuitConfirmation && store.connectionStatus == .connected
    }

    /// Brings the session's window or tab to the front.
    static func bringForward(_ store: MumbleStore) {
        NSApp.activate()
        guard let window = window(of: store) else { return }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
    }

    /// Opens a dialog in the session's window, wherever the command came from.
    static func present(_ modal: ActiveModal, in store: MumbleStore) {
        bringForward(store)
        store.activeModal = modal
    }

    /// A server that the next new window connects to.
    private static var pendingServer: ServerBookmark?
    static func takePendingServer() -> ServerBookmark? {
        defer { pendingServer = nil }
        return pendingServer
    }

    /// Connects to a saved server: in the window that already shows it, a free one, or a new tab.
    static func connect(to server: ServerBookmark) {
        let stores = openStores
        func isBusy(_ store: MumbleStore) -> Bool { ![.disconnected, .failed].contains(store.connectionStatus) || store.isReconnectPending }
        if let store = stores.first(where: { $0.activeBookmark?.id == server.id && isBusy($0) }) {
            bringForward(store)
        } else if let store = stores.first(where: { !isBusy($0) }) {
            bringForward(store)
            store.activeModal = nil
            store.connect(bookmark: server)
        } else {
            pendingServer = server
            if stores.isEmpty { openNew?() } else { newTab() }
        }
    }

    static func newTab() {
        NSApp.activate()
        if let window = NSApp.keyWindow ?? openStores.first.flatMap(window(of:)), window.tabbingMode != .disallowed, openStores.contains(where: { self.window(of: $0) === window }) {
            window.newWindowForTab(nil)
        } else {
            openNew?()
        }
    }
}

/// Ties a session to its window: the last key window decides what shortcuts,
/// menus and the overlay control, and only closing the window ends the session.
/// Hiding, minimizing or switching tabs doesn't.
struct SessionFocusObserver: NSViewRepresentable {
    let store: MumbleStore
    func makeNSView(context: Context) -> FocusView { let view = FocusView(); view.store = store; return view }
    func updateNSView(_ view: FocusView, context: Context) { view.store = store }

    final class FocusView: NSView {
        var store: MumbleStore?
        private var observers: [NSObjectProtocol] = []
        private var closeQuestion: CloseQuestion?

        override func viewDidMoveToWindow() {
            removeObservers()
            closeQuestion?.remove()
            closeQuestion = nil
            guard let window, let store else { return }
            closeQuestion = CloseQuestion(for: window) { [weak self] in self?.store }
            SessionWindows.set(window, for: store)
            SessionWindows.adapt(store, resizing: false)
            if window.isKeyWindow || GlobalPTT.shared.activeStore == nil { GlobalPTT.shared.focus(store: store) }
            observe(NSWindow.didBecomeKeyNotification, of: window) { store in
                GlobalPTT.shared.focus(store: store)
                store.markChatRead()
            }
            observe(NSWindow.willCloseNotification, of: window) { store in
                PluginCenter.shared.serverWindowWillClose(store)
                store.shutdown()
                if GlobalPTT.shared.activeStore === store { GlobalPTT.shared.focus(store: SessionWindows.openStores.first) }
            }
        }

        private func observe(_ name: Notification.Name, of window: NSWindow, _ action: @escaping @MainActor (MumbleStore) -> Void) {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { if let store = self?.store { action(store) } }
            })
        }

        private func removeObservers() {
            observers.forEach(NotificationCenter.default.removeObserver)
            observers = []
        }

        isolated deinit { removeObservers() }
    }
}

/// Asks before a connected window closes. It stands in front of SwiftUI's own
/// window delegate and passes everything else on. SwiftUI's
/// `dismissalConfirmationDialog` would also take over when quitting, where it asks
/// once per window instead of "Quit Swimble?".
@MainActor
private final class CloseQuestion: NSObject, NSWindowDelegate {
    private weak var window: NSWindow?
    // Read by `responds(to:)`; AppKit calls a window's delegate on the main thread.
    nonisolated(unsafe) private weak var original: (any NSWindowDelegate)?
    private let store: () -> MumbleStore?

    init(for window: NSWindow, store: @escaping () -> MumbleStore?) {
        self.window = window
        self.store = store
        original = window.delegate
        super.init()
        window.delegate = self
    }

    func remove() {
        if let window, window.delegate === self { window.delegate = original }
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard let store = store(), SessionWindows.asksBeforeClosing(store) else { return original?.windowShouldClose?(sender) ?? true }
        let alert = NSAlert()
        alert.messageText = String(localized: "Disconnect from \(store.sessionTitle)?")
        alert.informativeText = String(localized: "Closing this window ends the connection.")
        alert.alertStyle = .warning
        alert.addButton(withTitle: String(localized: "Disconnect"))
        alert.addButton(withTitle: String(localized: "Cancel"))
        alert.beginSheetModal(for: sender) { if $0 == .alertFirstButtonReturn { sender.close() } }
        return false
    }

    nonisolated override func responds(to selector: Selector!) -> Bool {
        super.responds(to: selector) || original?.responds(to: selector) == true
    }

    nonisolated override func forwardingTarget(for selector: Selector!) -> Any? {
        original?.responds(to: selector) == true ? original : super.forwardingTarget(for: selector)
    }
}
