import SwiftUI
import AppKit

// MARK: - Shared provider

/// The one provider behind every menu-like plugin slot (`user_menu`,
/// `channel_menu`, `app_menu`, `menubar`). Both the SwiftUI menus
/// (`PluginMenuSlotView`) and the user menu (`entries(slot:context:)`)
/// render the same `PluginMenuSection`s and report the same events.
@MainActor
enum PluginMenuProvider {
    /// Every plugin's items for `slot`, in plugin-name order (plugins with no items are skipped).
    static func sections(slot: String) -> [PluginMenuSection] {
        PluginCenter.shared.trees(forSlot: slot).compactMap { entry in
            guard let document = entry.document else { return nil }
            let items = PluginMenuItem.items(from: document.root)
            guard !items.isEmpty else { return nil }
            return PluginMenuSection(pluginKey: entry.key.pluginKey,
                                     pluginName: PluginCenter.shared.displayName(for: entry.key.pluginKey),
                                     slot: slot, items: items)
        }
    }

    /// Report a menu interaction (`click`, or `change` with the new toggle value).
    static func send(section: PluginMenuSection, node: String, action: String, value: PluginJSON, context: [String: PluginJSON]) {
        PluginCenter.shared.sendUiEvent(pluginKey: section.pluginKey,
                                        json: SUIEvent.json(slot: section.slot, node: node, action: action, value: value, context: context))
    }

    /// The slot's items as entries of one of our own menus, each plugin's after a separator.
    static func entries(slot: String, context: [String: PluginJSON]) -> [MenuEntry] {
        sections(slot: slot).flatMap { section in
            [.separator] + section.items.map { entry(for: $0, section: section, context: context) }
        }
    }

    private static func entry(for item: PluginMenuItem, section: PluginMenuSection, context: [String: PluginJSON]) -> MenuEntry {
        func report(_ node: String, _ action: String, _ value: PluginJSON) { send(section: section, node: node, action: action, value: value, context: context) }
        switch item {
        case .button(let id, let label, let symbol, let destructive, let disabled):
            return .button(label, icon: symbol, isEnabled: !disabled, isDestructive: destructive) { report(id, SUIEvent.click, .null) }
        case .toggle(let id, let label, let isOn, let disabled):
            return .button(label, isOn: isOn, isEnabled: !disabled) { report(id, SUIEvent.change, .bool(!isOn)) }
        case .submenu(_, let label, _, let children):
            return .submenu(label, children.map { entry(for: $0, section: section, context: context) })
        case .divider:
            return .separator
        case .label(_, let text, let symbol):
            return .button(text, icon: symbol, isEnabled: false) {}
        }
    }

    /// `context` for the user menu (`conn`, `session`); nil without a plugin connection.
    static func userContext(store: MumbleStore, session: UInt32) -> [String: PluginJSON]? {
        guard let conn = store.pluginConnection else { return nil }
        return SUIEvent.context(conn: conn, session: session)
    }

    /// `context` for the channel menu (`conn`, `channel`); nil without a plugin connection.
    static func channelContext(store: MumbleStore, channel: UInt32) -> [String: PluginJSON]? {
        guard let conn = store.pluginConnection else { return nil }
        return SUIEvent.context(conn: conn, channel: channel)
    }
}

extension MumbleStore {
    /// This window's host connection id (`mumble_connection_t`), nil while disconnected.
    var pluginConnection: Int32? { client?.pluginConnectionId() }
}

// MARK: - SwiftUI menus

/// Plugin items for a menu-like slot inside a SwiftUI `Menu`, `contextMenu`,
/// `CommandMenu` or `MenuBarExtra`. Each plugin's items are preceded by a divider
/// when `leadingDivider` is set.
struct PluginMenuSlotView: View {
    let slot: String
    var context: [String: PluginJSON] = [:]
    var leadingDivider = true

    var body: some View {
        let sections = PluginMenuProvider.sections(slot: slot)
        ForEach(sections) { section in
            if leadingDivider { Divider() }
            PluginMenuItemsView(items: section.items) { node, action, value in
                PluginMenuProvider.send(section: section, node: node, action: action, value: value, context: context)
            }
        }
    }
}

/// SwiftUI menu items for `PluginMenuItem`s (recursive for submenus).
struct PluginMenuItemsView: View {
    let items: [PluginMenuItem]
    /// `(node id, action, value)`.
    let send: @MainActor (String, String, PluginJSON) -> Void

    var body: some View {
        ForEach(items) { item in
            switch item {
            case .button(let id, let label, let symbol, let destructive, let disabled):
                Button(role: destructive ? .destructive : nil) {
                    send(id, SUIEvent.click, .null)
                } label: {
                    if let symbol { Label(label, systemImage: symbol) } else { Text(label) }
                }
                .disabled(disabled)
            case .toggle(let id, let label, let isOn, let disabled):
                Toggle(label, isOn: Binding(
                    get: { isOn },
                    set: { send(id, SUIEvent.change, .bool($0)) }
                ))
                .disabled(disabled)
            case .submenu(_, let label, let symbol, let children):
                Menu {
                    PluginMenuItemsView(items: children, send: send)
                } label: {
                    if let symbol { Label(label, systemImage: symbol) } else { Text(label) }
                }
            case .divider:
                Divider()
            case .label(_, let text, let symbol):
                if let symbol { Label(text, systemImage: symbol) } else { Text(text) }
            }
        }
    }
}
