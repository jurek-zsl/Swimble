import SwiftUI
import AppKit

// MARK: - Renderer

/// How a slot's controls look. `automatic` derives it from the slot:
/// floating slots (`hud:<conn>`, `overlay`) use Liquid Glass controls
/// (AGENTS.md §3), `toolbar:<conn>` uses toolbar buttons, and badge-sized
/// slots (`status`, decorations) use compact content.
enum SUIAppearance: Hashable, Sendable {
    case automatic
    case standard
    case glass
    case toolbar
    case compact

    static func forSlot(_ slot: String) -> SUIAppearance {
        switch PluginSlotKey(pluginKey: "", slot: slot).slotKind {
        case "hud", "overlay": return .glass
        case "toolbar": return .toolbar
        case "status", "channel_decoration", "user_decoration": return .compact
        default: return .standard
        }
    }
}

/// Native renderer for one plugin's `sui/1` tree (rust-core/include/sui-1.md).
///
/// Controls show the user's change immediately (optimistic local state in
/// `SUIControlState`) and report it to the plugin through
/// `PluginCenter.sendUiEvent` with the host's event shape
/// `{"slot","node","action","value","context"}`. The plugin confirms or
/// reverts by updating the tree; any new tree drops the optimistic values.
struct SUIRenderer: View {
    /// Parsed once by `PluginCenter` when the tree arrived.
    let document: SUIDocument?
    /// `PluginSlotEntry.revision`: changes with every new tree.
    let revision: UInt64
    let pluginId: String
    let slot: String
    /// Extra event context (`conn`, `session`, `channel`, `for`).
    var context: [String: PluginJSON]
    var appearance: SUIAppearance

    @State private var state = SUIControlState()

    init(entry: PluginSlotEntry) {
        self.init(entry: entry, context: [:], appearance: .automatic)
    }

    init(entry: PluginSlotEntry, context: [String: PluginJSON], appearance: SUIAppearance = .automatic) {
        self.document = entry.document
        self.revision = entry.revision
        self.pluginId = entry.key.pluginKey
        self.slot = entry.key.slot
        self.context = context
        self.appearance = appearance
    }

    private var environment: SUIEnvironment {
        SUIEnvironment(pluginKey: pluginId, slot: slot, context: context,
                       appearance: appearance == .automatic ? SUIAppearance.forSlot(slot) : appearance,
                       state: state, inList: false)
    }

    var body: some View {
        if let document {
            SUINodeView(node: document.root, env: environment)
                .onChange(of: revision) { _, _ in state.treeChanged() }
        }
    }
}

/// Renders a single node (used for decorations, where each root child is
/// shown next to its own channel or user).
struct SUINodeRenderer: View {
    let node: SUINode
    let pluginId: String
    let slot: String
    var context: [String: PluginJSON] = [:]
    var appearance: SUIAppearance = .automatic

    @State private var state = SUIControlState()

    var body: some View {
        SUINodeView(node: node, env: SUIEnvironment(pluginKey: pluginId, slot: slot, context: context,
                                                    appearance: appearance == .automatic ? SUIAppearance.forSlot(slot) : appearance,
                                                    state: state, inList: false))
            .onChange(of: node) { _, _ in state.treeChanged() }
    }
}

/// Everything a node view needs to render and report events.
struct SUIEnvironment: Sendable {
    let pluginKey: String
    let slot: String
    let context: [String: PluginJSON]
    let appearance: SUIAppearance
    let state: SUIControlState
    /// Inside a `form` or `list` (sections render as native sections there).
    let inList: Bool

    func inside(list: Bool) -> SUIEnvironment {
        SUIEnvironment(pluginKey: pluginKey, slot: slot, context: context, appearance: appearance, state: state, inList: list)
    }

    @MainActor
    func send(_ node: String, _ action: String, _ value: PluginJSON = .null) {
        PluginCenter.shared.sendUiEvent(pluginKey: pluginKey,
                                        json: SUIEvent.json(slot: slot, node: node, action: action, value: value, context: context))
    }

