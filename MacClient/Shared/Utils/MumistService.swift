import Foundation
import Observation

/// Reads what the two public server directories answer.
enum DirectoryParser {
    /// An array whose damaged entries are left out instead of failing it all.
    private struct Lossy<Element: Decodable>: Decodable {
        let elements: [Element]
        private struct Ignored: Decodable {}

        init(from decoder: any Decoder) throws {
            var container = try decoder.unkeyedContainer()
            var elements: [Element] = []
            while !container.isAtEnd {
                if let element = try? container.decode(Element.self) { elements.append(element) } else { _ = try container.decode(Ignored.self) }
            }
            self.elements = elements
        }
    }

    private struct MumistEntry: Decodable {
        let name, url, ip, host, region, country, country_code, continent_code, version, key: String?
        let port, users, max, peak_24h: Int?
        let uptime_7d: Double?

        var server: MumistServer? {
            guard var server = MumistServer(name: name, host: [host, ip].compactMap { $0 }.first { !$0.isEmpty }, port: port, website: url) else { return nil }
            server.region = region
            server.country = country
            server.countryCode = country_code
            server.continent = continent_code.flatMap { .init(rawValue: $0.uppercased()) }
            server.users = users.map { Swift.max(0, $0) }
            server.maxUsers = self.max
            server.version = version
            server.weeklyUptime = uptime_7d
            server.dailyPeak = peak_24h
            server.key = key
            return server
        }
    }

    /// mumist.eu/api/stats; nil when it isn't a list at all.
    static func mumist(_ data: Data) -> [MumistServer]? {
        struct Answer: Decodable { let ok: Bool; let results: Lossy<MumistEntry> }
        guard let answer = try? JSONDecoder().decode(Answer.self, from: data), answer.ok else { return nil }
        return unique(answer.results.elements.compactMap(\.server))
    }

    static func history(_ data: Data) -> [MumistHistoryPoint] {
        struct Answer: Decodable { let history: Lossy<MumistHistoryPoint>? }
        return (try? JSONDecoder().decode(Answer.self, from: data))?.history?.elements ?? []
    }

    /// The `<server …/>` list of Mumble's own directory. It has no live numbers.
    static func official(_ data: Data) -> [MumistServer] {
        let reader = OfficialListReader()
        let parser = XMLParser(data: data)
        parser.delegate = reader
        parser.parse()
        return unique(reader.servers)
    }

    private static func unique(_ servers: [MumistServer]) -> [MumistServer] {
        var seen: Set<String> = []
        return servers.filter { seen.insert($0.id).inserted }
    }

    private final class OfficialListReader: NSObject, XMLParserDelegate {
        var servers: [MumistServer] = []

        func parser(_ parser: XMLParser, didStartElement element: String, namespaceURI: String?, qualifiedName: String?, attributes: [String: String]) {
            // A port that isn't a number must not become the default one.
            guard element == "server", var server = MumistServer(name: attributes["name"], host: attributes["ip"], port: attributes["port"].map { Int($0) ?? 0 },
                                                                 website: attributes["url"]) else { return }
            server.country = attributes["country"]
            server.countryCode = attributes["country_code"]
            server.continent = attributes["continent_code"].flatMap { .init(rawValue: $0.uppercased()) }
            servers.append(server)
        }
    }
}

public enum DirectorySource: String, Sendable {
    case mumist = "mumist.eu"
    case official = "mumble.info"
}

/// Lists public servers from mumist.eu, which knows how many people are on them, or
/// else from Mumble's own directory.
@Observable @MainActor
public final class MumistService {
    public static let shared = MumistService()

    public private(set) var servers: [MumistServer] = []
    public private(set) var source: DirectorySource?
    public private(set) var isLoading = false
    /// Neither directory answered, and there is nothing older to show.
    public private(set) var isUnavailable = false

    @ObservationIgnored private var fetched: Date?
    @ObservationIgnored private var histories: [String: [MumistHistoryPoint]] = [:]
    @ObservationIgnored private let session: URLSession
    private static let maxBytes = 8 * 1024 * 1024

    init(configuration: URLSessionConfiguration = .ephemeral) {
        configuration.timeoutIntervalForRequest = 10
        configuration.timeoutIntervalForResource = 20
        configuration.httpAdditionalHeaders = ["User-Agent": "Swimble"]
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        session = URLSession(configuration: configuration)
    }

    /// Whether the list comes with numbers of people.
    public var hasLiveNumbers: Bool { source == .mumist }
    public var peopleOnline: Int { servers.reduce(0) { $0 + ($1.users ?? 0) } }

    public func fetchServers(force: Bool = false) async {
        if !force, let fetched, Date().timeIntervalSince(fetched) < 60 { return }
        guard !isLoading else { return }
        isLoading = true
        defer { isLoading = false }
        if let list = await get("https://mumist.eu/api/stats").flatMap(DirectoryParser.mumist), !list.isEmpty {
            show(list, from: .mumist)
        } else if let list = await get("https://publist.mumble.info/v1/list?version=1.5.0").map(DirectoryParser.official), !list.isEmpty {
            show(list, from: .official)
        } else {
            // The list from before is still useful.
            isUnavailable = servers.isEmpty && !Task.isCancelled
        }
    }

    private func show(_ list: [MumistServer], from source: DirectorySource) {
        servers = list
        self.source = source
        fetched = Date()
        isUnavailable = false
        histories = [:]
    }

    public enum HistoryRange: String, CaseIterable, Identifiable, Sendable {
        case day = "24h", week = "7d", month = "30d"
        public var id: String { rawValue }
        public var title: String {
            switch self {
            case .day: String(localized: "Day")
            case .week: String(localized: "Week")
            case .month: String(localized: "Month")
            }
        }
    }

    /// How many people were there over time; empty when that isn't known.
    public func history(of server: MumistServer, range: HistoryRange) async -> [MumistHistoryPoint] {
        guard hasLiveNumbers, let key = (server.key ?? server.id).addingPercentEncoding(withAllowedCharacters: .alphanumerics) else { return [] }
        let path = "https://mumist.eu/api/servers/\(key)/history?range=\(range.rawValue)"
        if let known = histories[path] { return known }
        guard let data = await get(path) else { return [] }
        let points = DirectoryParser.history(data)
        histories[path] = points
        return points
    }

    private func get(_ address: String) async -> Data? {
        guard let url = URL(string: address), let (data, response) = try? await session.data(from: url),
              (response as? HTTPURLResponse)?.statusCode == 200, data.count <= Self.maxBytes else { return nil }
        return data
    }
}
