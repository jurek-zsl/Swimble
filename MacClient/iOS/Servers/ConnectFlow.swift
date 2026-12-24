import Foundation
import Observation

/// The part of `MumbleStore` the connect flow drives. Tests use a fake.
@MainActor
protocol ConnectingStore: AnyObject {
    var connectionStatus: ConnectionStatus { get }
    var activeBookmark: ServerBookmark? { get }
    var bookmarks: [ServerBookmark] { get }
    var pendingTargetChannelPath: [String]? { get set }
    var isUserInitiatedDisconnect: Bool { get }
    /// The connection dropped and an automatic retry is scheduled or running.
    var isReconnectPending: Bool { get }
    /// What went wrong, when the last attempt failed.
    var connectionFailure: ConnectionFailure? { get }
    /// Why the last connection ended; empty when unknown.
    var lastDisconnectReason: String { get }

    func connect(bookmark: ServerBookmark, trustedFingerprint: String?, isRetry: Bool)
    func disconnect()
    /// Saves a new bookmark; its password goes to the Keychain.
    @discardableResult func addBookmark(_ bookmark: ServerBookmark) -> Bool
    /// Updates a bookmark; its password goes to the Keychain.
    @discardableResult func saveBookmark(_ bookmark: ServerBookmark) -> Bool
    func navigateToChannel(path: [String])
}

extension MumbleStore: ConnectingStore {
    var lastDisconnectReason: String { client.disconnectReason() }
}

/// A request to leave the current server for another one, waiting for the user's answer.
struct PendingSwitch: Identifiable, Equatable {
    let id = UUID()
    /// Name of the server the user is on (or connecting to).
    let currentName: String
    let target: ServerBookmark
    let channelPath: [String]
    /// The target came from a link and is not a saved server yet.
    let savesTarget: Bool

    var message: String { String(localized: "Leave \(currentName) and connect to \(target.name)?") }
}

/// The server turned the connection down for a wrong or missing password.
struct PasswordPrompt: Identifiable, Equatable {
    let id = UUID()
    let bookmark: ServerBookmark
    let reason: String
    /// Only saved servers can keep a password (in the Keychain).
    let canRemember: Bool
}

/// The last connection attempt ended without the user asking.
struct FailedConnection: Equatable {
    let serverName: String
    let message: String
}

/// Decides how a "connect" request plays out on iOS, where there is one
/// server connection at a time: connect at once when idle, ask before leaving
/// a live (or in-progress) session, and never disconnect without that answer.
@Observable
@MainActor
final class ConnectFlow {
    private let store: any ConnectingStore

    var pendingSwitch: PendingSwitch?
    var passwordPrompt: PasswordPrompt?
    private(set) var failure: FailedConnection?

    init(store: any ConnectingStore) {
        self.store = store
    }

    /// The server of the session in progress, if any. A dropped connection that
    /// is waiting for its automatic retry still counts.
    private var sessionBookmark: ServerBookmark? {
        if store.isReconnectPending { return store.activeBookmark }
        switch store.connectionStatus {
        case .connected, .connecting, .reconnecting: return store.activeBookmark
        case .disconnected, .failed: return nil
        }
    }

    /// Whether `bookmark` is the server of the session in progress (connecting,
    /// connected or waiting to reconnect). A failed server is not active.
    func isActive(_ bookmark: ServerBookmark) -> Bool {
        sessionBookmark?.id == bookmark.id
    }

    /// The connection dropped and the store is retrying on its own.
    var isReconnecting: Bool {
        store.activeBookmark != nil && (store.isReconnectPending || store.connectionStatus == .reconnecting)
    }

    // MARK: Requests

    func connect(to bookmark: ServerBookmark) {
        request(bookmark, channelPath: [], savesTarget: false)
    }

