import XCTest
@testable import SwimbleMobile

/// `MumbleStore.isReconnectPending` is read-only bookkeeping around the
/// existing retry timer.
@MainActor
final class ReconnectPendingTests: XCTestCase {
    func testSchedulingARetrySetsTheFlagAndDisconnectClearsIt() {
        MumbleStore.platform = IOSStorePlatform()
        let store = MumbleStore()
        XCTAssertFalse(store.isReconnectPending)

        store.activeBookmark = ServerBookmark(name: "Gone", host: "192.0.2.1", username: "u")
        store.isUserInitiatedDisconnect = false
        store.scheduleAutoReconnect()
        XCTAssertTrue(store.isReconnectPending)

        store.disconnect()
        XCTAssertFalse(store.isReconnectPending)
    }

    func testNoRetryWithoutAServerLeavesTheFlagClear() {
        MumbleStore.platform = IOSStorePlatform()
        let store = MumbleStore()
        store.activeBookmark = nil
        store.scheduleAutoReconnect()
        XCTAssertFalse(store.isReconnectPending)
    }
}
