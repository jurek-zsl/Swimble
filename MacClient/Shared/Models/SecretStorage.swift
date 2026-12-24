import Foundation
import Security

/// Where `KeychainHelper` keeps its items. Tests swap in a disposable one, so
/// they never touch the user's Keychain.
public protocol SecretStorage: Sendable {
    /// nil when there is no such item; throws when it can't be read.
    func read(account: String, service: String) throws -> Data?
    func write(account: String, service: String, data: Data) -> Bool
    /// True when the item is gone, also when it never existed.
    func delete(account: String, service: String) -> Bool
}

struct SystemKeychain: SecretStorage {
    private func query(_ account: String, _ service: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: account]
    }

    func read(account: String, service: String) throws -> Data? {
        var query = query(account, service)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else {
            let text = SecCopyErrorMessageString(status, nil) as String?
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(status), userInfo: text.map { [NSLocalizedDescriptionKey: $0] })
        }
        return item as? Data
    }

    func write(account: String, service: String, data: Data) -> Bool {
        let query = query(account, service)
        let status = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if status == errSecSuccess { return true }
        guard status == errSecItemNotFound else { return false }
        var item = query
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        return SecItemAdd(item as CFDictionary, nil) == errSecSuccess
    }

    func delete(account: String, service: String) -> Bool {
        let status = SecItemDelete(query(account, service) as CFDictionary)
        return status == errSecSuccess || status == errSecItemNotFound
    }
}

#if DEBUG
/// A Keychain stand-in for tests, which can also be made to fail.
final class MemorySecretStorage: SecretStorage, @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String: Data] = [:]
    private var _isLocked = false
    /// Like a locked Keychain: every access fails.
    var isLocked: Bool {
        get { lock.withLock { _isLocked } }
        set { lock.withLock { _isLocked = newValue } }
    }
    var count: Int { lock.withLock { items.count } }

    private func key(_ account: String, _ service: String) -> String { "\(service)\u{0}\(account)" }

    func read(account: String, service: String) throws -> Data? {
        try lock.withLock {
            if _isLocked { throw NSError(domain: NSOSStatusErrorDomain, code: Int(errSecInteractionNotAllowed)) }
            return items[key(account, service)]
        }
    }

    func write(account: String, service: String, data: Data) -> Bool {
        lock.withLock {
            if _isLocked { return false }
            items[key(account, service)] = data
            return true
        }
    }

    func delete(account: String, service: String) -> Bool {
        lock.withLock {
            if _isLocked { return false }
            items[key(account, service)] = nil
            return true
        }
    }
}
#endif
