import AppKit
import Observation

/// What is in the file in iCloud Drive.
struct SyncedItems: Codable, Equatable {
    var items: [String: String] = [:]
    /// When something was deleted. An item that is only missing may have been
    /// lost when two Macs wrote at once, and is put back.
    var deleted: [String: Date] = [:]

    /// Brings the changes of this Mac since `base` (what was last synced) and
    /// those in the file together. Changes made here win.
    static func merge(base: [String: String], local: [String: String], remote: SyncedItems, now: Date = .now) -> SyncedItems {
        var result = remote
        for (key, value) in local {
            if remote.deleted[key] != nil, base[key] == value { continue }
            if remote.items[key] == nil || base[key] != value { result.items[key] = value }
            result.deleted[key] = nil
        }
        for key in base.keys where local[key] == nil {
            result.items[key] = nil
            if result.deleted[key] == nil { result.deleted[key] = now }
        }
        result.deleted = result.deleted.filter { now.timeIntervalSince($0.value) < 365 * 86_400 }
        return result
    }
}

/// Keeps saved servers, friends and nicknames the same on all the user's Macs,
/// through a file in iCloud Drive. (CloudKit would need a provisioning profile.)
@Observable @MainActor
final class CloudSync {
    static let shared = CloudSync()
    private(set) var isOn: Bool
    private(set) var problem: String?

    @ObservationIgnored private let drive: URL
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let bookmarks: BookmarkStore
    @ObservationIgnored private let preferences: ClientPreferences
    @ObservationIgnored private var presenter: Presenter?
    @ObservationIgnored private var activation: (any NSObjectProtocol)?
    @ObservationIgnored private var waiting: Task<Void, Never>?
    private static let onKey = "Swimble_CloudSync", baseKey = "Swimble_CloudSyncBase"

    private var file: URL { drive.appending(path: "Swimble/Servers.json") }

    init(drive: URL = URL.libraryDirectory.appending(path: "Mobile Documents/com~apple~CloudDocs"), defaults: UserDefaults = AppDefaults.standard,
         bookmarks: BookmarkStore = .shared, preferences: ClientPreferences = .shared) {
        self.drive = drive
        self.defaults = defaults
        self.bookmarks = bookmarks
        self.preferences = preferences
        isOn = defaults.bool(forKey: Self.onKey)
    }

