import XCTest
@testable import SwimbleMobile

/// A store platform where the app is in front and the one store has focus, as on iOS.
@MainActor
final class ChatTestPlatform: StorePlatform {
    let iosSettings: IOSSettings
    var settings: any StoreSettings { iosSettings }
    var isAppActive = true
    weak var focusedStore: MumbleStore?
    var pttFocusedStore: MumbleStore? { focusedStore }

    init(settings: IOSSettings) { iosSettings = settings }

    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine { FakeEngine() }
    func focusPTT(on store: MumbleStore?) { focusedStore = store }
    func setUnreadBadge(_ count: Int?) {}
    func performHaptic() {}
    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?) {}
    func playWhisperCue() {}
    func playPrioritySpeakerCue(isActive: Bool) {}
    func speak(_ text: String) {}
}

/// Chat visibility and chat-field focus counted across every window.
@MainActor
final class ChatVisibilityTrackerTests: XCTestCase {
    private var suiteName = ""
    private var defaults: UserDefaults!
    private var settings: IOSSettings!
    private var platform: ChatTestPlatform!
    private var store: MumbleStore!

    override func setUp() async throws {
        try await super.setUp()
        suiteName = "ChatVisibilityTrackerTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
        settings = IOSSettings(defaults: defaults)
        settings.transmitMode = .pushToTalk
        settings.pttStyle = .hold
        platform = ChatTestPlatform(settings: settings)
        MumbleStore.platform = platform
        store = MumbleStore()
        platform.focusPTT(on: store)
    }

    override func tearDown() async throws {
        defaults.removePersistentDomain(forName: suiteName)
        try await super.tearDown()
    }

    private func waitUntil(_ condition: () -> Bool) async {
        for _ in 0..<200 where !condition() { await Task.yield() }
    }

    private func incoming(_ body: String) -> ChatMessage {
        ChatMessage(senderSession: 42, senderName: "alice", channelId: 0, recipientSession: nil,
                    htmlBody: body, timestamp: 0)
    }

    // MARK: Visibility

    func testShowingChatMarksMessagesRead() {
        let tracker = ChatVisibilityTracker(store: store)
        store.unreadMessageCount = 3

        tracker.chatAppeared(UUID())

        XCTAssertTrue(store.chatVisible)
        XCTAssertEqual(store.unreadMessageCount, 0)
    }

    func testChatStaysVisibleWhileAnyWindowShowsIt() {
        let tracker = ChatVisibilityTracker(store: store)
        let ipadWindow = UUID(), secondWindow = UUID()

        tracker.chatAppeared(ipadWindow)
        tracker.chatAppeared(secondWindow)
        tracker.chatDisappeared(ipadWindow)
        XCTAssertTrue(store.chatVisible, "the other window still shows chat")

        tracker.chatDisappeared(secondWindow)
        XCTAssertFalse(store.chatVisible)
    }

    func testSizeClassFlipOrderDoesNotMatter() {
        // Regular layout mounts its chat before the compact one unmounts.
        let tracker = ChatVisibilityTracker(store: store)
        let compact = UUID(), regular = UUID()
        tracker.chatAppeared(compact)
        tracker.chatAppeared(regular)
        tracker.chatDisappeared(compact)
        XCTAssertTrue(store.chatVisible)
    }

    func testRepeatedAppearIsCountedOnce() {
        let tracker = ChatVisibilityTracker(store: store)
        let id = UUID()
        tracker.chatAppeared(id)
        tracker.chatAppeared(id)
        tracker.chatDisappeared(id)
        XCTAssertFalse(store.chatVisible)
        tracker.chatDisappeared(id)
        XCTAssertFalse(store.chatVisible)
    }

    func testMessagesWhileVisibleStayReadAndCountOnceHidden() async {
        let tracker = ChatVisibilityTracker(store: store)
        let window = UUID(), other = UUID()
        tracker.chatAppeared(window)
        tracker.chatAppeared(other)
        tracker.chatDisappeared(window)

        store.onChatMessage(message: incoming("one"))
        await waitUntil { store.chatMessages.count == 1 }
        XCTAssertEqual(store.unreadMessageCount, 0, "chat is still on screen in the other window")

        tracker.chatDisappeared(other)
        store.onChatMessage(message: incoming("two"))
        await waitUntil { store.chatMessages.count == 2 }
        XCTAssertEqual(store.unreadMessageCount, 1)
    }

    func testReturningToTheAppMarksReadOnlyIfChatIsShown() {
        let tracker = ChatVisibilityTracker(store: store)
        store.unreadMessageCount = 2
        tracker.appBecameActive()
        XCTAssertEqual(store.unreadMessageCount, 2)

        platform.isAppActive = false
        tracker.chatAppeared(UUID())
        XCTAssertEqual(store.unreadMessageCount, 2, "in the background nothing is read")

        platform.isAppActive = true
        tracker.appBecameActive()
        XCTAssertEqual(store.unreadMessageCount, 0)
    }

    // MARK: Chat-field focus and Space-to-talk

    func testFocusedChatFieldBlocksSpaceToTalkUntilEveryFieldLetsGo() {
        let voiceBar = VoiceBarModel(store: store, settings: settings,
                                     permission: FakeMicPermission(.granted),
                                     notificationCenter: NotificationCenter())
        let focus = TextEntryFocusTracker(voiceBar: voiceBar)
        let fieldA = UUID(), fieldB = UUID()

        focus.setFocused(true, for: fieldA)
        XCTAssertTrue(voiceBar.isTextEntryFocused)
        XCTAssertFalse(voiceBar.spaceKey(isDown: true), "Space types into the field")

        focus.setFocused(true, for: fieldB)
        focus.setFocused(false, for: fieldA)
        XCTAssertTrue(voiceBar.isTextEntryFocused, "another window's field still edits")

        focus.setFocused(false, for: fieldB)
        XCTAssertFalse(voiceBar.isTextEntryFocused)
        XCTAssertTrue(voiceBar.spaceKey(isDown: true))
        XCTAssertTrue(voiceBar.spaceKey(isDown: false))
    }

    func testFocusingTheFieldMidHoldEndsTheSpaceHold() {
        let voiceBar = VoiceBarModel(store: store, settings: settings,
                                     permission: FakeMicPermission(.granted),
                                     notificationCenter: NotificationCenter())
        let focus = TextEntryFocusTracker(voiceBar: voiceBar)
        XCTAssertTrue(voiceBar.spaceKey(isDown: true))
        XCTAssertTrue(voiceBar.isPTTActive)

        focus.setFocused(true, for: UUID())

        XCTAssertFalse(voiceBar.isPTTActive)
    }
}
