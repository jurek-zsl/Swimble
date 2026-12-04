import XCTest
@testable import SwimbleMobile

@MainActor
final class SmokeTests: XCTestCase {
    func testPlatformInstalledAndStoreCreates() {
        MumbleStore.platform = IOSStorePlatform()
        XCTAssertTrue(MumbleStore.platform is IOSStorePlatform)
        XCTAssertTrue(MumbleStore().audioEngine is IOSAudioEngine)
    }
}