    var isGlass: Bool { appearance == .glass }
    var isCompact: Bool { appearance == .compact }

    /// `user_decoration` / `channel_decoration`: badges and images with an
    /// `id` are clickable there.
    var isDecorationSlot: Bool {
        let kind = PluginSlotKey(pluginKey: pluginKey, slot: slot).slotKind
        return kind == "user_decoration" || kind == "channel_decoration"
    }

    /// Only plugin windows give the tree its own scrolling area. Every other
    /// slot is hosted inside a scroll view or a fixed-size bar (Settings card,
    /// inspector, stage, HUD), where `Form`, `List` and `ScrollView` would
    /// collapse, so they lay out as plain stacks there.
    var allowsScrollingContainers: Bool {
        PluginSlotKey(pluginKey: pluginKey, slot: slot).windowId != nil
    }
}

// MARK: - Styling helpers

enum SUIStyle {
    /// Named colors (`red`, `accent`, `secondary`, ...) and `#RRGGBB`.
    static func color(_ name: String?) -> Color? {
        guard let raw = name?.trimmingCharacters(in: .whitespaces).lowercased(), !raw.isEmpty else { return nil }
        switch raw {
        case "red": return .red
        case "orange": return .orange
        case "yellow": return .yellow
        case "green": return .green
        case "mint": return .mint
        case "teal": return .teal
        case "cyan": return .cyan
        case "blue": return .blue
        case "indigo": return .indigo
        case "purple": return .purple
        case "pink": return .pink
        case "brown": return .brown
        case "gray", "grey": return .gray
        case "white": return .white
        case "black": return .black
        case "primary": return .primary
        case "secondary": return .secondary
        case "accent", "accentcolor": return .accentColor
        default:
            var hex = raw
            if hex.hasPrefix("#") { hex.removeFirst() }
            guard hex.count == 6, let value = UInt64(hex, radix: 16) else { return nil }
            return Color(red: Double((value >> 16) & 0xFF) / 255, green: Double((value >> 8) & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
        }
    }

    static func font(_ style: String?, compact: Bool) -> Font {
        switch style {
        case "headline": return .headline
        case "caption": return .caption
        case "title": return .title2.weight(.semibold)
        case "monospaced": return .system(.body, design: .monospaced)
        default: return compact ? .caption : .body
        }
    }

    /// Links and markdown open only http, https and mailto.
    static func isAllowedURL(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        return scheme == "http" || scheme == "https" || scheme == "mailto"
    }

    static func numberText(_ value: Double) -> String {
        if value.rounded() == value, abs(value) < 1e15 { return String(Int(value)) }
        return value.formatted(.number.precision(.fractionLength(0...3)))
    }
}

// MARK: - Node views

/// Dispatches on the node type. Unknown types render as nothing.
extension EnvironmentValues {
    /// Set by the docked stage and the PiP panel: the plugin window's content
    /// must fit the space it is given (no inner scrolling), so video players
    /// shrink to fit instead of pushing their controls out of view.
    @Entry var pluginContentFitsContainer: Bool = false
}

struct SUINodeView: View {
    let node: SUINode
    let env: SUIEnvironment
    @Environment(\.pluginContentFitsContainer) private var fitsContainer

    var body: some View {
        switch node.kind {
        case .vstack:
            VStack(alignment: .leading, spacing: node.number("spacing").map { CGFloat($0) }) {
                SUIChildren(nodes: node.children, env: env)
            }
        case .hstack:
            HStack(spacing: node.number("spacing").map { CGFloat($0) }) {
                SUIChildren(nodes: node.children, env: env)
            }
        case .zstack:
            ZStack {
                SUIChildren(nodes: node.children, env: env)
            }
        case .scroll:
            if fitsContainer {
                VStack(alignment: .leading, spacing: 8) {
                    SUIChildren(nodes: node.children, env: env)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            } else if env.allowsScrollingContainers {
                ScrollView {
                    VStack(alignment: .leading, spacing: 8) {
                        SUIChildren(nodes: node.children, env: env)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    SUIChildren(nodes: node.children, env: env)
                }
            }
        case .form:
            if env.allowsScrollingContainers {
                Form {
                    SUIChildren(nodes: node.children, env: env.inside(list: true))
                }
                .formStyle(.grouped)
            } else {
                VStack(alignment: .leading, spacing: 16) {
                    SUIChildren(nodes: node.children, env: env.inside(list: false))
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        case .list:
            if env.allowsScrollingContainers {
                List {
                    SUIChildren(nodes: node.children, env: env.inside(list: true))
                }
                .frame(minHeight: 120)
            } else {
                VStack(alignment: .leading, spacing: 6) {
                    SUIChildren(nodes: node.children, env: env.inside(list: false))
                }
            }
        case .section:
            SUISectionView(node: node, env: env)
        case .menu:
            SUIMenuNodeView(node: node, env: env)
        case .spacer:
            Spacer(minLength: node.number("min").map { CGFloat($0) })
        case .divider:
            Divider()
        case .label:
            SUILabelView(node: node, env: env)
        case .markdown:
            SUIMarkdownView(text: node.string("text") ?? "", compact: env.isCompact)
        case .image:
            SUIDecorationClickTarget(node: node, env: env) {
                SUIImageView(node: node, env: env)
            }
        case .badge:
            SUIDecorationClickTarget(node: node, env: env) {
                SUIBadgeView(node: node, env: env)
            }
        case .progress:
            SUIProgressView(node: node, env: env)
        case .link:
            SUILinkView(node: node)
        case .video:
            if node.showsPlayerControls {
                SUIVideoPlayerView(node: node, env: env)
            } else {
                SUIVideoView(node: node)
            }
        case .button:
            SUIButtonView(node: node, env: env)
        case .toggle:
            SUIToggleView(node: node, env: env)
        case .picker:
            SUIPickerView(node: node, env: env)
        case .slider:
            SUISliderView(node: node, env: env)
        case .stepper:
            SUIStepperView(node: node, env: env)
        case .textField:
            SUITextFieldView(node: node, env: env, secure: false)
        case .secureField:
            SUITextFieldView(node: node, env: env, secure: true)
        case .unknown:
            EmptyView()
        }
    }
}

struct SUIChildren: View {
    let nodes: [SUINode]
    let env: SUIEnvironment

    var body: some View {
        ForEach(nodes) { child in
            SUINodeView(node: child, env: env)
        }
    }
}

private struct SUISectionView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let title = node.string("title")
        let footer = node.string("footer")
        if env.inList {
            Section {
                SUIChildren(nodes: node.children, env: env)
            } header: {
                if let title { Text(title) }
            } footer: {
                if let footer {
                    Text(footer)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        } else {
            VStack(alignment: .leading, spacing: 8) {
                if let title {
                    Text(title)
                        .font(.headline)
                }
                SUIChildren(nodes: node.children, env: env)
                if let footer {
                    Text(footer)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }
}

private struct SUILabelView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let text = node.string("text") ?? ""
        let color = SUIStyle.color(node.string("color"))
        Group {
            if let symbol = node.string("symbol") {
                Label(text, systemImage: symbol)
            } else {
                Text(text)
            }
        }
        .font(SUIStyle.font(node.string("style"), compact: env.isCompact))
        .foregroundStyle(color ?? Color.primary)
        .lineLimit(env.isCompact || env.isGlass ? 1 : nil)
        .textSelection(.enabled)
    }
}

private struct SUIMarkdownView: View {
    let text: String
    let compact: Bool

    var body: some View {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        let attributed = (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
        Text(attributed)
            .font(compact ? .caption : .body)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .environment(\.openURL, OpenURLAction { url in
                SUIStyle.isAllowedURL(url) ? .systemAction : .discarded
            })
    }
}

private struct SUIImageView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let defaultSize: Double = env.isCompact ? 11 : 15
        Image(systemName: node.string("symbol") ?? "questionmark")
            .font(.system(size: CGFloat(node.number("size") ?? defaultSize)))
            .foregroundStyle(SUIStyle.color(node.string("color")) ?? Color.primary)
            .accessibilityHidden(node.string("label") == nil)
    }
}

private struct SUIBadgeView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let color = SUIStyle.color(node.string("color"))
        let content = HStack(spacing: env.isCompact ? 3 : 4) {
            if let symbol = node.string("symbol") {
                Image(systemName: symbol)
            }
            Text(node.string("text") ?? "")
                .lineLimit(1)
        }
        if node.isFilledBadge {
            // Solid pill (e.g. a red "LIVE" marker) that draws attention.
            let fill = color ?? Color.accentColor
            if env.isGlass {
                content
                    .font(.caption.bold())
                    .foregroundStyle(.white)
                    .fixedSize()
                    .padding(.horizontal, 10)
                    .padding(.vertical, 7)
                    .glassEffect(.regular.tint(fill), in: .capsule)
            } else {
                content
                    .font(env.isCompact ? .system(size: 9, weight: .heavy) : .caption.bold())
                    .foregroundStyle(.white)
                    .fixedSize()
                    .padding(.horizontal, env.isCompact ? 5 : 7)
                    .padding(.vertical, env.isCompact ? 1.5 : 2)
                    .background(fill, in: Capsule())
            }
        } else if env.isGlass {
            content
                .font(.caption.bold())
                .fixedSize()
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .glassEffect(.regular.tint(color?.opacity(0.45)), in: .capsule)
        } else {
            content
                .font(env.isCompact ? .system(size: 9, weight: .bold) : .caption.weight(.semibold))
                .padding(.horizontal, env.isCompact ? 5 : 7)
                .padding(.vertical, env.isCompact ? 1 : 2)
                .foregroundStyle(color ?? Color.secondary)
                .background((color ?? Color.secondary).opacity(0.18), in: Capsule())
        }
    }
}

private struct SUIProgressView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let total = max(node.number("total") ?? 1, .leastNonzeroMagnitude)
        let label = node.string("label")
        Group {
            if let value = node.number("value") {
                let clamped = min(max(value, 0), total)
                if let label {
                    ProgressView(value: clamped, total: total) { Text(label) }
                } else {
                    ProgressView(value: clamped, total: total)
                }
            } else if let label {
                ProgressView { Text(label) }
            } else {
                ProgressView()
            }
        }
        .controlSize(env.isCompact || env.isGlass ? .small : .regular)
    }
}

private struct SUILinkView: View {
    let node: SUINode

    var body: some View {
        if let raw = node.string("url"), let url = URL(string: raw), SUIStyle.isAllowedURL(url) {
            Link(node.string("label") ?? raw, destination: url)
        }
    }
}

private struct SUIVideoView: View {
    let node: SUINode

    var body: some View {
        if let surface = node.surfaceId {
            let fill = node.string("fit") == "fill"
            let aspect = node.aspectRatio ?? VideoSurfaceRegistry.shared.displayAspect(for: surface) ?? 16.0 / 9.0
            VideoSurfaceView(surfaceId: String(surface))
                .contentFill(fill)
                .aspectRatio(CGFloat(aspect), contentMode: fill ? .fill : .fit)
                .frame(minWidth: 80, minHeight: 45)
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        }
    }
}

/// In decoration slots, a badge or image with an `id` reports `click` (with
/// the decoration's `{conn, session}` / `{conn, channel}` context). A plain
/// button keeps the row's own selection and context menu working.
private struct SUIDecorationClickTarget<Content: View>: View {
    let node: SUINode
    let env: SUIEnvironment
    @ViewBuilder let content: () -> Content

    var body: some View {
        if env.isDecorationSlot, let id = node.nodeId {
            Button {
                env.send(id, SUIEvent.click)
            } label: {
                content()
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .pointerStyle(.link)
            .help(node.string("text") ?? node.string("label") ?? "")
            .accessibilityAddTraits(.isButton)
        } else {
            content()
        }
    }
}

// MARK: Controls

private struct SUIButtonView: View {
    let node: SUINode
    let env: SUIEnvironment

    private var role: ButtonRole? {
        switch node.string("role") {
        case "destructive": return .destructive
        case "cancel": return .cancel
        default: return nil
        }
    }

    @ViewBuilder
    private var labelContent: some View {
        let title = node.string("label") ?? ""
        if let symbol = node.string("symbol") {
            Label(title, systemImage: symbol)
        } else {
            Text(title)
        }
    }

    private func click() {
        env.send(node.nodeId ?? "", SUIEvent.click)
    }

    var body: some View {
        let style = node.string("style")
        let tint: Color? = role == .destructive ? .red : (style == "borderedProminent" ? .accentColor : nil)
        Group {
            if env.isGlass || style == "glass" {
                Button(role: role) { click() } label: {
                    labelContent
                        .font(.caption.bold())
                        .lineLimit(1)
                        .truncationMode(.tail)
                        // HUD/overlay glass never wraps or truncates; elsewhere a
                        // "glass" button may still truncate.
                        .fixedSize(horizontal: env.isGlass, vertical: false)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .contentShape(Capsule())
                }
                .buttonStyle(HUDCapsuleButtonStyle())
                .glassEffect(.regular.tint(tint).interactive(), in: .capsule)
            } else if env.appearance == .toolbar {
                Button(role: role) { click() } label: { labelContent }
                    .labelStyle(.iconOnly)
            } else {
                switch style {
                case "borderedProminent":
                    Button(role: role) { click() } label: { labelContent }.buttonStyle(.borderedProminent)
                case "bordered":
                    Button(role: role) { click() } label: { labelContent }.buttonStyle(.bordered)
                case "plain":
                    Button(role: role) { click() } label: { labelContent }.buttonStyle(.plain)
                default:
                    Button(role: role) { click() } label: { labelContent }
                }
            }
        }
        .disabled(node.isDisabled)
        .help(node.string("label") ?? "")
    }
}

private struct SUIToggleView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let id = node.nodeId ?? ""
        let isOn = Binding<Bool>(
            get: { env.state.value(for: node)?.boolValue ?? false },
            set: { newValue in
                env.state.set(.bool(newValue), for: node)
                env.send(id, SUIEvent.change, .bool(newValue))
            }
        )
        let label = node.string("label") ?? ""
        Group {
            if env.isGlass {
                Toggle(isOn: isOn) {
                    Text(label)
                        .font(.caption.bold())
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                }
                .toggleStyle(.button)
                .buttonStyle(.plain)
                .glassEffect(.regular.tint(isOn.wrappedValue ? Color.accentColor.opacity(0.5) : nil).interactive(), in: .capsule)
            } else if env.appearance == .toolbar {
                Toggle(label, isOn: isOn).toggleStyle(.button)
            } else {
                Toggle(label, isOn: isOn)
            }
        }
        .disabled(node.isDisabled)
    }
}

private struct SUIPickerView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let id = node.nodeId ?? ""
        let selection = Binding<PluginJSON>(
            get: { env.state.value(for: node) ?? .null },
            set: { newValue in
                env.state.set(newValue, for: node)
                env.send(id, SUIEvent.change, newValue)
            }
        )
        let label = node.string("label")
        let options = node.options
        let picker = Picker(label ?? "", selection: selection) {
            ForEach(options) { option in
                Text(option.label).tag(option.value)
            }
        }
        Group {
            switch node.string("style") {
            case "segmented":
                picker.pickerStyle(.segmented)
            case "radio":
                picker.pickerStyle(.radioGroup)
            default:
                picker.pickerStyle(.menu)
            }
        }
        .hidingLabels(label == nil)
        .disabled(node.isDisabled)
        .fixedSize(horizontal: env.isGlass || env.appearance == .toolbar, vertical: false)
    }
}

