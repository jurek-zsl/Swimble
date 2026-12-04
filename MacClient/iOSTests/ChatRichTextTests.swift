import Foundation
import XCTest
@testable import SwimbleMobile

/// Mumble message HTML (and plain text) turned into styled text and images.
final class ChatRichTextTests: XCTestCase {
    private func text(_ html: String) -> AttributedString {
        ChatRichText.attributedText(from: html)
    }

    private func plain(_ html: String) -> String {
        String(text(html).characters)
    }

    private func slice(_ string: AttributedString, _ needle: String,
                       file: StaticString = #filePath, line: UInt = #line) -> AttributedSubstring? {
        guard let range = string.range(of: needle) else {
            XCTFail("\"\(needle)\" not found in \"\(String(string.characters))\"", file: file, line: line)
            return nil
        }
        return string[range]
    }

    // MARK: Plain text

    func testPlainTextIsKept() {
        XCTAssertEqual(plain("hello there"), "hello there")
    }

    func testEntitiesAreDecoded() {
        XCTAssertEqual(plain("a &amp; b &lt;3 &#39;x&#39; &#x41; &quot;q&quot;"), "a & b <3 'x' A \"q\"")
        XCTAssertEqual(plain("<p>a &amp; b&nbsp;&gt;</p>"), "a & b\u{00A0}>")
    }

    func testPlainTextMarkdownIsStyled() {
        let result = text("some **bold** words")
        XCTAssertEqual(String(result.characters), "some bold words")
        XCTAssertEqual(slice(result, "bold")?.inlinePresentationIntent, .stronglyEmphasized)
    }

    func testPlainTextKeepsLineBreaks() {
        XCTAssertEqual(plain("one\ntwo"), "one\ntwo")
    }

    // MARK: HTML

