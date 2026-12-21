import XCTest
import AppKit
@testable import Swimble

final class PluginLogicTests: XCTestCase {
    // MARK: Slot keying

    func testSlotKeyParsesConnectionAndWindowSlots() {
        let hud = PluginSlotKey(pluginKey: "p", slot: "hud:3")
        XCTAssertEqual(hud.slotKind, "hud")
        XCTAssertEqual(hud.connection, 3)
        XCTAssertNil(hud.windowId)

        let window = PluginSlotKey(pluginKey: "p", slot: "window:main")
        XCTAssertEqual(window.slotKind, "window")
        XCTAssertEqual(window.windowId, "main")
        XCTAssertNil(window.connection)

        let settings = PluginSlotKey(pluginKey: "p", slot: "settings")
        XCTAssertEqual(settings.slotKind, "settings")
        XCTAssertNil(settings.connection)
        XCTAssertNil(settings.windowId)

        XCTAssertNil(PluginSlotKey(pluginKey: "p", slot: "hud:x").connection)
        XCTAssertNil(PluginSlotKey(pluginKey: "p", slot: "window:").windowId)
        XCTAssertEqual(PluginSlotKey.connectionSlot("toolbar", conn: 7), "toolbar:7")
        XCTAssertEqual(PluginWindowID(pluginKey: "p", windowId: "w").slot, "window:w")
    }

    func testSlotKeysAreDistinctPerPluginAndSlot() {
        var trees: [PluginSlotKey: UiTree] = [:]
        trees[PluginSlotKey(pluginKey: "a", slot: "hud:1")] = UiTree(slot: "hud:1", json: "1")
        trees[PluginSlotKey(pluginKey: "b", slot: "hud:1")] = UiTree(slot: "hud:1", json: "2")
        trees[PluginSlotKey(pluginKey: "a", slot: "hud:2")] = UiTree(slot: "hud:2", json: "3")
        trees[PluginSlotKey(pluginKey: "a", slot: "hud:1")] = UiTree(slot: "hud:1", json: "4")
        XCTAssertEqual(trees.count, 3)
        XCTAssertEqual(trees[PluginSlotKey(pluginKey: "a", slot: "hud:1")]?.json, "4")
    }

    func testSlotEntriesSortByPluginNameThenKey() {
        func entry(_ plugin: String) -> PluginSlotEntry {
            PluginSlotEntry(key: PluginSlotKey(pluginKey: plugin, slot: "hud:1"), tree: UiTree(slot: "hud:1", json: ""), document: nil, revision: 0)
        }
        let names = ["x": "Plugin 10", "y": "Plugin 2"]
        let sorted = PluginSlotEntry.sorted([entry("x"), entry("zz"), entry("y")], names: names)
        XCTAssertEqual(sorted.map(\.key.pluginKey), ["y", "x", "zz"], "display names in Finder order; unknown plugins sort by key")
    }

    // MARK: Shortcut mapping

    func testShortcutBindingsJSONListsEveryDeclaredAction() throws {
        let declared = [PluginShortcutAction(id: "play", label: "Play", hold: nil),
                        PluginShortcutAction(id: "talk", label: "Talk", hold: true)]
        let bindings = ["play": PTTKeybind(keyCode: 96, modifierFlags: NSEvent.ModifierFlags.option.rawValue, displayString: "Opt + F5"),
                        "stale": PTTKeybind(keyCode: 97, displayString: "F6")]
        let json = PluginShortcutMapping.bindingsJSON(declared: declared, bindings: bindings)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        XCTAssertEqual(object["play"] as? String, "Opt + F5")
        XCTAssertTrue(object["talk"] is NSNull)
        XCTAssertNil(object["stale"], "only declared actions are sent")
    }

    func testShortcutPressMatchesBoundActionsOnly() {
        let option = NSEvent.ModifierFlags.option.rawValue
        let bindings: [String: [String: PTTKeybind]] = [
            "b": ["x": PTTKeybind(keyCode: 96, modifierFlags: option, displayString: "Opt + F5")],
            "a": ["y": PTTKeybind(keyCode: 96, modifierFlags: option, displayString: "Opt + F5"),
                  "z": PTTKeybind(keyCode: 97, displayString: "F6")],
        ]
        XCTAssertEqual(PluginShortcutMapping.actions(bindings: bindings, keyCode: 96, flags: option),
                       [PluginActionRef(pluginKey: "a", actionId: "y"), PluginActionRef(pluginKey: "b", actionId: "x")])
        XCTAssertTrue(PluginShortcutMapping.actions(bindings: bindings, keyCode: 96, flags: 0).isEmpty, "modifiers must match")
        XCTAssertEqual(PluginShortcutMapping.actions(bindings: bindings, keyCode: 97, flags: 0), [PluginActionRef(pluginKey: "a", actionId: "z")])
    }

    func testShortcutBindingsRoundTripThroughDefaultsFormat() {
        let bindings = ["p": ["a": PTTKeybind(keyCode: 49, displayString: "Space")]]
        XCTAssertEqual(PluginShortcutMapping.decode(PluginShortcutMapping.encode(bindings)), bindings)
        XCTAssertEqual(PluginShortcutMapping.decode(nil), [:])
        XCTAssertEqual(PluginShortcutMapping.decode(Data("garbage".utf8)), [:])
    }

