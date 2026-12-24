@testable import SwimbleMobile

extension ChatMessage {
    /// Session 0 is the server; a recipient makes it private.
    static func test(from sender: UInt32, name: String = "bob", channel: UInt32? = nil, recipient: UInt32? = nil, body: String = "hi") -> ChatMessage {
        ChatMessage(senderSession: sender, senderName: name, channelId: channel, recipientSession: recipient, htmlBody: body, timestamp: 0,
                    channelIds: channel.map { [$0] } ?? [], treeIds: [], recipientSessions: recipient.map { [$0] } ?? [],
                    isPrivate: recipient != nil, fromServer: sender == 0)
    }
}
