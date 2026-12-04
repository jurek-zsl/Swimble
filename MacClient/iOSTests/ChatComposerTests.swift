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

    func sendChatMessage(channelId: UInt32?, message: String) { sent.append(.channel(channelId, message)) }
    func sendUserMessage(sessionId: UInt32, message: String) { sent.append(.user(sessionId, message)) }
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
        ChatMessage(senderSession: sender, senderName: name, channelId: channel,
                    recipientSession: recipient, htmlBody: body, timestamp: 0)
    }

    func testMessageKinds() {
        let me: UInt32 = 3
        XCTAssertEqual(ChatMessageKind(message(sender: 0, name: "System"), mySessionId: me), .system)
        XCTAssertEqual(ChatMessageKind(message(sender: 0, name: "Server", body: "Welcome"), mySessionId: me), .server)
        XCTAssertEqual(ChatMessageKind(message(sender: 0, name: "Server", body: "Permission denied"), mySessionId: me),
                       .system)
        XCTAssertEqual(ChatMessageKind(message(sender: 9, channel: 1), mySessionId: me), .channel)
        XCTAssertEqual(ChatMessageKind(message(sender: me, channel: 1), mySessionId: me), .channel)
        XCTAssertEqual(ChatMessageKind(message(sender: 9, recipient: me), mySessionId: me), .privateIncoming)
        XCTAssertEqual(ChatMessageKind(message(sender: me, recipient: 9), mySessionId: me),
                       .privateOutgoing(recipient: 9))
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
