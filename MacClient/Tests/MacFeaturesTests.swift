import AVFoundation
import Speech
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

@MainActor
final class ChatHistoryTests: StoreTestCase {
    private let server = ServerBookmark(name: "Home", host: "Example.org", username: "a/b")
    private func saved(_ number: Int, _ html: String = "hi") -> SavedChatMessage {
        SavedChatMessage(time: UInt64(number), sender: "Ann", place: "Lobby", isPrivate: false, html: html)
    }

    func testMessagesAreKeptWithoutPicturesForTheirServerOnly() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let history = ChatHistory(folder: folder, limit: 4_000)
        XCTAssertTrue(history.isEmpty)
        history.add(saved(1, "<b>look</b> <IMG src=\"data:image/png;base64,AAAA\"/>"), of: server)
        XCTAssertEqual(history.recent(of: server).map(\.html), ["<b>look</b> [picture]"])
        XCTAssertEqual(history.recent(of: ServerBookmark(name: "", host: "other.org", username: "a/b")), [])
        let file = try XCTUnwrap(FileManager.default.contentsOfDirectory(atPath: folder.path).first)
        XCTAssertEqual(try FileManager.default.attributesOfItem(atPath: folder.appending(path: file).path)[.posixPermissions] as? Int, 0o600)
        // Only the newest stay when the file gets long, and none is cut in half.
        for number in 2...200 { history.add(saved(number), of: server) }
        let times = history.recent(of: server).map(\.time)
        XCTAssertEqual(times.last, 200)
        XCTAssertEqual(times, Array(times[0]...200))
        XCTAssertTrue((10...80).contains(times.count), "\(times.count)")
        XCTAssertEqual(history.recent(of: server, count: 2).map(\.time), [199, 200])
        try history.deleteAll()
        XCTAssertTrue(history.isEmpty)
    }

    func testEarlierMessagesAreShownOnceForEachServer() {
        platform.earlier = [saved(1, "one"), saved(2, "two")]
        store.showEarlierMessages(of: server)
        XCTAssertEqual(store.chatMessages.map(\.htmlBody).prefix(2), ["one", "two"])
        XCTAssertEqual(store.chatEntries.first?.destination, "Lobby")
        XCTAssertNotNil(store.chatEntries.last?.notice)
        XCTAssertNil(store.replyTarget(for: store.chatMessages[0]), "nobody to answer")
        store.showEarlierMessages(of: server)
        XCTAssertEqual(store.chatMessages.count, 3)
    }
}

@MainActor
final class CloudSyncTests: XCTestCase {
    func testChangesOfBothMacsComeTogether() {
        let base = ["a": "1", "b": "1", "c": "1", "d": "1"], now = Date(timeIntervalSince1970: 1_000_000)
        // Here: a changed, b deleted, e new. There: c changed, d deleted, f new.
        let merged = SyncedItems.merge(base: base, local: ["a": "2", "c": "1", "d": "1", "e": "1"],
                                       remote: SyncedItems(items: ["a": "1", "b": "1", "c": "3", "f": "1"], deleted: ["d": now]), now: now)
        XCTAssertEqual(merged.items, ["a": "2", "c": "3", "e": "1", "f": "1"])
        XCTAssertEqual(merged.deleted, ["b": now, "d": now])
        // Only missing, not deleted: another Mac wrote at the same time.
        XCTAssertEqual(SyncedItems.merge(base: ["a": "1"], local: ["a": "1"], remote: SyncedItems()).items, ["a": "1"])
        // Added again after it was deleted.
        let again = SyncedItems.merge(base: [:], local: ["a": "1"], remote: SyncedItems(deleted: ["a": now]), now: now)
        XCTAssertEqual(again, SyncedItems(items: ["a": "1"]))
    }

    private struct Mac {
        let defaults: UserDefaults, bookmarks: BookmarkStore, preferences: ClientPreferences, sync: CloudSync
        @MainActor init(drive: URL) {
            defaults = UserDefaults(suiteName: "swimble.sync.\(UUID().uuidString)")!
            defaults.set(true, forKey: "Swimble_CloudSync")
            bookmarks = BookmarkStore(defaults: defaults)
            preferences = ClientPreferences(defaults: defaults)
            sync = CloudSync(drive: drive, defaults: defaults, bookmarks: bookmarks, preferences: preferences)
        }
    }

