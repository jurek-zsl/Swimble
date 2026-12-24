import Foundation
import CryptoKit
import Observation
import SwiftUI

private final class WeakStore: @unchecked Sendable {
    weak var value: MumbleStore?
    init(_ value: MumbleStore) { self.value = value }
}

/// Rust retains its callback object. Keep the reference back to the window
/// weak so closing a window releases its engine, decoder state, and timers.
private final class StoreEventHandler: MumbleEventHandler, @unchecked Sendable {
    weak var store: MumbleStore?
    init(_ store: MumbleStore) { self.store = store }
    func onConnectionStatusChanged(status: ConnectionStatus) { store?.onConnectionStatusChanged(status: status) }
    func onServerIdentityChallenge(challenge: ServerIdentityChallenge) { store?.onServerIdentityChallenge(challenge: challenge) }
    func onChannelAclReceived(acl: ChannelAcl) { store?.onChannelAclReceived(acl: acl) }
    func onChannelsUpdated(channels: [ChannelInfo]) { store?.onChannelsUpdated(channels: channels) }
    func onUsersUpdated(users: [UserInfo]) { store?.onUsersUpdated(users: users) }
    func onUserTalkingChanged(sessionId: UInt32, isTalking: Bool, talkingState: TalkingState) { store?.onUserTalkingChanged(sessionId: sessionId, isTalking: isTalking, talkingState: talkingState) }
    func onChatMessage(message: ChatMessage) { store?.onChatMessage(message: message) }
    func onPingUpdated(tcpMs: Float, udpMs: Float, usingUdpTunnel: Bool) { store?.onPingUpdated(tcpMs: tcpMs, udpMs: udpMs, usingUdpTunnel: usingUdpTunnel) }
    func onServerConnectionInfoUpdated(info: ServerConnectionInfo) { store?.onServerConnectionInfoUpdated(info: info) }
    func onRegisteredUsersUpdated(users: [RegisteredUser]) { store?.onRegisteredUsersUpdated(users: users) }
    func onBanListUpdated(bans: [BanEntryInfo]) { store?.onBanListUpdated(bans: bans) }
    func onUserStatsReceived(stats: UserStatsInfo) { store?.onUserStatsReceived(stats: stats) }
    func onConnectionError(kind: ConnectionErrorKind, message: String) { store?.onConnectionError(kind: kind, message: message) }
    func onCommandFailed(command: String, reason: String) { store?.onCommandFailed(command: command, reason: reason) }
    func onUserTextureChanged(sessionId: UInt32) { store?.onUserTextureChanged(sessionId: sessionId) }
    func onUserCommentChanged(sessionId: UInt32) { store?.onUserCommentChanged(sessionId: sessionId) }
    func onChannelDescriptionChanged(channelId: UInt32) { store?.onChannelDescriptionChanged(channelId: channelId) }
    func onLocalTransmissionChanged(transmitting: Bool) { store?.onLocalTransmissionChanged(transmitting: transmitting) }
    func onServerEvent(event: ServerEvent) { store?.onServerEvent(event: event) }
    func onOperationFinished(result: OperationResult) { store?.onOperationFinished(result: result) }
    func onContextActionsUpdated(actions: [ContextActionInfo]) { store?.onContextActionsUpdated(actions: actions) }
    func onUsersResolved(users: [ResolvedUser]) { store?.onUsersResolved(users: users) }
    func onRecordingFinished(result: RecordingResult) { store?.onRecordingFinished(result: result) }
}

/// Identifies the current connection attempt/session. Callbacks capture the value
/// on the Rust callback thread and are discarded on the main actor if a newer
/// connect or disconnect has happened in between (late events from an old server).
final class ConnectionEpoch: @unchecked Sendable {
    private let lock = NSLock()
    private var current: UInt64 = 0
    var value: UInt64 { lock.lock(); defer { lock.unlock() }; return current }
    func bump() { lock.lock(); current &+= 1; lock.unlock() }
}

/// Active modal sheet displayed in the application
public enum ActiveModal: String, Identifiable {
    case serverConnect
    case serverInfo
    case accessTokens
    case registeredUsers
    case banList
    case changeComment
    case audioStatistics
    case audioWizard
    case certificateWizard
    case ttsSettings
    case overlaySettings
    case userStats
    case openMumbleLink

    public var id: String { rawValue }
}


/// Main application state store managing Mumble server networking, channel hierarchies,
/// user speaking states, chat activity, and audio hardware synchronization.
@Observable
@MainActor
public final class MumbleStore: @unchecked Sendable {
    nonisolated private static let storeLock = NSLock()
    nonisolated(unsafe) private static var _activeStores: [WeakStore] = []
    nonisolated public static var activeStores: [MumbleStore] {
        storeLock.lock()
        defer { storeLock.unlock() }
        return _activeStores.compactMap(\.value)
    }
    nonisolated public static var shared: MumbleStore? {
        storeLock.lock()
        defer { storeLock.unlock() }
        return _activeStores.compactMap(\.value).last
    }