    func open(url: URL) {
        guard let link = MumbleURLParser.parse(url: url) else { return }
        let linkUser = link.username.flatMap { $0.isEmpty ? nil : $0 }

        // A link to the server we're on (without naming another user) only moves channels.
        if let current = sessionBookmark,
           current.host.caseInsensitiveCompare(link.host) == .orderedSame, current.port == link.port,
           linkUser == nil || linkUser == current.username {
            go(to: link.channelPath)
            return
        }

        let sameAddress = store.bookmarks.filter {
            $0.host.caseInsensitiveCompare(link.host) == .orderedSame && $0.port == link.port
        }
        if var saved = sameAddress.first(where: { linkUser == nil || $0.username == linkUser }) ?? sameAddress.first {
            if let linkUser { saved.username = linkUser }
            if let password = link.password, !password.isEmpty { saved.password = password }
            request(saved, channelPath: link.channelPath, savesTarget: false)
        } else {
            let fallbackUser = store.bookmarks.first?.username ?? "User"
            request(link.makeBookmark(fallbackUsername: fallbackUser), channelPath: link.channelPath, savesTarget: true)
        }
    }

    func confirmSwitch() {
        guard let pending = pendingSwitch else { return }
        pendingSwitch = nil
        store.disconnect()
        start(pending.target, channelPath: pending.channelPath, savesTarget: pending.savesTarget)
    }

    func cancelSwitch() {
        pendingSwitch = nil
    }

    func disconnect() {
        store.disconnect()
    }

    // MARK: Connection outcome

    /// Called on every connection status change; turns a failure into a
    /// password prompt or a visible error.
    func connectionStatusChanged(_ status: ConnectionStatus) {
        switch status {
        case .connecting, .connected, .reconnecting:
            failure = nil
        case .disconnected, .failed:
            // A scheduled retry isn't a failure (yet); nothing to report.
            guard !store.isUserInitiatedDisconnect, !store.isReconnectPending,
                  let bookmark = store.activeBookmark else {
                failure = nil
                return
            }
            let reason = store.lastDisconnectReason.trimmingCharacters(in: .whitespacesAndNewlines)
            if [.userPassword, .serverPassword].contains(store.connectionFailure?.remedy) {
                failure = nil
                passwordPrompt = PasswordPrompt(
                    bookmark: bookmark, reason: reason,
                    canRemember: store.bookmarks.contains { $0.id == bookmark.id })
            } else {
                failure = FailedConnection(
                    serverName: bookmark.name,
                    message: reason.isEmpty ? store.connectionFailure?.advice ?? String(localized: "The connection was closed.") : reason)
            }
        }
    }

    func submitPassword(_ password: String, remember: Bool) {
        guard let prompt = passwordPrompt else { return }
        passwordPrompt = nil
        var target = prompt.bookmark
        target.password = password
        if remember, prompt.canRemember, !password.isEmpty,
           var saved = store.bookmarks.first(where: { $0.id == target.id }) {
            saved.password = password
            store.saveBookmark(saved)
        }
        // Through the guard: if another session came up meanwhile, ask first.
        request(target, channelPath: store.pendingTargetChannelPath ?? [], savesTarget: false)
    }

    func cancelPasswordPrompt() {
        passwordPrompt = nil
    }

    func dismissFailure() {
        failure = nil
    }

    // MARK: Private

    private func request(_ target: ServerBookmark, channelPath: [String], savesTarget: Bool) {
        if let current = sessionBookmark {
            if Self.isSameServer(current, target) {
                go(to: channelPath)
            } else {
                pendingSwitch = PendingSwitch(
                    currentName: current.name, target: target,
                    channelPath: channelPath, savesTarget: savesTarget)
            }
            return
        }
        start(target, channelPath: channelPath, savesTarget: savesTarget)
    }

    private func start(_ target: ServerBookmark, channelPath: [String], savesTarget: Bool) {
        // A new attempt supersedes any prompt left from the previous one.
        failure = nil
        passwordPrompt = nil
        if savesTarget { store.addBookmark(target) }
        store.pendingTargetChannelPath = channelPath.isEmpty ? nil : channelPath
        store.connect(bookmark: target, trustedFingerprint: nil, isRetry: false)
    }

    /// Moves to a channel on the current server (now, or once the session is up).
    private func go(to channelPath: [String]) {
        guard !channelPath.isEmpty else { return }
        if store.connectionStatus == .connected {
            store.navigateToChannel(path: channelPath)
        } else {
            store.pendingTargetChannelPath = channelPath
        }
    }

    private static func isSameServer(_ a: ServerBookmark, _ b: ServerBookmark) -> Bool {
        a.host.caseInsensitiveCompare(b.host) == .orderedSame && a.port == b.port && a.username == b.username
    }
}
