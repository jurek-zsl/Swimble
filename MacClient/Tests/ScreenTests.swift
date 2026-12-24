import AppKit
import SwiftUI
import XCTest
@testable import Swimble

/// Builds the real screens in hidden windows. With
/// `TEST_RUNNER_SWIMBLE_SCREENSHOTS=<folder>` they appear behind everything else
/// for a moment (lists only draw on screen) and are saved as pictures;
/// `TEST_RUNNER_SWIMBLE_LONG_TEXT=1` doubles every text, as a long translation would.
final class ScreenTests: StoreTestCase {
    private static let folder = ProcessInfo.processInfo.environment["SWIMBLE_SCREENSHOTS"].map { URL(fileURLWithPath: $0, isDirectory: true) }

    override func setUp() async throws {
        try await super.setUp()
        // The screens read the real engine's levels. It stays off without a connection.
        store.shutdown()
        MumbleStore.platform = MacStorePlatform()
        store = MumbleStore()
    }

    /// Shows `view` in a hidden window for a moment and returns its content view.
    @discardableResult
    private func show(_ name: String, _ view: some View, size: CGSize? = nil, dark: Bool = false) async throws -> NSView {
        let window = NSWindow(contentRect: CGRect(origin: .zero, size: size ?? CGSize(width: 400, height: 300)),
                              styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let host = NSHostingView(rootView: view)
        window.contentView = host
        if size == nil { window.setContentSize(host.fittingSize) }
        host.layoutSubtreeIfNeeded()
        if Self.folder != nil { window.orderBack(nil) }
        try await Task.sleep(for: .milliseconds(Self.folder == nil ? 20 : 400))
        host.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(host.bounds.width, 0, name)
        XCTAssertGreaterThan(host.bounds.height, 0, name)
        // The smallest Mac screen in use shows about this much below the menu bar.
        XCTAssertLessThanOrEqual(host.bounds.height, 800, "\(name) is too tall for a small screen")
        XCTAssertLessThanOrEqual(host.bounds.width, 1280, "\(name) is too wide for a small screen")
        if let folder = Self.folder, let picture = Self.picture(of: window) {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try NSBitmapImageRep(cgImage: picture).representation(using: .png, properties: [:])?.write(to: folder.appendingPathComponent(name + (dark ? "-dark" : "") + ".png"))
        }
        addTeardownBlock { @MainActor in window.close() }
        return host
    }

    /// The finished window with glass and lists, which only the window server has. An app
    /// may see its own windows without permission; the SDK just no longer declares this.
    private static func picture(of window: NSWindow) -> CGImage? {
        typealias Capture = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?
        guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else { return nil }
        let onlyThisWindow: UInt32 = 1 << 3, withoutShadow: UInt32 = 1 << 0
        return unsafeBitCast(symbol, to: Capture.self)(.null, onlyThisWindow, UInt32(window.windowNumber), withoutShadow)?.takeRetainedValue()
    }

    private func fillStore(channels: Int = 6, users: Int = 9) {
        store.connectionStatus = .connected
        store.mySessionId = 1
        store.channels = [.test(0, "Root", permissions: .max)]
        let names = ["Lobby", "Games", "Music", "A channel with quite a long name for a sidebar", "Locked", "AFK"]
        for index in 0..<channels {
            let id = UInt32(index + 1)
            let name: String = index < 6 ? names[index] : "\(names[index % 6]) \(id)"
            let parent: UInt32 = id > 3 && id % 5 != 0 ? id / 5 : 0
            store.channels.append(.test(id, name, parent: parent, position: Int32(id), canEnter: id % 6 != 5, permissions: .max))
        }
        let people = ["me", "Ann", "Bob", "Somebody with a remarkably long user name", "Чарлі", "Dora", "ليلى", "Finn", "Grace"]
        var list: [UserInfo] = []
        for index in 0..<users {
            let id = UInt32(index + 1)
            let name: String = index < 9 ? people[index] : "\(people[index % 9]) \(id)"
            let userId: UInt32? = id % 3 == 0 ? id : nil
            list.append(.test(id, name, in: id % UInt32(channels), muted: id == 5, selfMuted: id % 4 == 2,
                              selfDeafened: id % 7 == 3, userId: userId, cert: "ab\(id)"))
        }
        store.users = list
        store.activeBookmark = ServerBookmark(name: "Test Server", host: "mumble.example.com", username: "me")
        store.rebuildTree()
    }

    func testMainWindow() async throws {
        try await show("main-disconnected", ServerSplitView(store: store), size: CGSize(width: 820, height: 540))
        fillStore()
        for (index, body) in ["Hello there!", "<b>Bold</b>, <i>italic</i> and a <a href=\"https://example.com\">link</a>",
                              "A longer message that needs more than one line in the smallest window, to see how it wraps next to the time and the name.",
                              "<ul><li>One</li><li>Two</li></ul>"].enumerated() {
            store.onChatMessage(message: .test(from: UInt32(index + 2), body, name: store.users[index + 1].name, channels: [1]))
        }
        try await Task.sleep(for: .milliseconds(50))
        try await show("main", ServerSplitView(store: store), size: CGSize(width: 820, height: 540))
        try await show("main", ServerSplitView(store: store), size: CGSize(width: 1100, height: 700), dark: true)
        SettingsState.shared.usesMinimalWindow = true
        defer { SettingsState.shared.usesMinimalWindow = false }
        try await show("main-minimal", ServerSplitView(store: store), size: CGSize(width: 340, height: 480))
    }

    func testSettings() async throws {
        fillStore()
        for tab in SettingsTab.allCases {
            store.selectedSettingsTab = tab
            try await show("settings-\(tab)", SettingsView(store: store))
        }
    }

    func testDialogs() async throws {
        fillStore()
        try await show("connect", ServerConnectSheet(store: store))
        try await show("server-info", ServerInformationModal(store: store))
        try await show("tokens", AccessTokensModal(store: store))
        try await show("registered-users", RegisteredUsersModal(store: store))
        try await show("bans", BanListModal(store: store))
        try await show("comment", RichTextEditorSheet(store: store, subject: .ownComment))
        try await show("audio-statistics", AudioStatisticsModal(store: store))
        try await show("audio-wizard", AudioWizardModal(store: store))
        try await show("certificate", CertificateWizardModal(store: store))
        SettingsState.shared.ttsEnabled = true
        try await show("speech", TTSModal(store: store))
        SettingsState.shared.ttsEnabled = false
        try await show("overlay-settings", OverlaySettingsModal(store: store))
        try await show("user-stats", UserStatsModal(store: store))
        try await show("open-link", OpenMumbleLinkModal(store: store))
        try await show("channel-editor", ChannelEditorSheet(store: store, channel: store.channels[1], isNew: false))
        try await show("developer-console", DeveloperConsole(), size: CGSize(width: 760, height: 420))
        try await show("acknowledgments", AcknowledgmentsView(), size: CGSize(width: 640, height: 560))
        let print = Array(repeating: "AB:CD:EF:01", count: 8).joined(separator: ":")
        try await show("identity", ServerIdentityReview(store: store, challenge: ServerIdentityChallenge(
            host: "mumble.example.com", port: 64738, fingerprint: print, previousFingerprint: print, reason: "The certificate is self-signed.", chain: [])))
    }

    /// A large public server must stay usable: opening it and one change to it.
    func testLargeServer() async throws {
        fillStore(channels: 800, users: 1_500)
        let clock = ContinuousClock()
        let opening = try await clock.measure { try await show("large-server", ServerSplitView(store: store), size: CGSize(width: 1000, height: 700)) }
        let tree = clock.measure { for _ in 0..<10 { store.rebuildTree() } } / 10
        func draw() { RunLoop.main.run(until: Date()); CATransaction.flush() }
        /// From the server's message until the window is up to date again.
        func median(_ event: (Int) -> Void) async throws -> Duration {
            var times: [Duration] = []
            for index in 0..<15 {
                let start = clock.now
                event(index)
                await Task.yield()
                draw()
                times.append(clock.now - start)
                try await Task.sleep(for: .milliseconds(10))
            }
            return times.sorted()[7]
        }
        let live = store!
        let idle = try await median { _ in }
        let talking = try await median { live.onUserTalkingChanged(sessionId: UInt32($0 / 2 + 1), isTalking: $0 % 2 == 0, talkingState: $0 % 2 == 0 ? .talking : .passive) }
        XCTAssertEqual(live.talking.sessions, [8])
        let users = try await median { var all = live.users; all[$0].isMuted.toggle(); live.onUsersUpdated(users: all) }
        Swift.print("LARGE opening \(opening), idle \(idle), tree \(tree), talking \(talking), user change \(users)")
        XCTAssertLessThan(opening, .seconds(8))
        XCTAssertLessThan(talking, .milliseconds(500))
        XCTAssertLessThan(users, .milliseconds(1_000))
    }

    func testUpdateWindowAndCaptions() async throws {
        let page = URL(string: "https://github.com/jurek-zsl/Swimble/releases/tag/v99.0")!
        let notes = "## New\n- **Live captions** for everyone\n- A [link](https://example.com)\n\n### Fixed\nEverything else."
        let release = UpdateRelease(version: "99.0", page: page, notes: notes, image: page, sha256: "", size: 1)
        UpdateChecker.shared.found((version: "99.0", page: page, release: release))
        try await show("update", UpdateView())
        try await show("update", UpdateView(), dark: true)
        fillStore()
        LiveCaptions.shared.wrote("Can everybody hear me? I think my microphone was off.", isFinal: true, by: 2, name: "Ann", in: ObjectIdentifier(store))
        LiveCaptions.shared.wrote("Yes, loud and", isFinal: false, by: 3, name: "Bob", in: ObjectIdentifier(store))
        let captions = try await show("captions", ChatAndActivityView(store: store), size: CGSize(width: 640, height: 420))
        XCTAssertNotNil(captions)
    }
}
