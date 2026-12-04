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
        notifier.decide(eventName: event, detail: detail, isAppActive: active, settings: settings, myName: myName)
    }

    // MARK: Messages in the background

    func testChannelMessageBannerInBackground() {
        XCTAssertEqual(decide("Text message received"),
                       .banner(title: "Text message received", body: "alice: hello"))
    }

    func testPrivateMessageBannerInBackground() {
        XCTAssertEqual(decide("Private text message received", "alice: psst"),
                       .banner(title: "Private text message received", body: "alice: psst"))
    }

    func testMessagesOffMeansNoBannerInBackground() {
        settings.notifyMessages = false
        XCTAssertEqual(decide("Text message received"), .none)
        XCTAssertEqual(decide("Private text message received"), .none)
    }

    func testMentionsOnlyIgnoresOtherMessages() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: lunch anyone?", myName: "bob"), .none)
        XCTAssertEqual(decide("Private text message received", "alice: lunch anyone?", myName: "bob"), .none)
    }

    func testMentionsOnlyNotifiesWhenNameAppears() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: hey bob, lunch?", myName: "bob"),
                       .banner(title: "Text message received", body: "alice: hey bob, lunch?"))
    }

    func testMentionMatchIsCaseInsensitive() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: HEY BOB", myName: "Bob"),
                       .banner(title: "Text message received", body: "alice: HEY BOB"))
        XCTAssertEqual(decide("Text message received", "alice: hey bob", myName: "BOB"),
                       .banner(title: "Text message received", body: "alice: hey bob"))
    }

    func testEmptyMyNameNeverCountsAsMention() {
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Text message received", "alice: hello", myName: ""), .none)
        XCTAssertEqual(decide("Text message received", "alice: hello", myName: "   "), .none)
    }

    func testEmptyMyNameStillNotifiesWhenNotMentionsOnly() {
        XCTAssertEqual(decide("Text message received", "alice: hello", myName: ""),
                       .banner(title: "Text message received", body: "alice: hello"))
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
                       .banner(title: "Text message received", body: exact))
    }

    func testTruncationDoesNotSplitGraphemeClusters() {
        let family = "👨‍👩‍👧‍👦"
        let long = String(repeating: family, count: IOSEventNotifier.maxBannerBodyLength + 10)
        guard case let .banner(_, body) = decide("Text message received", long) else {
            return XCTFail("expected a banner")
        }
        XCTAssertEqual(body, String(repeating: family, count: IOSEventNotifier.maxBannerBodyLength - 1) + "…")
    }

    func testBurstOfMessagesProducesOneDecisionEach() {
        let decisions = (0 ..< 500).map { decide("Text message received", "alice: message \($0)") }
        XCTAssertEqual(decisions.count, 500)
        XCTAssertTrue(decisions.allSatisfy { if case .banner = $0 { true } else { false } })
    }

    // MARK: Disconnected / connected

    func testDisconnectedBannerInBackground() {
        XCTAssertEqual(decide("Disconnected", "Disconnected from Lounge"),
                       .banner(title: "Disconnected", body: "Disconnected from Lounge"))
    }

    func testDisconnectedBannerIgnoresMessageSettings() {
        settings.notifyMessages = false
        settings.notifyMentionsOnly = true
        XCTAssertEqual(decide("Disconnected", "Disconnected from Lounge"),
                       .banner(title: "Disconnected", body: "Disconnected from Lounge"))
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
        for event in ["Something else", "", "Permission denied", "Recording state changed",
                      "User moved (between other channels)", "You muted/deafened yourself", "You were kicked"] {
            XCTAssertEqual(decide(event, active: true), .none, event)
            XCTAssertEqual(decide(event, active: false), .none, event)
        }
    }

    // MARK: Cues

    func testCueSoundsAreDistinct() {
        let ids = [IOSEventNotifier.whisperCueSound,
                   IOSEventNotifier.prioritySpeakerCueSound(isActive: true),
                   IOSEventNotifier.prioritySpeakerCueSound(isActive: false)]
        XCTAssertEqual(Set(ids).count, 3)
        XCTAssertEqual(Set(ids + [IOSEventNotifier.messageSound, IOSEventNotifier.joinSound,
                                  IOSEventNotifier.leaveSound]).count, 6)
    }

    // MARK: Badge

    func testBadgeShowsUnreadOnlyInBackground() {
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: 4, isAppActive: false), 4)
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: 4, isAppActive: true), 0)
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: nil, isAppActive: false), 0)
        XCTAssertEqual(IOSEventNotifier.badgeCount(unread: -3, isAppActive: false), 0)
    }
}