private extension View {
    @ViewBuilder
    func hidingLabels(_ hidden: Bool) -> some View {
        if hidden { labelsHidden() } else { self }
    }
}

private struct SUISliderView: View {
    let node: SUINode
    let env: SUIEnvironment

    /// `change` is sent on release, with the final value.
    private func editingChanged(_ editing: Bool) {
        let id = node.nodeId ?? ""
        if editing {
            env.state.dragging.insert(id)
        } else {
            env.state.dragging.remove(id)
            let range = node.numericRange
            let final = min(max(env.state.value(for: node)?.doubleValue ?? range.lowerBound, range.lowerBound), range.upperBound)
            env.send(id, SUIEvent.change, .number(final))
        }
    }

    var body: some View {
        let range = node.numericRange
        let value = Binding<Double>(
            get: { min(max(env.state.value(for: node)?.doubleValue ?? range.lowerBound, range.lowerBound), range.upperBound) },
            set: { env.state.set(.number($0), for: node) }
        )
        let slider = Group {
            if let step = node.step {
                Slider(value: value, in: range, step: step, onEditingChanged: { editing in editingChanged(editing) })
            } else {
                Slider(value: value, in: range, onEditingChanged: { editing in editingChanged(editing) })
            }
        }
        .disabled(node.isDisabled)
        .frame(minWidth: env.isGlass ? 90 : 120)

        if let label = node.string("label") {
            LabeledContent {
                slider
            } label: {
                Text(label)
            }
        } else {
            slider
        }
    }
}

