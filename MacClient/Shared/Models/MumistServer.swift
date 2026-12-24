import Foundation

/// A public Mumble server, as a directory lists it. Everything here was typed in by
/// whoever runs the server.
public struct MumistServer: Identifiable, Equatable, Hashable, Sendable {
    public let name: String
    public let host: String
    public let port: UInt16
    /// The page its owner linked to; only ever a web address.
    public var website: URL?
    public var region: String?
    public var country: String?
    public var countryCode: String?
    public var continent: Continent?
    /// People connected and the most allowed; nil when the directory doesn't know.
    public var users: Int?
    public var maxUsers: Int?
    public var version: String?
    /// The share of the last seven days it could be reached, 0–1.
    public var weeklyUptime: Double?
    public var dailyPeak: Int?
    /// What the directory calls it, for its history.
    public var key: String?

    public var id: String { "\(host.lowercased()):\(port)" }

    public enum Continent: String, CaseIterable, Identifiable, Sendable {
        case europe = "EU", northAmerica = "NA", asia = "AS", southAmerica = "SA", oceania = "OC", africa = "AF"
        public var id: String { rawValue }

        public var title: String {
            switch self {
            case .europe: String(localized: "Europe")
            case .northAmerica: String(localized: "North America")
            case .asia: String(localized: "Asia")
            case .southAmerica: String(localized: "South America")
            case .oceania: String(localized: "Oceania")
            case .africa: String(localized: "Africa")
            }
        }
    }

    /// nil when there is no address to connect to.
    public init?(name: String?, host: String?, port: Int?, website: String? = nil) {
        guard let host = host?.trimmingCharacters(in: .whitespacesAndNewlines), !host.isEmpty, host.count <= 253,
              let port = UInt16(exactly: port ?? 64738), port != 0 else { return nil }
        self.host = host
        self.port = port
        let name = (name ?? "").split(whereSeparator: \.isWhitespace).joined(separator: " ")
        self.name = name.isEmpty ? host : String(name.prefix(120))
        self.website = website.flatMap(Self.webAddress)
    }

    /// Many owners leave out "https://". Other kinds of links are not web pages.
    static func webAddress(_ text: String) -> URL? {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, let url = URL(string: text.contains("://") ? text : "https://" + text),
              ["http", "https"].contains(url.scheme?.lowercased()), url.host()?.isEmpty == false else { return nil }
        return url
    }

    public var displayAddress: String {
        guard port != 64738 else { return host }
        return host.contains(":") ? "[\(host)]:\(port)" : "\(host):\(port)"
    }

    /// How full it is, 0–1.
    public var fillRatio: Double {
        guard let users, let maxUsers, maxUsers > 0 else { return 0 }
        return min(1, max(0, Double(users) / Double(maxUsers)))
    }

    public var flagEmoji: String {
        guard let code = countryCode?.uppercased(), code.count == 2, code.allSatisfy({ ("A"..."Z").contains($0) }) else { return "🌐" }
        return String(String.UnicodeScalarView(code.unicodeScalars.compactMap { UnicodeScalar(127_397 + $0.value) }))
    }

    /// "Zhejiang, China"; nil when unknown.
    public var location: String? {
        let parts = [region, country].compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        return parts.isEmpty ? nil : parts.joined(separator: ", ")
    }

    public func toBookmark(username: String) -> ServerBookmark {
        ServerBookmark(id: UUID(), name: name, host: host, port: port, username: username, password: nil, isFavorite: false)
    }

    func matches(_ query: String) -> Bool {
        query.isEmpty || [name, displayAddress, location ?? ""].contains { $0.localizedStandardContains(query) }
    }
}

/// How many people were on a public server at one time.
public struct MumistHistoryPoint: Identifiable, Decodable, Equatable, Sendable {
    public let timestamp: Int64
    public let users: Int
    public var id: Int64 { timestamp }
    public var date: Date { Date(timeIntervalSince1970: TimeInterval(timestamp) / 1000) }
}
