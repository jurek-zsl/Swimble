import Foundation

/// Settings sections. Built-in tabs plus the Plugins tab and one page per
/// plugin that has a settings page (`swimble.settings` schema or a `settings` tree).
public enum SettingsTab: Hashable, Identifiable, Sendable, CaseIterable {
    case audioInput
    case audioOutput
    case userInterface
    case shortcuts
    case network
    case messages
    case overlay
    case tokens
    case certificates
    case plugins
    /// The settings page of the plugin with this key.
    case pluginPage(String)

    /// Built-in tabs (plugin pages are listed dynamically).
    public static let allCases: [SettingsTab] = [
        .audioInput, .audioOutput, .userInterface, .shortcuts, .network, .messages, .overlay, .tokens, .certificates, .plugins,
    ]

    public var id: String {
        if case .pluginPage(let key) = self { return "plugin:\(key)" }
        return rawValue
    }

    /// Display name of built-in tabs; the plugin key for plugin pages (use `title`).
    public var rawValue: String {
        switch self {
        case .audioInput: return "Audio Input"
        case .audioOutput: return "Audio Output"
        case .userInterface: return "User Interface"
        case .shortcuts: return "Shortcuts"
        case .network: return "Network"
        case .messages: return "Messages"
        case .overlay: return "Overlay"
        case .tokens: return "Access Tokens"
        case .certificates: return "Certificates"
        case .plugins: return "Plugins"
        case .pluginPage(let key): return key
        }
    }

    public var iconName: String {
        switch self {
        case .audioInput: return "mic.fill"
        case .audioOutput: return "speaker.wave.3.fill"
        case .userInterface: return "macwindow"
        case .shortcuts: return "keyboard"
        case .network: return "network"
        case .messages: return "bubble.left.and.bubble.right.fill"
        case .overlay: return "pip.fill"
        case .tokens: return "key.fill"
        case .certificates: return "person.badge.shield.checkmark.fill"
        case .plugins: return "puzzlepiece.extension.fill"
        case .pluginPage: return "puzzlepiece.extension"
        }
    }

    // Backward compatibility aliases
    public static var general: SettingsTab { .userInterface }
    public static var audio: SettingsTab { .audioInput }
}
