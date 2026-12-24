import Foundation
import AppKit

/// Central coordinator for handling incoming `mumble://` URL requests.
/// Manages window tab routing, server connections, and channel navigation.
@MainActor
public final class MumbleURLHandler: ObservableObject {
    public static let shared = MumbleURLHandler()

    public private(set) var pendingLink: MumbleLinkInfo? = nil
    private var lastHandledURLString: String? = nil
    private var lastHandledTime: Date = .distantPast

    private init() {}

    /// Handles an incoming `mumble://` URL string.
    public func handle(string: String) {
        guard let linkInfo = MumbleURLParser.parse(string: string) else {
            report(string)
            return
        }
        dispatchLink(linkInfo)
    }

    /// Handles an incoming `mumble://` `URL`.
    public func handle(url: URL) {
        guard let linkInfo = MumbleURLParser.parse(url: url) else {
            report(url.absoluteString)
            return
        }
        dispatchLink(linkInfo)
    }

    /// Never echoes the link itself: it may hold a password.
    private func report(_ link: String) {
        NSLog("Ignored a link that isn't a valid mumble:// address (%d characters)", link.count)
        SessionWindows.openStores.first?.logWarning(String(localized: "That link isn't a valid Mumble address."))
    }

    private func dispatchLink(_ linkInfo: MumbleLinkInfo) {
        let now = Date()
        let urlStr = linkInfo.originalURL.absoluteString
        if urlStr == lastHandledURLString && now.timeIntervalSince(lastHandledTime) < 1.0 {
            // Deduplicate rapid successive events
            return
        }
        lastHandledURLString = urlStr
        lastHandledTime = now

        // Bring application to the front
        NSApp.activate(ignoringOtherApps: true)

        // The active window first, so a link opens where the user is looking.
        let activeStores = SessionWindows.openStores

        // 1. Check if an active store is already connected to this server
        if let connectedStore = activeStores.first(where: {
            $0.connectionStatus == .connected &&
            $0.activeBookmark?.host.caseInsensitiveCompare(linkInfo.host) == .orderedSame &&
            $0.activeBookmark?.port == linkInfo.port
        }) {
            SessionWindows.bringForward(connectedStore)
            connectedStore.handleMumbleLink(linkInfo)
            return
        }

        // 2. Check if there is an active store that is currently disconnected
        if let disconnectedStore = activeStores.first(where: { $0.connectionStatus == .disconnected || $0.connectionStatus == .failed }) {
            SessionWindows.bringForward(disconnectedStore)
            disconnectedStore.activeModal = nil
            disconnectedStore.handleMumbleLink(linkInfo)
            return
        }

        // 3. No window yet (the link started the app): the first one takes it.
        if activeStores.isEmpty {
            self.pendingLink = linkInfo
            SessionWindows.openNew?()
            return
        }

        // 4. All existing stores are connected to OTHER servers:
        // Queue the link and open a new server tab
        self.pendingLink = linkInfo
        SessionWindows.newTab()
    }

    /// Consumes and clears any pending cold-start or new-tab link.
    public func consumePendingLink() -> MumbleLinkInfo? {
        let link = self.pendingLink
        self.pendingLink = nil
        return link
    }
}