private struct SUIStepperView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let id = node.nodeId ?? ""
        let range = node.numericRange
        let value = Binding<Double>(
            get: { min(max(env.state.value(for: node)?.doubleValue ?? range.lowerBound, range.lowerBound), range.upperBound) },
            set: { newValue in
                env.state.set(.number(newValue), for: node)
                env.send(id, SUIEvent.change, .number(newValue))
            }
        )
        let label = node.string("label") ?? ""
        Stepper(value: value, in: range, step: node.step ?? 1) {
            Text("\(label): \(SUIStyle.numberText(value.wrappedValue))")
                .monospacedDigit()
        }
        .disabled(node.isDisabled)
    }
}

private struct SUITextFieldView: View {
    let node: SUINode
    let env: SUIEnvironment
    let secure: Bool

    var body: some View {
        let id = node.nodeId ?? ""
        let text = Binding<String>(
            get: { env.state.draft(for: node) },
            set: { env.state.setDraft($0, for: node) }
        )
        let label = node.string("label") ?? ""
        let prompt = node.string("placeholder").map { Text($0) }
        Group {
            if secure {
                SecureField(label, text: text, prompt: prompt)
            } else {
                TextField(label, text: text, prompt: prompt)
            }
        }
        .textFieldStyle(.roundedBorder)
        .onSubmit {
            env.send(id, SUIEvent.submit, .string(text.wrappedValue))
        }
        .disabled(node.isDisabled)
        .frame(minWidth: 120)
    }
}