    public private(set) var client: MumbleClient!
    public private(set) var audioEngine: (any VoiceAudioEngine)!
    public let recorder = AudioRecorder()

    // Connection & Networking State
    public var connectionStatus: ConnectionStatus = .disconnected {
        didSet { if connectionStatus != oldValue { updateStatusTimers() } }
    }
    public var tcpPingMs: Float = 0.0
    public var udpPingMs: Float = 0.0
    public var usingUdpTunnel: Bool = false
    public var isUserInitiatedDisconnect: Bool = false
    /// An automatic retry is scheduled or running for `activeBookmark` (the connection
    /// dropped and isn't given up). Bookkeeping only; it never schedules anything itself.
    public internal(set) var isReconnectPending: Bool = false
    public var currentUserStats: UserStatsInfo? = nil
    public var serverIdentityChallenge: ServerIdentityChallenge?
    public var channelAcl: ChannelAcl?
    public var aclChannelId: UInt32?
    /// Whether `channelAcl`, `registeredUsers` and `banList` are on their way.
    public internal(set) var aclState = RequestState.idle
    public internal(set) var registeredUsersState = RequestState.idle
    public internal(set) var banListState = RequestState.idle
    /// Names of registered users the server told us, by registration number.
    public internal(set) var resolvedUserNames: [UInt32: String] = [:]
    /// Actions this server added to our menus.
    public internal(set) var contextActions: [ContextActionInfo] = []
    @ObservationIgnored let operations = OperationTracker()
    @ObservationIgnored var requestedPermissions: Set<UInt32> = []

    public func isListening(to id: UInt32) -> Bool { myListeningChannels.contains(id) }
    public func displayName(_ user: UserInfo) -> String { ClientPreferences.shared.displayName(user) }
    // Channel & User Tree
    public var channels: [ChannelInfo] = []
    public var channelTree: [ChannelTreeNode] = []
    public let talking = TalkingUsers()
    var channelUserCounts: [UInt32: Int] = [:]
    public var previouslyLockedChannelIds: Set<UInt32> = []
    public var users: [UserInfo] = [] {
        didSet {
            refreshSelfState()
            for user in users { seenNames[user.sessionId] = user.name }
        }
    }
    public var selectedChannelId: UInt32? = nil
    public var mySessionId: UInt32? = nil {
        didSet { refreshSelfState() }
    }
    /// Our own channel and listened channels, cached from `users`/`mySessionId` and only
    /// written when they change, so views reading them don't depend on every `users` write
    /// (talk state, other users' updates).
    public private(set) var myChannelId: UInt32? = nil
    public private(set) var myListeningChannels: Set<UInt32> = []

    private func refreshSelfState() {
        let me = mySessionId.flatMap { myId in users.first(where: { $0.sessionId == myId }) }
        let channelId = me?.channelId
        if channelId != myChannelId { myChannelId = channelId }
        let listening = Set(me?.listeningChannels ?? [])
        if listening != myListeningChannels { myListeningChannels = listening }
    }
    public var pendingTargetChannelPath: [String]? = nil

    // Avatars, comments and channel descriptions: like Mumble, only fetched for what a
    // view actually shows. Each cache is observed on its own, so content arriving for
    // one row only updates the views reading it.
    public let avatars = BlobCache<UInt32, Data>()
    public let comments = BlobCache<UInt32, String>()
    public let descriptions = BlobCache<UInt32, String>()

    /// The avatar bytes of `user`, or `nil` while they are not here yet (the first
    /// call asks the server for them).
    public func avatarData(for user: UserInfo) -> Data? {
        avatars.value(for: user.sessionId, hash: user.textureHash, fetch: fetchAvatar)
    }

    /// The comment HTML of `user`, or `nil` while it is not here yet (the first call
    /// asks the server for it). `user.commentHash != nil` tells whether there is one.
    public func comment(for user: UserInfo) -> String? {
        comments.value(for: user.sessionId, hash: user.commentHash, fetch: fetchComment)
    }

    /// The description HTML of `channel`, or `nil` while it is not here yet (the first
    /// call asks the server for it). `channel.descriptionHash != nil` tells whether
    /// there is one.
    public func channelDescription(for channel: ChannelInfo) -> String? {
        descriptions.value(for: channel.id, hash: channel.descriptionHash, fetch: fetchDescription)
    }

