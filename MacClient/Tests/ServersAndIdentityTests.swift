import XCTest
@testable import Swimble

final class ServersAndIdentityTests: StoreTestCase {
    private func defaults() -> UserDefaults {
        // One name for all: macOS keeps an empty file for each suite it ever saw.
        let name = "com.swimble.tests.servers"
        let defaults = UserDefaults(suiteName: name)!
        defaults.removePersistentDomain(forName: name)
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }
        return defaults
    }

    // MARK: Servers

    func testPasswordsAreOnlyInTheKeychain() throws {
        let defaults = defaults(), servers = BookmarkStore(defaults: defaults)
        let server = ServerBookmark(name: "One", host: "one.example", username: "me", password: "top-secret")
        try servers.add(server)
        XCTAssertEqual(KeychainHelper.loadServerPassword(bookmarkId: server.id), "top-secret")
        XCTAssertNil(servers.bookmarks[0].password)
        let list = String(decoding: defaults.data(forKey: "Swimble_Bookmarks") ?? Data(), as: UTF8.self)
        XCTAssertTrue(list.contains("one.example"))
        XCTAssertFalse(list.contains("top-secret"))
        XCTAssertEqual(BookmarkStore(defaults: defaults).bookmarks.map(\.name), ["One"])
    }

    func testARefusedKeychainChangesNothing() throws {
        let servers = BookmarkStore(defaults: defaults())
        var server = ServerBookmark(name: "One", host: "one.example", username: "me", password: "a")
        try servers.add(server)
        secrets.isLocked = true
        server.name = "Renamed"; server.password = "b"
        XCTAssertThrowsError(try servers.update(server))
        XCTAssertThrowsError(try servers.delete(server.id))
        XCTAssertThrowsError(try servers.add(ServerBookmark(name: "Two", host: "two.example", username: "me", password: "x")))
        XCTAssertEqual(servers.bookmarks.map(\.name), ["One"])
        secrets.isLocked = false
        XCTAssertEqual(KeychainHelper.loadServerPassword(bookmarkId: server.id), "a")
    }

    func testDuplicatesConnectLikeTheOriginal() throws {
        let servers = BookmarkStore(defaults: defaults())
        let server = ServerBookmark(name: "One", host: "one.example", port: 1234, username: "me", password: "pw")
        try servers.add(server)
        let copy = try servers.duplicate(server.id)
        XCTAssertNotEqual(copy.id, server.id)
        XCTAssertEqual(copy.port, 1234)
        XCTAssertEqual(KeychainHelper.loadServerPassword(bookmarkId: copy.id), "pw")
        try servers.delete(server.id)
        XCTAssertEqual(KeychainHelper.loadServerPassword(bookmarkId: copy.id), "pw")
        XCTAssertNil(KeychainHelper.loadServerPassword(bookmarkId: server.id))
    }

    func testTheServerFormExplainsWhatIsWrong() {
        XCTAssertEqual(ServerForm(host: " ", username: "me").error, .emptyHost)
        XCTAssertEqual(ServerForm(host: "a b", username: "me").error, .invalidHost)
        for port in ["", "0", "65536", "abc", "-1"] { XCTAssertEqual(ServerForm(host: "a", port: port, username: "me").error, .invalidPort, port) }
        XCTAssertEqual(ServerForm(host: "a", username: " ").error, .emptyUsername)
        XCTAssertNil(ServerForm(host: "[::1]", port: " 64738 ", username: "me").error)
    }

    func testAnExportedListNeverContainsPasswordsAndCanBeReadBack() throws {
        var server = ServerBookmark(name: "One", host: "one.example", port: 5000, username: "me", password: "top-secret")
        server.isFavorite = true
        let data = try ServerListFile.data(for: [server])
        XCTAssertFalse(String(decoding: data, as: UTF8.self).contains("top-secret"))
        let (read, skipped) = try ServerListFile.read(data, fallbackUsername: "x")
        XCTAssertEqual(skipped, 0)
        XCTAssertEqual(read.map(\.host), ["one.example"])
        XCTAssertEqual(read[0].port, 5000)
        XCTAssertTrue(read[0].isFavorite)

        let servers = BookmarkStore(defaults: defaults())
        XCTAssertEqual(try servers.importServers(read), 1)
        XCTAssertEqual(try servers.importServers(read), 0, "importing twice adds nothing")
    }

    func testAServerListWithBadEntriesKeepsTheGoodOnes() throws {
        let text = #"{"version":1,"servers":[{"host":"good.example"},{"host":"bad host"},{"host":"x","port":70000}]}"#
        let (servers, skipped) = try ServerListFile.read(Data(text.utf8), fallbackUsername: "me")
        XCTAssertEqual(servers.map(\.username), ["me"])
        XCTAssertEqual(servers.map(\.port), [64738])
        XCTAssertEqual(skipped, 2)
        XCTAssertThrowsError(try ServerListFile.read(Data("[]".utf8), fallbackUsername: "me"))
        XCTAssertThrowsError(try ServerListFile.read(Data(#"{"version":2,"servers":[]}"#.utf8), fallbackUsername: "me")) { XCTAssertEqual($0 as? ServerListFile.ReadError, .newerVersion) }
    }

    func testCopiedLinksLeadBackToTheChannel() throws {
        store.activeBookmark = ServerBookmark(name: "One", host: "one.example", port: 5000, username: "me", password: "pw")
        store.channels = [.test(0, "Root"), .test(1, "Games & Fun"), .test(2, "A/B?", parent: 1)]
        let link = try XCTUnwrap(store.link(toChannel: 2)).absoluteString
        XCTAssertFalse(link.contains("pw"))
        XCTAssertFalse(link.contains("me@"))
        let parsed = try XCTUnwrap(MumbleURLParser.parse(string: link))
        XCTAssertEqual(parsed.host, "one.example")
        XCTAssertEqual(parsed.port, 5000)
        XCTAssertEqual(parsed.channelPath, ["Games & Fun", "A/B?"])
    }

    // MARK: Identity

    func testALockedKeychainNeverReplacesTheIdentity() async throws {
        let first = generateClientIdentity(commonName: "first")
        XCTAssertTrue(KeychainHelper.saveClientIdentity(first))
        secrets.isLocked = true
        let identities = IdentityStore(repository: CredentialRepository(), defaults: defaults())
        await identities.load()
        XCTAssertNotNil(identities.errorMessage)
        XCTAssertNil(identities.identity)
        secrets.isLocked = false
        await identities.load()
        XCTAssertEqual(identities.identity?.certPem, first.certPem, "the same identity after unlocking")
    }

    func testAnIdentityThatCannotBeSavedIsNotUsed() async throws {
        let identities = IdentityStore(repository: CredentialRepository(), defaults: defaults())
        await identities.load()
        let before = try XCTUnwrap(identities.identity)
        secrets.isLocked = true
        do { try await identities.replace(with: generateClientIdentity(commonName: "new")); XCTFail("must fail") } catch {}
        XCTAssertEqual(identities.identity?.certPem, before.certPem)
    }

    func testTheBackupReminderBelongsToOneCertificate() async throws {
        let identities = IdentityStore(repository: CredentialRepository(), defaults: defaults())
        await identities.load()
        XCTAssertFalse(identities.isBackedUp)
        identities.markBackedUp()
        XCTAssertTrue(identities.isBackedUp)
        try await identities.replace(with: generateClientIdentity(commonName: "new"))
        XCTAssertFalse(identities.isBackedUp)
    }

    // MARK: Failures

    func testARejectionSaysWhatToChange() {
        XCTAssertEqual(ConnectionFailure(.rejected, detail: "", rejectType: 3).remedy, .userPassword)
        XCTAssertEqual(ConnectionFailure(.rejected, detail: "", rejectType: 4).remedy, .serverPassword)
        XCTAssertEqual(ConnectionFailure(.rejected, detail: "", rejectType: 5).remedy, .otherName)
        XCTAssertNil(ConnectionFailure(.unreachable, detail: "", rejectType: 3).remedy)
    }
}
