import Foundation
import Observation

// MARK: - sui/1 document model
//
// Pure (Foundation-only) model of `rust-core/include/sui-1.md`. The host
// validates every document before Swift sees it, so parsing here is lenient:
// unknown node types and fields are kept (and render as nothing), and a
// malformed child is skipped instead of failing the whole tree.

/// Node types defined by `sui/1`. Anything else is `.unknown` and renders as nothing.
public enum SUINodeKind: String, Sendable, CaseIterable {
    // Layout
    case vstack, hstack, zstack, scroll, form, list, section, menu, spacer, divider
    // Content
    case label, markdown, image, badge, progress, link, video
    // Controls
    case button, toggle, picker, slider, stepper
    case textField = "text_field"
    case secureField = "secure_field"
    case unknown

    /// Interactive nodes require an `id` and report events.
    public var isInteractive: Bool {
        switch self {
        case .button, .toggle, .picker, .slider, .stepper, .textField, .secureField: return true
        default: return false
        }
    }

    /// Nodes whose `children` are rendered.
    public var isContainer: Bool {
        switch self {
        case .vstack, .hstack, .zstack, .scroll, .form, .list, .section, .menu: return true
        default: return false
        }
    }
}

/// One `{value, label}` entry of a `picker`.
public struct SUIOption: Hashable, Sendable, Identifiable {
    public let value: PluginJSON
    public let label: String
    public var id: PluginJSON { value }
}

/// One `{label, value}` row of a player's `stats` overlay.
public struct SUIStat: Hashable, Sendable {
    public let label: String
    public let value: String

    public init(label: String, value: String) {
        self.label = label
        self.value = value
    }
}

/// A parsed `sui/1` node.
public struct SUINode: Identifiable, Hashable, Sendable {
    /// The raw `type` (kept for unknown types).
    public let type: String
    /// The plugin-assigned `id` (required for controls; what events report).
    public let nodeId: String?
    /// Every other field except `type`, `id` and `children`.
    public let props: [String: PluginJSON]
    public let children: [SUINode]
    /// Position in the tree ("0.2.1"), the identity of nodes without `id`.
    public let path: String

    public init(type: String, nodeId: String? = nil, props: [String: PluginJSON] = [:], children: [SUINode] = [], path: String = "0") {
        self.type = type
        self.nodeId = nodeId
        self.props = props
        self.children = children
        self.path = path
    }

    /// Stable SwiftUI identity: the plugin id, else the tree path (prefixed
    /// with a control character so it never collides with a plugin id).
    public var id: String { nodeId ?? "\u{1}" + path }

    public var kind: SUINodeKind { SUINodeKind(rawValue: type) ?? .unknown }

    /// True when this node or a descendant takes clicks or input (controls,
    /// links, menus), i.e. it must not be placed inside another button.
    public var containsInteractive: Bool {
        kind.isInteractive || kind == .link || kind == .menu || children.contains { $0.containsInteractive }
    }

    public subscript(key: String) -> PluginJSON? { props[key] }

    public func string(_ key: String) -> String? { props[key]?.stringValue }

    /// A finite number.
    public func number(_ key: String) -> Double? {
        guard let value = props[key]?.doubleValue, value.isFinite else { return nil }
        return value
    }

    public func bool(_ key: String) -> Bool? { props[key]?.boolValue }

    public var isDisabled: Bool { bool("disabled") ?? false }

    /// `picker` options (entries without a string `label` are skipped).
    public var options: [SUIOption] {
        (props["options"]?.arrayValue ?? []).compactMap { entry in
            guard let object = entry.objectValue, let value = object["value"], let label = object["label"]?.stringValue else { return nil }
            return SUIOption(value: value, label: label)
        }
    }

    /// `video.surface_id` (a non-negative integer).
    public var surfaceId: UInt64? {
        guard let value = number("surface_id"), value >= 0, value.rounded() == value, value < 1.8e19 else { return nil }
        return UInt64(value)
    }

