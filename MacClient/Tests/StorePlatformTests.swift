import XCTest
@testable import Swimble

@MainActor
private final class FakeEngine: VoiceAudioEngine {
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
private final class FakeSettings: StoreSettings {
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
    func saveToUserDefaults() {}
    func apply(to store: MumbleStore) {}
}

@MainActor
private final class FakePlatform: StorePlatform {
    let fakeSettings = FakeSettings()
    var settings: any StoreSettings { fakeSettings }
    var isAppActive = false
    var pttFocusedStore: MumbleStore?
    var badgeCalls: [Int?] = []
    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine { FakeEngine() }
    func focusPTT(on store: MumbleStore?) { pttFocusedStore = store }
    func setUnreadBadge(_ count: Int?) { badgeCalls.append(count) }
    func performHaptic() {}
    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?) {}
    func playWhisperCue() {}
    func playPrioritySpeakerCue(isActive: Bool) {}
    func speak(_ text: String) {}
}

@MainActor
final class StorePlatformTests: XCTestCase {
    override func tearDown() async throws {
        await MainActor.run { MumbleStore.platform = MacStorePlatform() }
        try await super.tearDown()
    }

    func testStoreUsesInjectedPlatform() {
        let fake = FakePlatform()
        fake.fakeSettings.includeUnreadCountInTaskbar = true
        MumbleStore.platform = fake
        let store = MumbleStore()
        defer { store.shutdown() }
        XCTAssertTrue(store.audioEngine is FakeEngine)
        XCTAssertEqual(store.unreadMessageCount, 0)
        fake.badgeCalls.removeAll()
        store.updateDockBadge()
        XCTAssertEqual(fake.badgeCalls, [nil])
    }
}
