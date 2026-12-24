import Foundation

/// What the user chose for a channel while the channel list is filtered.
public enum ChannelFilterRule: String, Codable, Sendable { case pinned, hidden }

@Observable @MainActor
final class ChannelFilterPreferences {
    static let shared = ChannelFilterPreferences()
    private static let key = "Swimble_ChannelFilterRules"
    /// Server -> channel -> rule.
    private(set) var byServer: [String: [UInt32: ChannelFilterRule]] = [:]

    private init() {
        if let data = AppDefaults.standard.data(forKey: Self.key),
           let saved = try? JSONDecoder().decode([String: [UInt32: ChannelFilterRule]].self, from: data) { byServer = saved }
    }

    func rules(server: String) -> [UInt32: ChannelFilterRule] { byServer[server] ?? [:] }

    func set(_ rule: ChannelFilterRule?, channel: UInt32, server: String) {
        guard !server.isEmpty else { return }
        byServer[server, default: [:]][channel] = rule
        if byServer[server]?.isEmpty == true { byServer[server] = nil }
        if let data = try? JSONEncoder().encode(byServer) { AppDefaults.standard.set(data, forKey: Self.key) }
    }
}

/// Hierarchical channel node containing subchannels and active users.
public struct ChannelTreeNode: Identifiable, Hashable, Equatable, Sendable {
    public var id: UInt32 { channel.id }
    public let channel: ChannelInfo
    public var children: [ChannelTreeNode]
    public var users: [UserInfo]

    public init(channel: ChannelInfo, children: [ChannelTreeNode] = [], users: [UserInfo] = []) {
        self.channel = channel
        self.children = children
        self.users = users
    }

    /// Total count of users in this channel plus all of its recursive child subchannels.
    public var totalUserCount: Int {
        users.count + children.reduce(0) { $0 + $1.totalUserCount }
    }

    private func contains(_ id: UInt32?) -> Bool { self.id == id || children.contains { $0.contains(id) } }

    /// Builds the tree from the flat lists the server sends. A channel whose parent is
    /// missing, or that is part of a loop, becomes a top-level channel: nothing the
    /// server sends can hide a channel or make this run forever. `rules` count only
    /// while filtering, and never hide the user's own channel.
    public static func buildTree(
        channels: [ChannelInfo],
        users: [UserInfo],
        userSort: UserSortMode = .alphabetically,
        filterHidesEmpty: Bool = false,
        rules: [UInt32: ChannelFilterRule] = [:],
        ownChannel: UInt32? = nil
    ) -> [ChannelTreeNode] {
        let users = users.sorted {
            if userSort != .byId {
                let order = $0.name.localizedStandardCompare($1.name)
                if order != .orderedSame { return order == .orderedAscending }
            }
            return $0.sessionId < $1.sessionId
        }
        let channels = channels.sorted {
            if $0.position != $1.position { return $0.position < $1.position }
            let order = $0.name.localizedStandardCompare($1.name)
            return order == .orderedSame ? $0.id < $1.id : order == .orderedAscending
        }
        let usersByChannel = Dictionary(grouping: users, by: \.channelId)
        let ids = Set(channels.map(\.id))
        let hasParent = { (channel: ChannelInfo) in channel.parentId.map { $0 != channel.id && ids.contains($0) } ?? false }
        let children = Dictionary(grouping: channels.filter(hasParent), by: { $0.parentId ?? 0 })
        var placed: Set<UInt32> = []

        func node(_ channel: ChannelInfo) -> ChannelTreeNode? {
            guard placed.insert(channel.id).inserted else { return nil }
            let below = (children[channel.id] ?? []).compactMap(node)
            let present = usersByChannel[channel.id] ?? []
            let node = ChannelTreeNode(channel: channel, children: below, users: present)
            guard filterHidesEmpty, channel.parentId != nil else { return node }
            switch rules[channel.id] {
            case .pinned: return node
            case .hidden: return node.contains(ownChannel) ? node : nil
            case nil: return present.isEmpty && below.isEmpty ? nil : node
            }
        }

        let tree = channels.filter { !hasParent($0) }.compactMap(node)
        // Whatever is left hangs in a loop.
        return tree + channels.filter { !placed.contains($0.id) }.compactMap(node)
    }
}
