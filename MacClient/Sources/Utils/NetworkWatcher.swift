import AppKit
import Network

/// Tells every session when the Mac changes networks or wakes up, so a call
/// comes back at once.
@MainActor
final class NetworkWatcher {
    static let shared = NetworkWatcher()
    private let monitor = NWPathMonitor()
    private var lastPath: NWPath?

    private init() {}

    func start() {
        monitor.pathUpdateHandler = { path in
            MainActor.assumeIsolated { NetworkWatcher.shared.changed(to: path) }
        }
        monitor.start(queue: .main)
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { NetworkWatcher.shared.announceIfOnline() }
        }
    }

    private func changed(to path: NWPath) {
        let isFirst = lastPath == nil, isNew = path != lastPath
        lastPath = path
        if !isFirst, isNew { announceIfOnline() }
    }

    private func announceIfOnline() {
        guard lastPath?.status == .satisfied else { return }
        for store in MumbleStore.activeStores { store.networkBecameAvailable() }
    }
}
