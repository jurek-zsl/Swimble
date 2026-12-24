import XCTest
@testable import SwimbleMobile

/// Records what the composer asks the store to send.
@MainActor
final class FakeChatSender: ChatSending {
    enum Sent: Equatable {
        case channel(UInt32?, String)
        case user(UInt32, String)
    }
    private(set) var sent: [Sent] = []

    var problem: MessageProblem?

    private func record(_ message: Sent) -> MessageProblem? {
        if problem == nil { sent.append(message) }
        return problem
    }
    func sendChatMessage(channelId: UInt32?, message: String) -> MessageProblem? { record(.channel(channelId, message)) }
    func sendUserMessage(sessionId: UInt32, message: String) -> MessageProblem? { record(.user(sessionId, message)) }
}

/// Who the composer sends to, how messages are classified, and sending itself.
@MainActor
final class ChatComposerTests: XCTestCase {
    // MARK: Target

    func testCurrentChannelTargetSendsToMyChannel() {
        XCTAssertEqual(ChatTarget.currentChannel.destination(myChannelId: 5, onlineSessions: []), .channel(id: 5))
        guard case .unavailable = ChatTarget.currentChannel.destination(myChannelId: nil, onlineSessions: []) else {
            return XCTFail("no channel yet: nothing to send to")
        }
    }

    func testUserTargetNeedsTheUserOnline() {
        let alice = ChatTarget.user(sessionId: 7, name: "alice")
        XCTAssertEqual(alice.destination(myChannelId: 1, onlineSessions: [7, 8]), .user(sessionId: 7))
        guard case .unavailable(let reason) = alice.destination(myChannelId: 1, onlineSessions: [8]) else {
            return XCTFail("alice left: never fall back to the channel")
        }
        XCTAssertTrue(reason.contains("alice"))
    }

    // MARK: Message kinds

    private func message(sender: UInt32, name: String = "bob", channel: UInt32? = nil,
                         recipient: UInt32? = nil, body: String = "hi") -> ChatMessage {
        .test(from: sender, name: name, channel: channel, recipient: recipient, body: body)
    }

    private func kind(_ message: ChatMessage, notice: StoreNotice? = nil) -> ChatMessageKind {
        ChatMessageKind(ChatEntry(id: 1, message: message, notice: notice), mySessionId: 3)
    }

    func testMessageKinds() {
        let me: UInt32 = 3
        XCTAssertEqual(kind(message(sender: 0, name: ""), notice: StoreNotice(.information, "hi")), .system)
        XCTAssertEqual(kind(message(sender: 0, body: "Welcome")), .server)
        XCTAssertEqual(kind(message(sender: 0, body: "Permission denied")), .server, "wording never decides")
        XCTAssertEqual(kind(message(sender: 9, channel: 1, body: "Permission denied")), .channel)
        XCTAssertEqual(kind(message(sender: me, channel: 1)), .channel)
        XCTAssertEqual(kind(message(sender: 9, recipient: me)), .privateIncoming)
        XCTAssertEqual(kind(message(sender: me, recipient: 9)), .privateOutgoing(recipient: 9))
    }

    func testARefusedDraftIsKeptWithTheReason() {
        let composer = ChatComposerState(), sender = FakeChatSender()
        sender.problem = .textTooLong(length: 9000, limit: 5000)
        composer.draft = "long"
        XCTAssertFalse(composer.send(via: sender, myChannelId: 4, onlineSessions: []))
        XCTAssertEqual(composer.draft, "long")
        XCTAssertNotNil(composer.problem)
        composer.draft = "short"
        XCTAssertNil(composer.problem)
    }

    // MARK: Composer

    func testMessageUserSetsTargetAndAsksToShowChat() {
        let composer = ChatComposerState()
        XCTAssertEqual(composer.target, .currentChannel)
        let opens = composer.openRequest
        XCTAssertFalse(composer.consumeFocusRequest())

        composer.message(sessionId: 7, name: "alice")

        XCTAssertEqual(composer.target, .user(sessionId: 7, name: "alice"))
        XCTAssertEqual(composer.openRequest, opens + 1)
        XCTAssertTrue(composer.consumeFocusRequest())
        XCTAssertFalse(composer.consumeFocusRequest(), "taken once")
    }

    func testReplySwitchesTargetAndAsksForFocus() {
        let composer = ChatComposerState()
        composer.reply(to: .user(sessionId: 9, name: "bob"))
        XCTAssertEqual(composer.target, .user(sessionId: 9, name: "bob"))
        XCTAssertEqual(composer.openRequest, 0, "chat is already showing")
        XCTAssertTrue(composer.consumeFocusRequest())
    }

    func testSendToChannelEscapesAndClearsDraft() {
        let composer = ChatComposerState()
        let sender = FakeChatSender()
        composer.draft = "  1 < 2  "

        XCTAssertTrue(composer.send(via: sender, myChannelId: 4, onlineSessions: []))

        XCTAssertEqual(sender.sent, [.channel(4, "1 &lt; 2")])
        XCTAssertEqual(composer.draft, "")
    }

    func testSendPrivately() {
        let composer = ChatComposerState()
        let sender = FakeChatSender()
        composer.message(sessionId: 7, name: "alice")
        composer.draft = "psst"

        XCTAssertTrue(composer.send(via: sender, myChannelId: 4, onlineSessions: [7]))

        XCTAssertEqual(sender.sent, [.user(7, "psst")])
        XCTAssertEqual(composer.target, .user(sessionId: 7, name: "alice"), "stays on the conversation")
    }

    func testNothingIsSentWhenDraftIsBlankOrTargetIsGone() {
        let composer = ChatComposerState()
        let sender = FakeChatSender()
        composer.draft = "   "
        XCTAssertFalse(composer.canSend(myChannelId: 4, onlineSessions: []))
        XCTAssertFalse(composer.send(via: sender, myChannelId: 4, onlineSessions: []))

        composer.message(sessionId: 7, name: "alice")
        composer.draft = "hello?"
        XCTAssertFalse(composer.canSend(myChannelId: 4, onlineSessions: []))
        XCTAssertFalse(composer.send(via: sender, myChannelId: 4, onlineSessions: []))
        XCTAssertEqual(composer.draft, "hello?", "kept so it can go elsewhere")
        XCTAssertTrue(sender.sent.isEmpty)
    }

    func testReplyTargetIsOfferedOnlyForOtherUsers() {
        let me: UInt32 = 3
        XCTAssertEqual(ChatTarget.reply(to: message(sender: 9, name: "bob", channel: 1), mySessionId: me),
                       .user(sessionId: 9, name: "bob"))
        XCTAssertNil(ChatTarget.reply(to: message(sender: me, channel: 1), mySessionId: me))
        XCTAssertNil(ChatTarget.reply(to: message(sender: 0, name: "System"), mySessionId: me))
    }

    func testRemembersNamesOfUsersWhoLeave() {
        let composer = ChatComposerState()
        composer.remember(names: [(7, "alice"), (8, "bob")])
        composer.remember(names: [(8, "bobby")])
        XCTAssertEqual(composer.knownNames, [7: "alice", 8: "bobby"])
    }
}
