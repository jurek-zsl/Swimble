import XCTest
@testable import Swimble

/// What the store offers and does, without a server.
final class StoreRulesTests: StoreTestCase {
    private func connect(rootPermissions: UInt32 = 0, lobbyPermissions: UInt32 = 0) {
        store.connectionStatus = .connected
        store.mySessionId = 1
        store.channels = [.test(0, "Root", permissions: rootPermissions), .test(1, "Lobby", permissions: lobbyPermissions), .test(2, "Locked", canEnter: false)]
        store.users = [.test(1, "me", in: 1), .test(2, "other", in: 1, cert: "aa"), .test(3, "SuperUser", in: 1, userId: 0)]
    }

    private func user(_ id: UInt32) -> UserInfo { store.users.first { $0.sessionId == id }! }

    // MARK: Closing the window

    func testClosingAConnectedWindowAsksWhenTheSettingIsOn() {
        let settings = SettingsState.shared, before = settings.displayQuitConfirmation
        defer { settings.displayQuitConfirmation = before }
        settings.displayQuitConfirmation = true
        XCTAssertFalse(SessionWindows.asksBeforeClosing(store), "there is no connection to lose")
        connect()
        XCTAssertTrue(SessionWindows.asksBeforeClosing(store))
        settings.displayQuitConfirmation = false
        XCTAssertFalse(SessionWindows.asksBeforeClosing(store))
    }

    /// The app's own window. Runs only with `TEST_RUNNER_SWIMBLE_TEST_WINDOWS=1`.
    func testTheCloseButtonAsksInTheRealWindow() async throws {
        guard AppDefaults.showsWindowsInTests else { throw XCTSkip("The app shows no windows") }
        await waitUntil("the app's window is open") { !SessionWindows.openStores.isEmpty }
        let shown = try XCTUnwrap(SessionWindows.openStores.first), window = try XCTUnwrap(SessionWindows.window(of: shown))
        let settings = SettingsState.shared, before = settings.displayQuitConfirmation
        defer { settings.displayQuitConfirmation = before }
        settings.displayQuitConfirmation = true
        shown.activeModal = nil
        await waitUntil("no dialog is open") { window.attachedSheet == nil }
        shown.connectionStatus = .connected
        try await Task.sleep(for: .milliseconds(300))

        window.performClose(nil)
        await waitUntil("the question is shown") { window.attachedSheet != nil }
        XCTAssertTrue(window.isVisible)
        XCTAssertFalse(shown.isShutDown, "still connected while asking")

        window.endSheet(try XCTUnwrap(window.attachedSheet), returnCode: .alertSecondButtonReturn)
        await waitUntil("the question is gone") { window.attachedSheet == nil }
        XCTAssertTrue(window.isVisible)
        XCTAssertFalse(shown.isShutDown, "Cancel keeps the connection")
        shown.connectionStatus = .disconnected
    }

    // MARK: Who talks

    func testTalkingLeavesTheUserListAlone() async {
        connect()
        let list = expectation(description: "the list of users was redrawn"); list.isInverted = true
        withObservationTracking { _ = store.users; _ = store.channelTree } onChange: { list.fulfill() }
        let two = store.talking.person(2)
        store.onUserTalkingChanged(sessionId: 2, isTalking: true, talkingState: .whisper)
        await waitUntil("user 2 talks") { two.state == .whisper }
        XCTAssertEqual(store.talking.sessions, [2])
        await fulfillment(of: [list], timeout: 0.1)
        XCTAssertFalse(store.talking.person(1).isTalking)
    }

    func testNobodyKeepsTalkingAfterLeaving() async {
        connect()
        let two = store.talking.person(2)
        store.onUserTalkingChanged(sessionId: 2, isTalking: true, talkingState: .talking)
        await waitUntil("user 2 talks") { two.isTalking }
        store.onUsersUpdated(users: [.test(1, "me", in: 1)])
        await waitUntil("user 2 is gone") { store.users.count == 1 }
        XCTAssertFalse(two.isTalking)
        XCTAssertTrue(store.talking.sessions.isEmpty)
        store.onUserTalkingChanged(sessionId: 2, isTalking: true, talkingState: .talking)
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(store.talking.sessions.isEmpty, "late news about someone who left")
    }

