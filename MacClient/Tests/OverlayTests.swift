import SwiftUI
import XCTest
@testable import Swimble

@MainActor
final class OverlayTests: XCTestCase {
    func testCornersStayInsideTheDisplay() throws {
        let area = CGRect(x: -1920, y: 100, width: 1920, height: 1000), size = CGSize(width: 340, height: 270)
        for preset in OverlayPositionPreset.allCases where preset != .custom {
            let origin = try XCTUnwrap(FloatingOverlayManager.origin(for: preset, size: size, in: area))
            XCTAssertTrue(area.contains(CGRect(origin: origin, size: size)), "\(preset)")
        }
        XCTAssertNil(FloatingOverlayManager.origin(for: .custom, size: size, in: area))
    }

    func testStateIsSaidInWords() {
        func member(talking: Bool, muted: Bool, deafened: Bool) -> OverlayMember {
            OverlayMember(id: 1, name: "A", isMe: false, isTalking: talking, talkingState: .talking, isMuted: muted, isDeafened: deafened, isPrioritySpeaker: false)
        }
        XCTAssertEqual(member(talking: false, muted: false, deafened: false).stateText, "")
        XCTAssertEqual(member(talking: false, muted: true, deafened: true).stateText, "Muted and Deafened")
        XCTAssertEqual(member(talking: true, muted: false, deafened: false).stateText, "Talking")
    }

    /// Every size the overlay takes must be a real one, or its window would vanish.
    func testTheContentAsksForAUsableSize() {
        let size = NSHostingView(rootView: FloatingOverlayRoot()).fittingSize
        XCTAssertGreaterThanOrEqual(size.width, 240)
        XCTAssertGreaterThanOrEqual(size.height, 40)
    }
}
