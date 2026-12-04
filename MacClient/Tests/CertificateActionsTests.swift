import CryptoKit
import XCTest
@testable import Swimble

/// `CertificateActions` wraps the Rust certificate exports. These tests only use
/// identities they generate themselves and never read or write the Keychain.
@MainActor
final class CertificateActionsTests: XCTestCase {
    private func fingerprint(_ identity: ClientIdentity) -> String {
        MumbleStore.computeFingerprint(pem: identity.certPem)
    }

    private func derBody(_ pem: String) -> Data? {
        let body = pem.components(separatedBy: .newlines)
            .filter { !$0.hasPrefix("-----") && !$0.isEmpty }
            .joined()
        return Data(base64Encoded: body)
    }

    func testExportThenImportRoundTripsFingerprint() throws {
        let original = try CertificateActions.generate(name: "Round Trip")
        let p12 = try CertificateActions.exportP12(original, password: "pw")
        XCTAssertFalse(p12.isEmpty)

        let imported = try CertificateActions.importP12(data: p12, password: "pw")

        XCTAssertEqual(fingerprint(imported), fingerprint(original))
    }

    func testImportWithWrongPasswordThrowsWrongPassword() throws {
        let original = try CertificateActions.generate(name: "Wrong Password")
        let p12 = try CertificateActions.exportP12(original, password: "pw")

        XCTAssertThrowsError(try CertificateActions.importP12(data: p12, password: "wrong")) { error in
            XCTAssertEqual(error as? CertificateActionError, .wrongPassword)
        }
    }

    func testImportingGarbageThrowsNotPKCS12() {
        let garbage = Data("definitely not a certificate".utf8)
        XCTAssertThrowsError(try CertificateActions.importP12(data: garbage, password: "")) { error in
            XCTAssertEqual(error as? CertificateActionError, .notPKCS12)
        }
        XCTAssertThrowsError(try CertificateActions.importP12(data: Data(), password: "pw")) { error in
            XCTAssertEqual(error as? CertificateActionError, .notPKCS12)
        }
    }

    func testImportingTruncatedPKCS12Throws() throws {
        let original = try CertificateActions.generate(name: "Truncated")
        let p12 = try CertificateActions.exportP12(original, password: "pw")
        let truncated = p12.prefix(p12.count / 2)

        XCTAssertThrowsError(try CertificateActions.importP12(data: Data(truncated), password: "pw"))
    }

    func testRoundTripKeepsAUsablePrivateKeyThatMatchesTheCertificate() throws {
        let original = try CertificateActions.generate(name: "Key Check")
        let p12 = try CertificateActions.exportP12(original, password: "pw")
        let imported = try CertificateActions.importP12(data: p12, password: "pw")

        XCTAssertTrue(imported.certPem.contains("-----BEGIN CERTIFICATE-----"))
        XCTAssertTrue(imported.keyPem.contains("PRIVATE KEY-----"))
        XCTAssertEqual(fingerprint(imported), fingerprint(original))

        // The imported key is the same P-256 key: it can sign, and its public half
        // is the one inside the certificate.
        let key = try P256.Signing.PrivateKey(pemRepresentation: imported.keyPem)
        let originalKey = try P256.Signing.PrivateKey(pemRepresentation: original.keyPem)
        XCTAssertEqual(key.rawRepresentation, originalKey.rawRepresentation)
        let certDER = try XCTUnwrap(derBody(imported.certPem))
        XCTAssertNotNil(certDER.range(of: key.publicKey.x963Representation))
        let message = Data("swimble".utf8)
        let signature = try key.signature(for: message)
        XCTAssertTrue(key.publicKey.isValidSignature(signature, for: message))

        // And the imported identity can be exported again.
        let again = try CertificateActions.importP12(
            data: try CertificateActions.exportP12(imported, password: "second"), password: "second")
        XCTAssertEqual(fingerprint(again), fingerprint(original))
    }

    /// The Mac wizard allows a blank export password and tries a blank password first on import.
    func testBlankPasswordRoundTrips() throws {
        let original = try CertificateActions.generate(name: "Blank")
        let p12 = try CertificateActions.exportP12(original, password: "")
        let imported = try CertificateActions.importP12(data: p12, password: "")
        XCTAssertEqual(fingerprint(imported), fingerprint(original))
    }

    func testGenerateProducesAFreshValidIdentity() throws {
        let first = try CertificateActions.generate(name: "Swimble User")
        let second = try CertificateActions.generate(name: "Swimble User")
        XCTAssertTrue(first.certPem.contains("-----BEGIN CERTIFICATE-----"))
        XCTAssertTrue(first.keyPem.contains("PRIVATE KEY-----"))
        XCTAssertNotEqual(fingerprint(first), fingerprint(second))
    }

    func testGenerateRejectsABlankName() {
        XCTAssertThrowsError(try CertificateActions.generate(name: "  ")) { error in
            XCTAssertEqual(error as? CertificateActionError, .invalidName)
        }
    }

    /// While the store is still loading, its identity is an empty placeholder. It must never be exported.
    func testExportRefusesAnIncompleteIdentity() {
        let placeholder = ClientIdentity(certPem: "", keyPem: "")
        XCTAssertThrowsError(try CertificateActions.exportP12(placeholder, password: "pw")) { error in
            XCTAssertEqual(error as? CertificateActionError, .identityUnavailable)
        }
    }

    func testErrorsReadAsPlainLanguage() {
        for error in [CertificateActionError.wrongPassword, .notPKCS12, .incompleteBundle,
                      .identityUnavailable, .invalidName, .exportFailed] {
            let text = error.localizedDescription
            XCTAssertFalse(text.isEmpty)
            XCTAssertFalse(text.contains("CertificateActionError"), text)
        }
    }
}