    // MARK: Permissions

    func testNothingIsAllowedWithoutAConnectionOrBeforePermissionsArrive() {
        connect(rootPermissions: .max, lobbyPermissions: .max)
        store.connectionStatus = .disconnected
        for action in UserAction.allCases { XCTAssertFalse(store.may(action, user(2)), "\(action)") }
        store.connectionStatus = .connected
        store.channels = [.test(0, "Root"), .test(1, "Lobby")]
        XCTAssertFalse(store.may(.kick, user(2)))
        XCTAssertFalse(store.may(.speak, in: 1))
    }

    func testAdminActionsFollowTheServersPermissions() {
        connect(rootPermissions: ChannelPermission.kick.rawValue)
        XCTAssertTrue(store.may(.kick, user(2)))
        XCTAssertFalse(store.may(.ban, user(2)))
        XCTAssertFalse(store.may(.kick, user(1)), "nobody kicks themself")
        XCTAssertFalse(store.may(.kick, user(3)), "SuperUser can't be kicked")
        connect(rootPermissions: ChannelPermission.ban.rawValue)
        XCTAssertTrue(store.may(.kick, user(2)), "Ban includes Kick on the server")
        XCTAssertTrue(store.may(.ban, user(2)))
    }

    func testMuteAndMoveUseTheUsersChannel() {
        connect(rootPermissions: ChannelPermission.muteDeafen.rawValue | ChannelPermission.move.rawValue)
        XCTAssertFalse(store.may(.muteOrDeafen, user(2)))
        XCTAssertFalse(store.may(.move, user(2)))
        connect(lobbyPermissions: ChannelPermission.muteDeafen.rawValue | ChannelPermission.move.rawValue)
        XCTAssertTrue(store.may(.muteOrDeafen, user(2)))
        XCTAssertTrue(store.mayMove(user(2), to: store.channels[0]))
        XCTAssertFalse(store.mayMove(user(2), to: store.channels[1]), "already there")
    }

    func testOnlyUnregisteredUsersWithACertificateCanBeRegistered() {
        connect(rootPermissions: ChannelPermission.register.rawValue)
        XCTAssertTrue(store.may(.register, user(2)))
        XCTAssertFalse(store.may(.register, user(3)), "already registered")
        XCTAssertFalse(store.may(.register, user(1)), "no certificate")
    }

    func testSelfMayNotJoinALockedChannel() {
        connect()
        XCTAssertTrue(store.mayMove(user(1), to: store.channels[0]))
        XCTAssertFalse(store.mayMove(user(1), to: store.channels[2]))
    }

    func testADropFromAnotherWindowOrAnOlderConnectionIsRefused() {
        connect(rootPermissions: .max, lobbyPermissions: .max)
        let other = MumbleStore()
        defer { other.shutdown() }
        XCTAssertFalse(store.drop(DraggedUser(window: other.instanceID, connection: store.connectionEpoch.value, sessionId: 2), into: store.channels[0]))
        let old = store.dragItem(for: user(2))
        store.connectionEpoch.bump()
        XCTAssertFalse(store.drop(old, into: store.channels[0]), "session numbers belong to one connection")
    }

    // MARK: Push-to-talk inputs

    func testReleasingOneKeyKeepsAnotherOneOpen() {
        var held = TransmissionArbiter()
        held.hold(.pushToTalk)
        held.hold(.whisperKey, target: 1)
        XCTAssertEqual(held.target, 1)
        held.release(.whisperKey)
        XCTAssertTrue(held.isActive)
        XCTAssertNil(held.target, "back to the channel")
        held.hold(.pushToTalk) // key repeat
        held.release(.pushToTalk)
        XCTAssertFalse(held.isActive)
    }

    func testTheLastWhisperPressedDecidesTheTarget() {
        var held = TransmissionArbiter()
        held.hold(.preset(0), target: 5)
        held.hold(.whisperKey, target: 1)
        held.hold(.pushToTalk)
        XCTAssertEqual(held.target, 1)
        held.release(.whisperKey)
        XCTAssertEqual(held.target, 5)
    }

    // MARK: Operations

    private func result(_ id: UInt64, _ status: OperationStatus) -> OperationResult { OperationResult(id: id, status: status, denial: nil) }

