import SwiftUI
import AppKit

/// Which AppKit window shows which server session.
@MainActor
enum SessionWindows {
    private static let windows = NSMapTable<MumbleStore, NSWindow>.weakToWeakObjects()
    /// Opens a new server window; set by a view, since only views can open scenes.
    static var openNew: (() -> Void)?

    static func window(of store: MumbleStore) -> NSWindow? { windows.object(forKey: store) }
    fileprivate static func set(_ window: NSWindow?, for store: MumbleStore) { windows.setObject(window, forKey: store) }

    /// Sessions that have an open window, front to back.
    static var openStores: [MumbleStore] {
        MumbleStore.activeStores.filter { !$0.isShutDown && window(of: $0) != nil }
            .sorted { (window(of: $0)?.orderedIndex ?? .max) < (window(of: $1)?.orderedIndex ?? .max) }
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

        override func viewDidMoveToWindow() {
            removeObservers()
            guard let window, let store else { return }
            SessionWindows.set(window, for: store)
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
