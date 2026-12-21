import SwiftUI

/// Renders one plugin's `sui/1` tree for a slot (`settings`, `hud:3`,
/// `window:main`, ...), or nothing when the plugin has no tree there.
struct PluginSlotHost: View {
    let pluginKey: String
    let slot: String

    var body: some View {
        if let entry = PluginCenter.shared.entry(pluginKey: pluginKey, slot: slot) {
            SUIRenderer(entry: entry)
                .id(PluginSlotKey(pluginKey: pluginKey, slot: slot))
        }
    }
}

/// Every plugin's tree for a shared slot (e.g. `PluginSlotKey.connectionSlot("hud", conn:)`),
/// stacked in plugin-name order.
struct PluginSlotStack: View {
    let slot: String
    var axis: Axis = .vertical
    var spacing: CGFloat = 8

    var body: some View {
        let entries = PluginCenter.shared.trees(forSlot: slot)
        if !entries.isEmpty {
            switch axis {
            case .vertical:
                VStack(alignment: .leading, spacing: spacing) { content(entries) }
            case .horizontal:
                HStack(spacing: spacing) { content(entries) }
            }
        }
    }

    private func content(_ entries: [PluginSlotEntry]) -> some View {
        ForEach(entries) { entry in
            SUIRenderer(entry: entry)
        }
    }
}