    /// Returns once somebody waits for the operation. Everything here runs on the
    /// main actor, so nothing gets in between setting `isWaiting` and the wait.
    private func waiter(for id: UInt64, in operations: OperationTracker) async -> Task<OperationOutcome, Never> {
        var isWaiting = false
        let outcome = Task { @MainActor in
            isWaiting = true
            return await operations.outcome(of: id)
        }
        while !isWaiting { await Task.yield() }
        return outcome
    }

    func testAnOperationReportsItsOutcomeToWhoeverWaits() async {
        let operations = OperationTracker()
        operations.started(7, label: "test")
        let outcome = await waiter(for: 7, in: operations)
        XCTAssertNil(operations.finished(result(7, .denied)), "the dialog shows it")
        let value = await outcome.value
        XCTAssertFalse(value.succeeded)
        XCTAssertNotNil(value.problem)
    }

    func testATimeoutNobodyWaitsForIsLoggedOnce() {
        let operations = OperationTracker()
        operations.started(7, label: "move a user")
        XCTAssertTrue(operations.finished(result(7, .timedOut))?.contains("move a user") == true)
        XCTAssertNil(operations.finished(result(7, .timedOut)))
    }

    func testDisconnectingAnswersEveryoneWhoWaits() async {
        let operations = OperationTracker()
        operations.started(7, label: "test")
        let outcome = await waiter(for: 7, in: operations)
        operations.closeAll()
        let value = await outcome.value
        XCTAssertEqual(value, .connectionClosed)
    }

    func testNothingSentIsAFailure() async {
        let value = await OperationTracker().outcome(of: 0)
        XCTAssertNotNil(value.problem)
    }

    // MARK: Local settings

    func testLocalSettingsFollowTheCertificateNotTheSessionNumber() {
        let settings = LocalUserSettings(defaults: AppDefaults.standard)
        settings["cert-a"] = LocalUserSetting(volume: 0.5, isMuted: false)
        XCTAssertEqual(LocalUserSettings(defaults: AppDefaults.standard)["cert-a"].volume, 0.5, "kept across launches")
        settings["cert-a"] = LocalUserSetting()
        XCTAssertTrue(LocalUserSettings(defaults: AppDefaults.standard).byCertificate["cert-a"] == nil)

        store.users = [.test(9, "guest")]
        store.setUserLocallyMuted(sessionId: 9, muted: true)
        XCTAssertEqual(store.getUserVolume(sessionId: 9), 0)
        store.disconnect()
        store.users = [.test(9, "someone else")]
        XCTAssertFalse(store.isUserLocallyMuted(sessionId: 9), "a session number is reused for the next person")
    }

    func testMutingKeepsTheChosenVolume() {
        store.users = [.test(4, "a", cert: "volume-test")]
        store.setUserVolume(sessionId: 4, volume: 0.3)
        store.setUserLocallyMuted(sessionId: 4, muted: true)
        store.setUserLocallyMuted(sessionId: 4, muted: false)
        XCTAssertEqual(store.getUserVolume(sessionId: 4), 0.3)
    }

    // MARK: AFK channel

    func testTheAFKChannelIsFoundByPathOrUniqueName() {
        store.channels = [.test(0, "Root"), .test(1, "Lobby"), .test(2, "AFK", parent: 1), .test(3, "Games"), .test(4, "Away", parent: 3), .test(5, "Away", parent: 1)]
        XCTAssertEqual(store.afkChannel(named: "Lobby/AFK")?.id, 2)
        XCTAssertEqual(store.afkChannel(named: "afk")?.id, 2)
        XCTAssertNil(store.afkChannel(named: "Away"), "two channels have this name")
        XCTAssertEqual(store.afkChannel(named: "Games/Away")?.id, 4)
        XCTAssertNil(store.afkChannel(named: ""))
        XCTAssertNil(store.afkChannel(named: "Root"), "never the root")
    }
}

