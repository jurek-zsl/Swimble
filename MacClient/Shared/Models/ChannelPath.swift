import Foundation

/// Where a `mumble://` channel path leads.
public enum ChannelPathResult: Equatable, Sendable {
    case found(ChannelInfo)
    /// The name that no channel at that level has.
    case missing(String)
    /// More than one channel at that level differs only in case.
    case ambiguous(String)
}

public enum ChannelPath {
    /// Follows the path level by level. It never falls back to a channel of the
    /// same name elsewhere: that could be an unrelated room.
    public static func resolve(_ components: [String], in channels: [ChannelInfo]) -> ChannelPathResult {
        guard let root = channels.first(where: { $0.id == 0 }) ?? channels.first(where: { $0.parentId == nil }) else {
            return .missing(components.first ?? "")
        }
        // Some links start with the root channel's own name.
        if components.count > 0, components[0].caseInsensitiveCompare(root.name) == .orderedSame,
           case .missing = descend(components, from: root, in: channels) {
            return descend(Array(components.dropFirst()), from: root, in: channels)
        }
        return descend(components, from: root, in: channels)
    }

    private static func descend(_ components: [String], from root: ChannelInfo, in channels: [ChannelInfo]) -> ChannelPathResult {
        var current = root
        for name in components {
            let children = channels.filter { $0.parentId == current.id && $0.id != current.id }
            if let exact = children.first(where: { $0.name == name }) { current = exact; continue }
            let matches = children.filter { $0.name.caseInsensitiveCompare(name) == .orderedSame }
            guard matches.count == 1 else { return matches.isEmpty ? .missing(name) : .ambiguous(name) }
            current = matches[0]
        }
        return .found(current)
    }

    /// The names from the first level below the root down to the channel.
    public static func components(of id: UInt32, in channels: [ChannelInfo]) -> [String] {
        let byId = Dictionary(channels.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var names: [String] = [], seen: Set<UInt32> = [], current = byId[id]
        while let channel = current, let parent = channel.parentId, channel.id != 0, seen.insert(channel.id).inserted {
            names.append(channel.name)
            current = byId[parent]
        }
        return names.reversed()
    }
}
