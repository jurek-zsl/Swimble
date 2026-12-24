import XCTest
@testable import SwimbleMobile

/// Records what `ConnectFlow` asks the store to do, in order.
@MainActor
private final class FakeConnectingStore: ConnectingStore {
    var connectionStatus: ConnectionStatus = .disconnected
    var activeBookmark: ServerBookmark?
    var bookmarks: [ServerBookmark] = []
    var pendingTargetChannelPath: [String]?
    var isUserInitiatedDisconnect = false
    var isReconnectPending = false
    var lastDisconnectReason = ""
    var connectionFailure: ConnectionFailure?

    var calls: [String] = []
    var connectedBookmarks: [ServerBookmark] = []
    var savedBookmarks: [ServerBookmark] = []
    var navigatedPaths: [[String]] = []

    func connect(bookmark: ServerBookmark, trustedFingerprint: String?, isRetry: Bool) {
        calls.append("connect \(bookmark.host):\(bookmark.port) as \(bookmark.username)")
        connectedBookmarks.append(bookmark)
        activeBookmark = bookmark
        isUserInitiatedDisconnect = false
        if !isRetry { isReconnectPending = false }
        connectionStatus = .connecting
    }

    func disconnect() {
        calls.append("disconnect")
        isUserInitiatedDisconnect = true
        isReconnectPending = false
        connectionStatus = .disconnected
        activeBookmark = nil
        pendingTargetChannelPath = nil
    }

    func addBookmark(_ bookmark: ServerBookmark) -> Bool {
        calls.append("add \(bookmark.host):\(bookmark.port)")
        var stored = bookmark
        stored.password = nil
        bookmarks.append(stored)
        return true
    }

    func saveBookmark(_ bookmark: ServerBookmark) -> Bool {
        calls.append("save \(bookmark.host):\(bookmark.port)")
        savedBookmarks.append(bookmark)
        return true
    }

    func navigateToChannel(path: [String]) {
        calls.append("navigate \(path.joined(separator: "/"))")
        navigatedPaths.append(path)
    }

    /// Puts the fake into a live session with `bookmark`.
    func simulateConnected(to bookmark: ServerBookmark) {
        activeBookmark = bookmark
        connectionStatus = .connected
        isUserInitiatedDisconnect = false
        calls.removeAll()
    }

    /// The connection to `bookmark` dropped and an automatic retry is scheduled.
    func simulateReconnectWait(for bookmark: ServerBookmark) {
        activeBookmark = bookmark
        connectionStatus = .failed
        isUserInitiatedDisconnect = false
        isReconnectPending = true
        lastDisconnectReason = "Connection closed: reset by peer"
        calls.removeAll()
    }
}

@MainActor
final class ConnectFlowTests: XCTestCase {
    private let home = ServerBookmark(name: "Home", host: "127.0.0.1", port: 64738, username: "Jurek")
    private let work = ServerBookmark(name: "Work", host: "voice.example.com", port: 64738, username: "Jurek")

    func testConnectWhenIdleConnectsImmediately() {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)

