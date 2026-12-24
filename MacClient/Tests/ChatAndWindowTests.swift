import AppKit
import XCTest
@testable import Swimble

private extension ChatMessage {
    static func test(from sender: UInt32, _ body: String, name: String = "Ann", to recipients: [UInt32] = [], channels: [UInt32] = [], trees: [UInt32] = []) -> ChatMessage {
        ChatMessage(senderSession: sender, senderName: name, channelId: channels.first, recipientSession: recipients.first, htmlBody: body, timestamp: 1_000,
                    channelIds: channels, treeIds: trees, recipientSessions: recipients, isPrivate: !recipients.isEmpty, fromServer: false)
    }
}

private extension ServerEvent {
    static func test(_ kind: ServerEventKind, actor: EventUser? = nil, target: EventUser? = nil, text: String? = nil, denial: Denial? = nil) -> ServerEvent {
        ServerEvent(kind: kind, actor: actor, target: target, channelId: nil, channelName: nil, previousName: nil, proximity: .elsewhere,
                    enabled: nil, text: text, denial: denial, timestamp: 1_000)
    }
}

@MainActor
final class ChatTests: StoreTestCase {
    func testRowsKeepTheirIdentityWhenOldMessagesAreTrimmed() {
        platform.fakeSettings.maxChatBlockCount = 3
        for number in 1...3 { store.chatMessages.append(.test(from: 1, "\(number)")) }
        let before = store.chatEntries.map(\.id)
        store.chatMessages.append(.test(from: 1, "4"))
        XCTAssertEqual(store.chatEntries.map(\.message.htmlBody), ["2", "3", "4"])
        XCTAssertEqual(Array(store.chatEntries.map(\.id).prefix(2)), Array(before.suffix(2)))
        XCTAssertEqual(Set(store.chatEntries.map(\.id)).union(before).count, 4)
    }

    func testDestinationsSayWhereAMessageWentAndSurviveReusedNumbers() async {
        store.channels = [.test(0, "Root"), .test(3, "Lobby")]
        store.users = [.test(1, "Ann"), .test(2, "Bob")]
        store.onChatMessage(message: .test(from: 1, "a", channels: [3]))
        store.onChatMessage(message: .test(from: 1, "b", to: [2]))
        await waitUntil("both messages") { self.store.chatMessages.count == 2 }
        store.users = [.test(1, "Ann"), .test(2, "Carol")]
        XCTAssertEqual(store.chatEntries.map(\.destination), ["Lobby", "Bob"])
        XCTAssertTrue(store.chatLog().contains("Ann → Bob: b"))
    }

    func testAPrivateMessageNeverFallsBackToTheChannel() {
        store.connectionStatus = .connected
        store.channels = [.test(0, "Root")]
        store.selectedChannelId = 0
        store.compose(to: .users([9]))
        XCTAssertEqual(store.composerDestination, .users([9]))
        XCTAssertNotNil(store.problem(with: store.composerDestination))
        store.compose(to: nil)
        XCTAssertEqual(store.composerDestination, .channel(0))
        XCTAssertNil(store.problem(with: store.composerDestination))
    }

    func testRepliesDontGoToWhoeverGotTheNumberLater() {
        store.users = [.test(1, "Ann")]
        let message = ChatMessage.test(from: 1, "hi")
        XCTAssertEqual(store.replyTarget(for: message), 1)
        store.users = [.test(1, "Mallory")]
        XCTAssertNil(store.replyTarget(for: message))
    }

    func testIgnoredPeopleLeaveNoTrace() async {
        store.users = [.test(1, "Ann", cert: "aa"), .test(2, "Bob")]
        store.toggleIgnoreTextMessages(sessionId: 1)
        store.onChatMessage(message: .test(from: 1, "spam"))
        store.onChatMessage(message: .test(from: 2, "hello", name: "Bob"))
        await waitUntil("Bob's message") { !self.store.chatMessages.isEmpty }
        XCTAssertEqual(store.chatMessages.map(\.htmlBody), ["hello"])
        XCTAssertEqual(store.unreadMessageCount, 1)
        XCTAssertEqual(platform.events.map(\.event), [.textMessage])
    }

