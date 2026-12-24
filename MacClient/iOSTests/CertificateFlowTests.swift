import XCTest
@testable import SwimbleMobile

/// Stands in for `MumbleStore`'s identity: records replacements, can fail like a locked Keychain.
@MainActor
private final class FakeIdentityStore: IdentityStoring {
    var currentIdentity: ClientIdentity?
    var isIdentityReady: Bool
    var identityError: String?
    var certFingerprint: String
    var failSave = false
    var updates: [ClientIdentity] = []
    var backups = 0

    init(identity: ClientIdentity?) {
        currentIdentity = identity
        isIdentityReady = identity != nil
        certFingerprint = identity.map { MumbleStore.computeFingerprint(pem: $0.certPem) } ?? "Loading identity…"
    }

    func markIdentityBackedUp() { backups += 1 }

    func updateClientIdentity(_ newIdentity: ClientIdentity) async throws {
        if failSave { throw CocoaError(.fileWriteNoPermission) }
        updates.append(newIdentity)
        currentIdentity = newIdentity
        certFingerprint = MumbleStore.computeFingerprint(pem: newIdentity.certPem)
        isIdentityReady = true
        identityError = nil
    }
}

@MainActor
final class CertificateFlowTests: XCTestCase {
    private var exportRoot: URL!
    private var current: ClientIdentity!
    private var store: FakeIdentityStore!
    private var flow: CertificateFlow!