        flow.connect(to: home)

        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, ["connect 127.0.0.1:64738 as Jurek"])
        XCTAssertEqual(store.connectedBookmarks.first?.id, home.id)
    }

    func testOpeningLinkWhileConnectedRequiresConfirmation() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)
        let link = try XCTUnwrap(URL(string: "mumble://alice@other.example.org:1234/"))

        // Opening the link only asks; nothing is disconnected, connected or saved yet.
        flow.open(url: link)
        let pending = try XCTUnwrap(flow.pendingSwitch)
        XCTAssertEqual(pending.currentName, "Home")
        XCTAssertEqual(pending.target.host, "other.example.org")
        XCTAssertEqual(pending.message, "Leave Home and connect to other.example.org:1234?")
        XCTAssertEqual(store.calls, [])

        // Cancelling leaves the original session untouched.
        flow.cancelSwitch()
        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])
        XCTAssertEqual(store.connectionStatus, .connected)
        XCTAssertEqual(store.activeBookmark?.id, home.id)
        XCTAssertEqual(store.bookmarks.map(\.id), [home.id])

        // Asking again and confirming disconnects first, then connects to the link.
        flow.open(url: link)
        XCTAssertNotNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])
        flow.confirmSwitch()
        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls.first, "disconnect")
        XCTAssertEqual(store.calls.last, "connect other.example.org:1234 as alice")
        let target = try XCTUnwrap(store.connectedBookmarks.last)
        XCTAssertEqual(target.host, "other.example.org")
        XCTAssertEqual(target.port, 1234)
        XCTAssertEqual(target.username, "alice")
    }

    func testChoosingAnotherServerWhileConnectedRequiresConfirmation() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home, work]
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.connect(to: work)
        XCTAssertEqual(try XCTUnwrap(flow.pendingSwitch).message, "Leave Home and connect to Work?")
        XCTAssertEqual(store.calls, [])

        flow.confirmSwitch()
        XCTAssertEqual(store.calls, ["disconnect", "connect voice.example.com:64738 as Jurek"])
    }

    func testConnectingWhileAnotherConnectionIsInProgressRequiresConfirmation() {
        let store = FakeConnectingStore()
        store.bookmarks = [home, work]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)
        XCTAssertEqual(store.connectionStatus, .connecting)
        store.calls.removeAll()

        flow.connect(to: work)

        XCTAssertNotNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])
    }

    func testChoosingTheCurrentServerDoesNothing() {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.connect(to: home)

        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])
    }

    func testOpeningLinkToTheCurrentServerNavigatesWithoutDisconnecting() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://127.0.0.1:64738/Lobby/Games")))

        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, ["navigate Lobby/Games"])
        XCTAssertEqual(store.connectionStatus, .connected)
    }

    func testOpeningLinkToTheCurrentServerAsAnotherUserRequiresConfirmation() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://guest@127.0.0.1:64738/")))

        XCTAssertNotNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])
    }

    func testOpeningLinkWhenIdleSavesTheServerAndConnects() throws {
        let store = FakeConnectingStore()
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://bob@new.example.net/Lobby?title=New%20Place")))

        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, ["add new.example.net:64738", "connect new.example.net:64738 as bob"])
        XCTAssertEqual(store.bookmarks.first?.name, "New Place")
        XCTAssertEqual(store.pendingTargetChannelPath, ["Lobby"])
    }

    func testOpeningLinkToASavedServerReusesTheBookmark() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [work]
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://voice.example.com/")))

        XCTAssertEqual(store.calls, ["connect voice.example.com:64738 as Jurek"])
        XCTAssertEqual(store.connectedBookmarks.first?.id, work.id)
    }

    func testConfirmedSwitchCarriesTheLinkChannelPath() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://other.example.org/Team/Room")))
        flow.confirmSwitch()

        // Set after the disconnect (which clears it) so the new session can use it.
        XCTAssertEqual(store.pendingTargetChannelPath, ["Team", "Room"])
    }

    func testInvalidLinkIsIgnored() throws {
        let store = FakeConnectingStore()
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "https://example.com/")))
        flow.open(url: try XCTUnwrap(URL(string: "mumble:///no-host")))

        XCTAssertNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])
    }

    func testConfirmAndCancelWithoutPendingSwitchDoNothing() {
        let store = FakeConnectingStore()
        store.simulateConnected(to: home)
        let flow = ConnectFlow(store: store)

        flow.confirmSwitch()
        flow.cancelSwitch()

        XCTAssertEqual(store.calls, [])
        XCTAssertEqual(store.connectionStatus, .connected)
    }

    // MARK: Reconnect wait

    func testOpeningLinkDuringReconnectWaitRequiresConfirmation() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateReconnectWait(for: home)
        let flow = ConnectFlow(store: store)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://other.example.org/")))
        XCTAssertEqual(try XCTUnwrap(flow.pendingSwitch).message, "Leave Home and connect to other.example.org?")
        XCTAssertEqual(store.calls, [], "The scheduled retry must survive until the user answers")
        XCTAssertTrue(store.isReconnectPending)

        flow.confirmSwitch()
        XCTAssertEqual(store.calls.first, "disconnect", "Leaving cancels the pending retry")
        XCTAssertEqual(store.calls.last, "connect other.example.org:64738 as Jurek")
        XCTAssertFalse(store.isReconnectPending)
    }

    func testChoosingAnotherServerDuringReconnectWaitRequiresConfirmation() {
        let store = FakeConnectingStore()
        store.bookmarks = [home, work]
        store.simulateReconnectWait(for: home)
        let flow = ConnectFlow(store: store)

        flow.connect(to: work)
        XCTAssertNotNil(flow.pendingSwitch)
        XCTAssertEqual(store.calls, [])

        flow.cancelSwitch()
        XCTAssertEqual(store.calls, [])
        XCTAssertTrue(store.isReconnectPending)
    }

    func testNoFailureIsShownWhileAReconnectIsPending() {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateReconnectWait(for: home)
        let flow = ConnectFlow(store: store)

        flow.connectionStatusChanged(.failed)

        XCTAssertNil(flow.failure)
        XCTAssertNil(flow.passwordPrompt)
        XCTAssertTrue(flow.isReconnecting)
    }

    // MARK: Active row

    func testOnlyALiveOrPendingSessionMarksTheServerActive() {
        let store = FakeConnectingStore()
        store.bookmarks = [home, work]
        let flow = ConnectFlow(store: store)
        XCTAssertFalse(flow.isActive(home))

        store.activeBookmark = home
        for status: ConnectionStatus in [.connecting, .connected, .reconnecting] {
            store.connectionStatus = status
            XCTAssertTrue(flow.isActive(home), "\(status)")
            XCTAssertFalse(flow.isActive(work), "\(status)")
        }

        // After a failure the store keeps activeBookmark; the row must stay tappable.
        for status: ConnectionStatus in [.failed, .disconnected] {
            store.connectionStatus = status
            XCTAssertFalse(flow.isActive(home), "\(status)")
        }

        store.isReconnectPending = true
        XCTAssertTrue(flow.isActive(home), "A scheduled retry is still a session")
    }

    func testAFailedServerCanBeRetriedAfterDismissingTheFailure() {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)
        store.connectionStatus = .failed
        store.lastDisconnectReason = "Server is full."
        flow.connectionStatusChanged(.failed)
        flow.dismissFailure()
        store.calls.removeAll()

        XCTAssertFalse(flow.isActive(home))
        flow.connect(to: home)
        XCTAssertEqual(store.calls, ["connect 127.0.0.1:64738 as Jurek"])
    }

    // MARK: Failures and passwords

    func testWrongPasswordRejectionAsksForAPassword() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)

        store.connectionStatus = .failed
        store.connectionFailure = ConnectionFailure(kind: .rejected, detail: "Falsches Passwort", remedy: .serverPassword)
        flow.connectionStatusChanged(.failed)

        let prompt = try XCTUnwrap(flow.passwordPrompt)
        XCTAssertEqual(prompt.bookmark.id, home.id)
        XCTAssertTrue(prompt.canRemember)
        XCTAssertNil(flow.failure)
    }

    func testSubmittingARememberedPasswordSavesItThroughTheStoreAndReconnects() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)
        store.connectionStatus = .failed
        store.connectionFailure = ConnectionFailure(kind: .rejected, detail: "Falsches Passwort", remedy: .userPassword)
        flow.connectionStatusChanged(.failed)
        store.calls.removeAll()

        flow.submitPassword("hunter2", remember: true)

        XCTAssertNil(flow.passwordPrompt)
        XCTAssertEqual(store.calls, ["save 127.0.0.1:64738", "connect 127.0.0.1:64738 as Jurek"])
        XCTAssertEqual(store.savedBookmarks.last?.password, "hunter2")
        XCTAssertEqual(store.connectedBookmarks.last?.password, "hunter2")
    }

    func testSubmittingAPasswordWithoutRememberingDoesNotSaveIt() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)
        store.connectionStatus = .failed
        store.connectionFailure = ConnectionFailure(kind: .rejected, detail: "Falsches Passwort", remedy: .serverPassword)
        flow.connectionStatusChanged(.failed)
        store.calls.removeAll()

        flow.submitPassword("once", remember: false)

        XCTAssertEqual(store.calls, ["connect 127.0.0.1:64738 as Jurek"])
        XCTAssertTrue(store.savedBookmarks.isEmpty)
        XCTAssertEqual(store.connectedBookmarks.last?.password, "once")
    }

    func testOtherFailuresAreReportedAndClearedByTheNextAttempt() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)

        store.connectionStatus = .failed
        store.lastDisconnectReason = "Server is full."
        flow.connectionStatusChanged(.failed)
        let failure = try XCTUnwrap(flow.failure)
        XCTAssertEqual(failure.serverName, "Home")
        XCTAssertEqual(failure.message, "Server is full.")
        XCTAssertNil(flow.passwordPrompt)

        flow.connect(to: home)
        flow.connectionStatusChanged(.connecting)
        XCTAssertNil(flow.failure)
    }

    func testOpeningALinkWhileThePasswordPromptIsUpDismissesIt() throws {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)
        store.connectionStatus = .failed
        store.connectionFailure = ConnectionFailure(kind: .rejected, detail: "Falsches Passwort", remedy: .serverPassword)
        flow.connectionStatusChanged(.failed)
        XCTAssertNotNil(flow.passwordPrompt)

        flow.open(url: try XCTUnwrap(URL(string: "mumble://other.example.org/")))
        XCTAssertNil(flow.passwordPrompt)
        XCTAssertEqual(store.activeBookmark?.host, "other.example.org")
        store.calls.removeAll()

        // A late submit from the old sheet must not replace the new session.
        flow.submitPassword("stale", remember: true)
        XCTAssertEqual(store.calls, [])
        XCTAssertEqual(store.activeBookmark?.host, "other.example.org")
    }

    func testSubmittingAPasswordWhileAnotherSessionIsUpAsksFirst() {
        let store = FakeConnectingStore()
        store.bookmarks = [home, work]
        let flow = ConnectFlow(store: store)
        flow.connect(to: home)
        store.connectionStatus = .failed
        store.connectionFailure = ConnectionFailure(kind: .rejected, detail: "Falsches Passwort", remedy: .userPassword)
        flow.connectionStatusChanged(.failed)
        // Something else (e.g. auto-connect) brought up another session meanwhile.
        store.simulateConnected(to: work)

        flow.submitPassword("pw", remember: false)

        XCTAssertEqual(store.calls, [])
        XCTAssertEqual(flow.pendingSwitch?.target.id, home.id)
        XCTAssertEqual(flow.pendingSwitch?.target.password, "pw")
    }

    func testUserInitiatedDisconnectIsNotAFailure() {
        let store = FakeConnectingStore()
        store.bookmarks = [home]
        store.simulateConnected(to: home)
        store.lastDisconnectReason = "Stale reason"
        let flow = ConnectFlow(store: store)

        flow.disconnect()
        flow.connectionStatusChanged(.disconnected)

        XCTAssertEqual(store.calls, ["disconnect"])
        XCTAssertNil(flow.failure)
        XCTAssertNil(flow.passwordPrompt)
    }
}

