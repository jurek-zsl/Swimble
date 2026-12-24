import XCTest
@testable import SwimbleMobile

/// Flattening the shared channel tree into list rows.
final class ChannelTreeRowsTests: XCTestCase {
    private func channel(_ id: UInt32, _ name: String, parent: UInt32?) -> ChannelInfo {
        ChannelInfo(id: id, parentId: parent, name: name, descriptionHash: nil, position: 0, isTemporary: false,
                    isEnterRestricted: false, canEnter: true, permissions: nil, links: [], maxUsers: 0)
    }

    private func user(_ session: UInt32, _ name: String, in channel: UInt32) -> UserInfo {
        UserInfo(sessionId: session, channelId: channel, name: name, isMuted: false, isSuppressed: false,
                 isDeafened: false, isSelfMuted: false, isSelfDeafened: false, isPrioritySpeaker: false,
                 isRecording: false, commentHash: nil, userId: nil, isTalking: false, talkingState: .passive,
                 certHash: nil, textureHash: nil, listeningChannels: [], listeningVolumes: [])
    }

    private var tree: [ChannelTreeNode] {
        ChannelTreeNode.buildTree(
            channels: [channel(0, "Root", parent: nil), channel(1, "General", parent: 0), channel(2, "AFK", parent: 0)],
            users: [user(10, "alice", in: 1), user(11, "bob", in: 1), user(12, "carol", in: 2), user(13, "dave", in: 0)])
    }

    func testUsersComeBeforeSubchannelsWithDepth() {
        let rows = ChannelTreeRow.flatten(tree, collapsed: [])
        // Siblings sort by position, then name: AFK before General.
        XCTAssertEqual(rows.map(\.id), ["c0", "u13", "c2", "u12", "c1", "u10", "u11"])
        XCTAssertEqual(rows.map(\.depth), [0, 1, 1, 2, 1, 2, 2])
    }

    func testCollapsedChannelHidesItsContentButKeepsTheCount() {
        let rows = ChannelTreeRow.flatten(tree, collapsed: [1])
        XCTAssertEqual(rows.map(\.id), ["c0", "u13", "c2", "u12", "c1"])
        guard rows.count > 4, case .channel(let node, let isExpanded) = rows[4].kind else { return XCTFail("expected a channel row") }
        XCTAssertFalse(isExpanded)
        XCTAssertEqual(node.totalUserCount, 2)
    }
}