/// A `menu` node outside menu slots: a pull-down button.
private struct SUIMenuNodeView: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        let items = node.children.flatMap(PluginMenuItem.items(from:))
        let title = node.string("label") ?? ""
        let menu = Menu {
            PluginMenuItemsView(items: items) { nodeId, action, value in
                env.send(nodeId, action, value)
            }
        } label: {
            if let symbol = node.string("symbol") {
                Label(title, systemImage: symbol)
            } else {
                Text(title)
            }
        }
        if env.isGlass {
            menu
                .menuStyle(.button)
                .buttonStyle(.plain)
                .font(.caption.bold())
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .fixedSize()
                .glassEffect(.regular.interactive(), in: .capsule)
        } else {
            menu.fixedSize()
        }
    }
}

// MARK: - Slot views

/// Badges/icons from `channel_decoration` / `user_decoration` trees for one
/// channel or user: the root children whose `"for"` is `target` (and whose
/// `"conn"` is this window's connection).
struct PluginDecorationsView: View {
    let slot: String
    let store: MumbleStore
    let target: UInt32

    var body: some View {
        let entries = PluginCenter.shared.trees(forSlot: slot)
        if !entries.isEmpty, let conn = store.pluginConnection {
            let context = slot == "user_decoration"
                ? SUIEvent.context(conn: conn, session: target, target: Int(target))
                : SUIEvent.context(conn: conn, channel: target, target: Int(target))
            HStack(spacing: 3) {
                ForEach(entries) { entry in
                    if let document = entry.document {
                        ForEach(SUIDecorations.nodes(in: document, conn: conn, target: Int(target))) { node in
                            SUINodeRenderer(node: node, pluginId: entry.key.pluginKey, slot: slot, context: context, appearance: .compact)
                        }
                    }
                }
            }
            .fixedSize()
        }
    }
}

