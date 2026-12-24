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

    func testEveryLanguageIsInTheAppWithItsPluralForms() throws {
        let fivePeople = [
            "de": "5 Personen online", "es": "5 personas en línea", "fr": "5 personnes en ligne",
            "pl": "5 osób online", "uk": "5 людей у мережі",
        ]
        for (language, expected) in fivePeople {
            XCTAssertEqual(String(localized: "\(5) people online", bundle: try bundle(for: language), locale: Locale(identifier: language)), expected)
        }
        XCTAssertEqual(String(localized: "\(3) people online", bundle: try bundle(for: "pl"), locale: Locale(identifier: "pl")), "3 osoby online")
    }

    /// A translation that drops or swaps a placeholder shows garbage or crashes when it is filled in.
    func testTranslationsKeepThePlaceholders() throws {
        for language in ["de", "es", "fr", "pl", "uk"] {
            let file = try XCTUnwrap(bundle(for: language).url(forResource: "Localizable", withExtension: "strings"))
            let texts = try XCTUnwrap(NSDictionary(contentsOf: file) as? [String: String])
            XCTAssertGreaterThan(texts.count, 1000, language)
            for (key, text) in texts {
                XCTAssertEqual(placeholders(in: text), placeholders(in: key), "\(language): \(key)")
            }
        }
    }

    private func bundle(for language: String) throws -> Bundle {
        try XCTUnwrap(Bundle.main.path(forResource: language, ofType: "lproj").flatMap(Bundle.init(path:)), language)
    }

    /// Each placeholder with the number of the argument it shows: "1@", "2lld".
    private func placeholders(in text: String) -> [String] {
        var next = 0
        return text.replacing("%%", with: "").matches(of: /%(?:(\d+)\$)?(@|lld|d|u)/).map { match in
            next += 1
            return (match.1.map(String.init) ?? String(next)) + match.2
        }.sorted()
    }
}
