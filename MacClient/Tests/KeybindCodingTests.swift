import XCTest
import AppKit
@testable import Swimble

final class KeybindCodingTests: XCTestCase {
    /// JSON exactly as the pre-split `PTTKeybind` wrote it to UserDefaults
    /// (`Swimble_PTTKeybind`, whisper/mute/deafen/overlay keys, ClientPreferences shortcuts).
    func testDecodesKeybindSavedInCurrentFormat() throws {
        let saved = #"{"keyCode":6,"modifierFlags":393216,"displayString":"Ctrl + Shift + Z"}"#
        let keybind = try JSONDecoder().decode(PTTKeybind.self, from: Data(saved.utf8))
        XCTAssertEqual(keybind.keyCode, 6)
        XCTAssertEqual(keybind.modifierFlags, 393216)
        XCTAssertEqual(keybind.displayString, "Ctrl + Shift + Z")
        XCTAssertTrue(keybind.matches(keyCode: 6, modifierFlags: NSEvent.ModifierFlags([.control, .shift]).rawValue))

        let grave = #"{"keyCode":50,"modifierFlags":0,"displayString":"` (Tilde)"}"#
        XCTAssertEqual(try JSONDecoder().decode(PTTKeybind.self, from: Data(grave.utf8)), .defaultGrave)

        // Encoding still uses the same three keys, so older builds can read new saves.
        let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(keybind)) as? [String: Any]
        XCTAssertEqual(Set(object?.keys ?? [:].keys), ["keyCode", "modifierFlags", "displayString"])
    }

    func testSharedModifierBitsMatchAppKit() {
        XCTAssertEqual(PTTKeybind.Modifiers.control.rawValue, NSEvent.ModifierFlags.control.rawValue)
        XCTAssertEqual(PTTKeybind.Modifiers.option.rawValue, NSEvent.ModifierFlags.option.rawValue)
        XCTAssertEqual(PTTKeybind.Modifiers.shift.rawValue, NSEvent.ModifierFlags.shift.rawValue)
        XCTAssertEqual(PTTKeybind.Modifiers.command.rawValue, NSEvent.ModifierFlags.command.rawValue)
        XCTAssertEqual(PTTKeybind.Modifiers.capsLock.rawValue, NSEvent.ModifierFlags.capsLock.rawValue)
        XCTAssertEqual(PTTKeybind.Modifiers.function.rawValue, NSEvent.ModifierFlags.function.rawValue)
        XCTAssertEqual(PTTKeybind.relevantModifierMask,
                       NSEvent.ModifierFlags([.control, .option, .shift, .command]).rawValue)
        XCTAssertEqual(PTTKeybind(keyCode: 6, modifierFlags: NSEvent.ModifierFlags([.control, .shift, .capsLock]).rawValue).displayString,
                       "Ctrl + Shift + Z")
    }
}