final class ChannelTests: XCTestCase {
    func testAPathNeverFallsBackToAChannelElsewhere() {
        let channels: [ChannelInfo] = [.test(0, "Root"), .test(1, "A"), .test(2, "Room", parent: 1), .test(3, "B"), .test(4, "room", parent: 3), .test(5, "ROOM", parent: 3)]
        XCTAssertEqual(ChannelPath.resolve(["A", "room"], in: channels), .found(channels[2]))
        XCTAssertEqual(ChannelPath.resolve(["Root", "A"], in: channels), .found(channels[1]))
        XCTAssertEqual(ChannelPath.resolve(["Room"], in: channels), .missing("Room"))
        XCTAssertEqual(ChannelPath.resolve(["B", "Room"], in: channels), .ambiguous("Room"))
        XCTAssertEqual(ChannelPath.resolve(["B", "room"], in: channels), .found(channels[4]), "an exact name wins")
        XCTAssertEqual(ChannelPath.components(of: 2, in: channels), ["A", "Room"])
    }

    func testPathOfAChannelInALoopEnds() {
        let channels: [ChannelInfo] = [.test(0, "Root"), .test(1, "A", parent: 2), .test(2, "B", parent: 1)]
        XCTAssertEqual(ChannelPath.components(of: 1, in: channels).count, 2)
    }

    private func ids(_ nodes: [ChannelTreeNode]) -> [UInt32] { nodes.flatMap { [$0.id] + ids($0.children) } }

    func testEveryChannelAppearsExactlyOnceWhateverTheServerSends() {
        let channels: [ChannelInfo] = [.test(0, "Root"), .test(1, "A"), .test(2, "Loop1", parent: 3), .test(3, "Loop2", parent: 2),
                                       .test(4, "Orphan", parent: 99), .test(5, "Self", parent: 5)]
        XCTAssertEqual(ids(ChannelTreeNode.buildTree(channels: channels, users: [])).sorted(), [0, 1, 2, 3, 4, 5])
    }

    func testChannelsSortByPositionThenName() {
        let channels: [ChannelInfo] = [.test(0, "Root"), .test(1, "b"), .test(2, "a"), .test(3, "z", position: -1), .test(4, "Room 10"), .test(5, "Room 2")]
        let tree = ChannelTreeNode.buildTree(channels: channels, users: [])
        XCTAssertEqual(tree[0].children.map(\.id), [3, 2, 1, 5, 4])
    }

    func testHidingEmptyChannelsKeepsTheWayToPeople() {
        let channels: [ChannelInfo] = [.test(0, "Root"), .test(1, "Empty"), .test(2, "Parent"), .test(3, "Busy", parent: 2)]
        let tree = ChannelTreeNode.buildTree(channels: channels, users: [.test(1, in: 3)], filterHidesEmpty: true)
        XCTAssertEqual(ids(tree), [0, 2, 3])
        XCTAssertEqual(tree[0].totalUserCount, 1)
    }

    func testFilterRulesPinAndHideChannelsOnlyWhileFiltering() {
        let channels: [ChannelInfo] = [.test(0, "Root"), .test(1, "Pinned"), .test(2, "Busy"), .test(3, "Below", parent: 2), .test(4, "Empty")]
        let users: [UserInfo] = [.test(1, in: 2), .test(2, in: 3)]
        func shown(filtering: Bool, own: UInt32? = nil) -> [UInt32] {
            ids(ChannelTreeNode.buildTree(channels: channels, users: users, filterHidesEmpty: filtering, rules: [1: .pinned, 2: .hidden], ownChannel: own)).sorted()
        }
        XCTAssertEqual(shown(filtering: false), [0, 1, 2, 3, 4])
        XCTAssertEqual(shown(filtering: true), [0, 1])
        XCTAssertEqual(shown(filtering: true, own: 3), [0, 1, 2, 3], "never the way to the user's own channel")
    }

    func testAThousandChannelsAndUsersAreQuick() {
        let channels: [ChannelInfo] = [.test(0, "Root")] + (1...1000).map { .test($0, "Channel \($0)", parent: $0 / 4) }
        let users = (1...1000).map { UserInfo.test($0, "User \($0)", in: $0) }
        let start = ContinuousClock.now
        XCTAssertEqual(ChannelTreeNode.buildTree(channels: channels, users: users)[0].totalUserCount, 1000)
        XCTAssertLessThan(ContinuousClock.now - start, .milliseconds(500))
    }
}