    /// The description of `channel` if it was already fetched; never asks the server.
    public func cachedDescription(for channel: ChannelInfo) -> String? {
        descriptions.cachedValue(for: channel.id, hash: channel.descriptionHash)
    }

    /// The comment of `user` if it was already fetched; never asks the server.
    public func cachedComment(for user: UserInfo) -> String? {
        comments.cachedValue(for: user.sessionId, hash: user.commentHash)
    }

    var fetchAvatar: BlobCache<UInt32, Data>.Fetch {
        { [weak self] session in
            guard let self, let client = self.client,
                  let hash = self.users.first(where: { $0.sessionId == session })?.textureHash else { return (nil, nil) }
            return (hash, client.userTexture(sessionId: session))
        }
    }

    var fetchComment: BlobCache<UInt32, String>.Fetch {
        { [weak self] session in
            guard let self, let client = self.client,
                  let hash = self.users.first(where: { $0.sessionId == session })?.commentHash else { return (nil, nil) }
            return (hash, client.userComment(sessionId: session))
        }
    }

    var fetchDescription: BlobCache<UInt32, String>.Fetch {
        { [weak self] channelId in
            guard let self, let client = self.client,
                  let hash = self.channels.first(where: { $0.id == channelId })?.descriptionHash else { return (nil, nil) }
            return (hash, client.channelDescription(channelId: channelId))
        }
    }

    // Chat Activity Stream
    public var chatMessages: [ChatMessage] = [] {
        didSet {
            syncChatIds()
            let requested = Self.platform.settings.maxChatBlockCount
            let limit = requested > 0 ? min(requested, 10000) : 10000
            if chatMessages.count > limit { chatMessages.removeFirst(chatMessages.count - limit) }
            syncChatIds()
        }
    }
    /// Stable identity for each `chatMessages` entry (same indices), so list rows
    /// keep their identity when old messages are trimmed from the front.
    @ObservationIgnored private var chatIds: [UInt64] = []
    @ObservationIgnored private var nextChatId: UInt64 = 0
    /// `chatMessages` paired with stable ids, for `ForEach`. Reading it tracks `chatMessages`.
    public var chatEntries: ChatEntries { ChatEntries(ids: chatIds, messages: chatMessages, notices: chatNotices, destinations: chatDestinations) }
    /// What the store itself reported, by chat id. Rows show these; `chatMessages`
    /// holds the same text as a message without a sender.
    @ObservationIgnored private var chatNotices: [UInt64: StoreNotice] = [:]
    /// Where each message went, named when it arrived: session numbers are reused later.
    @ObservationIgnored private var chatDestinations: [UInt64: String] = [:]

    /// Messages are only appended at the end and removed from the front (or edited in
    /// place, which keeps the count), so new messages get fresh ids at the end and
    /// removed ones drop their ids from the front. Idempotent.
    private func syncChatIds() {
        if chatIds.count < chatMessages.count {
            for _ in chatIds.count..<chatMessages.count {
                nextChatId &+= 1
                chatIds.append(nextChatId)
            }
        } else if chatIds.count > chatMessages.count {
            let removed = chatIds.count - chatMessages.count
            for id in chatIds.prefix(removed) { chatNotices[id] = nil; chatDestinations[id] = nil }
            chatIds.removeFirst(removed)
        }
    }
    /// Plugin message cards (`swimble.chat` `post_card`) by the timestamp of
    /// their placeholder line in `chatMessages`.
    public var pluginChatCards: [UInt64: PluginChatCard] = [:]
    @ObservationIgnored var lastPluginLineTimestamp: UInt64 = 0
    /// A message the server refused after it was sent, for the composer to put back.
    public var refusedDraft: String?
    @ObservationIgnored var lastSentDraft: (text: String, date: Date)?
    /// Who the composer writes to; nil follows the selected channel.
    public var composerTarget: MessageDestination?
    /// Goes up when something asks for the message field to be focused.
    public internal(set) var composerFocusRequests = 0
    /// Names of everyone seen in this session.
    @ObservationIgnored var seenNames: [UInt32: String] = [:]
    public var unreadMessageCount = 0
    public var chatVisible = false
    /// The search field above the channels has the focus.
    public var isSearchingChannels = false
    @ObservationIgnored var reconnectAttempt = 0
    /// The connection just ended because the Mac switched networks.
    @ObservationIgnored var networkWasLost = false
    @ObservationIgnored private var lastInstantReconnect = Date.distantPast

    func appendMessage(_ message: ChatMessage) {
        let place = message.fromServer ? nil : destinationText(of: message)
        chatDestinations[nextChatId &+ 1] = place
        chatMessages.append(message)
        guard !message.fromServer, let activeBookmark else { return }
        Self.platform.keepMessage(SavedChatMessage(time: message.timestamp, sender: message.senderName, place: place, isPrivate: message.isPrivate, html: message.htmlBody), of: activeBookmark)
    }

