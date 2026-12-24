import SwiftUI

extension SettingsTab {
    /// Sidebar and header title; plugin pages show the plugin's name.
    @MainActor public var title: String {
        switch self {
        case .audioInput: String(localized: "Audio Input")
        case .audioOutput: String(localized: "Audio Output")
        case .userInterface: String(localized: "User Interface")
        case .shortcuts: String(localized: "Shortcuts")
        case .network: String(localized: "Network")
        case .messages: String(localized: "Messages")
        case .overlay: String(localized: "Overlay")
        case .tokens: String(localized: "Access Tokens")
        case .certificates: String(localized: "Certificate")
        case .plugins: String(localized: "Plugins")
        case .pluginPage(let key): PluginCenter.shared.displayName(for: key)
        }
    }

    /// Whether the page has settings with defaults.
    var hasDefaults: Bool {
        switch self {
        case .tokens, .certificates, .plugins, .pluginPage: false
        default: true
        }
    }
}
