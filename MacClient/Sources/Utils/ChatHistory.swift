import Foundation

/// Messages of earlier sessions, one file for each server and username. Only
/// written when the user turned it on; only the user's account can read it.
final class ChatHistory: Sendable {
    static let shared = ChatHistory(folder: URL.applicationSupportDirectory.appending(path: "Swimble/Chat History"))
    let folder: URL
    /// All file access, in order.
    private let queue = DispatchQueue(label: "swimble.chat-history", qos: .utility)
    private let limit: Int

    init(folder: URL, limit: Int = 4_000_000) {
        self.folder = folder
        self.limit = limit
    }

    private func file(of server: ServerBookmark) -> URL {
        let name = "\(server.username)@\(server.host.lowercased())-\(server.port)"
        return folder.appending(path: String(name.map { $0 == "/" || $0 == ":" ? "_" : $0 }.prefix(200)) + ".jsonl")
    }

    /// Pictures are left out: they would make the files huge.
    static func withoutPictures(_ html: String) -> String {
        html.replacing(/<img\b[^>]*>/.ignoresCase(), with: "[\(String(localized: "picture"))]")
    }

    func add(_ message: SavedChatMessage, of server: ServerBookmark) {
        let file = file(of: server)
        queue.async { [folder, limit] in
            var message = message
            message.html = Self.withoutPictures(message.html)
            guard var line = try? JSONEncoder().encode(message) else { return }
            line.append(0x0A)
            let files = FileManager.default
            try? files.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            if !files.fileExists(atPath: file.path) { files.createFile(atPath: file.path, contents: nil, attributes: [.posixPermissions: 0o600]) }
            guard let handle = try? FileHandle(forUpdating: file) else { return }
            defer { try? handle.close() }
            guard let size = try? handle.seekToEnd(), (try? handle.write(contentsOf: line)) != nil, Int(size) > limit else { return }
            // Too long: keep the newer half.
            let newer = Self.tail(of: handle, bytes: limit / 2)
            try? handle.truncate(atOffset: 0)
            try? handle.write(contentsOf: newer)
        }
    }

    /// The last whole lines of a file.
    private static func tail(of handle: FileHandle, bytes: Int) -> Data {
        guard let size = try? handle.seekToEnd() else { return Data() }
        let start = size > bytes ? size - UInt64(bytes) : 0
        guard (try? handle.seek(toOffset: start)) != nil, let data = try? handle.readToEnd() else { return Data() }
        guard start > 0, let end = data.firstIndex(of: 0x0A) else { return data }
        return Data(data[data.index(after: end)...])
    }

    func recent(of server: ServerBookmark, count: Int = 200) -> [SavedChatMessage] {
        let file = file(of: server)
        return queue.sync {
            guard let handle = try? FileHandle(forReadingFrom: file) else { return [] }
            defer { try? handle.close() }
            return Self.tail(of: handle, bytes: 1_000_000).split(separator: 0x0A).suffix(count).compactMap { try? JSONDecoder().decode(SavedChatMessage.self, from: $0) }
        }
    }

    var isEmpty: Bool { queue.sync { (try? FileManager.default.contentsOfDirectory(atPath: folder.path))?.isEmpty ?? true } }

    func deleteAll() throws {
        try queue.sync { if FileManager.default.fileExists(atPath: folder.path) { try FileManager.default.removeItem(at: folder) } }
    }
}