    func testTwoMacsShareServersFriendsAndNicknames() async throws {
        let drive = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: drive) }
        let one = Mac(drive: drive), two = Mac(drive: drive)
        await one.sync.sync()
        XCTAssertNotNil(one.sync.problem, "no iCloud Drive")
        try FileManager.default.createDirectory(at: drive, withIntermediateDirectories: true)
        try one.bookmarks.add(ServerBookmark(name: "Home", host: "home.example", username: "me"))
        one.preferences.friends = ["cert"]
        one.preferences.nicknames = ["cert": "Annie"]
        try two.bookmarks.add(ServerBookmark(name: "Work", host: "work.example", username: "me"))
        for mac in [one, two, one] { await mac.sync.sync(); XCTAssertNil(mac.sync.problem) }
        XCTAssertEqual(Set(one.bookmarks.bookmarks.map(\.name)), ["Home", "Work"])
        XCTAssertEqual(Set(two.bookmarks.bookmarks.map(\.name)), ["Home", "Work"])
        XCTAssertEqual(two.preferences.friends, ["cert"])
        XCTAssertEqual(two.preferences.nicknames, ["cert": "Annie"])

        try two.bookmarks.setFavorite(XCTUnwrap(two.bookmarks.bookmarks.first { $0.name == "Home" }).id, true)
        try two.bookmarks.delete(XCTUnwrap(two.bookmarks.bookmarks.first { $0.name == "Work" }).id)
        two.preferences.friends = []
        for mac in [two, one] { await mac.sync.sync() }
        XCTAssertEqual(one.bookmarks.bookmarks.map(\.name), ["Home"])
        XCTAssertTrue(one.bookmarks.bookmarks[0].isFavorite)
        XCTAssertTrue(one.preferences.friends.isEmpty)

        // A file that went missing or can't be read never deletes anything.
        let file = drive.appending(path: "Swimble/Servers.json")
        try FileManager.default.removeItem(at: file)
        await one.sync.sync()
        XCTAssertEqual(one.bookmarks.bookmarks.count, 1)
        try Data("nonsense".utf8).write(to: file)
        await one.sync.sync()
        XCTAssertNotNil(one.sync.problem)
        XCTAssertEqual(one.bookmarks.bookmarks.count, 1)
        XCTAssertEqual(try String(contentsOf: file, encoding: .utf8), "nonsense")
    }
}

@MainActor
final class LiveCaptionTests: StoreTestCase {
    func testLinesGrowSettleAndStayShort() {
        let captions = LiveCaptions(), window = ObjectIdentifier(store)
        captions.wrote("hel", isFinal: false, by: 1, name: "Ann", in: window)
        captions.wrote("hello there", isFinal: false, by: 1, name: "Ann", in: window)
        captions.wrote("yes", isFinal: false, by: 2, name: "Ben", in: window)
        captions.wrote("Hello there.", isFinal: true, by: 1, name: "Ann", in: window)
        captions.wrote(". How", isFinal: false, by: 1, name: "Ann", in: window)
        XCTAssertEqual(captions.lines(of: store).map(\.text), ["Hello there. How", "yes"])
        for person in 3...9 { captions.wrote("x", isFinal: true, by: UInt32(person), name: "P", in: window) }
        XCTAssertEqual(captions.lines(of: store).count, 4)
        captions.wrote("", isFinal: true, by: 20, name: "P", in: window)
        XCTAssertFalse(captions.lines(of: store).contains { $0.session == 20 })
    }

    /// With real speech: SWIMBLE_SPEECH_FILE is a 48 kHz mono recording of the words “please mute your microphone”.
    func testRealSpeechBecomesText() async throws {
        guard let path = ProcessInfo.processInfo.environment["SWIMBLE_SPEECH_FILE"], !path.isEmpty else { throw XCTSkip("No recording given") }
        // Never downloads anything.
        guard await SpeechTranscriber.installedLocales.contains(where: { $0.identifier == "en_US" }) else { throw XCTSkip("English isn't installed") }
        let locale = try await CaptionWriter.prepare(Locale(identifier: "en_US"))
        let file = try AVAudioFile(forReading: URL(fileURLWithPath: path), commonFormat: .pcmFormatInt16, interleaved: true)
        let sound = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length)))
        try file.read(into: sound)
        let samples = Array(UnsafeBufferPointer(start: sound.int16ChannelData![0], count: Int(sound.frameLength)))
        var said = "", isFinal = false
        let writer = CaptionWriter(locale: locale) { session, text, final in
            XCTAssertEqual(session, 7)
            if final { said += text; isFinal = true }
        }
        for start in stride(from: 0, to: samples.count, by: 4_800) { writer.onSpeech(sessionId: 7, samples: Array(samples[start..<min(start + 4_800, samples.count)]), ended: false) }
        writer.onSpeech(sessionId: 7, samples: [], ended: true)
        for _ in 0..<150 where !isFinal { try await Task.sleep(for: .milliseconds(100)) }
        writer.stop()
        XCTAssertTrue(said.lowercased().contains("microphone"), said)
    }
}
