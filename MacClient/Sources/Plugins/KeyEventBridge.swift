import Foundation
import AppKit

/// Mumble's `onKeyEvent`: key presses and releases while a Swimble window has
/// keyboard focus, delivered to plugins that opted in (keyboard switch in the
/// Plugins tab). Like Mumble, nothing is observed while another app is
/// active; the monitor only exists while at least one such plugin is loaded.
@MainActor
public final class KeyEventBridge {
    public static let shared = KeyEventBridge()
    private var monitor: Any?
    private init() {}

    public var isActive: Bool { monitor != nil }

    public func update(enabled: Bool) {
        if enabled && monitor == nil {
            monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
                KeyEventBridge.shared.forward(event)
                return event
            }
        } else if !enabled, let monitor {
            NSEvent.removeMonitor(monitor)
            self.monitor = nil
        }
    }

    private func forward(_ event: NSEvent) {
        guard !GlobalPTT.shared.isRecordingKeybind, let manager = PluginCenter.shared.manager else { return }
        let pressed: Bool
        switch event.type {
        case .keyDown:
            if event.isARepeat { return }
            pressed = true
        case .keyUp:
            pressed = false
        case .flagsChanged:
            pressed = PTTKeybind.isModifierDown(keyCode: event.keyCode, modifierFlags: UInt(event.modifierFlags.rawValue))
        default:
            return
        }
        manager.reportKeyEvent(kvk: event.keyCode, pressed: pressed)
    }
}

/// Pure mapping between the user's plugin shortcut bindings (GlobalPTT) and
/// the host (`swimble.shortcuts`).
public enum PluginShortcutMapping {
    /// `{"action_id":"Opt + F5"|null}` for every declared action.
    public static func bindingsJSON(declared: [PluginShortcutAction], bindings: [String: PTTKeybind]) -> String {
        var object: [String: PluginJSON] = [:]
        for action in declared {
            object[action.id] = bindings[action.id].map { .string($0.displayString) } ?? .null
        }
        return PluginJSON.object(object).jsonString
    }

    /// Actions bound to a key press (`keyCode`/`flags` as GlobalPTT sees them),
    /// sorted for a stable delivery order.
    public static func actions(bindings: [String: [String: PTTKeybind]], keyCode: UInt16, flags: UInt) -> [PluginActionRef] {
        var result: [PluginActionRef] = []
        for (pluginKey, actions) in bindings {
            for (actionId, keybind) in actions where keybind.matches(keyCode: keyCode, modifierFlags: flags) {
                result.append(PluginActionRef(pluginKey: pluginKey, actionId: actionId))
            }
        }
        return result.sorted { ($0.pluginKey, $0.actionId) < ($1.pluginKey, $1.actionId) }
    }

    /// Persistence format (`Swimble_PluginShortcuts`).
    public static func encode(_ bindings: [String: [String: PTTKeybind]]) -> Data? { try? JSONEncoder().encode(bindings) }
    public static func decode(_ data: Data?) -> [String: [String: PTTKeybind]] {
        guard let data else { return [:] }
        return (try? JSONDecoder().decode([String: [String: PTTKeybind]].self, from: data)) ?? [:]
    }
}
