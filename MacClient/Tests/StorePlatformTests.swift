import XCTest
@testable import Swimble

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
