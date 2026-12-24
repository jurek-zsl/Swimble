import ImageIO
import UniformTypeIdentifiers
import XCTest
@testable import Swimble

/// Answers requests from memory; nothing leaves the Mac.
private final class FakeWeb: URLProtocol, @unchecked Sendable {
    enum Answer { case file(Data, type: String, length: Int?), redirect(String), never }
    nonisolated(unsafe) static var answers: [String: Answer] = [:]
    nonisolated(unsafe) static var requested: [String] = []

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let url = request.url!
        Self.requested.append(url.absoluteString)
        switch Self.answers[url.absoluteString] {
        case .file(let data, let type, let length):
            var headers = ["Content-Type": type]
            if let length { headers["Content-Length"] = String(length) }
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: headers)!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        case .redirect(let target):
            let response = HTTPURLResponse(url: url, statusCode: 302, httpVersion: nil, headerFields: ["Location": target])!
            client?.urlProtocol(self, wasRedirectedTo: URLRequest(url: URL(string: target)!), redirectResponse: response)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocolDidFinishLoading(self)
        case .never: break
        case nil: client?.urlProtocol(self, didFailWithError: URLError(.cannotFindHost))
        }
    }

    static func loader(_ answers: [String: Answer]) -> RemoteImageLoader {
        self.answers = answers
        requested = []
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [FakeWeb.self]
        return RemoteImageLoader(configuration: configuration)
    }
}

/// Anyone on a server can send these.
final class UntrustedContentTests: XCTestCase {
    private func failure(_ loader: RemoteImageLoader, _ address: String, file: StaticString = #filePath, line: UInt = #line) async -> RemoteImageLoader.Failure? {
        do { _ = try await loader.data(from: URL(string: address)!); XCTFail("Loaded", file: file, line: line); return nil }
        catch { return error as? RemoteImageLoader.Failure }
    }

    // MARK: Downloads

    func testAPictureIsDownloadedOnce() async throws {
        let loader = FakeWeb.loader(["https://a.test/1.png": .file(Data([1, 2, 3]), type: "image/png", length: 3)])
        let url = URL(string: "https://a.test/1.png")!
        let first = try await loader.data(from: url)
        let second = try await loader.data(from: url)
        XCTAssertEqual(first, Data([1, 2, 3]))
        XCTAssertEqual(second, first)
        XCTAssertEqual(FakeWeb.requested.count, 1)
    }

    func testDownloadsStopAtTheLimitWhateverTheServerClaims() async {
        let big = Data(count: RemoteImageLoader.maxBytes + 1)
        let loader = FakeWeb.loader(["https://a.test/claims": .file(Data(), type: "image/png", length: big.count),
                                     "https://a.test/hides": .file(big, type: "image/png", length: nil),
                                     "https://a.test/page": .file(Data("<html>".utf8), type: "text/html", length: 6)])
        let claims = await failure(loader, "https://a.test/claims")
        let hides = await failure(loader, "https://a.test/hides")
        let page = await failure(loader, "https://a.test/page")
        XCTAssertEqual(claims, .tooLarge)
        XCTAssertEqual(hides, .tooLarge)
        XCTAssertEqual(page, .notAnImage)
    }

    func testRedirectsAreFewAndNeverLeaveTheWebOrDropProtection() async throws {
        var answers: [String: FakeWeb.Answer] = ["https://a.test/ok": .redirect("https://b.test/1.png"),
                                                 "https://b.test/1.png": .file(Data([7]), type: "image/png", length: 1),
                                                 "https://a.test/open": .redirect("http://b.test/1.png"),
                                                 "http://b.test/1.png": .file(Data([7]), type: "image/png", length: 1),
                                                 "https://a.test/file": .redirect("file:///etc/hosts")]
        for step in 0..<20 { answers["https://loop.test/\(step)"] = .redirect("https://loop.test/\(step + 1)") }
        let loader = FakeWeb.loader(answers)
        let followed = try await loader.data(from: URL(string: "https://a.test/ok")!)
        XCTAssertEqual(followed, Data([7]))
        for address in ["https://a.test/open", "https://a.test/file", "https://loop.test/0", "file:///etc/hosts", "ftp://a.test/x"] {
            let result = await failure(loader, address)
            XCTAssertEqual(result, .unreachable, address)
        }
        XCTAssertFalse(FakeWeb.requested.contains("http://b.test/1.png"))
        XCTAssertFalse(FakeWeb.requested.contains { $0.hasPrefix("file:") || $0.hasPrefix("ftp:") })
        XCTAssertLessThanOrEqual(FakeWeb.requested.filter { $0.hasPrefix("https://loop.test") }.count, RemoteImageLoader.maxRedirects + 1)
    }

