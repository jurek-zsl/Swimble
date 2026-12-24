import XCTest
@testable import Swimble

@MainActor
final class NetworkChangeTests: StoreTestCase {
    func testAWaitingReconnectGoesAtOnceButNotTwice() {
        store.activeBookmark = ServerBookmark(name: "Gone", host: "192.0.2.1", username: "u")
        store.isUserInitiatedDisconnect = false
        store.connectionStatus = .disconnected
        store.networkBecameAvailable()
        XCTAssertFalse(store.isReconnectPending, "nothing was waiting")

        for _ in 0..<4 { store.scheduleAutoReconnect() }
        XCTAssertGreaterThan(wait(), 10)
        store.networkBecameAvailable()
        XCTAssertLessThan(wait(), 1)
        XCTAssertEqual(store.reconnectAttempt, 1)
        // The network flaps: servers ban those who connect too often.
        store.networkBecameAvailable()
        XCTAssertGreaterThan(wait(), 1)
    }

    private func wait() -> TimeInterval { store.reconnectTimer?.fireDate.timeIntervalSinceNow ?? 0 }
}

@MainActor
final class NotificationReplyTests: StoreTestCase {
    func testRepliesGoWhereTheMessageWasWritten() {
        let replies = NotificationReplies.shared
        store.activeBookmark = ServerBookmark(name: "Test", host: "192.0.2.1", username: "u")
        store.connectionStatus = .connected
        store.channels = [.test(0, "Root")]
        store.users = [.test(1, "Ann")]
        replies.remember(.test(from: 1, "hi", to: [9]), in: store, id: "private")
        replies.remember(.test(from: 1, "hi", channels: [7]), in: store, id: "channel")
        XCTAssertNil(replies.answer("  ", to: "private"), "Ann is still there")
        XCTAssertNotNil(replies.answer("hello", to: "channel"), "the channel is gone")
        // Someone else has the number now.
        store.users = [.test(1, "Mallory")]
        XCTAssertNotNil(replies.answer("hello", to: "private"))
        // The window shows another server now.
        store.users = [.test(1, "Ann")]
        store.activeBookmark = ServerBookmark(name: "Other", host: "192.0.2.2", username: "u")
        XCTAssertNotNil(replies.answer("hello", to: "private"))
        XCTAssertNotNil(replies.answer("hello", to: "unknown"))
    }
}

@MainActor
final class HeadphoneMuteTests: StoreTestCase {
    private final class FakeSystem: InputMuteSystem, @unchecked Sendable {
        var isInputMuted = false
        var hasHandler = false
        func setInputMuted(_ muted: Bool) throws { isInputMuted = muted }
        func setInputMuteStateChangeHandler(_ handler: ((Bool) -> Bool)?) throws { hasHandler = handler != nil }
    }

    func testBothSidesAgree() {
        let system = FakeSystem(), headphones = HeadphoneMute(system: system)
        headphones.sync()
        XCTAssertFalse(system.hasHandler, "no call, nothing to listen for")
        store.connectionStatus = .connected
        headphones.sync()
        XCTAssertTrue(system.hasHandler)

        store.setSelfMute(true)
        headphones.sync()
        XCTAssertTrue(system.isInputMuted)
        store.setSelfMute(false)
        headphones.sync()
        // A late echo of the mute above must not mute again.
        headphones.systemChanged()
        XCTAssertFalse(store.isSelfMuted)

        let other = MumbleStore()
        defer { other.shutdown() }
        other.connectionStatus = .connected
        system.isInputMuted = true
        headphones.systemChanged()
        XCTAssertTrue(store.isSelfMuted && other.isSelfMuted)
        system.isInputMuted = false
        headphones.systemChanged()
        XCTAssertFalse(store.isSelfMuted || other.isSelfMuted)

        store.connectionStatus = .disconnected
        other.connectionStatus = .disconnected
        headphones.sync()
        XCTAssertFalse(system.hasHandler)
    }
}

@MainActor
final class ControllerButtonTests: XCTestCase {
    func testAButtonCanBeRecordedAndTalks() {
        let keys = GlobalPTT.shared, before = keys.keybinds
        defer { keys.keybinds = before; keys.isRecordingKeybind = false }
        keys.activeRecordingAction = .ptt
        keys.controllerButton(2004, isDown: true)
        XCTAssertNil(keys.activeRecordingAction)
        XCTAssertEqual(keys.currentKeybind.keyCode, 2004)
        XCTAssertEqual(keys.currentKeybind.displayString, "Controller L1")
        XCTAssertEqual(GlobalPTT.change(of: keys.currentKeybind, keyCode: 2004, flags: 0, isDown: true, isModifierEvent: false), .pressed)
        XCTAssertEqual(GlobalPTT.change(of: keys.currentKeybind, keyCode: 2004, flags: 0, isDown: false, isModifierEvent: false), .released)
    }
}

