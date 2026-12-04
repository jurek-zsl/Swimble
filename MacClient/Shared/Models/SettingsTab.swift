import Foundation

public enum SettingsTab: String, CaseIterable, Identifiable, Sendable {
    case audioInput = "Audio Input"
    case audioOutput = "Audio Output"
    case userInterface = "User Interface"
    case shortcuts = "Shortcuts"
    case network = "Network"
    case messages = "Messages"
    case overlay = "Overlay"
    case tokens = "Access Tokens"
    case certificates = "Certificates"

    public var id: String { rawValue }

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
        }
    }

    // Backward compatibility aliases
    public static var general: SettingsTab { .userInterface }
    public static var audio: SettingsTab { .audioInput }
}
