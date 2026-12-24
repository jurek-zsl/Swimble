import AudioToolbox
import XCTest
@testable import SwimbleMobile

@MainActor
final class IOSEventNotifierTests: XCTestCase {
    private var suiteName = ""
    private var defaults: UserDefaults!
    private var settings: IOSSettings!
    private let notifier = IOSEventNotifier()

    override func setUp() async throws {
        try await super.setUp()
        suiteName = "SwimbleMobileTests.notifier.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
        settings = IOSSettings(defaults: defaults)
    }

    override func tearDown() async throws {
        settings = nil
        defaults.removePersistentDomain(forName: suiteName)
        defaults = nil
        try await super.tearDown()
    }

    private func decide(_ event: String, _ detail: String = "alice: hello", active: Bool = false,
                        myName: String = "bob") -> NotifierDecision {
        notifier.decide(StoreNotice(StoreEvent(rawValue: event)!, detail), isAppActive: active, settings: settings, myName: myName)
    }

    // MARK: Messages in the background

    func testChannelMessageBannerInBackground() {
        XCTAssertEqual(decide("Text message received"),
                       .banner(title: StoreEvent(rawValue: "Text message received")!.title, body: "alice: hello"))
    }

    func testPrivateMessageBannerInBackground() {
        XCTAssertEqual(decide("Private text message received", "alice: psst"),
                       .banner(title: StoreEvent(rawValue: "Private text message received")!.title, body: "alice: psst"))
    }

    func testMessagesOffMeansNoBannerInBackground() {
        settings.notifyMessages = false
        XCTAssertEqual(decide("Text message received"), .none)
        XCTAssertEqual(decide("Private text message received"), .none)
    }