final class UpdateTests: XCTestCase {
    private func answer(image: String = "https://github.com/jurek-zsl/Swimble/releases/download/v9.1.0/Swimble-9.1.0.dmg", digest: String = "\"sha256:AB12\"") -> Data {
        Data("""
        {"tag_name": "v9.1.0", "html_url": "https://github.com/jurek-zsl/Swimble/releases/tag/v9.1.0", "body": "## New", "assets": [
          {"name": "Swimble-9.1.0-ios-unsigned.ipa", "size": 1, "digest": "sha256:00", "browser_download_url": "https://github.com/jurek-zsl/Swimble/releases/download/v9.1.0/x.ipa"},
          {"name": "Swimble-9.1.0.dmg", "size": 7, "digest": \(digest), "browser_download_url": "\(image)"}]}
        """.utf8)
    }

    func testOnlySwimblesOwnDownloadsAreInstalled() throws {
        let latest = try UpdateRelease.parse(answer())
        XCTAssertEqual(latest.version, "9.1.0")
        XCTAssertEqual(latest.release?.sha256, "ab12")
        XCTAssertEqual(latest.release?.image.lastPathComponent, "Swimble-9.1.0.dmg")
        for data in [answer(image: "https://example.com/Swimble-9.1.0.dmg"), answer(image: "http://github.com/jurek-zsl/Swimble/releases/download/a.dmg"), answer(digest: "null")] {
            let other = try UpdateRelease.parse(data)
            XCTAssertEqual(other.version, "9.1.0")
            XCTAssertNil(other.release)
        }
    }

    func testCopiesThatCantBeReplacedSaySo() {
        XCTAssertFalse(UpdateInstaller.canReplace(URL(fileURLWithPath: "/Volumes/Swimble/Swimble.app")))
        XCTAssertFalse(UpdateInstaller.canReplace(URL(fileURLWithPath: "/private/var/folders/x/AppTranslocation/1/d/Swimble.app")))
        XCTAssertFalse(UpdateInstaller.canReplace(URL(fileURLWithPath: "/System/Applications/Chess.app")))
    }

    func testTheNewAppTakesThePlaceOfTheOldOne() throws {
        let files = FileManager.default, folder = files.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? files.removeItem(at: folder) }
        let old = folder.appending(path: "Swimble.app"), staged = folder.appending(path: "staging/Swimble.app")
        for (app, text) in [(old, "old"), (staged, "new")] {
            try files.createDirectory(at: app, withIntermediateDirectories: true)
            try Data(text.utf8).write(to: app.appending(path: "version"))
        }
        try UpdateInstaller.install(staged, over: old)
        XCTAssertEqual(try String(contentsOf: old.appending(path: "version"), encoding: .utf8), "new")
        XCTAssertEqual(try files.contentsOfDirectory(atPath: folder.path), ["Swimble.app"])
        XCTAssertThrowsError(try UpdateInstaller.install(staged, over: old))
        XCTAssertTrue(files.fileExists(atPath: old.path), "a failed update keeps the old app")
    }

    /// With a real release: SWIMBLE_UPDATE_IMAGE is its disk image, SWIMBLE_UPDATE_VERSION its version.
    func testARealReleaseIsCheckedBeforeItIsInstalled() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let path = environment["SWIMBLE_UPDATE_IMAGE"], !path.isEmpty, let version = environment["SWIMBLE_UPDATE_VERSION"] else { throw XCTSkip("No release given") }
        let files = FileManager.default, folder = files.temporaryDirectory.appending(path: UUID().uuidString), image = URL(fileURLWithPath: path)
        try files.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: folder) }
        func requirement(_ text: String) throws -> SecRequirement {
            var result: SecRequirement?
            XCTAssertEqual(SecRequirementCreateWithString(text as CFString, [], &result), errSecSuccess)
            return try XCTUnwrap(result)
        }
        func unpack(_ rule: String, _ version: String) async throws -> URL {
            try await UpdateInstaller.unpack(image, in: folder.appending(path: UUID().uuidString), version: version, replacing: folder.appending(path: "Swimble.app"), requirement: requirement(rule))
        }
        let anyDeveloper = "identifier \"com.swimble.Swimble\" and anchor apple generic"
        let staged = try await unpack(anyDeveloper, version)
        // Its own rule names its developer, and holds for it.
        var code: SecStaticCode?
        XCTAssertEqual(SecStaticCodeCreateWithPath(staged as CFURL, [], &code), errSecSuccess)
        let own = try XCTUnwrap(UpdateInstaller.requirement(of: XCTUnwrap(code)))
        XCTAssertNoThrow(try UpdateInstaller.verify(staged, version: version, requirement: own))
        XCTAssertThrowsError(try UpdateInstaller.verify(staged, version: "0.1", requirement: own))
        // Changed after signing.
        try Data("x".utf8).write(to: staged.appending(path: "Contents/Resources/extra"))
        XCTAssertThrowsError(try UpdateInstaller.verify(staged, version: version, requirement: own))
        try? files.removeItem(at: staged.deletingLastPathComponent())
        do { _ = try await unpack(anyDeveloper + " and certificate leaf[subject.OU] = \"OTHERTEAM1\"", version); XCTFail("someone else's app") } catch {}
    }
}

