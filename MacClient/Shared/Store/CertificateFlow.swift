import Foundation
import Observation

/// The part of `MumbleStore` the certificate screen reads and replaces. Tests use a fake.
@MainActor
protocol IdentityStoring: AnyObject {
    /// The identity in use; nil while it loads or when the stored one is damaged.
    var currentIdentity: ClientIdentity? { get }
    var certFingerprint: String { get }
    var isIdentityReady: Bool { get }
    /// Set when the stored identity could not be loaded (damaged or Keychain locked).
    var identityError: String? { get }
    /// Saves to the Keychain first; on failure throws and leaves the identity as it was.
    func updateClientIdentity(_ newIdentity: ClientIdentity) async throws
    /// The identity in use now also exists in a file of the user's.
    func markIdentityBackedUp()
}

extension MumbleStore: IdentityStoring {
    var currentIdentity: ClientIdentity? { isIdentityReady ? clientIdentity : nil }
    func markIdentityBackedUp() { IdentityStore.shared.markBackedUp() }
}

/// The crypto the flow runs, swappable in tests.
struct CertificateOperations: Sendable {
    var importP12: @Sendable (Data, String) throws -> ClientIdentity
    var exportP12: @Sendable (ClientIdentity, String) throws -> Data
    var generate: @Sendable (String) throws -> ClientIdentity

    static let live = CertificateOperations(
        importP12: { try CertificateActions.importP12(data: $0, password: $1) },
        exportP12: { try CertificateActions.exportP12($0, password: $1) },
        generate: { try CertificateActions.generate(name: $0) }
    )
}

enum CertificateStatus: Equatable {
    case success(String)
    case failure(String)
}

/// A picked `.p12` that needs its password. Holds the file bytes only until the
/// import finishes or is cancelled; never holds the password.
struct ImportPasswordRequest: Identifiable {
    let id = UUID()
    let fileName: String
    fileprivate let data: Data
    /// Shown under the password field after a failed attempt.
    var error: String?
}

/// A decoded identity waiting for the user to confirm that it replaces the current one.
struct PendingReplacement: Identifiable {
    let id = UUID()
    let fileName: String
    let fingerprint: String
    fileprivate let identity: ClientIdentity
}

struct ExportedCertificate: Identifiable {
    let id = UUID()
    let url: URL
}

/// Sequences the certificate screen: import (file → password → confirm → replace),
/// generate (already confirmed by the view), and export (password → temp file → share → delete).
/// The current identity changes only through `IdentityStoring.updateClientIdentity`, and only
/// after a fully decoded identity has been confirmed, so a failed import never touches it.
@MainActor
@Observable
final class CertificateFlow {
    static let maxImportSize = 1_000_000
    static let exportFileName = "Swimble_Certificate.p12"

    private(set) var status: CertificateStatus?
    var passwordRequest: ImportPasswordRequest?
    var pendingReplacement: PendingReplacement?
    private(set) var exportedFile: ExportedCertificate?
    private(set) var isWorking = false

    @ObservationIgnored private let store: IdentityStoring
    @ObservationIgnored private let operations: CertificateOperations
    @ObservationIgnored private let exportRoot: URL

    init(store: IdentityStoring,
         operations: CertificateOperations = .live,
         exportRoot: URL = FileManager.default.temporaryDirectory
            .appendingPathComponent("CertificateExport", isDirectory: true)) {
        self.store = store
        self.operations = operations
        self.exportRoot = exportRoot
    }

    /// Import and generate are allowed once the identity loaded, or when it is known to be damaged.
    var canReplace: Bool { !isWorking && (store.isIdentityReady || store.identityError != nil) }
    var canExport: Bool { !isWorking && store.currentIdentity != nil }

    func clearStatus() { status = nil }

    // MARK: Import

    /// Reads a file picked with `.fileImporter`, which may live outside the sandbox.
    static func readCertificateFile(at url: URL) throws -> Data {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        if let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size > maxImportSize {
            throw CertificateActionError.notPKCS12
        }
        let data = try Data(contentsOf: url)
        guard data.count <= maxImportSize else { throw CertificateActionError.notPKCS12 }
        return data
    }

    func importFile(at url: URL) async {
        let data: Data
        do {
            data = try Self.readCertificateFile(at: url)
        } catch let error as CertificateActionError {
            status = .failure(error.localizedDescription); return
        } catch {
            status = .failure(String(localized: "The file couldn't be read. Copy it to this device first, then try again."))
            return
        }
        await beginImport(data: data, fileName: url.lastPathComponent)
    }

    /// Tries a blank password first (as the Mac does); asks for one only if that fails.
    func beginImport(data: Data, fileName: String) async {
        guard canReplace else { return }
        status = nil
        guard CertificateActions.looksLikePKCS12(data) else {
            status = .failure(CertificateActionError.notPKCS12.localizedDescription)
            return
        }
        switch await decode(data, password: "") {
        case .success(let identity):
            stage(identity, fileName: fileName)
        case .failure(.wrongPassword):
            passwordRequest = ImportPasswordRequest(fileName: fileName, data: data)
        case .failure(let error):
            status = .failure(error.localizedDescription)
        }
    }

