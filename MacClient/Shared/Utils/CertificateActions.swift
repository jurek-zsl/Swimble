import Foundation

/// Why a certificate action failed, in words the user can act on.
enum CertificateActionError: LocalizedError, Equatable, Sendable {
    /// The file is a PKCS#12 bundle, but it could not be opened with this password.
    case wrongPassword
    /// The file is not a PKCS#12 (.p12) bundle at all.
    case notPKCS12
    /// The bundle opened, but it lacks a usable certificate or private key.
    case incompleteBundle
    /// There is no complete identity to export (still loading, or damaged).
    case identityUnavailable
    case invalidName
    case exportFailed
    /// The core's own explanation: several keys, no key, an unknown kind of key…
    case other(String)

    var errorDescription: String? {
        switch self {
        case .wrongPassword:
            String(localized: "The password is incorrect, or the certificate file is damaged.")
        case .notPKCS12:
            String(localized: "This file is not a PKCS#12 (.p12) certificate.")
        case .incompleteBundle:
            String(localized: "The certificate file is damaged or incomplete: it needs both a certificate and its private key.")
        case .identityUnavailable:
            String(localized: "Your current certificate is missing or damaged, so it can't be exported.")
        case .invalidName:
            String(localized: "A certificate needs a name.")
        case .exportFailed:
            String(localized: "The certificate could not be exported.")
        case .other(let text):
            text
        }
    }
}

/// Platform-neutral certificate operations over the Rust core. Nothing here touches
/// the Keychain: callers store a returned identity through `MumbleStore.updateClientIdentity`,
/// so a failed import never changes the identity in use. Passwords are never kept or logged.
enum CertificateActions {
    /// Decodes a PKCS#12 bundle. Throws without side effects on any failure.
    static func importP12(data: Data, password: String) throws -> ClientIdentity {
        guard looksLikePKCS12(data) else { throw CertificateActionError.notPKCS12 }
        let identity: ClientIdentity
        do {
            identity = try importIdentityFromPkcs12(p12Bytes: data, password: password)
        } catch MumbleError.WrongPassword {
            throw CertificateActionError.wrongPassword
        } catch MumbleError.InvalidPkcs12 {
            // It starts like a bundle, so it is one that was cut off or changed.
            throw CertificateActionError.incompleteBundle
        } catch {
            throw CertificateActionError.other(MumbleErrorText.text(for: error))
        }
        guard isComplete(identity) else { throw CertificateActionError.incompleteBundle }
        return identity
    }

    /// Encodes `identity` as a PKCS#12 bundle. A blank password is allowed, as on the Mac.
    static func exportP12(_ identity: ClientIdentity, password: String) throws -> Data {
        guard isComplete(identity) else { throw CertificateActionError.identityUnavailable }
        let data: Data
        do {
            data = try exportIdentityToPkcs12(certPem: identity.certPem, keyPem: identity.keyPem, password: password)
        } catch {
            throw CertificateActionError.exportFailed
        }
        guard !data.isEmpty else { throw CertificateActionError.exportFailed }
        return data
    }

    /// Creates a new self-signed client identity. It is not stored.
    static func generate(name: String) throws -> ClientIdentity {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw CertificateActionError.invalidName }
        let identity = generateClientIdentity(commonName: trimmed)
        guard isComplete(identity) else { throw CertificateActionError.identityUnavailable }
        return identity
    }

    /// Same shape `KeychainHelper` requires when it loads an identity, plus readable base64,
    /// so an identity accepted here is never reported as damaged later.
    static func isComplete(_ identity: ClientIdentity) -> Bool {
        identity.certPem.contains("-----BEGIN CERTIFICATE-----")
            && identity.keyPem.contains("-----BEGIN") && identity.keyPem.contains("PRIVATE KEY-----")
            && pemBody(identity.certPem) != nil && pemBody(identity.keyPem) != nil
    }

    private static func pemBody(_ pem: String) -> Data? {
        let body = pem.components(separatedBy: .newlines)
            .filter { !$0.hasPrefix("-----") && !$0.isEmpty }
            .joined()
        guard !body.isEmpty, let data = Data(base64Encoded: body), !data.isEmpty else { return nil }
        return data
    }

    /// A PKCS#12 PFX is a DER (or BER) SEQUENCE whose first element is INTEGER 3.
    static func looksLikePKCS12(_ data: Data) -> Bool {
        let bytes = [UInt8](data.prefix(16))
        guard bytes.count >= 5, bytes[0] == 0x30 else { return false }
        let lengthByte = bytes[1]
        let headerEnd: Int
        if lengthByte <= 0x80 {
            headerEnd = 2 // short form, or BER indefinite length (0x80)
        } else {
            let count = Int(lengthByte & 0x7F)
            guard (1...4).contains(count) else { return false }
            headerEnd = 2 + count
        }
        guard bytes.count >= headerEnd + 3 else { return false }
        return bytes[headerEnd] == 0x02 && bytes[headerEnd + 1] == 0x01 && bytes[headerEnd + 2] == 0x03
    }
}