@MainActor
final class QuickAccessTests: StoreTestCase {
    private func titles(_ entries: [MenuEntry]) -> [String] {
        entries.compactMap { entry in
            switch entry {
            case .title(let text): "[\(text)]"
            case .button(let title, _, _, _, _, _): title
            default: nil
            }
        }
    }

    func testTheDockMenuShowsTheCallAndOtherServers() {
        var home = ServerBookmark(name: "Home", host: "a.example", username: "u"), work = ServerBookmark(name: "Work", host: "b.example", username: "u")
        home.isFavorite = false
        work.isFavorite = true
        XCTAssertEqual(titles(DockMenu.entries(store: store, servers: [home, work])), ["[Connect]", "Work", "Home"])
        XCTAssertTrue(DockMenu.entries(store: store, servers: []).isEmpty)
        store.activeBookmark = work
        store.connectionStatus = .connected
        XCTAssertEqual(titles(DockMenu.entries(store: store, servers: [home, work])).suffix(5), ["Mute Yourself", "Deafen Yourself", "Disconnect", "[Connect]", "Home"])
    }

    func testAFocusMutesButNeverOpensTheMicrophone() {
        let focus = FocusFilterState.shared
        defer { focus.apply(mutes: false, deafens: false, isQuiet: false) }
        focus.apply(mutes: true, deafens: false, isQuiet: true)
        XCTAssertTrue(store.isSelfMuted && focus.isQuiet)
        // What macOS sends when the Focus ends.
        let off = SwimbleFocusFilter()
        focus.apply(mutes: off.mutes, deafens: off.deafens, isQuiet: off.isQuiet)
        XCTAssertTrue(store.isSelfMuted)
        XCTAssertFalse(focus.isQuiet)
    }

    func testShortcutsActOnTheConnectedServer() async throws {
        let mute = MuteIntent()
        mute.change = .on
        do { _ = try await mute.perform(); XCTFail("not connected") } catch {}
        GlobalPTT.shared.focus(store: store)
        defer { GlobalPTT.shared.focus(store: nil) }
        store.connectionStatus = .connected
        for (change, expected) in [(SwitchChange.on, true), (.on, true), (.toggle, false), (.off, false), (.toggle, true)] {
            mute.change = change
            let result = try await mute.perform()
            XCTAssertEqual(result.value, expected)
            XCTAssertEqual(store.isSelfMuted, expected)
        }
        let join = JoinChannelIntent()
        join.channel = "Nowhere"
        do { _ = try await join.perform(); XCTFail("no such channel") } catch {}
    }
}

@MainActor
final class CallLinkTests: StoreTestCase {
    func testAWidgetsRequestReachesTheCall() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let link = CallLink(folder: folder, requestName: "swimble.test.\(UUID().uuidString)"), publisher = CallPublisher(link: link)
        XCTAssertNil(link.state())
        do { try await link.ask(CallRequest(mute: true)); XCTFail("nobody to ask") } catch {}

        store.connectionStatus = .connected
        store.channels = [.test(0, "Root")]
        store.users = [.test(1, "me"), .test(2, "Zoe"), .test(3, "Ada")]
        store.mySessionId = 1
        let state = try XCTUnwrap(CallPublisher.state(of: store))
        XCTAssertEqual(state.people, ["Ada", "Zoe"])
        XCTAssertEqual(state.channel, "Root")
        link.publish(state)

        async let asked: Void = link.ask(CallRequest(mute: true))
        try await Task.sleep(for: .milliseconds(80))
        publisher.handleRequest(store: store)
        try await asked
        XCTAssertTrue(store.isSelfMuted)
        XCTAssertEqual(link.state()?.isMuted, true)
        XCTAssertNil(link.takeRequest(), "done once")
        publisher.quitting()
        XCTAssertNil(link.state())
    }
}
