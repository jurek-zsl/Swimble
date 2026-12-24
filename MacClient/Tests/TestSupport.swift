import Foundation
import XCTest
@testable import Swimble

@MainActor
final class FakeEngine: VoiceAudioEngine {
    var isMuted = false
    var activeVoiceTargetId: UInt8?
    var isTransmitting = false
    var onTransmissionChanged: (@Sendable (Bool) -> Void)?
    func start() throws {}
    func stop() {}
    func setPushToTalkActive(_ active: Bool) {}
    func setTemporaryMute(_ muted: Bool) {}
}

@MainActor
final class FakeSettings: StoreSettings {
    var autoConnectLastUsedServer = false
    var maxChatBlockCount = 5000
    var userSort: UserSortMode = .alphabetically
    var filterHidesEmptyChannels = false
    var reconnectAutomatically = false
    var includeUnreadCountInTaskbar = true
    var idleActionType: IdleActionType = .doNothing
    var idleActionTimeoutMinutes = 5
    var undoIdleActionOnActivity = true
    var hapticFeedbackEnabled = false
    var clearUserCommentsOnExit = false
    var clearChatWindowOnExit = false
    var afkChannelName = "AFK"
    func saveToUserDefaults() {}
    func apply(to store: MumbleStore) {}
}

@MainActor
final class FakePlatform: StorePlatform {
    let fakeSettings = FakeSettings()
    var settings: any StoreSettings { fakeSettings }
    var isAppActive = false
    var pttFocusedStore: MumbleStore?
    var badgeCalls: [Int?] = []
    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine { FakeEngine() }
    func focusPTT(on store: MumbleStore?) { pttFocusedStore = store }
    func setUnreadBadge(_ count: Int?) { badgeCalls.append(count) }
    func performHaptic() {}
    var events: [StoreNotice] = []
    func dispatchEvent(_ notice: StoreNotice, store: MumbleStore) { events.append(notice) }
    var earlier: [SavedChatMessage] = []
    func earlierMessages(of server: ServerBookmark) -> [SavedChatMessage] { earlier }
    func playWhisperCue() {}
    func playPrioritySpeakerCue(isActive: Bool) {}
}


extension UserInfo {
    /// A user with only the interesting values set.
    static func test(_ id: UInt32, _ name: String = "", in channel: UInt32 = 0, muted: Bool = false, selfMuted: Bool = false,
                     selfDeafened: Bool = false, userId: UInt32? = nil, cert: String? = nil) -> UserInfo {
        UserInfo(sessionId: id, channelId: channel, name: name.isEmpty ? "user\(id)" : name, isMuted: muted, isSuppressed: false, isDeafened: false,
                 isSelfMuted: selfMuted, isSelfDeafened: selfDeafened, isPrioritySpeaker: false, isRecording: false, commentHash: nil, userId: userId,
                 isTalking: false, talkingState: .passive, certHash: cert, textureHash: nil, listeningChannels: [], listeningVolumes: [])
    }
}

extension ChannelInfo {
    static func test(_ id: UInt32, _ name: String, parent: UInt32? = 0, position: Int32 = 0, canEnter: Bool = true, permissions: UInt32? = nil) -> ChannelInfo {
        ChannelInfo(id: id, parentId: id == 0 ? nil : parent, name: name, descriptionHash: nil, position: position, isTemporary: false,
                    isEnterRestricted: !canEnter, canEnter: canEnter, permissions: permissions, links: [], maxUsers: 0)
    }
}

/// Core callbacks reach the store in a later main actor job.
@MainActor func waitUntil(_ what: String, timeout: TimeInterval = 5, file: StaticString = #filePath, line: UInt = #line, _ condition: () -> Bool) async {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        guard Date() < deadline else { return XCTFail("Timed out: \(what)", file: file, line: line) }
        try? await Task.sleep(for: .milliseconds(5))
    }
}

/// Runs a test with stand-ins for the platform and the Keychain.
@MainActor class StoreTestCase: XCTestCase {
    var platform: FakePlatform!
    var store: MumbleStore!
    var secrets: MemorySecretStorage!
    private var realStorage: (any SecretStorage)!

    override func setUp() async throws {
        try await super.setUp()
        realStorage = KeychainHelper.storage
        secrets = MemorySecretStorage()
        KeychainHelper.storage = secrets
        platform = FakePlatform()
        MumbleStore.platform = platform
        store = MumbleStore()
    }

    override func tearDown() async throws {
        store.shutdown()
        store = nil
        KeychainHelper.storage = realStorage
        MumbleStore.platform = MacStorePlatform()
        try await super.tearDown()
    }
}