    /// `video.aspect` as width / height: a number (`1.777`) or `"16:9"` / `"16/9"`.
    public var aspectRatio: Double? {
        if let value = number("aspect") { return value > 0 ? value : nil }
        guard let text = string("aspect") else { return nil }
        let parts = text.split(whereSeparator: { $0 == ":" || $0 == "/" || $0 == "x" })
        guard parts.count == 2,
              let width = Double(parts[0].trimmingCharacters(in: .whitespaces)),
              let height = Double(parts[1].trimmingCharacters(in: .whitespaces)),
              width > 0, height > 0 else { return nil }
        return width / height
    }

    // MARK: Video player (swimble.ui v2)

    /// `video.controls`: the host draws native player chrome over the video.
    public var showsPlayerControls: Bool { kind == .video && (bool("controls") ?? false) }

    /// `video.volume_max` (positive), default 1.
    public var volumeMax: Double {
        guard let value = number("volume_max"), value > 0 else { return 1 }
        return value
    }

    /// Most `video.stats` rows shown.
    public static let maxStats = 32

    /// `video.stats`: `{"label","value"}` rows (entries without string label
    /// and value are skipped; at most `maxStats`).
    public var stats: [SUIStat] {
        let entries = props["stats"]?.arrayValue ?? []
        var result: [SUIStat] = []
        for entry in entries {
            guard result.count < Self.maxStats else { break }
            guard let object = entry.objectValue,
                  let label = object["label"]?.stringValue,
                  let value = object["value"]?.stringValue else { continue }
            result.append(SUIStat(label: label, value: value))
        }
        return result
    }

    /// `video.menu`: nodes of the player's gear pull-down, with stable paths
    /// (`<path>.menu.<index>`) so nodes without `id` keep their identity.
    public var menuNodes: [SUINode] {
        let entries = props["menu"]?.arrayValue ?? []
        var result: [SUINode] = []
        for (index, entry) in entries.enumerated() {
            if let node = SUINode.decode(entry, path: "\(path).menu.\(index)", depth: 2) { result.append(node) }
        }
        return result
    }

    /// Video player `actions`: buttons shown as icons in the control bar
    /// (at most 4; only `button` nodes with an `id`).
    public var actionNodes: [SUINode] {
        let entries = props["actions"]?.arrayValue ?? []
        var result: [SUINode] = []
        for (index, entry) in entries.enumerated() {
            guard result.count < 4,
                  let node = SUINode.decode(entry, path: "\(path).actions.\(index)", depth: 2),
                  node.kind == .button, node.nodeId != nil else { continue }
            result.append(node)
        }
        return result
    }

    /// `badge.style == "filled"`: solid color background, white text.
    public var isFilledBadge: Bool { string("style") == "filled" }

    /// Slider/stepper bounds as a valid closed range (`max <= min` is widened by 1).
    public var numericRange: ClosedRange<Double> {
        let lower = number("min") ?? 0
        let upper = number("max") ?? 1
        return upper > lower ? lower...upper : lower...(lower + 1)
    }

    /// Slider/stepper `step` (positive), or nil when absent/invalid.
    public var step: Double? {
        guard let value = number("step"), value > 0 else { return nil }
        return value
    }

    /// Depth-first search by plugin id.
    public func find(id: String) -> SUINode? {
        if nodeId == id { return self }
        for child in children {
            if let found = child.find(id: id) { return found }
        }
        return nil
    }

    /// Every node with an `id`, by id (first wins).
    public var nodesById: [String: SUINode] {
        var result: [String: SUINode] = [:]
        func walk(_ node: SUINode) {
            if let id = node.nodeId, result[id] == nil { result[id] = node }
            node.children.forEach(walk)
        }
        walk(self)
        return result
    }

    // MARK: Decoding

    /// Deepest nesting accepted (the host caps documents at 32).
    static let maxDepth = 64

    /// Decode a node object; nil when `value` is not an object with a string `type`.
    public static func decode(_ value: PluginJSON, path: String = "0", depth: Int = 1) -> SUINode? {
        guard depth <= maxDepth, let object = value.objectValue, let type = object["type"]?.stringValue else { return nil }
        var props = object
        props.removeValue(forKey: "type")
        let id = props.removeValue(forKey: "id")?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
        let rawChildren = props.removeValue(forKey: "children")?.arrayValue ?? []
        var children: [SUINode] = []
        children.reserveCapacity(rawChildren.count)
        for (index, child) in rawChildren.enumerated() {
            if let node = decode(child, path: "\(path).\(index)", depth: depth + 1) { children.append(node) }
        }
        return SUINode(type: type, nodeId: id, props: props, children: children, path: path)
    }
}

