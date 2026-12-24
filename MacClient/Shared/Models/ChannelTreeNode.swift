import Foundation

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

    /// Builds the tree from the flat lists the server sends. A channel whose parent is
    /// missing, or that is part of a loop, becomes a top-level channel: nothing the
    /// server sends can hide a channel or make this run forever.
    public static func buildTree(
        channels: [ChannelInfo],
        users: [UserInfo],
        userSort: UserSortMode = .alphabetically,
        filterHidesEmpty: Bool = false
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
            if filterHidesEmpty && present.isEmpty && below.isEmpty && channel.parentId != nil { return nil }
            return ChannelTreeNode(channel: channel, children: below, users: present)
        }

        let tree = channels.filter { !hasParent($0) }.compactMap(node)
        // Whatever is left hangs in a loop.
        return tree + channels.filter { !placed.contains($0.id) }.compactMap(node)
    }
}