    override func setUp() async throws {
        exportRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("CertificateFlowTests-\(UUID().uuidString)", isDirectory: true)
        current = try CertificateActions.generate(name: "Current")
        store = FakeIdentityStore(identity: current)
        flow = CertificateFlow(store: store, exportRoot: exportRoot)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: exportRoot)
    }

    private func fingerprint(_ identity: ClientIdentity) -> String {
        MumbleStore.computeFingerprint(pem: identity.certPem)
    }

    private func failureMessage() -> String? {
        if case .failure(let message) = flow.status { return message }
        return nil
    }

    // MARK: Import

    func testPasswordProtectedImportAsksThenConfirmsBeforeReplacing() async throws {
        let other = try CertificateActions.generate(name: "From Mac")
        let p12 = try CertificateActions.exportP12(other, password: "pw")

        await flow.beginImport(data: p12, fileName: "Mac.p12")
        XCTAssertEqual(flow.passwordRequest?.fileName, "Mac.p12")
        XCTAssertNil(flow.pendingReplacement)

        await flow.submitImportPassword("pw")
        XCTAssertNil(flow.passwordRequest)
        XCTAssertEqual(flow.pendingReplacement?.fingerprint, fingerprint(other))
        XCTAssertTrue(store.updates.isEmpty, "Nothing is replaced before the user confirms")
        XCTAssertEqual(store.certFingerprint, fingerprint(current))

        await flow.confirmReplacement()
        XCTAssertEqual(store.updates.map(fingerprint), [fingerprint(other)])
        XCTAssertEqual(store.backups, 1, "it came from a file, so a backup exists")
        XCTAssertNil(flow.pendingReplacement)
        guard case .success = flow.status else { return XCTFail("Expected success, got \(String(describing: flow.status))") }
    }

    func testWrongPasswordKeepsThePromptAndTheIdentity() async throws {
        let other = try CertificateActions.generate(name: "Other")
        let p12 = try CertificateActions.exportP12(other, password: "pw")

        await flow.beginImport(data: p12, fileName: "Other.p12")
        await flow.submitImportPassword("wrong")

        XCTAssertNotNil(flow.passwordRequest, "The user can try the password again")
        XCTAssertEqual(flow.passwordRequest?.error, CertificateActionError.wrongPassword.localizedDescription)
        XCTAssertNil(flow.pendingReplacement)
        XCTAssertTrue(store.updates.isEmpty)
        XCTAssertEqual(store.certFingerprint, fingerprint(current))
    }

    func testNonCertificateFileFailsWithoutAPasswordPrompt() async {
        await flow.beginImport(data: Data("hello".utf8), fileName: "notes.txt")

        XCTAssertEqual(failureMessage(), CertificateActionError.notPKCS12.localizedDescription)
        XCTAssertNil(flow.passwordRequest)
        XCTAssertNil(flow.pendingReplacement)
        XCTAssertTrue(store.updates.isEmpty)
    }

    func testBlankPasswordFileSkipsThePrompt() async throws {
        let other = try CertificateActions.generate(name: "Blank")
        await flow.beginImport(data: try CertificateActions.exportP12(other, password: ""), fileName: "Blank.p12")

        XCTAssertNil(flow.passwordRequest)
        XCTAssertEqual(flow.pendingReplacement?.fingerprint, fingerprint(other))
        XCTAssertTrue(store.updates.isEmpty)
    }

    func testCancellingLeavesTheIdentityAndForgetsTheFile() async throws {
        let other = try CertificateActions.generate(name: "Other")
        let p12 = try CertificateActions.exportP12(other, password: "pw")

        await flow.beginImport(data: p12, fileName: "Other.p12")
        flow.cancelImport()
        XCTAssertNil(flow.passwordRequest)

        await flow.beginImport(data: p12, fileName: "Other.p12")
        await flow.submitImportPassword("pw")
        flow.cancelReplacement()
        XCTAssertNil(flow.pendingReplacement)

        await flow.confirmReplacement()
        XCTAssertTrue(store.updates.isEmpty)
        XCTAssertEqual(store.certFingerprint, fingerprint(current))
    }

    func testKeychainFailureReportsThatTheIdentityDidNotChange() async throws {
        store.failSave = true
        let other = try CertificateActions.generate(name: "Other")
        await flow.beginImport(data: try CertificateActions.exportP12(other, password: ""), fileName: "Other.p12")
        await flow.confirmReplacement()

        XCTAssertTrue(store.updates.isEmpty)
        XCTAssertEqual(store.certFingerprint, fingerprint(current))
        XCTAssertTrue(failureMessage()?.contains("not changed") == true, String(describing: flow.status))
    }

    func testImportingTheCurrentIdentityChangesNothing() async throws {
        await flow.beginImport(data: try CertificateActions.exportP12(current, password: ""), fileName: "Same.p12")

        XCTAssertNil(flow.pendingReplacement)
        XCTAssertTrue(store.updates.isEmpty)
        guard case .success = flow.status else { return XCTFail("Expected an informational success") }
    }

    func testDamagedStoredIdentityCanBeReplacedByImport() async throws {
        store.currentIdentity = nil
        store.isIdentityReady = false
        store.identityError = "The stored client identity is damaged"
        XCTAssertTrue(flow.canReplace)
        XCTAssertFalse(flow.canExport)

        let other = try CertificateActions.generate(name: "Backup")
        await flow.beginImport(data: try CertificateActions.exportP12(other, password: ""), fileName: "Backup.p12")
        await flow.confirmReplacement()
        XCTAssertEqual(store.updates.map(fingerprint), [fingerprint(other)])
    }

    func testNothingCanBeReplacedWhileTheIdentityIsLoading() async throws {
        store.currentIdentity = nil
        store.isIdentityReady = false
        XCTAssertFalse(flow.canReplace)
        XCTAssertFalse(flow.canExport)

        let other = try CertificateActions.generate(name: "Other")
        await flow.beginImport(data: try CertificateActions.exportP12(other, password: ""), fileName: "Other.p12")
        await flow.confirmReplacement()
        await flow.generateNew()
        XCTAssertTrue(store.updates.isEmpty)
    }

    func testReadingAFileRejectsOversizedFiles() throws {
        try FileManager.default.createDirectory(at: exportRoot, withIntermediateDirectories: true)
        let big = exportRoot.appendingPathComponent("big.p12")
        try Data(count: CertificateFlow.maxImportSize + 1).write(to: big)
        XCTAssertThrowsError(try CertificateFlow.readCertificateFile(at: big))

        let small = exportRoot.appendingPathComponent("small.p12")
        try Data([0x30, 0x03, 0x02, 0x01, 0x03]).write(to: small)
        XCTAssertEqual(try CertificateFlow.readCertificateFile(at: small).count, 5)
    }

    // MARK: Generate

    func testGenerateReplacesTheIdentity() async {
        await flow.generateNew()
        XCTAssertEqual(store.updates.count, 1)
        XCTAssertEqual(store.backups, 0)
        XCTAssertNotEqual(store.certFingerprint, fingerprint(current))
    }

    // MARK: Export

    func testExportWritesAPrivateTempFileThatFinishDeletes() async throws {
        await flow.export(password: "pw")
        let url = try XCTUnwrap(flow.exportedFile?.url)

        XCTAssertEqual(url.pathExtension, "p12")
        XCTAssertTrue(url.path.hasPrefix(exportRoot.path), "Export stays in its own temp folder")
        XCTAssertNotEqual(url.deletingLastPathComponent().standardizedFileURL, exportRoot.standardizedFileURL,
                          "Each export gets a unique folder")
        let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        if let protection = attributes[.protectionKey] as? FileProtectionType {
            XCTAssertEqual(protection, .complete)
        }
        let imported = try CertificateActions.importP12(data: try Data(contentsOf: url), password: "pw")
        XCTAssertEqual(fingerprint(imported), fingerprint(current))

        flow.finishExport()
        XCTAssertNil(flow.exportedFile)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.deletingLastPathComponent().path))
    }

    func testExportIsRefusedWhileTheIdentityIsUnavailable() async {
        store.currentIdentity = nil
        store.isIdentityReady = false

        await flow.export(password: "pw")

        XCTAssertNil(flow.exportedFile)
        XCTAssertEqual(failureMessage(), CertificateActionError.identityUnavailable.localizedDescription)
        XCTAssertFalse(FileManager.default.fileExists(atPath: exportRoot.path))
    }

    func testRemoveStaleExportsDeletesLeftoversFromAnEarlierRun() throws {
        let leftover = exportRoot.appendingPathComponent("old", isDirectory: true)
        try FileManager.default.createDirectory(at: leftover, withIntermediateDirectories: true)
        try Data([1]).write(to: leftover.appendingPathComponent("Swimble_Certificate.p12"))

        flow.removeStaleExports()

        XCTAssertFalse(FileManager.default.fileExists(atPath: exportRoot.path))
    }

    func testExportPasswordRules() {
        XCTAssertNil(CertificateFlow.exportPasswordProblem(password: "pw", confirmation: "pw"))
        XCTAssertNil(CertificateFlow.exportPasswordProblem(password: "", confirmation: ""),
                     "A blank password is allowed, as on the Mac")
        XCTAssertNotNil(CertificateFlow.exportPasswordProblem(password: "pw", confirmation: "pW"))
    }

    /// On iOS the core cannot run the `openssl` tool, so this covers its built-in PKCS#12 path.
    func testCertificateActionsRoundTripOnIOS() throws {
        let p12 = try CertificateActions.exportP12(current, password: "pw")
        XCTAssertEqual(fingerprint(try CertificateActions.importP12(data: p12, password: "pw")), fingerprint(current))
        XCTAssertThrowsError(try CertificateActions.importP12(data: p12, password: "wrong")) { error in
            XCTAssertEqual(error as? CertificateActionError, .wrongPassword)
        }
    }
}