    func start() {
        guard isOn, !AppDefaults.isTesting else { return }
        presenter = Presenter(file: file)
        activation = NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { CloudSync.shared.syncSoon() }
        }
        observe()
        syncSoon()
    }

    func set(_ isOn: Bool) {
        self.isOn = isOn
        defaults.set(isOn, forKey: Self.onKey)
        problem = nil
        waiting?.cancel()
        presenter?.stop()
        presenter = nil
        if let activation { NotificationCenter.default.removeObserver(activation) }
        activation = nil
        // Turned on again later, nothing counts as deleted in between.
        if !isOn { defaults.removeObject(forKey: Self.baseKey) }
        start()
    }

    private func observe() {
        withObservationTracking { _ = local } onChange: {
            Task { @MainActor in
                let sync = CloudSync.shared
                guard sync.isOn else { return }
                sync.observe()
                sync.syncSoon()
            }
        }
    }

    /// Many changes at once are one sync.
    func syncSoon() {
        guard isOn else { return }
        waiting?.cancel()
        waiting = Task {
            try? await Task.sleep(for: .seconds(1))
            if !Task.isCancelled { await sync() }
        }
    }

    // MARK: The items

    private struct Server: Codable {
        var name: String
        var host: String
        var port: UInt16
        var username: String
        var isFavorite: Bool
    }

    private static func key(_ server: ServerBookmark) -> String { "server/\(server.host.lowercased()):\(server.port)/\(server.username)" }

    /// Keeps the text the same for the same content.
    private static func text(_ server: ServerBookmark) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        let data = try? encoder.encode(Server(name: server.name, host: server.host, port: server.port, username: server.username, isFavorite: server.isFavorite))
        return data.map { String(decoding: $0, as: UTF8.self) } ?? ""
    }

    var local: [String: String] {
        var items: [String: String] = [:]
        for server in bookmarks.bookmarks where items[Self.key(server)] == nil { items[Self.key(server)] = Self.text(server) }
        for friend in preferences.friends { items["friend/\(friend)"] = "" }
        for (person, name) in preferences.nicknames { items["nickname/\(person)"] = name }
        return items
    }

    private func apply(_ items: [String: String]) {
        let current = local
        for (key, text) in items where current[key] != text {
            guard key.hasPrefix("server/"), let server = try? JSONDecoder().decode(Server.self, from: Data(text.utf8)),
                  let valid = try? ServerBookmark.validate(host: server.host, port: String(server.port), username: server.username) else { continue }
            if let saved = bookmarks.bookmarks.first(where: { Self.key($0) == key }) {
                bookmarks.setSynced(saved.id, name: server.name, isFavorite: server.isFavorite)
            } else {
                try? bookmarks.add(ServerBookmark(name: server.name, host: valid.host, port: valid.port, username: valid.username, isFavorite: server.isFavorite))
            }
        }
        for server in bookmarks.bookmarks where items[Self.key(server)] == nil { try? bookmarks.delete(server.id) }
        func people(_ prefix: String) -> [String: String] {
            Dictionary(uniqueKeysWithValues: items.filter { $0.key.hasPrefix(prefix) }.map { (String($0.key.dropFirst(prefix.count)), $0.value) })
        }
        let friends = Set(people("friend/").keys), nicknames = people("nickname/")
        if preferences.friends != friends { preferences.friends = friends }
        if preferences.nicknames != nicknames { preferences.nicknames = nicknames }
    }

    // MARK: The file

    private enum Problem: LocalizedError {
        case noDrive, unreadable
        var errorDescription: String? {
            switch self {
            case .noDrive: String(localized: "iCloud Drive isn't turned on for this Mac.")
            case .unreadable: String(localized: "The file in iCloud Drive can't be read. A newer Swimble may have written it.")
            }
        }
    }

    func sync() async {
        do {
            guard FileManager.default.fileExists(atPath: drive.path) else { throw Problem.noDrive }
            let file = file
            // May wait for a download, so never on the main thread.
            let remote = try await Task.detached { try Self.read(file) }.value
            // Without a file, nothing counts as deleted.
            let base = remote == nil ? [:] : defaults.dictionary(forKey: Self.baseKey) as? [String: String] ?? [:]
            let merged = SyncedItems.merge(base: base, local: local, remote: remote ?? SyncedItems())
            if merged != remote { try await Task.detached { try Self.write(merged, to: file) }.value }
            guard isOn else { return }
            apply(merged.items)
            // What couldn't be saved here isn't taken for a deletion next time.
            defaults.set(merged.items.filter { local[$0.key] == $0.value }, forKey: Self.baseKey)
            problem = nil
        } catch { problem = error.localizedDescription }
    }

    nonisolated private static func read(_ file: URL) throws -> SyncedItems? {
        var result: Result<SyncedItems?, any Error> = .success(nil), failure: NSError?
        NSFileCoordinator().coordinate(readingItemAt: file, error: &failure) { url in
            result = Result {
                do {
                    let decoder = JSONDecoder()
                    decoder.dateDecodingStrategy = .iso8601
                    return try decoder.decode(SyncedItems.self, from: Data(contentsOf: url))
                } catch CocoaError.fileReadNoSuchFile { return nil } catch is DecodingError { throw Problem.unreadable }
            }
        }
        if let failure, failure.code != CocoaError.fileReadNoSuchFile.rawValue { throw failure }
        return try result.get()
    }

    nonisolated private static func write(_ items: SyncedItems, to file: URL) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted]
        encoder.dateEncodingStrategy = .iso8601
        let data = try encoder.encode(items)
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        var result: Result<Void, any Error> = .success(()), failure: NSError?
        NSFileCoordinator().coordinate(writingItemAt: file, options: .forReplacing, error: &failure) { url in
            result = Result { try data.write(to: url, options: .atomic) }
        }
        if let failure { throw failure }
        try result.get()
    }

    /// Hears when iCloud brings a new version of the file.
    private final class Presenter: NSObject, NSFilePresenter, Sendable {
        let presentedItemURL: URL?
        let presentedItemOperationQueue = OperationQueue()

        init(file: URL) {
            presentedItemURL = file
            super.init()
            NSFileCoordinator.addFilePresenter(self)
        }

        func stop() { NSFileCoordinator.removeFilePresenter(self) }
        func presentedItemDidChange() { Task { @MainActor in CloudSync.shared.syncSoon() } }
    }
}