    /// Servers whose earlier messages this window already shows.
    @ObservationIgnored private var serversWithHistory: Set<String> = []

    /// Once for each server in a window: reconnecting must not repeat them.
    func showEarlierMessages(of server: ServerBookmark) {
        guard serversWithHistory.insert("\(server.username)@\(server.host.lowercased()):\(server.port)").inserted else { return }
        let earlier = Self.platform.earlierMessages(of: server)
        guard !earlier.isEmpty else { return }
        for saved in earlier {
            chatDestinations[nextChatId &+ 1] = saved.place
            chatMessages.append(saved.message)
        }
        appendNotice(StoreNotice(.information, String(localized: "Earlier messages end here"), icon: "clock.arrow.circlepath"))
    }

    /// Adds a line of our own to the activity log.
    func appendNotice(_ notice: StoreNotice) {
        chatNotices[nextChatId &+ 1] = notice
        chatMessages.append(ChatMessage(
            senderSession: 0, senderName: "Swimble", channelId: selectedChannelId ?? myChannelId, recipientSession: nil,
            htmlBody: escapedChatHTML(notice.text), timestamp: UInt64(Date().timeIntervalSince1970 * 1000),
            channelIds: [], treeIds: [], recipientSessions: [], isPrivate: false, fromServer: false))
    }

    /// The one place anything is reported: the log, notifications, speech and
    /// sounds, each as the user set it for this kind of event.
    public func post(_ notice: StoreNotice) {
        if !notice.event.isTextMessage, Self.platform.settings.logsToConsole(notice.event) { appendNotice(notice) }
        Self.platform.dispatchEvent(notice, store: self)
    }

    public func logSystemMessage(_ text: String, icon: String = "info.circle.fill") {
        post(StoreNotice(.information, text, icon: icon))
    }

    public func logWarning(_ text: String) {
        post(StoreNotice(.warning, text, icon: "exclamationmark.triangle.fill", tone: .caution))
    }
    // Local Mute & Deafen
    public var isSelfMuted: Bool = false
    public var isSelfDeafened: Bool = false
    /// True while the self-mute exists only because deafening implied it.
    /// Un-deafening then also un-mutes, as in the official Mumble client;
    /// otherwise the user silently stays muted on this and later servers.
    @ObservationIgnored var muteImpliedByDeafen = false

    /// Local settings of people without a certificate, for this connection only.
    public internal(set) var sessionUserSettings: [UInt32: LocalUserSetting] = [:]
    /// Volumes the core was told, so only changes are sent.
    @ObservationIgnored var appliedVolumes: [UInt32: Float] = [:]

    // Saved servers (shared by all windows)
    public var bookmarks: [ServerBookmark] {
        get { BookmarkStore.shared.bookmarks }
        set { BookmarkStore.shared.bookmarks = newValue }
    }
    public var activeBookmark: ServerBookmark? = nil
    public var serverPreferenceKey: String { activeBookmark.map { "[\($0.host.lowercased())]:\($0.port)" } ?? "" }
    public var lastUsedBookmark: ServerBookmark? {
        AppDefaults.standard.string(forKey: "Swimble_LastConnectedBookmarkId").flatMap(UUID.init(uuidString:))
            .flatMap { BookmarkStore.shared.bookmark(id: $0) }
    }

    // Client certificate (shared by all windows)
    public var isIdentityReady: Bool { IdentityStore.shared.isReady }
    public var identityError: String? { IdentityStore.shared.errorMessage }
    public var clientIdentity: ClientIdentity { IdentityStore.shared.identity ?? ClientIdentity(certPem: "", keyPem: "") }
    public var certFingerprint: String {
        let identity = IdentityStore.shared
        return switch identity.state {
        case .ready: identity.fingerprint
        case .loading: String(localized: "Loading certificate…")
        case .failed: String(localized: "No certificate loaded")
        }
    }
    /// The certificate this window's current connection was opened with.
    public internal(set) var sessionFingerprint: String?
    /// The certificate was replaced while connected: the server still knows this
    /// session by the old one until the next connection.
    public var usesReplacedCertificate: Bool {
        guard connectionStatus == .connected, let sessionFingerprint else { return false }
        return sessionFingerprint != IdentityStore.shared.fingerprint
    }
    private var pendingIdentityConnection: UUID?

    // Server Ping Caching
    public var serverPingResults: [String: ServerPingInfo] = [:]
    public var serverPingFailed: [String: Bool] = [:]
    public var isPingingServers: Bool = false
    @ObservationIgnored var backgroundPingTimer: Timer? = nil
    /// Set by `shutdown()`: no status timer is armed again afterwards.
    @ObservationIgnored var isShutDown = false