/// `overlay` contributions (`swimble.overlay`) for the floating speaker overlay
/// at one placement (`top` or `bottom`).
struct PluginOverlayContributionsView: View {
    let store: MumbleStore
    let placement: String

    static func entries(store: MumbleStore, placement: String) -> [PluginSlotEntry] {
        let conn = store.pluginConnection
        return PluginCenter.shared.trees(forSlot: "overlay").filter { entry in
            guard let document = entry.document else { return false }
            return SUIDecorations.overlayMatches(document, conn: conn, placement: placement)
        }
    }

    var body: some View {
        let entries = Self.entries(store: store, placement: placement)
        if !entries.isEmpty {
            let context = store.pluginConnection.map { SUIEvent.context(conn: $0) } ?? [:]
            VStack(alignment: .leading, spacing: 4) {
                ForEach(entries) { entry in
                    SUIRenderer(entry: entry, context: context, appearance: .compact)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 2)
        }
    }
}

/// `per_user` overlay contributions next to one member: root children whose
/// `"for"` is the member's session.
struct PluginOverlayUserBadges: View {
    let store: MumbleStore
    let session: UInt32

    var body: some View {
        let entries = PluginOverlayContributionsView.entries(store: store, placement: "per_user")
        if !entries.isEmpty {
            let conn = store.pluginConnection
            let context = SUIEvent.context(conn: conn, session: session, target: Int(session))
            HStack(spacing: 3) {
                ForEach(entries) { entry in
                    if let document = entry.document {
                        ForEach(SUIDecorations.nodes(in: document, conn: conn, target: Int(session))) { node in
                            SUINodeRenderer(node: node, pluginId: entry.key.pluginKey, slot: "overlay", context: context, appearance: .compact)
                        }
                    }
                }
            }
            .fixedSize()
        }
    }
}

/// "‹Plugin›: sharing [Stop]" chip for plugin capture (Liquid Glass, for the HUD).
struct PluginCaptureChipView: View {
    let group: PluginCaptureChipGroup
    private var chip: PluginCaptureChip { group.chip }