    func testScrollingAwayCancelsTheDownload() async {
        let loader = FakeWeb.loader(["https://a.test/slow": .never])
        let task = Task { try await loader.data(from: URL(string: "https://a.test/slow")!) }
        try? await Task.sleep(for: .milliseconds(50))
        task.cancel()
        do { _ = try await task.value; XCTFail("Loaded") } catch { XCTAssertTrue(error is CancellationError, "\(error)") }
    }

    // MARK: Pictures

    private func png(width: Int, height: Int) -> Data {
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue)!
        let data = NSMutableData()
        let destination = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(destination, context.makeImage()!, nil)
        CGImageDestinationFinalize(destination)
        return data as Data
    }

    func testHugePicturesAreRefusedBeforeDecoding() {
        guard case .tooLarge(let width, _) = ChatImageDecoding.decode(png(width: ChatImageDecoding.maxSourceSide + 1, height: 2)) else { return XCTFail() }
        XCTAssertEqual(width, ChatImageDecoding.maxSourceSide + 1)
        guard case .tooLarge = ChatImageDecoding.decode(png(width: 4000, height: 3001)) else { return XCTFail() }
    }

    func testPicturesAreDecodedAtDisplaySize() {
        guard case .image(let image) = ChatImageDecoding.decode(png(width: 4000, height: 1000)) else { return XCTFail() }
        XCTAssertEqual(image.width, ChatImageDecoding.maxDisplayPixelSize)
        XCTAssertEqual(image.height, 256)
    }

    func testDamagedPicturesAreUnreadable() {
        let good = png(width: 64, height: 64)
        for data in [Data(), Data("GIF89a".utf8), Data(good.prefix(20)), Data(repeating: 0xFF, count: 500)] {
            guard case .unreadable = ChatImageDecoding.decode(data) else { return XCTFail("\(data.count) bytes") }
        }
    }

    // MARK: Markup

    func testOnlyHarmlessLinksCanBeOpened() {
        for link in ["javascript:alert(1)", "file:///etc/passwd", "x-apple.systempreferences:", "data:text/html,x", "smb://host/share"] {
            let text = ChatRichText.attributedText(from: "<a href=\"\(link)\">click</a>")
            XCTAssertEqual(String(text.characters), "click")
            XCTAssertTrue(text.runs.allSatisfy { $0.link == nil }, link)
        }
        let good = ChatRichText.attributedText(from: "<a href=\"https://example.org\">click</a>")
        XCTAssertEqual(good.runs.first?.link?.host(), "example.org")
    }

    func testScriptsStylesAndFramesNeverBecomeText() {
        let text = ChatRichText.attributedText(from: "a<script>evil()</script><style>p{}</style><iframe src=\"https://x\"></iframe><!-- c -->b")
        XCTAssertEqual(String(text.characters), "ab")
    }

    func testMalformedMarkupKeepsItsTextAndEnds() {
        for html in ["<b>bold", "</b></i>x", "a < b > c", "<a href=\"unclosed>text", "<!-- open", "<", "&#x110000;&#0;&bogus;", "<p<p<p>x", "<b><i></b></i>y"] {
            _ = ChatRichText.content(of: html)
        }
        XCTAssertEqual(String(ChatRichText.attributedText(from: "<b>bold").characters), "bold")
        XCTAssertEqual(String(ChatRichText.attributedText(from: "</b></i>x").characters), "x")
    }

    /// Each of these is slow in a careless parser.
    func testHostileMessagesStayWithinTheirBudget() {
        let hostile = [String(repeating: "<b>", count: 300_000), String(repeating: "<!--", count: 200_000), String(repeating: "<a href='", count: 100_000),
                       String(repeating: "<b>x</b>", count: 100_000), String(repeating: "&amp", count: 200_000), String(repeating: "![](", count: 100_000),
                       String(repeating: "x", count: 1_000_000), String(repeating: "<img src=\"https://a.test/1\">", count: 20_000)]
        for html in hostile {
            let start = ContinuousClock.now
            let content = ChatRichText.content(of: html)
            XCTAssertLessThanOrEqual(content.text.characters.count, ChatContentBudget.textCharacters + 1, String(html.prefix(12)))
            XCTAssertLessThanOrEqual(content.remoteImages.count + content.inlineImages.count, ChatContentBudget.images)
            XCTAssertLessThan(ContinuousClock.now - start, .seconds(5), String(html.prefix(12)))
        }
    }
}
