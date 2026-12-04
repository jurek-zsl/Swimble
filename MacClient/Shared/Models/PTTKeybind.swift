import Foundation

/// Keybind configuration supporting single keys and multi-key combinations (e.g. Ctrl + Shift + Z).
/// Platform-neutral data; the Codable layout (keyCode, modifierFlags, displayString) is what
/// UserDefaults and ClientPreferences already store. Mac-only helpers live in the Mac app sources.
public struct PTTKeybind: Codable, Equatable, Hashable, Sendable {
    public var keyCode: UInt16
    public var modifierFlags: UInt
    public var displayString: String

    /// Modifier bits stored in `modifierFlags`. Values match the macOS AppKit modifier flags
    /// so saved keybinds keep their meaning.
    public struct Modifiers: OptionSet, Sendable {
        public let rawValue: UInt
        public init(rawValue: UInt) { self.rawValue = rawValue }
        public static let capsLock = Modifiers(rawValue: 1 << 16)
        public static let shift = Modifiers(rawValue: 1 << 17)
        public static let control = Modifiers(rawValue: 1 << 18)
        public static let option = Modifiers(rawValue: 1 << 19)
        public static let command = Modifiers(rawValue: 1 << 20)
        public static let function = Modifiers(rawValue: 1 << 23)
    }

    public static let relevantModifierMask: UInt =
        Modifiers.control.rawValue |
        Modifiers.option.rawValue |
        Modifiers.shift.rawValue |
        Modifiers.command.rawValue

    public init(keyCode: UInt16, modifierFlags: UInt = 0, displayString: String) {
        self.keyCode = keyCode
        self.modifierFlags = modifierFlags & Self.relevantModifierMask
        self.displayString = displayString
    }

    public static let defaultSpace = PTTKeybind(keyCode: 49, modifierFlags: 0, displayString: "Space")
    public static let defaultGrave = PTTKeybind(keyCode: 50, modifierFlags: 0, displayString: "` (Tilde)")
    public static let defaultRightOption = PTTKeybind(keyCode: 61, modifierFlags: 0, displayString: "Right Option")

    public var isModifierKey: Bool {
        Self.isModifierKeyCode(keyCode)
    }

    /// Checks if a key event matches this keybind definition.
    public func matches(keyCode: UInt16, modifierFlags: UInt) -> Bool {
        guard self.keyCode == keyCode else { return false }
        if isModifierKey {
            // Standalone modifier keys (e.g. Right Option for PTT) match on their own keycode
            return true
        }
        let expectedMods = self.modifierFlags & Self.relevantModifierMask
        let actualMods = modifierFlags & Self.relevantModifierMask
        return expectedMods == actualMods
    }

    public static func isModifierKeyCode(_ keyCode: UInt16) -> Bool {
        switch keyCode {
        case 54, 55, // Right / Left Command
             56, 60, // Left / Right Shift
             58, 61, // Left / Right Option
             59, 62, // Left / Right Control
             57,     // Caps Lock
             63:     // Fn
            return true
        default:
            return false
        }
    }
}