    // Server Connection Information
    public var connectionInfo: ServerConnectionInfo? = nil

    // Server ACL Access Tokens
    public var accessTokens: [String] = []
    public var legacyUnassignedTokens: [String] = []

    // Server Registered Users & Ban List
    public var registeredUsers: [RegisteredUser] = []
    public var banList: [BanEntryInfo] = []

    // Whisper & Shout
    public var isWhispering: Bool = false
    public var whisperTargetConfig: VoiceTargetConfig? = nil
    /// Everything that currently holds the microphone open in this window.
    @ObservationIgnored var transmission = TransmissionArbiter()
    /// The target chosen with "Whisper to…", used until it is turned off.
    @ObservationIgnored var chosenTarget: UInt8?
    @ObservationIgnored var transmissionActive = false

    nonisolated let connectionEpoch = ConnectionEpoch()
    /// Tells this window's sessions apart from another window's.
    nonisolated let instanceID = UUID()
    /// Rust's local capture-gate edges, forwarded to the audio engine (which
    /// owns `isTransmitting`); not tied to a connection epoch, since local
    /// previews transmit while disconnected.
    nonisolated let transmissionEdges = TransmissionEdgeGate()
    /// Why the last attempt or session ended; cleared by the next attempt.
    public internal(set) var connectionFailure: ConnectionFailure?
    public var lastConnectionError: String? { connectionFailure?.detail }
    @ObservationIgnored var lastCommandFailureLog = Date.distantPast

    // Active Modal Sheet
    public var activeModal: ActiveModal? = nil

    // User Settings & UI Preferences
    public var selectedSettingsTab: SettingsTab = .general
    public var accentColorName: String = AppDefaults.standard.string(forKey: "Swimble_AccentColor") ?? "Cyan" {
        didSet {
            AppDefaults.standard.set(accentColorName, forKey: "Swimble_AccentColor")
            self.accentTint = Self.colorFromName(accentColorName)
        }
    }
    public var accentTint: Color = .cyan

    /// This session's first user and channel lists arrived.
    @ObservationIgnored private var hasJoined = false

    // Idle & reconnect
    @ObservationIgnored var reconnectTimer: Timer?
    @ObservationIgnored public var lastActivityDate: Date = Date()
    @ObservationIgnored var idleTimer: Timer?
    @ObservationIgnored var idleRestore: IdleRestore?

    public func channelName(for channelId: UInt32) -> String {
        if let ch = channels.first(where: { $0.id == channelId }) {
            return ch.name
        }
        if channelId == 0, let bm = activeBookmark {
            return bm.name
        }
        return String(localized: "Root")
    }

    /// Returns the total number of users currently in this channel plus all recursive child subchannels.
    public func totalUsers(in channelId: UInt32) -> Int {
        channelUserCounts[channelId, default: 0]
    }

    /// Runs once per session, as soon as we know which channel we are in.
    func finishJoining() {
        guard !hasJoined, let me = myself, !channels.isEmpty else { return }
        hasJoined = true
        post(StoreNotice(.information, String(localized: "You joined \(channelName(for: me.channelId))."), icon: "arrow.right.circle.fill", tone: .highlight))
        restoreListeners()
        followPendingPath()
    }

    public var myself: UserInfo? {
        mySessionId.flatMap { id in users.first { $0.sessionId == id } }
    }

    public var myChannel: ChannelInfo? {
        guard let chId = myChannelId else { return nil }
        return channels.first(where: { $0.id == chId })
    }

    public var isViewingCurrentChannel: Bool {
        guard let sel = selectedChannelId, let myCh = myChannelId else { return false }
        return sel == myCh
    }

    public static func colorFromName(_ name: String) -> Color {
        switch name {
        case "Cyan": return .cyan
        case "Emerald": return .green
        case "Sapphire": return .blue
        case "Amethyst": return .purple
        case "Amber": return .orange
        case "Ruby": return .red
        default: return .cyan
        }
    }

    /// Only the first window of a launch connects to the last server by itself.
    private static var didAutoConnect = false

