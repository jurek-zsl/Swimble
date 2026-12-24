import XCTest
@testable import Swimble

final class LocalizationTests: XCTestCase {
    func testOneIsNotPlural() {
        let english = Locale(identifier: "en")
        XCTAssertEqual(String(localized: "\(1) people online", locale: english), "1 person online")
        XCTAssertEqual(String(localized: "\(2) people online", locale: english), "2 people online")
        XCTAssertEqual(String(localized: "\(1) servers added. \(2) entries couldn't be used.", locale: english), "1 server added. 2 entries couldn't be used.")
        XCTAssertEqual(String(localized: "Muted and moved to \("AFK") after \(1) minutes without activity.", locale: english), "Muted and moved to AFK after 1 minute without activity.")
    }
}
