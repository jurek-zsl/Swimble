import SwiftUI
import AppKit

// MARK: - Shared provider

/// The one provider behind every menu-like plugin slot (`user_menu`,
/// `channel_menu`, `app_menu`, `menubar`). Both the SwiftUI menus
/// (`PluginMenuSlotView`) and the AppKit user menu (`PluginNSMenuBuilder`)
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

// MARK: - AppKit menus

/// Appends plugin items to an `NSMenu` (the AppKit user context menu).
@MainActor
enum PluginNSMenuBuilder {
    /// Adds each plugin's items for `slot`, separated from what is already in
    /// `menu` by a separator. Returns whether anything was added.
    @discardableResult
    static func append(to menu: NSMenu, slot: String, context: [String: PluginJSON]) -> Bool {
        let sections = PluginMenuProvider.sections(slot: slot)
        for section in sections {
            if !menu.items.isEmpty { menu.addItem(.separator()) }
            for item in section.items {
                menu.addItem(menuItem(for: item, section: section, context: context))
            }
        }
        return !sections.isEmpty
    }

    private static func menuItem(for item: PluginMenuItem, section: PluginMenuSection, context: [String: PluginJSON]) -> NSMenuItem {
        switch item {
        case .button(let id, let label, let symbol, _, let disabled):
            let menuItem = NSMenuItem(title: label, action: #selector(PluginNSMenuTarget.pluginMenuItemChosen(_:)), keyEquivalent: "")
            menuItem.target = PluginNSMenuTarget.shared
            menuItem.representedObject = PluginMenuActionBox(section: section, node: id, action: SUIEvent.click, value: .null, context: context)
            menuItem.image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }
            menuItem.isEnabled = !disabled
            return menuItem
        case .toggle(let id, let label, let isOn, let disabled):
            let menuItem = NSMenuItem(title: label, action: #selector(PluginNSMenuTarget.pluginMenuItemChosen(_:)), keyEquivalent: "")
            menuItem.target = PluginNSMenuTarget.shared
            menuItem.representedObject = PluginMenuActionBox(section: section, node: id, action: SUIEvent.change, value: .bool(!isOn), context: context)
            menuItem.state = isOn ? .on : .off
            menuItem.isEnabled = !disabled
            return menuItem
        case .submenu(_, let label, let symbol, let children):
            let submenu = NSMenu(title: label)
            submenu.autoenablesItems = false
            for child in children {
                submenu.addItem(menuItem(for: child, section: section, context: context))
            }
            let menuItem = NSMenuItem(title: label, action: nil, keyEquivalent: "")
            menuItem.image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }
            menuItem.submenu = submenu
            return menuItem
        case .divider:
            return .separator()
        case .label(_, let text, let symbol):
            let menuItem = NSMenuItem(title: text, action: nil, keyEquivalent: "")
            menuItem.image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }
            menuItem.isEnabled = false
            return menuItem
        }
    }
}

/// What an AppKit plugin menu item reports when chosen.
final class PluginMenuActionBox: NSObject {
    let section: PluginMenuSection
    let node: String
    let action: String
    let value: PluginJSON
    let context: [String: PluginJSON]

    init(section: PluginMenuSection, node: String, action: String, value: PluginJSON, context: [String: PluginJSON]) {
        self.section = section
        self.node = node
        self.action = action
        self.value = value
        self.context = context
    }
}

/// Target of every AppKit plugin menu item (menu items hold their target weakly).
@MainActor
final class PluginNSMenuTarget: NSObject {
    static let shared = PluginNSMenuTarget()

    @objc(pluginMenuItemChosen:) func pluginMenuItemChosen(_ sender: NSMenuItem) {
        guard let box = sender.representedObject as? PluginMenuActionBox else { return }
        PluginMenuProvider.send(section: box.section, node: box.node, action: box.action, value: box.value, context: box.context)
    }
}