    public init() {
        let client = MumbleClient(handler: StoreEventHandler(self))
        self.client = client

        let audioEngine = Self.platform.makeAudioEngine(client: client)
        self.audioEngine = audioEngine
        audioEngine.onStatusMessage = { [weak self] message in
            self?.logWarning(message)
        }
        audioEngine.bindTransmissionEdges(transmissionEdges)
        audioEngine.onTransmissionChanged = { [weak self] transmitting in
            Task { @MainActor [weak self] in
                guard let self = self else { return }
                if transmitting { self.recordUserActivity() }
                if let myId = self.mySessionId { self.talking.set(myId, transmitting ? (self.isWhispering ? .whisper : .talking) : nil) }
            }
        }
        loadAccessTokens()
        pingAllBookmarks()
        startBackgroundPingTimer()
        self.accentTint = Self.colorFromName(self.accentColorName)
        rearmIdleTimer()

        Task { @MainActor [weak self] in
            guard let self = self else { return }
            Self.platform.settings.apply(to: self)
        }

        let connectsAutomatically = !Self.didAutoConnect && Self.platform.settings.autoConnectLastUsedServer
        Self.didAutoConnect = true
        Task { [weak self] in
            await IdentityStore.shared.load()
            guard let self, !self.isShutDown else { return }
            if let error = IdentityStore.shared.errorMessage {
                self.logWarning(String(localized: "Your client certificate couldn't be loaded from the Keychain: \(error)"))
            } else if connectsAutomatically, self.pendingIdentityConnection == nil, self.connectionStatus == .disconnected,
                      !self.isUserInitiatedDisconnect, let last = self.lastUsedBookmark {
                self.connect(bookmark: last)
            }
        }

        Self.storeLock.lock()
        Self._activeStores.removeAll { $0.value == nil }
        Self._activeStores.append(WeakStore(self))
        Self.storeLock.unlock()
    }

    deinit {
        Self.storeLock.lock()
        Self._activeStores.removeAll(where: { $0.value == nil || $0.value === self })
        Self.storeLock.unlock()
    }

    public func performHaptic() {
        guard Self.platform.settings.hapticFeedbackEnabled else { return }
        Self.platform.performHaptic()
    }

    // MARK: - Connecting

    public func connect(bookmark: ServerBookmark, trustedFingerprint: String? = nil, isRetry: Bool = false) {
        guard isIdentityReady else {
            let request = UUID(); pendingIdentityConnection = request
            Task { [weak self] in
                await IdentityStore.shared.load()
                guard let self, self.pendingIdentityConnection == request else { return }
                self.pendingIdentityConnection = nil
                if let error = self.identityError {
                    self.connectionFailure = ConnectionFailure(kind: .identity, detail: error)
                    self.logWarning(String(localized: "Can't connect: your client certificate couldn't be loaded from the Keychain."))
                } else {
                    self.connect(bookmark: bookmark, trustedFingerprint: trustedFingerprint, isRetry: isRetry)
                }
            }
            return
        }
        if !isRetry { reconnectAttempt = 0; isReconnectPending = false }
        serverIdentityChallenge = nil
        networkWasLost = false
        isUserInitiatedDisconnect = false
        reconnectTimer?.invalidate()
        reconnectTimer = nil
        finishRecordingBeforeSessionEnds()
        activeBookmark = bookmark
        showEarlierMessages(of: bookmark)
        connectionStatus = .connecting
        connectionFailure = nil

        // Trigger immediate reachability ping for fresh latency/status info
        Task { [weak self] in
            await self?.pingBookmark(bookmark)
        }

        // Resolve password from Keychain if present
        let password = bookmark.password ?? KeychainHelper.loadServerPassword(bookmarkId: bookmark.id)

        // Synchronize this server's tokens (and only these) before connecting
        syncAccessTokensToClient()

        // New session boundary: drop the previous session's IDs and ignore its late callbacks.
        connectionEpoch.bump()
        resetSessionScopedState()
        client.setPluginConnectionTitle(title: bookmark.name)
        client.configureProxy(proxy: Self.platform.settings.proxyConfiguration)

        let identity = clientIdentity
        sessionFingerprint = IdentityStore.shared.fingerprint
        client.connect(
            host: bookmark.host,
            port: bookmark.port,
            username: bookmark.username,
            password: password,
            clientCertPem: identity.certPem,
            clientKeyPem: identity.keyPem,
            trustedFingerprint: trustedFingerprint ?? KeychainHelper.loadServerFingerprint(host: bookmark.host, port: bookmark.port)
        )
    }

    /// Numeric session/channel IDs only mean something inside one connection, so every
    /// map keyed by them is dropped at a session boundary (a new server reuses the IDs).
    func resetSessionScopedState() {
        avatars.removeAll()
        comments.removeAll()
        descriptions.removeAll()
        requestedPermissions.removeAll()
        sessionUserSettings.removeAll()
        seenNames.removeAll()
        composerTarget = nil
        appliedVolumes.removeAll()
        whisperTargetConfig = nil
        chosenTarget = nil
        transmission.releaseAll()
        applyTransmission()
        channelUserCounts.removeAll()
        hasJoined = false
        currentUserStats = nil
        connectionInfo = nil
        contextActions = []
        resolvedUserNames = [:]
        channelAcl = nil
        aclChannelId = nil
        aclState = .idle
        registeredUsers = []
        registeredUsersState = .idle
        banList = []
        banListState = .idle
        lastSentDraft = nil
        operations.closeAll()
    }