    func testDeclaredShortcutActionsParse() {
        let actions = PluginShortcutAction.parseList(#"[{"id":"a","label":"A","hold":true},{"id":"b","label":"B"}]"#)
        XCTAssertEqual(actions.map(\.id), ["a", "b"])
        XCTAssertEqual(actions.first?.hold, true)
        XCTAssertTrue(PluginShortcutAction.parseList("[]").isEmpty)
        XCTAssertTrue(PluginShortcutAction.parseList("").isEmpty)
    }

    // MARK: Migration

    func testLegacyPluginPathsMigrateOnce() {
        let paths = ["/a/libgame.dylib", " /a/libgame.dylib ", "", "/b/other.dylib"]
        XCTAssertEqual(PluginMigration.legacyPathsForBootstrap(paths: paths, alreadyMigrated: false), ["/a/libgame.dylib", "/b/other.dylib"])
        XCTAssertEqual(PluginMigration.legacyPathsForBootstrap(paths: paths, alreadyMigrated: true), [])
        XCTAssertEqual(PluginMigration.legacyPathsForBootstrap(paths: [], alreadyMigrated: false), [])
    }

    // MARK: Host mirror conversions

    func testHostMirrorConversions() {
        XCTAssertEqual(HostMirrorMapping.mumbleTransmissionMode(.continuous), 0)
        XCTAssertEqual(HostMirrorMapping.mumbleTransmissionMode(.voiceActivity), 1)
        XCTAssertEqual(HostMirrorMapping.mumbleTransmissionMode(.pushToTalk), 2)
        for mode in TransmitMode.allCases {
            XCTAssertEqual(HostMirrorMapping.transmitMode(fromMumble: HostMirrorMapping.mumbleTransmissionMode(mode)), mode)
        }
        XCTAssertNil(HostMirrorMapping.transmitMode(fromMumble: 3))

        XCTAssertEqual(HostMirrorMapping.voiceHoldFrames(seconds: 0.2), 20)
        XCTAssertEqual(HostMirrorMapping.voiceHoldSeconds(frames: 50), 0.5, accuracy: 1e-9)

        XCTAssertEqual(HostMirrorMapping.mumbleVadThreshold(decibels: 0), 1, accuracy: 1e-9)
        XCTAssertEqual(HostMirrorMapping.mumbleVadThreshold(decibels: -96), 0, accuracy: 1e-9)
        XCTAssertEqual(HostMirrorMapping.mumbleVadThreshold(decibels: -200), 0, accuracy: 1e-9)
        XCTAssertEqual(HostMirrorMapping.decibels(mumbleVadThreshold: HostMirrorMapping.mumbleVadThreshold(decibels: -35)), -35, accuracy: 1e-9)
    }

    // MARK: Payload parsing

    func testPromptParsing() {
        let json = #"{"title":"Join call?","message":"Bob invites you","buttons":[{"id":"yes","label":"Join","role":"default"},{"id":"no","label":"Later"}],"fields":[{"id":"remember","type":"toggle","label":"Remember","value":true}],"conn":2}"#
        let prompt = PluginPrompt.parse(pluginKey: "k", pluginName: "Video", request: 9, json: json)
        XCTAssertEqual(prompt?.buttons.map(\.id), ["yes", "no"])
        XCTAssertEqual(prompt?.fields.first?.value, .bool(true))
        XCTAssertEqual(prompt?.conn, 2)
        XCTAssertEqual(prompt?.id, "k#9")
        XCTAssertNil(PluginPrompt.parse(pluginKey: "k", pluginName: "Video", request: 1, json: #"{"title":"x","buttons":[]}"#))
    }

    func testSettingsSchemaParsing() {
        let json = #"{"v":1,"fields":[{"key":"on","type":"bool","label":"On","default":true},{"key":"mode","type":"choice","options":[{"value":"a","label":"A"},"b"]},{"key":"n","type":"int","min":1,"max":10}]}"#
        let schema = PluginSettingsSchema.parse(json)
        XCTAssertEqual(schema?.fields.map(\.key), ["on", "mode", "n"])
        XCTAssertEqual(schema?.fields[0].defaultValue, .bool(true))
        XCTAssertEqual(schema?.fields[1].options.map(\.label), ["A", "b"])
        XCTAssertEqual(schema?.fields[2].max, 10)
        XCTAssertEqual(schema?.fields[1].label, "mode", "the key is the fallback label")
    }

    func testSlashCommandMatching() {
        let commands = [ChatCommand(pluginKey: "p", name: "roll", summary: "", usage: "", completions: []),
                        ChatCommand(pluginKey: "p", name: "remind", summary: "", usage: "", completions: [])]
        XCTAssertEqual(PluginCommandMatcher.matchingCommand(line: "/ROLL 2d6", commands: commands)?.name, "roll")
        XCTAssertNil(PluginCommandMatcher.matchingCommand(line: "roll", commands: commands))
        XCTAssertNil(PluginCommandMatcher.matchingCommand(line: "/rolls", commands: commands))
        XCTAssertEqual(PluginCommandMatcher.matchingCommand(line: "  /roll", commands: commands)?.name, "roll")
        XCTAssertEqual(PluginCommandMatcher.suggestions(for: "/r", commands: commands).map(\.name), ["remind", "roll"])
        XCTAssertTrue(PluginCommandMatcher.suggestions(for: "/roll 2", commands: commands).isEmpty)
    }

    func testJSONValueRoundTrip() {
        let value = PluginJSON.object(["b": .bool(false), "n": .number(2), "s": .string("x"), "z": .null])
        XCTAssertEqual(PluginJSON.parse(value.jsonString), value)
        XCTAssertEqual(PluginJSON.number(3).intValue, 3)
        XCTAssertNil(PluginJSON.number(3.5).intValue)
    }
}
