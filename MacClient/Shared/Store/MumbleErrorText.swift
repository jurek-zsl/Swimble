import Foundation

/// The core's errors in the user's language.
enum MumbleErrorText {
    static func text(for error: any Error) -> String {
        guard let error = error as? MumbleError else { return error.localizedDescription }
        return switch error {
        case .NetworkError(let detail), .CertificateError(let detail), .ProtocolError(let detail), .RecordingFailed(let detail): detail
        case .InvalidPkcs12: String(localized: "This file is not a PKCS#12 (.p12) certificate.")
        case .WrongPassword: String(localized: "The password is incorrect, or the certificate file uses an unknown encryption.")
        case .NoCertificate: String(localized: "The file contains no certificate.")
        case .NoPrivateKey: String(localized: "The file contains a certificate but not its private key.")
        case .KeyMismatch: String(localized: "The private key in the file doesn't belong to its certificate.")
        case .MultipleIdentities: String(localized: "The file contains more than one certificate with a private key. Export only the one you want to use.")
        case .UnsupportedKey(let kind): String(localized: "This kind of private key isn't supported (\(kind)).")
        case .InvalidBan: String(localized: "A ban needs a valid address with a prefix length, or a certificate hash.")
        case .EmptyBan: String(localized: "Choose whether to ban the certificate, the address or both.")
        case .UnsupportedByServer: String(localized: "This server is too old for that.")
        case .RecordingForbidden: String(localized: "This server doesn't allow recording.")
        }
    }
}