    public func shutdown() {
        isShutDown = true
        backgroundPingTimer?.invalidate(); backgroundPingTimer = nil
        idleTimer?.invalidate(); idleTimer = nil
        endSession(announce: false)
        if Self.platform.pttFocusedStore === self {
            Self.platform.focusPTT(on: MumbleStore.activeStores.first { $0 !== self && $0.connectionStatus == .connected })
        }
    }

    public func disconnect() {
        endSession(announce: true)
    }

    private func endSession(announce: Bool) {
        pendingIdentityConnection = nil
        let serverName = connectionStatus == .connected ? activeBookmark?.name : nil
        isUserInitiatedDisconnect = true
        isReconnectPending = false
        reconnectTimer?.invalidate()
        reconnectTimer = nil
        finishRecordingBeforeSessionEnds()
        endIdleAction()
        let clearComment = Self.platform.settings.clearUserCommentsOnExit && connectionStatus == .connected
        connectionEpoch.bump()
        resetSessionScopedState()
        audioEngine.connectionStatusDidChange(.disconnected, willReconnect: false)
        audioEngine.stop()
        if clearComment { client.clearCommentAndDisconnect() } else { client.disconnect() }
        connectionStatus = .disconnected
        activeBookmark = nil
        sessionFingerprint = nil
        connectionFailure = nil
        syncAccessTokensToClient()
        channels = []
        channelTree = []
        users = []
        talking.update(from: [])
        mySessionId = nil
        selectedChannelId = nil
        pendingTargetChannelPath = nil
        pingAllBookmarks()
        Self.platform.pluginConnectionChanged(store: self)
        if announce, let serverName {
            post(StoreNotice(.disconnected, String(localized: "Disconnected from \(serverName)."), icon: "bolt.slash.fill"))
        }
    }

    // MARK: - Helpers

    public static func computeFingerprint(pem: String) -> String {
        let lines = pem.components(separatedBy: .newlines)
            .filter { !$0.contains("-----") && !$0.isEmpty }
            .joined()
        guard let data = Data(base64Encoded: lines) else {
            let rawData = Data(pem.utf8)
            let hash = Insecure.SHA1.hash(data: rawData)
            return hash.map { String(format: "%02X", $0) }.joined(separator: ":")
        }
        let hash = Insecure.SHA1.hash(data: data)
        return hash.map { String(format: "%02X", $0) }.joined(separator: ":")
    }

    func updateTreeUser(_ user: UserInfo) {
        func update(_ nodes: inout [ChannelTreeNode]) -> Bool {
            for i in nodes.indices {
                if nodes[i].id == user.channelId,
                   let j = nodes[i].users.firstIndex(where: { $0.sessionId == user.sessionId }) {
                    nodes[i].users[j] = user
                    return true
                }
                if update(&nodes[i].children) { return true }
            }
            return false
        }
        _ = update(&channelTree)
    }

    func refreshChannelPermissions() {
        guard connectionStatus == .connected else { return }
        for channel in channels where channel.permissions == nil {
            if requestedPermissions.insert(channel.id).inserted {
                client.requestChannelPermissions(channelId: channel.id)
            }
        }
    }

    func canSpeak(in channelId: UInt32) -> Bool {
        guard let permissions = channels.first(where: { $0.id == channelId })?.permissions else { return true }
        return permissions & ChannelPermission.speak.rawValue != 0
    }

    public func acceptServerIdentity(remember: Bool) {
        guard let challenge = serverIdentityChallenge, let bookmark = activeBookmark,
              challenge.host == bookmark.host, challenge.port == bookmark.port else { return }
        if remember && !KeychainHelper.saveServerFingerprint(host: challenge.host, port: challenge.port, fingerprint: challenge.fingerprint) {
            logWarning(String(localized: "The server's certificate couldn't be saved to the Keychain, so the connection stays blocked."))
            return
        }
        connect(bookmark: bookmark, trustedFingerprint: challenge.fingerprint)
    }

    public func rejectServerIdentity() {
        serverIdentityChallenge = nil
        disconnect()
    }

    public func rebuildTree() {
        self.channelTree = ChannelTreeNode.buildTree(
            channels: self.channels,
            users: self.users,
            userSort: Self.platform.settings.userSort,
            filterHidesEmpty: Self.platform.settings.filterHidesEmptyChannels,
            rules: ChannelFilterPreferences.shared.rules(server: serverPreferenceKey),
            ownChannel: myChannelId
        )
        var counts: [UInt32: Int] = [:]
        func count(_ node: ChannelTreeNode) -> Int {
            let total = node.users.count + node.children.reduce(0) { $0 + count($1) }
            counts[node.id] = total
            return total
        }
        for node in channelTree { _ = count(node) }
        channelUserCounts = counts
    }

