import Foundation

/// Who a text message goes to.
public enum MessageDestination: Hashable, Sendable {
    case channel(UInt32)
    /// The channel and everything below it.
    case tree(UInt32)
    case users([UInt32])
}

/// Why a message can't be sent as it is.
public enum MessageProblem: Equatable, Sendable {
    case notConnected
    case imagesNotAllowed
    case textTooLong(length: Int, limit: Int)
    case imageTooLong(length: Int, limit: Int)

    init?(_ check: MessageCheck) {
        switch check {
        case .ok: return nil
        case .imagesNotAllowed: self = .imagesNotAllowed
        case .textTooLong(let length, let limit): self = .textTooLong(length: Int(length), limit: Int(limit))
        case .imageTooLong(let length, let limit): self = .imageTooLong(length: Int(length), limit: Int(limit))
        }
    }

    public var text: String {
        switch self {
        case .notConnected: String(localized: "You aren't connected, so the message wasn't sent.")
        case .imagesNotAllowed: String(localized: "This server doesn't allow images or formatting in messages.")
        case .textTooLong(let length, let limit): String(localized: "This message is too long for the server (\(length) of \(limit) characters).")
        case .imageTooLong(let length, let limit): String(localized: "This image is too large for the server (\(length) of \(limit) characters after encoding).")
        }
    }
}