/// A complete `sui/1` document as forwarded by the host.
public struct SUIDocument: Hashable, Sendable {
    public static let version = "sui/1"

    public let root: SUINode
    /// Overlay contributions: `top` (default), `bottom` or `per_user`.
    public let placement: String?
    /// Overlay contributions: restrict to one connection.
    public let conn: Int32?

    public init(root: SUINode, placement: String? = nil, conn: Int32? = nil) {
        self.root = root
        self.placement = placement
        self.conn = conn
    }

    /// Parse `{"v":"sui/1","root":{...}}`; nil for other versions or a missing root.
    public static func parse(_ json: String) -> SUIDocument? {
        guard let object = PluginJSON.parse(json)?.objectValue else { return nil }
        if let version = object["v"]?.stringValue, version != Self.version { return nil }
        guard let rootValue = object["root"], let root = SUINode.decode(rootValue) else { return nil }
        let conn = object["conn"]?.intValue.flatMap { Int32(exactly: $0) }
        return SUIDocument(root: root, placement: object["placement"]?.stringValue, conn: conn)
    }
}

// MARK: - Events

/// Builds the `SWIMBLE_EV_UI` JSON the host's `ui_event` expects:
/// `{"slot","node","action","value","context"}` (see `services/ui.rs`).
public enum SUIEvent {
    public static let click = "click"
    public static let change = "change"
    public static let submit = "submit"
    /// Player volume slider released (`value`: number) and mute button (`value`: bool).
    public static let volume = "volume"
    public static let mute = "mute"
    /// The user closed a plugin window (slot `window:<id>`, node `window`).
    public static let close = "close"

    public static func json(slot: String, node: String, action: String, value: PluginJSON = .null, context: [String: PluginJSON] = [:]) -> String {
        let payload: [String: Any] = [
            "slot": slot,
            "node": node,
            "action": action,
            "value": foundationValue(value),
            "context": foundationValue(.object(context)),
        ]
        guard JSONSerialization.isValidJSONObject(payload),
              let data = try? JSONSerialization.data(withJSONObject: payload, options: [.sortedKeys, .withoutEscapingSlashes]),
              let text = String(data: data, encoding: .utf8) else {
            return #"{"slot":"\#(slot)","node":"\#(node)","action":"\#(action)","value":null,"context":{}}"#
        }
        return text
    }

    /// Foundation form of a JSON value; integral numbers become `Int` so the
    /// host sees `17`, not `17.0` (`context.conn` must be an integer there).
    static func foundationValue(_ value: PluginJSON) -> Any {
        switch value {
        case .null: return NSNull()
        case .bool(let flag): return flag
        case .number(let number):
            if number.rounded() == number, abs(number) < 9e15 { return Int(number) }
            return number.isFinite ? number : 0
        case .string(let text): return text
        case .array(let items): return items.map(foundationValue)
        case .object(let members): return members.mapValues(foundationValue)
        }
    }

    /// Event context helpers (`context.conn`, `context.session`, `context.channel`).
    public static func context(conn: Int32?, session: UInt32? = nil, channel: UInt32? = nil, target: Int? = nil) -> [String: PluginJSON] {
        var context: [String: PluginJSON] = [:]
        if let conn { context["conn"] = .number(Double(conn)) }
        if let session { context["session"] = .number(Double(session)) }
        if let channel { context["channel"] = .number(Double(channel)) }
        if let target { context["for"] = .number(Double(target)) }
        return context
    }
}

// MARK: - Menu-like slots

