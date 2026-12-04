import XCTest
@testable import SwimbleMobile

/// Space-to-talk needs the connected screen to hold keyboard focus. Taking it
/// back after a sheet, alert or text field must keep trying until it sticks.
@MainActor
final class KeyboardFocusRestorerTests: XCTestCase {
    /// A focus state that takes hold on a given request.
    @MainActor
    final class FakeFocus {
        var focused = false
        var editing = false
        var requests = 0
        /// The request that succeeds; nil never succeeds.
        var succeedsOnRequest: Int? = 1
        /// Starts editing a text field when this request is made.
        var startsEditingOnRequest: Int?

        var hooks: KeyboardFocusRestorer.Hooks {
            KeyboardFocusRestorer.Hooks(
                isFocused: { self.focused },
                isTextEntryFocused: { self.editing },
                requestFocus: {
                    self.requests += 1
                    if let n = self.succeedsOnRequest, self.requests >= n { self.focused = true }
                    if self.requests == self.startsEditingOnRequest { self.editing = true }
                })
        }
    }

    private func quickRestorer(attempts: Int = 6) -> KeyboardFocusRestorer {
        KeyboardFocusRestorer(delays: Array(repeating: .milliseconds(100), count: attempts),
                              sleep: { _ in await Task.yield() })
    }

    func testSucceedsOnFirstTry() async {
        let focus = FakeFocus()
        let restorer = quickRestorer()
        await restorer.restore(focus.hooks).value
        XCTAssertTrue(focus.focused)
        XCTAssertEqual(focus.requests, 1)
        XCTAssertFalse(restorer.isRunning)
    }

    func testKeepsTryingUntilFocusSticks() async {
        let focus = FakeFocus()
        focus.succeedsOnRequest = 3
        let restorer = quickRestorer()
        await restorer.restore(focus.hooks).value
        XCTAssertTrue(focus.focused)
        XCTAssertEqual(focus.requests, 3)
    }

    func testStopsWhenATextFieldStartsEditing() async {
        let focus = FakeFocus()
        focus.succeedsOnRequest = nil
        focus.startsEditingOnRequest = 2
        let restorer = quickRestorer()
        await restorer.restore(focus.hooks).value
        XCTAssertEqual(focus.requests, 2, "no request after a field took over")
        XCTAssertFalse(focus.focused)
    }

    func testNeverTakesFocusFromAnEditingField() async {
        let focus = FakeFocus()
        focus.editing = true
        let restorer = quickRestorer()
        await restorer.restore(focus.hooks).value
        XCTAssertEqual(focus.requests, 0)
    }

    func testDoesNothingWhenAlreadyFocused() async {
        let focus = FakeFocus()
        focus.focused = true
        let restorer = quickRestorer()
        await restorer.restore(focus.hooks).value
        XCTAssertEqual(focus.requests, 0)
    }

    func testGivesUpAfterTheLastAttempt() async {
        let focus = FakeFocus()
        focus.succeedsOnRequest = nil
        let restorer = quickRestorer(attempts: 4)
        await restorer.restore(focus.hooks).value
        XCTAssertEqual(focus.requests, 4)
        XCTAssertFalse(restorer.isRunning)
    }

    func testCancelStopsTheLoop() async {
        let focus = FakeFocus()
        // A real, long wait: only cancellation can end it early.
        let restorer = KeyboardFocusRestorer(delays: [.seconds(30), .seconds(30)],
                                             sleep: { try await Task.sleep(for: $0) })
        let task = restorer.restore(focus.hooks)
        XCTAssertTrue(restorer.isRunning)
        restorer.cancel()
        XCTAssertFalse(restorer.isRunning)
        await task.value
        XCTAssertEqual(focus.requests, 0)
    }

    func testASecondRequestJoinsTheRunningLoop() async {
        let focus = FakeFocus()
        focus.succeedsOnRequest = nil
        let restorer = quickRestorer(attempts: 3)
        let first = restorer.restore(focus.hooks)
        let second = restorer.restore(focus.hooks)
        await first.value
        await second.value
        XCTAssertEqual(focus.requests, 3, "one loop, not two")
    }

    func testRunsAgainAfterAFinishedLoop() async {
        let focus = FakeFocus()
        let restorer = quickRestorer()
        await restorer.restore(focus.hooks).value
        focus.focused = false
        await restorer.restore(focus.hooks).value
        XCTAssertEqual(focus.requests, 2)
        XCTAssertTrue(focus.focused)
    }

    func testANewLoopAfterCancelIsNotClearedByTheOldOne() async {
        let focus = FakeFocus()
        focus.succeedsOnRequest = nil
        let slow = KeyboardFocusRestorer(delays: [.seconds(30)], sleep: { try await Task.sleep(for: $0) })
        let old = slow.restore(focus.hooks)
        slow.cancel()
        let new = slow.restore(focus.hooks)
        await old.value
        XCTAssertTrue(slow.isRunning, "the old loop ending must not mark the new one finished")
        slow.cancel()
        await new.value
    }
}
