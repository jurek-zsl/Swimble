import SwiftUI
import XCTest
@testable import Swimble

/// The app's own store against a real server, two people at once. Runs only with
/// `TEST_RUNNER_SWIMBLE_MURMUR_PORT`, after `scripts/murmur.sh start 1.5 <port>`.
final class LiveServerTests: StoreTestCase {
    private func connect(_ store: MumbleStore, as name: String, port: UInt16) async {
        store.connect(bookmark: ServerBookmark(name: "Live", host: "127.0.0.1", port: port, username: name))
        await waitUntil("the unknown certificate is shown", timeout: 15) { store.serverIdentityChallenge != nil || store.connectionStatus == .connected }
        XCTAssertNotEqual(store.connectionStatus, .connected, "a self-signed certificate must be approved first")
        store.acceptServerIdentity(remember: false)
        await waitUntil("\(name) is connected", timeout: 15) { store.connectionStatus == .connected && store.myself != nil && !store.channelTree.isEmpty }
    }

    func testTwoPeopleMeet() async throws {
        guard let port = ProcessInfo.processInfo.environment["SWIMBLE_MURMUR_PORT"].flatMap(UInt16.init) else { throw XCTSkip("No Murmur server given") }
        let ann = store!, bob = MumbleStore()
        let suffix = String(UUID().uuidString.prefix(6)), bobName = "Bob-\(suffix)"
        await connect(ann, as: "Ann-\(suffix)", port: port)

        // Both stores share this Mac's certificate; Bob is somebody else.
        try await IdentityStore.shared.replace(with: generateClientIdentity(commonName: bobName))
        await connect(bob, as: bobName, port: port)
        defer { bob.shutdown() }
        await waitUntil("Ann sees Bob") { ann.users.contains { $0.name == bobName } }
        let bobForAnn = try XCTUnwrap(ann.users.first { $0.name == bobName })

        bob.setSelfMute(true)
        await waitUntil("Ann sees that Bob is muted") { ann.users.first { $0.sessionId == bobForAnn.sessionId }?.isSelfMuted == true }

        XCTAssertNil(bob.sendChatMessage(channelId: bob.myChannelId, message: "Hello from Bob"))
        await waitUntil("Ann gets Bob's message") { ann.chatMessages.contains { $0.htmlBody.contains("Hello from Bob") && $0.senderName == bobName } }

        await waitUntil("the server's details arrive") { ann.connectionInfo?.tlsCipher.isEmpty == false }
        XCTAssertFalse(ann.client.serverCertificates().isEmpty)

        bob.disconnect()
        await waitUntil("Bob is gone") { !ann.users.contains { $0.name == bobName } }
        ann.disconnect()
        XCTAssertEqual(ann.connectionStatus, .disconnected)
    }
}