/// What menu-like slots (`user_menu`, `channel_menu`, `app_menu`, `menubar`)
/// render: `button`, `toggle`, `menu`, `divider` and `label`. Layout containers
/// are flattened into their children; every other node is ignored.
public indirect enum PluginMenuItem: Identifiable, Hashable, Sendable {
    case button(id: String, label: String, symbol: String?, destructive: Bool, disabled: Bool)
    case toggle(id: String, label: String, isOn: Bool, disabled: Bool)
    case submenu(key: String, label: String, symbol: String?, items: [PluginMenuItem])
    case divider(key: String)
    case label(key: String, text: String, symbol: String?)

    public var id: String {
        switch self {
        case .button(let id, _, _, _, _), .toggle(let id, _, _, _): return id
        case .submenu(let key, _, _, _), .divider(let key), .label(let key, _, _): return key
        }
    }

    /// Menu items for `node` (the root of a menu-slot tree, or any subtree).
    public static func items(from node: SUINode) -> [PluginMenuItem] {
        switch node.kind {
        case .button:
            guard let id = node.nodeId else { return [] }
            return [.button(id: id, label: node.string("label") ?? id, symbol: node.string("symbol"),
                            destructive: node.string("role") == "destructive", disabled: node.isDisabled)]
        case .toggle:
            guard let id = node.nodeId else { return [] }
            return [.toggle(id: id, label: node.string("label") ?? id, isOn: node.bool("value") ?? false, disabled: node.isDisabled)]
        case .menu:
            let children = node.children.flatMap(items(from:))
            return [.submenu(key: node.id, label: node.string("label") ?? "", symbol: node.string("symbol"), items: children)]
        case .divider:
            return [.divider(key: node.id)]
        case .label:
            return [.label(key: node.id, text: node.string("text") ?? "", symbol: node.string("symbol"))]
        case .vstack, .hstack, .zstack, .scroll, .form, .list, .section:
            return node.children.flatMap(items(from:))
        default:
            return []
        }
    }
}

/// One plugin's contribution to a menu-like slot.
public struct PluginMenuSection: Identifiable, Hashable, Sendable {
    public let pluginKey: String
    public let pluginName: String
    public let slot: String
    public let items: [PluginMenuItem]
    public var id: String { "\(pluginKey)/\(slot)" }
}

// MARK: - Decorations and overlay

public enum SUIDecorations {
    /// Root children of a `channel_decoration` / `user_decoration` document
    /// that target `target` (channel id / session) on `conn`. Children without
    /// `conn` match every connection.
    public static func nodes(in document: SUIDocument, conn: Int32?, target: Int) -> [SUINode] {
        document.root.children.filter { node in
            guard node.number("for").map({ Int($0) == target }) ?? false else { return false }
            if let nodeConn = node.number("conn") { return conn.map { Double($0) == nodeConn } ?? false }
            return true
        }
    }

    /// Overlay contributions shown for `conn` at `placement` (`top` is the default).
    public static func overlayMatches(_ document: SUIDocument, conn: Int32?, placement: String) -> Bool {
        guard (document.placement ?? "top") == placement else { return false }
        if let only = document.conn { return conn == only }
        return true
    }
}

// MARK: - Local control state

/// Optimistic values of one rendered tree, keyed by node id.
@Observable
@MainActor
final class SUIControlState {
    /// Values the user set that the plugin has not answered yet.
    var values: [String: PluginJSON] = [:]
    /// Text being edited in `text_field` / `secure_field` nodes.
    var drafts: [String: String] = [:]
    /// The node `value` a draft started from; a new value from the plugin replaces the draft.
    @ObservationIgnored var draftBases: [String: PluginJSON] = [:]
    /// Sliders being dragged keep their local value across tree updates.
    @ObservationIgnored var dragging: Set<String> = []

    nonisolated init() {}

    func value(for node: SUINode) -> PluginJSON? {
        guard let id = node.nodeId else { return node["value"] }
        return values[id] ?? node["value"]
    }

    func set(_ value: PluginJSON, for node: SUINode) {
        guard let id = node.nodeId else { return }
        values[id] = value
    }

    func draft(for node: SUINode) -> String {
        guard let id = node.nodeId else { return node.string("value") ?? "" }
        let base = node["value"] ?? .null
        if let text = drafts[id], draftBases[id] == base { return text }
        return node.string("value") ?? ""
    }

    func setDraft(_ text: String, for node: SUINode) {
        guard let id = node.nodeId else { return }
        draftBases[id] = node["value"] ?? .null
        drafts[id] = text
    }

    /// The plugin sent a new tree: it has confirmed or reverted every change.
    func treeChanged() {
        if dragging.isEmpty {
            if !values.isEmpty { values.removeAll() }
        } else {
            values = values.filter { dragging.contains($0.key) }
        }
    }
}
