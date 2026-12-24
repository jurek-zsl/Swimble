import Foundation

/// Saved servers as a file to share or to move to another device. It never
/// contains passwords: they stay in the Keychain.
enum ServerListFile {
    private struct Contents: Codable {
        var version = 1
        var servers: [Server]
    }

    private struct Server: Codable {
        var name: String?
        var host: String
        var port: Int?
        var username: String?
        var isFavorite: Bool?
    }

    enum ReadError: LocalizedError, Equatable {
        case notAServerList, newerVersion
        var errorDescription: String? {
            switch self {
            case .notAServerList: String(localized: "This file is not a Swimble server list.")
            case .newerVersion: String(localized: "This server list was made by a newer version of Swimble.")
            }
        }
    }

    static func data(for servers: [ServerBookmark]) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(Contents(servers: servers.map {
            Server(name: $0.name, host: $0.host, port: Int($0.port), username: $0.username, isFavorite: $0.isFavorite)
        }))
    }

    /// The usable servers, and how many entries weren't.
    static func read(_ data: Data, fallbackUsername: String) throws -> (servers: [ServerBookmark], skipped: Int) {
        guard data.count <= 5_000_000, let contents = try? JSONDecoder().decode(Contents.self, from: data) else { throw ReadError.notAServerList }
        guard contents.version == 1 else { throw ReadError.newerVersion }
        let servers = contents.servers.compactMap { server -> ServerBookmark? in
            let username = server.username.flatMap { $0.isEmpty ? nil : $0 } ?? fallbackUsername
            guard let clean = try? ServerBookmark.validate(host: server.host, port: String(server.port ?? 64738), username: username) else { return nil }
            let name = server.name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            var bookmark = ServerBookmark(name: name.isEmpty ? clean.host : name, host: clean.host, port: clean.port, username: clean.username)
            bookmark.isFavorite = server.isFavorite ?? false
            return bookmark
        }
        return (servers, contents.servers.count - servers.count)
    }
}