    func submitImportPassword(_ password: String) async {
        guard let request = passwordRequest else { return }
        switch await decode(request.data, password: password) {
        case .success(let identity):
            passwordRequest = nil
            stage(identity, fileName: request.fileName)
        case .failure(.wrongPassword):
            passwordRequest?.error = CertificateActionError.wrongPassword.localizedDescription
        case .failure(let error):
            passwordRequest = nil
            status = .failure(error.localizedDescription)
        }
    }

    func cancelImport() { passwordRequest = nil }

    private func decode(_ data: Data, password: String) async -> Result<ClientIdentity, CertificateActionError> {
        isWorking = true
        defer { isWorking = false }
        let importP12 = operations.importP12
        do {
            return .success(try await Task.detached { try importP12(data, password) }.value)
        } catch let error as CertificateActionError {
            return .failure(error)
        } catch {
            return .failure(.other(error.localizedDescription))
        }
    }

    private func stage(_ identity: ClientIdentity, fileName: String) {
        let fingerprint = MumbleStore.computeFingerprint(pem: identity.certPem)
        if store.isIdentityReady && fingerprint == store.certFingerprint {
            status = .success(String(localized: "This certificate is already your identity. Nothing changed."))
            return
        }
        pendingReplacement = PendingReplacement(fileName: fileName, fingerprint: fingerprint, identity: identity)
    }

    func cancelReplacement() { pendingReplacement = nil }

    func confirmReplacement() async {
        guard let pending = pendingReplacement else { return }
        pendingReplacement = nil
        guard canReplace else { return }
        await install(pending.identity, success: String(localized: "Imported \(pending.fileName). It is now your identity."), fromFile: true)
    }

    // MARK: Generate

    /// Replaces the identity with a new one. The view asks for confirmation first.
    func generateNew() async {
        guard canReplace else { return }
        status = nil
        let generate = operations.generate
        isWorking = true
        let result = await Task.detached { Result { try generate("Swimble User") } }.value
        isWorking = false
        switch result {
        case .success(let identity):
            await install(identity, success: String(localized: "A new certificate is now your identity."), fromFile: false)
        case .failure(let error):
            status = .failure(String(localized: "A new certificate could not be created. \(error.localizedDescription)"))
        }
    }

    private func install(_ identity: ClientIdentity, success: String, fromFile: Bool) async {
        isWorking = true
        defer { isWorking = false }
        do {
            try await store.updateClientIdentity(identity)
            if fromFile { store.markIdentityBackedUp() }
            status = .success(success)
        } catch {
            status = .failure(String(localized: "Your identity was not changed: it could not be saved to the Keychain."))
        }
    }

    // MARK: Export

    /// Nil when the export password is acceptable. Blank is allowed, as on the Mac.
    static func exportPasswordProblem(password: String, confirmation: String) -> String? {
        password == confirmation ? nil : String(localized: "The passwords don't match.")
    }

    /// Writes the current identity to a new, protected temp file for the share sheet.
    func export(password: String) async {
        status = nil
        finishExport()
        guard let identity = store.currentIdentity else {
            status = .failure(CertificateActionError.identityUnavailable.localizedDescription)
            return
        }
        let exportP12 = operations.exportP12
        isWorking = true
        defer { isWorking = false }
        do {
            let data = try await Task.detached { try exportP12(identity, password) }.value
            let folder = exportRoot.appendingPathComponent(UUID().uuidString, isDirectory: true)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let url = folder.appendingPathComponent(Self.exportFileName)
            do {
                try data.write(to: url, options: [.withoutOverwriting, .completeFileProtection])
            } catch {
                try? FileManager.default.removeItem(at: folder)
                throw error
            }
            exportedFile = ExportedCertificate(url: url)
        } catch let error as CertificateActionError {
            status = .failure(error.localizedDescription)
        } catch {
            status = .failure(String(localized: "The certificate file could not be written."))
        }
    }

    /// Writes the current identity to a place the user chose.
    func export(password: String, to url: URL) async {
        status = nil
        guard let identity = store.currentIdentity else {
            status = .failure(CertificateActionError.identityUnavailable.localizedDescription)
            return
        }
        let exportP12 = operations.exportP12
        isWorking = true
        defer { isWorking = false }
        do {
            try await Task.detached { try exportP12(identity, password).write(to: url, options: .atomic) }.value
            // Somebody may have replaced the identity in the meantime.
            if store.currentIdentity?.certPem == identity.certPem { store.markIdentityBackedUp() }
            status = .success(String(localized: "Your certificate was saved to \(url.lastPathComponent)."))
        } catch let error as CertificateActionError {
            status = .failure(error.localizedDescription)
        } catch {
            status = .failure(String(localized: "The certificate file could not be written."))
        }
    }

    /// Deletes the exported file and its folder once sharing is over.
    func finishExport() {
        guard let file = exportedFile else { return }
        exportedFile = nil
        try? FileManager.default.removeItem(at: file.url.deletingLastPathComponent())
    }

    /// Removes export files an earlier run left behind (e.g. the app was closed mid-share).
    func removeStaleExports() {
        guard exportedFile == nil else { return }
        try? FileManager.default.removeItem(at: exportRoot)
    }
}