@MainActor
final class ServerDraftTests: XCTestCase {
    func testNewDraftDefaults() {
        let draft = ServerDraft()
        XCTAssertEqual(draft.port, "64738")
        XCTAssertFalse(draft.isValid)
    }

    func testValidDraftBuildsATrimmedBookmark() throws {
        var draft = ServerDraft()
        draft.host = "  127.0.0.1 "
        draft.port = "64738"
        draft.username = " Jurek "
        draft.password = "secret"
        XCTAssertTrue(draft.isValid)

        let bookmark = try XCTUnwrap(draft.makeBookmark())
        XCTAssertEqual(bookmark.host, "127.0.0.1")
        XCTAssertEqual(bookmark.username, "Jurek")
        XCTAssertEqual(bookmark.name, "127.0.0.1", "An empty name falls back to the host")
        XCTAssertEqual(bookmark.port, 64738)
        XCTAssertEqual(bookmark.password, "secret")
    }

    func testInvalidPortOrMissingFieldsAreRejected() {
        var draft = ServerDraft()
        draft.host = "example.com"
        draft.username = "me"
        draft.port = "0"
        XCTAssertFalse(draft.isValid)
        draft.port = "70000"
        XCTAssertFalse(draft.isValid)
        draft.port = "abc"
        XCTAssertFalse(draft.isValid)
        draft.port = "1234"
        XCTAssertTrue(draft.isValid)
        draft.username = "   "
        XCTAssertFalse(draft.isValid)
    }

    func testEditingKeepsTheBookmarkIdentity() throws {
        let original = ServerBookmark(name: "Home", host: "h", port: 1, username: "u", isFavorite: true)
        var draft = ServerDraft(bookmark: original, password: "")
        draft.name = "Renamed"
        let edited = try XCTUnwrap(draft.makeBookmark())
        XCTAssertEqual(edited.id, original.id)
        XCTAssertTrue(edited.isFavorite)
        XCTAssertEqual(edited.name, "Renamed")
        XCTAssertNil(edited.password, "An empty password means none")
    }
}
