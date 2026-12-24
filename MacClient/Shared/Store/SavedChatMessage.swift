import Foundation

/// A message kept from an earlier session. Session and channel numbers mean
/// nothing later, so it holds names.
public struct SavedChatMessage: Codable, Equatable, Sendable {
    public var time: UInt64
    public var sender: String
    /// Where it went, as the chat showed it.
    public var place: String?
    public var isPrivate: Bool
    public var html: String

    var message: ChatMessage {
        ChatMessage(senderSession: 0, senderName: sender, channelId: nil, recipientSession: nil, htmlBody: html, timestamp: time,
                    channelIds: [], treeIds: [], recipientSessions: [], isPrivate: isPrivate, fromServer: false)
    }
}