    func testBoldItalicAndQtSpanStyles() {
        let result = text(#"<b>hi</b> <i>there</i> <span style=" font-weight:600;">qt</span>"#)
        XCTAssertEqual(String(result.characters), "hi there qt")
        XCTAssertEqual(slice(result, "hi")?.inlinePresentationIntent, .stronglyEmphasized)
        XCTAssertEqual(slice(result, "there")?.inlinePresentationIntent, .emphasized)
        XCTAssertEqual(slice(result, "qt")?.inlinePresentationIntent, .stronglyEmphasized)
    }

    func testWhitespaceCollapsesOutsidePre() {
        XCTAssertEqual(plain("<b>a</b>\n    b   c"), "a b c")
        XCTAssertEqual(plain("<pre>a  b\nc</pre>"), "a  b\nc")
    }

    func testPreAndCodeAreMonospaced() {
        let result = text("<p>run <code>ls -la</code></p>")
        XCTAssertEqual(slice(result, "ls -la")?.inlinePresentationIntent, .code)
    }

    func testLineBreaksAndParagraphs() {
        XCTAssertEqual(plain("line1<br/>line2<br>line3"), "line1\nline2\nline3")
        XCTAssertEqual(plain("<p>a</p><p>b</p>"), "a\nb")
        XCTAssertEqual(plain("<div>x</div>y"), "x\ny")
    }

    func testListItemsGetBullets() {
        XCTAssertEqual(plain("<ul><li>a</li><li>b</li></ul>"), "• a\n• b")
        XCTAssertEqual(plain("<ol><li>a</li><li>b</li></ol>"), "1. a\n2. b")
    }

    func testQtDocumentHeadAndStyleAreSkipped() {
        let qt = """
        <!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.0//EN" "http://www.w3.org/TR/REC-html40/strict.dtd">
        <html><head><meta name="qrichtext" content="1" /><style type="text/css">
        p, li { white-space: pre-wrap; }
        </style></head><body style=" font-family:'Sans';">
        <!-- a comment -->
        <p style=" margin-top:0px;">Hello <span style=" font-style:italic;">world</span></p></body></html>
        """
        let result = text(qt)
        XCTAssertEqual(String(result.characters), "Hello world")
        XCTAssertEqual(slice(result, "world")?.inlinePresentationIntent, .emphasized)
    }

    func testUnknownAndUnclosedTagsDoNotLoseText() {
        XCTAssertEqual(plain("<blink>x</blink> <b>y"), "x y")
        XCTAssertEqual(plain("a </b> b"), "a b")
    }

    // MARK: Links

    func testAnchorBecomesLink() {
        let result = text(#"go to <a href="https://example.com/a?b=1&amp;c=2">the site</a>"#)
        XCTAssertEqual(String(result.characters), "go to the site")
        XCTAssertEqual(slice(result, "the site")?.link, URL(string: "https://example.com/a?b=1&c=2"))
    }

    func testUnsafeLinkSchemesAreDropped() {
        let result = text(#"<a href="javascript:alert(1)">click</a> <a href="file:///etc/passwd">f</a>"#)
        XCTAssertNil(slice(result, "click")?.link)
        XCTAssertNil(slice(result, "f")?.link)
    }

    func testMarkdownUnsafeLinkIsDropped() {
        let result = text("[click](javascript:alert(1))")
        XCTAssertNil(slice(result, "click")?.link)
    }

    func testBareURLsAreLinkedInPlainTextAndHTML() {
        let plainResult = text("see https://example.com/x?y=1.")
        XCTAssertEqual(slice(plainResult, "https://example.com/x?y=1")?.link,
                       URL(string: "https://example.com/x?y=1"))

        let htmlResult = text("<p>go to https://swimble.app now</p>")
        XCTAssertEqual(slice(htmlResult, "https://swimble.app")?.link, URL(string: "https://swimble.app"))
        XCTAssertNil(slice(htmlResult, "now")?.link)
    }

    func testSafeLinkSchemes() {
        for good in ["https://a.b", "http://a.b", "mailto:x@y.z", "mumble://host:64738/"] {
            XCTAssertTrue(ChatRichText.isSafeLink(URL(string: good)!), good)
        }
        for bad in ["javascript:alert(1)", "file:///x", "tel:123", "data:text/html,hi", "sms:1"] {
            XCTAssertFalse(ChatRichText.isSafeLink(URL(string: bad)!), bad)
        }
    }

    // MARK: Images

    func testImagesAreExtractedAndRemovedFromText() {
        // A 1×1 PNG.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
        let html = #"look<br/><img src="data:image/png;base64,\#(png)" /> <img src='https://img.example.com/cat.jpg'>"#
        let content = ChatRichText.content(of: html)
        XCTAssertEqual(String(content.text.characters), "look")
        XCTAssertEqual(content.inlineImages, [Data(base64Encoded: png)!])
        XCTAssertEqual(content.remoteImages, [URL(string: "https://img.example.com/cat.jpg")!])
    }

    func testWrappedBase64AndDuplicatesAreHandled() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
        let wrapped = String(png.prefix(40)) + "\n" + String(png.dropFirst(40))
        let html = #"<img src="data:image/png;base64,\#(wrapped)"><img src="data:image/png;base64,\#(png)">"#
        XCTAssertEqual(ChatRichText.content(of: html).inlineImages, [Data(base64Encoded: png)!])
    }

    func testMarkdownImagesAreRemote() {
        let content = ChatRichText.content(of: "pic ![a cat](https://example.com/c.png)")
        XCTAssertEqual(content.remoteImages, [URL(string: "https://example.com/c.png")!])
        XCTAssertEqual(String(content.text.characters), "pic")
    }

    func testNonHTTPImageSourcesAreIgnored() {
        let content = ChatRichText.content(of: #"<img src="file:///etc/x.png"><img src="ftp://a/b.png">x"#)
        XCTAssertTrue(content.remoteImages.isEmpty)
        XCTAssertTrue(content.inlineImages.isEmpty)
        XCTAssertEqual(String(content.text.characters), "x")
    }

    // MARK: Outgoing

    func testOutgoingTextIsEscaped() {
        XCTAssertEqual(ChatOutgoingText.html(from: "  a < b & c > d  "), "a &lt; b &amp; c &gt; d")
        XCTAssertEqual(ChatOutgoingText.html(from: "plain"), "plain")
    }

    func testOutgoingURLsBecomeAnchors() {
        XCTAssertEqual(
            ChatOutgoingText.html(from: "see https://example.com/a?b=1&c=2 now"),
            #"see <a href="https://example.com/a?b=1&amp;c=2">https://example.com/a?b=1&amp;c=2</a> now"#)
        // Only explicit http(s) URLs are linked.
        XCTAssertEqual(ChatOutgoingText.html(from: "example.com"), "example.com")
    }

    func testOutgoingRoundTripsThroughTheRenderer() {
        let sent = ChatOutgoingText.html(from: "x < y https://swimble.app")
        let shown = text(sent)
        XCTAssertEqual(String(shown.characters), "x < y https://swimble.app")
        XCTAssertEqual(slice(shown, "https://swimble.app")?.link, URL(string: "https://swimble.app"))
    }
}