    private var symbol: String {
        switch chip.kind {
        case "camera": return "video.fill"
        case "audio": return "waveform"
        default: return "rectangle.inset.filled.on.rectangle"
        }
    }

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: symbol)
                .font(.system(size: 12))
            Text("\(chip.pluginName): sharing")
                .font(.caption.bold())
                .lineLimit(1)
                .help("\(chip.pluginName) is sharing: \(group.summary)")
            Button("Stop") {
                PluginCenter.shared.stopCaptureChip(chip)
            }
            .buttonStyle(.plain)
            .font(.caption.bold())
            .foregroundStyle(.red)
            .help("Stop \(chip.pluginName) capture")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .glassEffect(.regular.tint(.red.opacity(0.3)).interactive(), in: .capsule)
    }
}

/// HUD indicator for plugins bound to this window's connection (plan §1.4).
struct PluginBoundIndicator: View {
    let names: [String]

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: "puzzlepiece.extension.fill")
                .font(.system(size: 12))
            if names.count > 1 {
                Text("\(names.count)")
                    .font(.caption.bold())
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .contentShape(.capsule)
        .glassEffect(.regular.interactive(), in: .capsule)
        .help("Plugins using this window: \(names.joined(separator: ", "))")
    }

    /// Loaded plugins whose bound connection is `conn`.
    @MainActor
    static func names(conn: Int32?) -> [String] {
        guard let conn else { return [] }
        return PluginCenter.shared.plugins
            .filter { $0.loaded && $0.binding == .boundConnection && $0.boundConnection == conn }
            .map(\.name)
    }
}
