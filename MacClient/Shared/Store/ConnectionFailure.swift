import Foundation

/// Why the last connection attempt or session ended, in words the user can act on.
public struct ConnectionFailure: Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        case unreachable, tls, timeout, rejected, lost, proxy
        /// No client certificate: the Keychain couldn't be read.
        case identity
    }

    /// What the server wants changed before it lets the user in.
    public enum Remedy: Equatable, Sendable {
        case userPassword, serverPassword, otherName
    }

    public var kind: Kind
    /// The core's or the server's own explanation, plain text.
    public var detail: String
    public var remedy: Remedy?

    public init(kind: Kind, detail: String, remedy: Remedy? = nil) {
        self.kind = kind
        self.detail = detail
        self.remedy = remedy
    }

    public init(_ kind: ConnectionErrorKind, detail: String, rejectType: UInt32?) {
        let mapped: Kind = switch kind {
        case .unreachable: .unreachable
        case .tls: .tls
        case .handshakeTimeout: .timeout
        case .rejected: .rejected
        case .io: .lost
        case .proxy: .proxy
        }
        // Mumble's Reject.RejectType.
        let remedy: Remedy? = switch (kind, rejectType) {
        case (.rejected, 3): .userPassword
        case (.rejected, 4): .serverPassword
        case (.rejected, 5): .otherName
        default: nil
        }
        self.init(kind: mapped, detail: detail, remedy: remedy)
    }

    public var title: String {
        switch remedy {
        case .userPassword: return String(localized: "This username needs its password or certificate.")
        case .serverPassword: return String(localized: "The server password is wrong or missing.")
        case .otherName: return String(localized: "This username is already in use on the server.")
        case nil: break
        }
        return switch kind {
        case .unreachable: String(localized: "The server can't be reached.")
        case .tls: String(localized: "A secure connection couldn't be made.")
        case .timeout: String(localized: "The server didn't answer in time.")
        case .rejected: String(localized: "The server refused the connection.")
        case .lost: String(localized: "The connection was lost.")
        case .proxy: String(localized: "The proxy refused or failed the connection.")
        case .identity: String(localized: "Your client certificate couldn't be loaded.")
        }
    }

    public var advice: String {
        switch remedy {
        case .userPassword: return String(localized: "Someone registered this name. Use another name, or the certificate it was registered with.")
        case .serverPassword: return String(localized: "Ask the server's owner for the password and enter it in the server's details.")
        case .otherName: return String(localized: "Choose another username, or wait until the other connection has ended.")
        case nil: break
        }
        return switch kind {
        case .unreachable: String(localized: "Check the address and port, and that this device is online.")
        case .tls: String(localized: "The server may not be a Mumble server, or something on the network interferes.")
        case .timeout, .lost: String(localized: "Check the network and try again.")
        case .rejected: String(localized: "The server's reason is shown below.")
        case .proxy: String(localized: "Check the proxy in the network settings.")
        case .identity: String(localized: "Unlock the Keychain and try again, or restore the certificate from a backup.")
        }
    }
}