    public func rebuildChannelTree() {
        rebuildTree()
    }

    public func filterRule(for channel: UInt32) -> ChannelFilterRule? { ChannelFilterPreferences.shared.rules(server: serverPreferenceKey)[channel] }

    /// Pins or hides a channel for when the list is filtered; nil: neither.
    public func setFilterRule(_ rule: ChannelFilterRule?, for channel: UInt32) {
        ChannelFilterPreferences.shared.set(rule, channel: channel, server: serverPreferenceKey)
        for store in Self.activeStores { store.rebuildTree() }
    }

    // MARK: - Reconnecting

    /// Whether a drop of the connection gets an automatic retry.
    func shouldAutoReconnect(wasConnected: Bool) -> Bool {
        (wasConnected || reconnectAttempt > 0) && client.reconnectAllowed() && serverIdentityChallenge == nil
            && !isUserInitiatedDisconnect && Self.platform.settings.reconnectAutomatically && activeBookmark != nil
    }

    /// The Mac is on a (different) network again, or woke up: don't sit out the
    /// timeout of a dead connection, or the wait before the next try.
    public func networkBecameAvailable() {
        switch connectionStatus {
        case .connected, .connecting: if client.networkChanged() { networkWasLost = true }
        case .disconnected, .failed: if isReconnectPending { scheduleAutoReconnect(atOnce: true) }
        case .reconnecting: break
        }
    }

    public func scheduleAutoReconnect(atOnce: Bool = false) {
        guard !isUserInitiatedDisconnect, let bm = activeBookmark else { isReconnectPending = false; return }
        reconnectTimer?.invalidate()
        guard client.reconnectAllowed() else { isReconnectPending = false; return }
        isReconnectPending = true
        // Servers ban addresses that connect too often, so a flapping network waits.
        let isInstant = atOnce && Date().timeIntervalSince(lastInstantReconnect) > 15
        if isInstant { reconnectAttempt = 0; lastInstantReconnect = Date() }
        reconnectAttempt += 1
        let delay = isInstant ? 0.3 : min(60.0, pow(2.0, Double(min(reconnectAttempt, 6)))) + Double.random(in: 0...1)
        logSystemMessage(isInstant ? String(localized: "The network is back. Reconnecting…")
            : String(localized: "Reconnecting in \(Int(delay)) seconds (attempt \(reconnectAttempt))…"), icon: "arrow.clockwise")
        reconnectTimer = Timer.scheduledTimer(withTimeInterval: delay, repeats: false) { [weak self] _ in
            Task { @MainActor in
                guard let self = self else { return }
                guard !self.isUserInitiatedDisconnect, (self.connectionStatus == .disconnected || self.connectionStatus == .failed) else {
                    self.isReconnectPending = false
                    return
                }
                self.connect(bookmark: bm, isRetry: true)
            }
        }
        // The delay already carries up to 1 s of random jitter.
        reconnectTimer?.tolerance = isInstant ? 0 : 0.5
    }

    public func updateDockBadge() {
        if Self.platform.settings.includeUnreadCountInTaskbar {
            let count = MumbleStore.activeStores.reduce(0) { $0 + $1.unreadMessageCount }
            Self.platform.setUnreadBadge(count > 0 ? count : nil)
        } else {
            Self.platform.setUnreadBadge(nil)
        }
    }
}

extension RegisteredUser: Identifiable {
    public var id: UInt32 { userId }
}

extension BanEntryInfo: Identifiable {
    public var id: String { "\(ip)/\(mask)-\(hash)-\(start)" }
}

/// A chat message with a stable identity (see `MumbleStore.chatEntries`).
public struct ChatEntry: Identifiable {
    public let id: UInt64
    public let message: ChatMessage
    /// Set for lines Swimble wrote itself.
    public var notice: StoreNotice?
    /// Who a message was for, as named when it arrived.
    public var destination: String?
}

/// `chatMessages` paired with their stable ids, without copying either array.
public struct ChatEntries: RandomAccessCollection {
    let ids: [UInt64]
    let messages: [ChatMessage]
    var notices: [UInt64: StoreNotice] = [:]
    var destinations: [UInt64: String] = [:]

    public var startIndex: Int { 0 }
    public var endIndex: Int { messages.count }
    public subscript(position: Int) -> ChatEntry {
        ChatEntry(id: ids[position], message: messages[position], notice: notices[ids[position]], destination: destinations[ids[position]])
    }
}