    // MARK: Events

    /// Whatever the words are, each event is shown once and announced once.
    func testEachServerEventIsShownAndAnnouncedOnce() async {
        let ann = EventUser(sessionId: 1, name: "Ann", isSelf: false), bob = EventUser(sessionId: 2, name: "Bob", isSelf: false)
        let events: [ServerEvent] = [.test(.userKicked, actor: ann, target: bob, text: "bye"), .test(.userBanned, actor: ann, target: bob),
                                     .test(.permissionDenied, text: "no"), .test(.userConnected, target: bob), .test(.userDisconnected, target: bob)]
        for event in events {
            platform.events = []
            store.chatMessages = []
            store.onServerEvent(event: event)
            await waitUntil("\(event.kind)") { !self.platform.events.isEmpty }
            XCTAssertEqual(platform.events.count, 1, "\(event.kind)")
            XCTAssertEqual(store.chatEntries.compactMap(\.notice).count, 1, "\(event.kind)")
        }
    }

    func testAKickNamesEveryoneAndTheReason() async throws {
        store.onServerEvent(event: .test(.userKicked, actor: EventUser(sessionId: 1, name: "Ann", isSelf: false),
                                         target: EventUser(sessionId: 2, name: "Bob", isSelf: false), text: "spamming"))
        await waitUntil("the kick") { !self.platform.events.isEmpty }
        let text = try XCTUnwrap(platform.events.first).text
        for word in ["Ann", "Bob", "spamming"] { XCTAssertTrue(text.contains(word), text) }
    }
}

/// Real windows that are never put on screen.
@MainActor
final class SessionWindowTests: StoreTestCase {
    private var windows: [NSWindow] = []
    private var focusBefore: MumbleStore?

    override func setUp() async throws {
        try await super.setUp()
        focusBefore = GlobalPTT.shared.activeStore
        GlobalPTT.shared.focus(store: nil)
    }

    override func tearDown() async throws {
        windows.forEach { $0.contentView = nil }
        windows = []
        GlobalPTT.shared.focus(store: focusBefore)
        try await super.tearDown()
    }

    private func window(for store: MumbleStore) -> NSWindow {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 50, height: 50), styleMask: [.titled], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        let view = SessionFocusObserver.FocusView()
        view.store = store
        window.contentView?.addSubview(view)
        windows.append(window)
        return window
    }

    private func post(_ name: Notification.Name, _ window: NSWindow) { NotificationCenter.default.post(name: name, object: window) }

    func testMenusAndShortcutsFollowTheWindowUsedLast() {
        let other = MumbleStore()
        defer { other.shutdown() }
        let first = window(for: store), second = window(for: other)
        XCTAssertTrue(GlobalPTT.shared.activeStore === store, "the first window is used until another gets the focus")
        post(NSWindow.didBecomeKeyNotification, second)
        XCTAssertTrue(GlobalPTT.shared.activeStore === other)
        post(NSWindow.didBecomeKeyNotification, first)
        XCTAssertTrue(GlobalPTT.shared.activeStore === store)
    }

    func testOnlyClosingAWindowEndsItsSession() {
        let window = window(for: store)
        for name in [NSWindow.didResignKeyNotification, NSWindow.didMiniaturizeNotification, NSWindow.didChangeOcclusionStateNotification] { post(name, window) }
        XCTAssertFalse(store.isShutDown)
        // A tab switch takes the view out of the window's visible tab, not away.
        window.orderOut(nil)
        XCTAssertFalse(store.isShutDown)
        post(NSWindow.willCloseNotification, window)
        XCTAssertTrue(store.isShutDown)
    }

    func testClosingTheUsedWindowHandsControlToTheOther() {
        let other = MumbleStore()
        defer { other.shutdown() }
        let first = window(for: store)
        _ = window(for: other)
        post(NSWindow.willCloseNotification, first)
        XCTAssertTrue(GlobalPTT.shared.activeStore === other)
        XCTAssertFalse(other.isShutDown)
        XCTAssertFalse(SessionWindows.openStores.contains { $0 === store })
    }
}
