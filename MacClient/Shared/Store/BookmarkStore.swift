import Foundation
import Observation

/// Why a saved server couldn't be changed.
public enum BookmarkError: LocalizedError, Equatable, Sendable {
    case emptyHost
    case invalidHost
    case invalidPort
    case emptyUsername
    case keychain
    case missing

    public var errorDescription: String? {
        switch self {
        case .emptyHost: String(localized: "Enter the server's address.")
        case .invalidHost: String(localized: "This isn't a valid server address.")
        case .invalidPort: String(localized: "The port must be a number from 1 to 65535.")
        case .emptyUsername: String(localized: "Enter a username.")
        case .keychain: String(localized: "The Keychain didn't accept the server password. Unlock it and try again; nothing was changed.")
        case .missing: String(localized: "This server was deleted in another window.")
        }
    }
}

/// The saved servers, shared by every window. Passwords live in the Keychain
/// only; the list in the preferences never contains them.
@Observable @MainActor
public final class BookmarkStore {
    public static let shared = BookmarkStore()

    public internal(set) var bookmarks: [ServerBookmark] = []
    @ObservationIgnored private let defaults: UserDefaults
    private static let key = "Swimble_Bookmarks"
    private static let legacyKey = "MumbleGlass_Bookmarks"

    init(defaults: UserDefaults = AppDefaults.standard) {
        self.defaults = defaults
        load()
    }

    private func load() {
        guard let data = defaults.data(forKey: Self.key) ?? defaults.data(forKey: Self.legacyKey),
              let saved = try? JSONDecoder().decode([ServerBookmark].self, from: data) else { return }
        bookmarks = saved
        // Old versions kept passwords in the list. It is only rewritten once all of
        // them are in the Keychain.
        if (try? movePasswordsToKeychain()) != nil {
            save()
            defaults.removeObject(forKey: Self.legacyKey)
        }
    }

    private func movePasswordsToKeychain() throws {
        for bookmark in bookmarks {
            guard let password = bookmark.password, !password.isEmpty else { continue }
            guard KeychainHelper.saveServerPassword(bookmarkId: bookmark.id, password: password) else { throw BookmarkError.keychain }
        }
        for index in bookmarks.indices where bookmarks[index].password != nil { bookmarks[index].password = nil }
    }

    private func save() {
        guard let data = try? JSONEncoder().encode(bookmarks) else { return }
        defaults.set(data, forKey: Self.key)
    }

    public func bookmark(id: UUID?) -> ServerBookmark? { bookmarks.first { $0.id == id } }

    /// Adds a server; its password, if any, goes to the Keychain.
    public func add(_ bookmark: ServerBookmark) throws {
        try movePasswordsToKeychain()
        if let password = bookmark.password, !password.isEmpty,
           !KeychainHelper.saveServerPassword(bookmarkId: bookmark.id, password: password) { throw BookmarkError.keychain }
        var saved = bookmark
        saved.password = nil
        bookmarks.append(saved)
        save()
    }

    /// Replaces a server. An empty password removes the stored one.
    public func update(_ bookmark: ServerBookmark) throws {
        try movePasswordsToKeychain()
        guard let index = bookmarks.firstIndex(where: { $0.id == bookmark.id }) else { throw BookmarkError.missing }
        let stored = if let password = bookmark.password, !password.isEmpty {
            KeychainHelper.saveServerPassword(bookmarkId: bookmark.id, password: password)
        } else {
            KeychainHelper.deleteServerPassword(bookmarkId: bookmark.id)
        }
        guard stored else { throw BookmarkError.keychain }
        var saved = bookmark
        saved.password = nil
        bookmarks[index] = saved
        save()
    }

    public func delete(_ id: UUID) throws {
        try movePasswordsToKeychain()
        guard KeychainHelper.deleteServerPassword(bookmarkId: id) else { throw BookmarkError.keychain }
        bookmarks.removeAll { $0.id == id }
        save()
    }

    public func setFavorite(_ id: UUID, _ isFavorite: Bool) throws {
        try movePasswordsToKeychain()
        guard let index = bookmarks.firstIndex(where: { $0.id == id }) else { throw BookmarkError.missing }
        bookmarks[index].isFavorite = isFavorite
        save()
    }

    /// Changes made on another Mac.
    func setSynced(_ id: UUID, name: String, isFavorite: Bool) {
        guard let index = bookmarks.firstIndex(where: { $0.id == id }) else { return }
        bookmarks[index].name = name
        bookmarks[index].isFavorite = isFavorite
        save()
    }

    /// A copy connects exactly like the original, so it gets its own copy of the
    /// stored password.
    public func duplicate(_ id: UUID) throws -> ServerBookmark {
        guard let original = bookmark(id: id) else { throw BookmarkError.missing }
        var copy = original
        copy.id = UUID()
        copy.name = String(localized: "\(original.name) (Copy)")
        copy.isFavorite = false
        copy.password = original.password ?? KeychainHelper.loadServerPassword(bookmarkId: id)
        try add(copy)
        return bookmark(id: copy.id) ?? copy
    }

    /// Adds the servers that aren't saved yet (same address, port and username).
    /// Returns how many were added.
    public func importServers(_ servers: [ServerBookmark]) throws -> Int {
        var added = 0
        for server in servers where !bookmarks.contains(where: { $0.sameServerAndUser(as: server) }) {
            var new = server
            new.id = UUID()
            try add(new)
            added += 1
        }
        return added
    }
}

extension ServerBookmark {
    func sameServerAndUser(as other: ServerBookmark) -> Bool {
        host.caseInsensitiveCompare(other.host) == .orderedSame && port == other.port && username == other.username
    }

    /// Checks what was typed into a server form. Returns the cleaned values.
    public static func validate(host: String, port: String, username: String) throws -> (host: String, port: UInt16, username: String) {
        let host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !host.isEmpty else { throw BookmarkError.emptyHost }
        let clean = MumbleStore.cleanServerHost(host)
        guard !clean.isEmpty, clean.rangeOfCharacter(from: .whitespacesAndNewlines.union(CharacterSet(charactersIn: "/@?#"))) == nil else {
            throw BookmarkError.invalidHost
        }
        let port = port.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let number = UInt16(port), number > 0 else { throw BookmarkError.invalidPort }
        let username = username.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !username.isEmpty else { throw BookmarkError.emptyUsername }
        return (clean, number, username)
    }
}
