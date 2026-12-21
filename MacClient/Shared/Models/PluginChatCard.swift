import Foundation

/// A local-only message card (`swimble.chat` `post_card`).
public struct PluginChatCard: Hashable, Sendable {
    public let pluginKey: String
    public let pluginName: String
    public let title: String?
    public let tree: UiTree

    public static func parse(pluginKey: String, pluginName: String, json: String) -> PluginChatCard? {
        guard let data = json.data(using: .utf8),
              let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let tree = object["tree"], JSONSerialization.isValidJSONObject(tree),
              let treeData = try? JSONSerialization.data(withJSONObject: tree),
              let treeJSON = String(data: treeData, encoding: .utf8) else { return nil }
        return PluginChatCard(pluginKey: pluginKey, pluginName: pluginName, title: object["title"] as? String, tree: UiTree(slot: "card", json: treeJSON))
    }
}

extension String {
    /// Minimal HTML escaping for host-generated plugin chat lines.
    public var htmlEscapedForPlugins: String {
        replacingOccurrences(of: "&", with: "&amp;").replacingOccurrences(of: "<", with: "&lt;")
            .replacingOccurrences(of: ">", with: "&gt;").replacingOccurrences(of: "\"", with: "&quot;")
    }
}
