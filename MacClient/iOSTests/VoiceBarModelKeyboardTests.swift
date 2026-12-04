import XCTest
@testable import SwimbleMobile

/// Hardware-keyboard Space to talk, and the ways a Space hold must end.
extension VoiceBarModelTests {
    func testSpaceKeyTalksUnlessTextEntryIsFocused() {
        let (model, _) = makeModel()

        XCTAssertTrue(model.spaceKey(isDown: true))
        XCTAssertTrue(engine.isPTTActive)
        XCTAssertTrue(model.spaceKey(isDown: false))
        XCTAssertFalse(engine.isPTTActive)

        model.isTextEntryFocused = true
        XCTAssertFalse(model.spaceKey(isDown: true), "space belongs to the text field")
        XCTAssertFalse(engine.isPTTActive)

        model.isTextEntryFocused = false
        settings.transmitMode = .voiceActivity
        XCTAssertFalse(model.spaceKey(isDown: true))
        XCTAssertFalse(engine.isPTTActive)
    }

    func testSpaceReleasedAfterTextFieldTakesFocusStopsTalking() {
        let (model, _) = makeModel()
        XCTAssertTrue(model.spaceKey(isDown: true))
        XCTAssertTrue(engine.isPTTActive)

        // Focusing the chat field mid-hold ends the hold at once…
        model.isTextEntryFocused = true
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)

        // …and the key-up that follows is still consumed, not typed.
        XCTAssertTrue(model.spaceKey(isDown: false))
        XCTAssertEqual(engine.pttCalls.last, false)
        XCTAssertFalse(model.isPTTActive)
    }

    func testSpaceKeyUpIsHandledEvenWhileTextEntryIsFocused() {
        let (model, _) = makeModel()
        XCTAssertTrue(model.spaceKey(isDown: true))
        // The flag is set without the model noticing a change of focus first
        // (for example set by a view before the key-up arrives).
        model.isTextEntryFocused = true
        model.isTextEntryFocused = true
        XCTAssertTrue(model.spaceKey(isDown: false))
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testLosingKeyboardFocusWhileSpaceIsHeldStopsTalking() {
        let (model, _) = makeModel()
        XCTAssertTrue(model.spaceKey(isDown: true))
        XCTAssertTrue(engine.isPTTActive)

        // A sheet or alert takes focus; the key-up never reaches the handler.
        model.keyboardFocusLost()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)

        // A late key-up after that changes nothing.
        _ = model.spaceKey(isDown: false)
        XCTAssertFalse(engine.isPTTActive)
    }

    func testSpaceReleaseDoesNotEndAnOnScreenHold() {
        let (model, _) = makeModel()
        model.pttPressed()
        XCTAssertTrue(model.spaceKey(isDown: true))
        XCTAssertTrue(model.spaceKey(isDown: false))
        XCTAssertTrue(engine.isPTTActive, "the finger is still on the talk button")
        XCTAssertTrue(model.isPTTActive)

        model.pttReleased()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testOnScreenReleaseDoesNotEndASpaceHold() {
        let (model, _) = makeModel()
        XCTAssertTrue(model.spaceKey(isDown: true))
        model.pttPressed()
        model.pttReleased()
        XCTAssertTrue(engine.isPTTActive, "Space is still held")
        XCTAssertTrue(model.isPTTActive)

        model.keyboardFocusLost()
        XCTAssertFalse(engine.isPTTActive)
        XCTAssertFalse(model.isPTTActive)
    }

    func testKeyUpWithoutAHandledPressIsIgnored() {
        let (model, _) = makeModel()
        model.isTextEntryFocused = true
        XCTAssertFalse(model.spaceKey(isDown: true))
        model.isTextEntryFocused = false
        XCTAssertFalse(model.spaceKey(isDown: false), "the press went to the text field")
        XCTAssertFalse(engine.isPTTActive)
    }
}
