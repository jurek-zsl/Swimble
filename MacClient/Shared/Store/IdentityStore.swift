import CryptoKit
import Foundation
import Observation

/// The one client certificate every window uses. Replacing it changes what the
/// next connections use; a TLS session that is already open keeps the
/// certificate it started with (`MumbleStore.sessionFingerprint`).
@Observable @MainActor
public final class IdentityStore {
    public enum State: Equatable, Sendable {
        case loading
        case ready
        /// The Keychain couldn't be read or the stored identity is damaged. Nothing was replaced.
        case failed(String)
    }

    public static let shared = IdentityStore(repository: .shared)

    public private(set) var state: State = .loading
    public private(set) var identity: ClientIdentity?
    /// SHA-1 of the certificate, which is how Mumble servers recognize a user.
    public private(set) var fingerprint = ""
    /// The certificate and any issuers stored with it, its own first.
    public private(set) var certificates: [CertificateInfo] = []

    public var isReady: Bool { state == .ready }
    public var errorMessage: String? { if case .failed(let message) = state { message } else { nil } }

    @ObservationIgnored private let repository: CredentialRepository
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var loading: Task<Void, Never>?
    private static let backupKey = "Swimble_BackedUpCertificate"
    private var backedUpFingerprint: String?

    init(repository: CredentialRepository, defaults: UserDefaults = AppDefaults.standard) {
        self.repository = repository
        self.defaults = defaults
        backedUpFingerprint = defaults.string(forKey: Self.backupKey)
    }

    /// Loads the identity once; every caller waits for the same load. Call it
    /// again after a failure (the user unlocked the Keychain) to retry.
    public func load() async {
        if isReady { return }
        if let loading { return await loading.value }
        state = .loading
        let task = Task {
            do { adopt(try await repository.loadIdentity()) } catch { state = .failed(error.localizedDescription) }
        }
        loading = task
        await task.value
        loading = nil
    }

    /// Stores `newIdentity` and uses it for every connection made from now on.
    /// The old one stays in use when the Keychain refuses the new one.
    public func replace(with newIdentity: ClientIdentity) async throws {
        try await repository.replaceIdentity(newIdentity)
        adopt(newIdentity)
    }

    private func adopt(_ value: ClientIdentity) {
        identity = value
        fingerprint = MumbleStore.computeFingerprint(pem: value.certPem)
        certificates = (try? inspectCertificatesPem(pem: value.certPem)) ?? []
        state = .ready
    }

    /// Whether the certificate in use was exported to a file. Without a backup,
    /// losing this Mac loses the user's registration on every server.
    public var isBackedUp: Bool { !fingerprint.isEmpty && backedUpFingerprint == fingerprint }

    /// Call after the certificate in use was written to a file, or when it came from one.
    public func markBackedUp() {
        guard !fingerprint.isEmpty else { return }
        backedUpFingerprint = fingerprint
        defaults.set(fingerprint, forKey: Self.backupKey)
    }
}
