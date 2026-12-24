import XCTest
@testable import Swimble

/// What the directories list is written by strangers.
final class PublicServersTests: XCTestCase {
    func testOneBadEntryDoesntLoseTheList() throws {
        let json = """
        {"ok": true, "results": [
          {"name": "  Good\\n server ", "host": "a.test", "port": 1234, "users": 3, "max": 10, "country_code": "de", "continent_code": "EU", "url": "a.test/home"},
          {"name": "Port", "host": "b.test", "port": 70000}, {"name": "Minus", "host": "b.test", "port": -1}, {"name": "Text", "host": "b.test", "port": "x"},
          {"name": "No address"}, 7, null, {"host": "A.test", "port": 1234}, {"ip": "10.0.0.1", "host": ""}
        ]}
        """
        let servers = try XCTUnwrap(DirectoryParser.mumist(Data(json.utf8)))
        XCTAssertEqual(servers.map(\.displayAddress), ["a.test:1234", "10.0.0.1"])
        XCTAssertEqual(servers[0].name, "Good server")
        XCTAssertEqual(servers[0].continent, .europe)
        XCTAssertEqual(servers[0].flagEmoji, "🇩🇪")
        XCTAssertEqual(servers[0].website?.absoluteString, "https://a.test/home")
        XCTAssertEqual(servers[1].name, "10.0.0.1")
        XCTAssertNil(servers[1].users, "unknown is not nobody")
    }

    func testAnswersThatArentAListAreRefused() {
        for text in ["", "<html>", "{}", "{\"ok\":false,\"results\":[]}", "[]"] { XCTAssertNil(DirectoryParser.mumist(Data(text.utf8)), text) }
        XCTAssertEqual(DirectoryParser.history(Data("{\"history\":[{\"timestamp\":1000,\"users\":2},{\"users\":1}]}".utf8)).map(\.users), [2])
        XCTAssertEqual(DirectoryParser.history(Data("nonsense".utf8)), [])
    }

    func testTheOfficialListHasNoNumbers() {
        let xml = "<servers><server name=\"One\" ip=\"one.test\" port=\"64738\" country=\"France\" country_code=\"fr\" continent_code=\"eu\" url=\"http://one.test\"/><server name=\"Two\" ip=\"two.test\" port=\"abc\"/></servers>"
        let servers = DirectoryParser.official(Data(xml.utf8))
        XCTAssertEqual(servers.map(\.name), ["One"])
        XCTAssertNil(servers[0].users)
        XCTAssertEqual(servers[0].location, "France")
    }

    func testAWebsiteIsAlwaysAWebPage() {
        for text in ["file:///etc/passwd", "javascript://x", "x-apple.systempreferences://", "ssh://host", "", "https://"] {
            XCTAssertNil(MumistServer.webAddress(text), text)
        }
        XCTAssertEqual(MumistServer.webAddress("www.example.org")?.scheme, "https")
    }
}