    func testMentionsOnlyIgnoresOtherMessages() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: lunch anyone?", myName: "bob"), .none)
    }

    func testPrivateMessagesAlwaysNotifyUnderMentionsOnly() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Private text message received", "alice: lunch anyone?", myName: "bob"),
                       .banner(title: StoreEvent(rawValue: "Private text message received")!.title, body: "alice: lunch anyone?"))
        XCTAssertEqual(decide("Private text message received", "alice: lunch anyone?", active: true, myName: "bob"),
                       .sound(IOSEventNotifier.messageSound))
        settings.notifyMessages = false
        XCTAssertEqual(decide("Private text message received", "alice: hi", myName: "bob"), .none)
    }

    func testMentionIgnoresSenderPrefix() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "bob: lunch anyone?", myName: "bob"), .none)
        XCTAssertFalse(IOSEventNotifier.mentions("bob", in: "Bob: hi"))
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: hi Bob"))
    }

    func testMentionRespectsWordBoundaries() {
        XCTAssertFalse(IOSEventNotifier.mentions("bob", in: "alice: bobby is here"))
        XCTAssertFalse(IOSEventNotifier.mentions("bob", in: "alice: hibob"))
        XCTAssertFalse(IOSEventNotifier.mentions("bob", in: "bobby: hi"))
        // A later whole-word match still counts after a partial one.
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: bobby and bob"))
    }

    func testMentionAtStartEndAndWithPunctuation() {
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: bob is here"))
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: hello bob"))
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: bob, lunch?"))
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: hey @bob"))
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: (bob)!"))
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "alice: bob"))
    }

    func testMentionTreatsNameLiterally() {
        XCTAssertTrue(IOSEventNotifier.mentions("b.b+(x)", in: "alice: ping b.b+(x) now"))
        XCTAssertFalse(IOSEventNotifier.mentions("b.b", in: "alice: ping bob now"))
        XCTAssertFalse(IOSEventNotifier.mentions(".*", in: "alice: anything"))
    }

    func testMentionWithoutSeparatorMatchesWholeString() {
        XCTAssertTrue(IOSEventNotifier.mentions("bob", in: "hello bob"))
        XCTAssertFalse(IOSEventNotifier.mentions("bob", in: "hello bobby"))
    }

    func testMentionsOnlyNotifiesWhenNameAppears() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: hey bob, lunch?", myName: "bob"),
                       .banner(title: StoreEvent(rawValue: "Text message received")!.title, body: "alice: hey bob, lunch?"))
    }

    func testMentionMatchIsCaseInsensitive() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: HEY BOB", myName: "Bob"),
                       .banner(title: StoreEvent(rawValue: "Text message received")!.title, body: "alice: HEY BOB"))
        XCTAssertEqual(decide("Text message received", "alice: hey bob", myName: "BOB"),
                       .banner(title: StoreEvent(rawValue: "Text message received")!.title, body: "alice: hey bob"))
    }

    func testEmptyMyNameNeverCountsAsMention() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: hello", myName: ""), .none)
        XCTAssertEqual(decide("Text message received", "alice: hello", myName: "   "), .none)
    }

    func testEmptyMyNameStillNotifiesWhenNotMentionsOnly() {
        XCTAssertEqual(decide("Text message received", "alice: hello", myName: ""),
                       .banner(title: StoreEvent(rawValue: "Text message received")!.title, body: "alice: hello"))
    }

    func testLongBodyIsTruncated() {
        let long = "alice: " + String(repeating: "x", count: 5000)
        guard case let .banner(_, body) = decide("Text message received", long) else {
            return XCTFail("expected a banner")
        }
        XCTAssertLessThanOrEqual(body.count, IOSEventNotifier.maxBannerBodyLength)
        XCTAssertTrue(body.hasSuffix("…"))
        XCTAssertTrue(body.hasPrefix("alice: xxx"))
    }

    func testBodyAtLimitIsNotTruncated() {
        let exact = String(repeating: "y", count: IOSEventNotifier.maxBannerBodyLength)
        XCTAssertEqual(decide("Text message received", exact),
                       .banner(title: StoreEvent(rawValue: "Text message received")!.title, body: exact))
    }

    func testTruncationDoesNotSplitGraphemeClusters() {
        let family = "👨‍👩‍👧‍👦"
        let long = String(repeating: family, count: IOSEventNotifier.maxBannerBodyLength + 10)
        guard case let .banner(_, body) = decide("Text message received", long) else {
            return XCTFail("expected a banner")
        }
        XCTAssertEqual(body, String(repeating: family, count: IOSEventNotifier.maxBannerBodyLength - 1) + "…")
    }

    func testBurstOfMessagesProducesOneExpectedBannerEach() {
        let decisions = (0 ..< 500).map { decide("Text message received", "alice: message \($0)") }
        let expected = (0 ..< 500).map {
            NotifierDecision.banner(title: StoreEvent(rawValue: "Text message received")!.title, body: "alice: message \($0)")
        }
        XCTAssertEqual(decisions, expected)
    }

    // MARK: Disconnected / connected

    func testDisconnectedBannerInBackground() {
        XCTAssertEqual(decide("Disconnected", "Disconnected from Lounge"),
                       .banner(title: StoreEvent(rawValue: "Disconnected")!.title, body: "Disconnected from Lounge"))
    }

    func testDisconnectedBannerIgnoresMessageSettings() {
        settings.notifyMessages = false
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Disconnected", "Disconnected from Lounge"),
                       .banner(title: StoreEvent(rawValue: "Disconnected")!.title, body: "Disconnected from Lounge"))
    }

    func testDisconnectedInForegroundIsSilent() {
        XCTAssertEqual(decide("Disconnected", "Disconnected from Lounge", active: true), .none)
    }

    func testConnectedIsSilentEverywhere() {
        XCTAssertEqual(decide("Connected", "Connected to Lounge", active: false), .none)
        XCTAssertEqual(decide("Connected", "Connected to Lounge", active: true), .none)
    }

    // MARK: Foreground sounds

    func testForegroundMessageIsSoundOnly() {
        XCTAssertEqual(decide("Text message received", active: true), .sound(IOSEventNotifier.messageSound))
        XCTAssertEqual(decide("Private text message received", active: true), .sound(IOSEventNotifier.messageSound))
    }

    func testForegroundMessageRespectsMessageSettings() {
        settings.notifyMessages = false
        XCTAssertEqual(decide("Text message received", active: true), .none)
        settings.notifyMessages = true
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: hi", active: true, myName: "bob"), .none)
        XCTAssertEqual(decide("Text message received", "alice: hi bob", active: true, myName: "bob"),
                       .sound(IOSEventNotifier.messageSound))
    }

    func testJoinAndLeaveSoundsInForeground() {
        XCTAssertEqual(decide("User joined channel", "carol joined the channel.", active: true),
                       .sound(IOSEventNotifier.joinSound))
        XCTAssertEqual(decide("User left channel", "A user left the server.", active: true),
                       .sound(IOSEventNotifier.leaveSound))
    }

    func testJoinAndLeaveSoundsOffMeansNone() {
        settings.playJoinLeaveSounds = false
        XCTAssertEqual(decide("User joined channel", "carol joined", active: true), .none)
        XCTAssertEqual(decide("User left channel", "left", active: true), .none)
    }

    func testJoinAndLeaveAreSilentInBackground() {
        XCTAssertEqual(decide("User joined channel", "carol joined", active: false), .none)
        XCTAssertEqual(decide("User left channel", "left", active: false), .none)
    }

    func testUnknownAndUnhandledEventsAreNone() {
        let handled: Set<StoreEvent> = [.textMessage, .privateMessage, .disconnected, .userJoinedChannel, .userLeftChannel]
        for event in StoreEvent.allCases where !handled.contains(event) {
            XCTAssertEqual(decide(event.rawValue, active: true), .none, event.rawValue)
            XCTAssertEqual(decide(event.rawValue, active: false), .none, event.rawValue)
        }
    }

    // MARK: Cues

    func testCueSoundsAreTheDocumentedDistinctConstants() {
        XCTAssertEqual(IOSEventNotifier.messageSound, 1007)
        XCTAssertEqual(IOSEventNotifier.joinSound, 1054)
        XCTAssertEqual(IOSEventNotifier.leaveSound, 1053)
        XCTAssertEqual(IOSEventNotifier.whisperCueSound, 1057)
        XCTAssertEqual(IOSEventNotifier.prioritySpeakerCueSound(isActive: true), 1113)
        XCTAssertEqual(IOSEventNotifier.prioritySpeakerCueSound(isActive: false), 1114)
        let all: [SystemSoundID] = [1007, 1054, 1053, 1057, 1113, 1114]
        XCTAssertEqual(Set(all).count, all.count)
    }

    // MARK: Badge

    func testBadgeShowsUnreadOnlyInBackground() {
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: 4, isAppActive: false), 4)
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: 4, isAppActive: true), 0)
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: nil, isAppActive: false), 0)
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: -3, isAppActive: false), 0)
    }
}
