import Foundation

/// The menu of the Dock icon: the call, and the servers to connect to.
@MainActor
enum DockMenu {
    static func entries(store: MumbleStore? = GlobalPTT.shared.activeStore, servers: [ServerBookmark] = BookmarkStore.shared.bookmarks) -> [MenuEntry] {
        var list: [MenuEntry] = []
        if let store, store.connectionStatus == .connected {
            list = [
                .title(store.sessionTitle),
                .button(String(localized: "Mute Yourself"), isOn: store.isSelfMuted) { store.toggleSelfMute() },
                .button(String(localized: "Deafen Yourself"), isOn: store.isSelfDeafened) { store.toggleSelfDeaf() },
                .button(String(localized: "Disconnect")) { store.disconnect() },
            ]
        }
        let others = servers.filter { $0.id != store?.activeBookmark?.id || store?.connectionStatus != .connected }
        // Favorites first; the Dock is for the few servers used often.
        let shown = (others.filter(\.isFavorite) + others.filter { !$0.isFavorite }).prefix(8)
        if !shown.isEmpty {
            list.append(.title(String(localized: "Connect")))
            list += shown.map { server in .button(server.name) { SessionWindows.connect(to: server) } }
        }
        return list
    }
}
