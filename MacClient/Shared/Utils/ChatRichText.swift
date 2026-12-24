import Foundation
import SwiftUI

/// A chat message body ready to show: styled text plus the images it carries.
struct ChatMessageContent: Equatable {
    var text: AttributedString
    /// Decoded `data:` images. Local bytes, so showing them reveals nothing.
    var inlineImages: [Data]
    /// `http(s)` images. Loading one tells its host you read the message, so
    /// the chat shows a tap-to-load placeholder instead.
    var remoteImages: [URL]
    /// ASCII art or a table drawn with characters: lines must not wrap.
    var isPreformatted = false
}

/// What one message may cost to show. Anyone can send one, so parsing stops at
/// these limits however long the message is.
enum ChatContentBudget {
    static let htmlCharacters = 4_000_000
    static let textCharacters = 60_000
    static let styledRuns = 4_000
    static let images = 12
    static let tagCharacters = 8_192
}

/// Turns Mumble message HTML (the Qt rich-text subset other clients send) or
/// plain/Markdown text into an `AttributedString`, without WebKit or AppKit's
/// HTML importer, so nothing in a message can touch the network or a file.
enum ChatRichText {
    static func content(of html: String) -> ChatMessageContent {
        let html = html.utf8.count > ChatContentBudget.htmlCharacters ? String(html.prefix(ChatContentBudget.htmlCharacters)) : html
        let images = images(in: html)
        return ChatMessageContent(text: attributedText(from: html), inlineImages: images.inline,
                                  remoteImages: images.remote, isPreformatted: looksPreformatted(html))
    }

    /// Styled text with images removed, bare URLs linked and unsafe links dropped.
    static func attributedText(from html: String) -> AttributedString {
        var cleaned = cleanChatMessageText(from: html)
        let isCut = cleaned.utf8.count > ChatContentBudget.textCharacters * 4
        if isCut { cleaned = String(cleaned.prefix(ChatContentBudget.textCharacters * 4)) }
        var result: AttributedString
        if containsTag(cleaned) {
            var parser = HTMLChatParser(keepsWhitespace: looksPreformatted(cleaned))
            result = parser.parse(cleaned)
        } else {
            result = plainText(cleaned)
        }
        if isCut || result.characters.count > ChatContentBudget.textCharacters {
            let end = result.characters.index(result.startIndex, offsetBy: ChatContentBudget.textCharacters, limitedBy: result.endIndex) ?? result.endIndex
            result = AttributedString(result[result.startIndex..<end]) + AttributedString("…")
        }
        dropUnsafeLinks(in: &result)
        linkBareURLs(in: &result)
        return trimmed(result)
    }

    /// Schemes a tap may open: the web, mail, and Mumble server links.
    static func isSafeLink(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        return ["http", "https", "mailto", "mumble"].contains(scheme)
    }

    // MARK: Plain text

    private static func plainText(_ text: String) -> AttributedString {
        if looksPreformatted(text) {
            var attributed = AttributedString(decodeEntities(text))
            attributed.inlinePresentationIntent = .code
            return attributed
        }
        // Swimble's Mac client sends Markdown-ish plain text; render it as the Mac does.
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace, failurePolicy: .returnPartiallyParsedIfPossible)
        if let markdown = try? AttributedString(markdown: text, options: options) {
            return markdown
        }
        return AttributedString(decodeEntities(text))
    }

    /// Box-drawing ASCII art only lines up in a fixed-width font.
    private static func looksPreformatted(_ text: String) -> Bool {
        text.contains { "╔║╚═┌─│└".contains($0) }
    }

    private static func containsTag(_ text: String) -> Bool {
        text.range(of: #"<[A-Za-z!/][^<>]*>"#, options: .regularExpression) != nil
    }

    // MARK: Links

    private static func dropUnsafeLinks(in text: inout AttributedString) {
        for run in text.runs {
            if let url = run.link, !isSafeLink(url) {
                text[run.range].link = nil
            }
        }
    }

    private static let linkDetector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue)

    /// Links `http(s)` URLs written as plain text that aren't links already.
    private static func linkBareURLs(in text: inout AttributedString) {
        guard let detector = linkDetector else { return }
        let string = String(text.characters)
        let matches = detector.matches(in: string, range: NSRange(string.startIndex..., in: string))
        for match in matches {
            guard let url = match.url,
                  let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
                  let range = Range<AttributedString.Index>(match.range, in: text),
                  !text[range].runs.contains(where: { $0.link != nil })
            else { continue }
            text[range].link = url
        }
    }

    private static func trimmed(_ text: AttributedString) -> AttributedString {
        let characters = text.characters
        guard let first = characters.firstIndex(where: { !$0.isWhitespace || $0 == "\u{00A0}" }),
              let last = characters.lastIndex(where: { !$0.isWhitespace || $0 == "\u{00A0}" })
        else { return AttributedString() }
        return AttributedString(text[first...last])
    }

    // MARK: Images

    /// The images a message carries: `<img src>` and Markdown `![](…)`.
    static func images(in html: String) -> (inline: [Data], remote: [URL]) {
        var sources: [String] = []
        let patterns = [
            #"(?is)<img\b[^<>]*?\bsrc\s*=\s*"([^"<>]*)""#,
            #"(?is)<img\b[^<>]*?\bsrc\s*=\s*'([^'<>]*)'"#,
            #"(?s)!\[[^\[\]]*\]\(\s*((?:https?:|data:)[^()\s]+)\s*\)"#,
        ]
        for pattern in patterns {
            guard let regex = try? NSRegularExpression(pattern: pattern) else { continue }
            let ns = html as NSString
            for match in regex.matches(in: html, range: NSRange(location: 0, length: ns.length))
                where match.numberOfRanges > 1 {
                sources.append((ns.substring(with: match.range(at: 1)) as NSString).trimmingCharacters(in: .whitespacesAndNewlines))
            }
        }
        var inline: [Data] = []
        var remote: [URL] = []
        for source in sources where inline.count + remote.count < ChatContentBudget.images {
            if source.lowercased().hasPrefix("data:image/") {
                if let data = decodeDataURI(source), !inline.contains(data) { inline.append(data) }
            } else if let url = URL(string: decodeEntities(source)),
                      let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
                      !remote.contains(url) {
                remote.append(url)
            }
        }
        return (inline, remote)
    }

    private static func decodeDataURI(_ uri: String) -> Data? {
        guard let comma = uri.firstIndex(of: ","),
              uri[..<comma].lowercased().hasSuffix(";base64") else { return nil }
        var payload = String(uri[uri.index(after: comma)...])
        if payload.contains("%"), let decoded = payload.removingPercentEncoding { payload = decoded }
        // Qt wraps base64 at 76 columns.
        payload.removeAll { $0.isWhitespace }
        return Data(base64Encoded: payload, options: .ignoreUnknownCharacters)
    }

    // MARK: Entities

    private static let namedEntities: [String: String] = [
        "amp": "&", "lt": "<", "gt": ">", "quot": "\"", "apos": "'", "nbsp": "\u{00A0}",
        "copy": "©", "reg": "®", "trade": "™", "hellip": "…", "mdash": "—", "ndash": "–",
        "lsquo": "‘", "rsquo": "’", "ldquo": "“", "rdquo": "”", "bull": "•", "middot": "·",
        "euro": "€", "pound": "£", "yen": "¥", "cent": "¢", "deg": "°", "times": "×", "divide": "÷",
    ]

    /// The character an entity body (between `&` and `;`) stands for.
    static func entity(_ body: Substring) -> String? {
        if body.hasPrefix("#") {
            let digits = body.dropFirst()
            let value: UInt32? = digits.first == "x" || digits.first == "X"
                ? UInt32(digits.dropFirst(), radix: 16) : UInt32(digits)
            guard let value, let scalar = Unicode.Scalar(value) else { return nil }
            return String(Character(scalar))
        }
        return namedEntities[body.lowercased()]
    }

    static func decodeEntities(_ text: String) -> String {
        guard text.contains("&") else { return text }
        var out = ""
        var index = text.startIndex
        while index < text.endIndex {
            if text[index] == "&",
               let semicolon = text[index...].prefix(12).firstIndex(of: ";"),
               let decoded = entity(text[text.index(after: index)..<semicolon]) {
                out += decoded
                index = text.index(after: semicolon)
            } else {
                out.append(text[index])
                index = text.index(after: index)
            }
        }
        return out
    }
}

/// A forgiving single-pass HTML reader for the tags Mumble clients send.
/// Unknown tags are ignored (their text kept); `<head>`, `<style>`, `<script>`
/// and `<title>` contents are skipped.
private struct HTMLChatParser {
    private struct Style {
        var bold = false
        var italic = false
        var underline = false
        var strikethrough = false
        var code = false
        var link: URL?
        var color: Color?
    }

    private struct Frame {
        let tag: String
        let style: Style
    }

    private var output = AttributedString()
    private var stack: [Frame] = []
    private var style = Style()
    private var preDepth = 0
    private var skipTag: String?
    private var atLineStart = true
    private var pendingSpace = false
    private var lists: [(ordered: Bool, count: Int)] = []
    private var runs = 0
    private var hasOpenComment = false

    /// `keepsWhitespace` keeps columns aligned in messages that draw with characters.
    init(keepsWhitespace: Bool) {
        if keepsWhitespace { preDepth = 1; style.code = true }
    }

    private static let blockTags: Set<String> = [
        "p", "div", "pre", "blockquote", "ul", "ol", "li", "table", "tr", "h1", "h2", "h3", "h4", "h5", "h6",
        "hr", "dl", "dt", "dd", "center", "body",
    ]
    private static let skippedTags: Set<String> = ["head", "style", "script", "title"]
    private static let voidTags: Set<String> = ["br", "hr", "img", "meta", "link", "input", "col", "area", "base", "wbr"]

    mutating func parse(_ html: String) -> AttributedString {
        var index = html.startIndex
        var textStart = index
        while index < html.endIndex, runs < ChatContentBudget.styledRuns {
            guard html[index] == "<", let tagEnd = endOfTag(in: html, from: index) else {
                index = html.index(after: index)
                continue
            }
            let inner = html[html.index(after: index)..<tagEnd]
            guard inner.first.map({ $0.isLetter || $0 == "/" || $0 == "!" }) == true else {
                index = html.index(after: index)
                continue
            }
            appendText(html[textStart..<index])
            handleTag(inner)
            index = html.index(after: tagEnd)
            textStart = index
        }
        appendText(html[textStart..<(runs < ChatContentBudget.styledRuns ? html.endIndex : index)])
        if runs >= ChatContentBudget.styledRuns { output += AttributedString("…") }
        return output
    }

    /// The `>` closing a tag starting at `start`, skipping quoted attribute values.
    private mutating func endOfTag(in html: String, from start: String.Index) -> String.Index? {
        if html[start...].hasPrefix("<!--") {
            guard !hasOpenComment else { return nil }
            let end = html[start...].range(of: "-->").map { html.index(before: $0.upperBound) }
            // Never closed: don't search the whole rest again for the next one.
            hasOpenComment = end == nil
            return end
        }
        var quote: Character?
        var index = html.index(after: start)
        var length = 0
        while index < html.endIndex, length < ChatContentBudget.tagCharacters {
            length += 1
            let character = html[index]
            if let open = quote {
                if character == open { quote = nil }
            } else if character == "\"" || character == "'" {
                quote = character
            } else if character == ">" {
                return index
            } else if character == "<" {
                return nil
            }
            index = html.index(after: index)
        }
        return nil
    }

    // MARK: Tags

    private mutating func handleTag(_ inner: Substring) {
        if inner.hasPrefix("!") { return } // comment or doctype
        let closing = inner.hasPrefix("/")
        let body = closing ? inner.dropFirst() : inner
        let name = String(body.prefix { $0.isLetter || $0.isNumber }).lowercased()
        guard !name.isEmpty else { return }

        if let skipping = skipTag {
            if closing && name == skipping { skipTag = nil }
            return
        }
        if closing {
            close(name)
            return
        }
        if Self.skippedTags.contains(name) {
            if !body.hasSuffix("/") { skipTag = name }
            return
        }
        let attributes = Self.attributes(body.dropFirst(name.count))
        open(name, attributes: attributes, selfClosing: body.hasSuffix("/") || Self.voidTags.contains(name))
    }

    private mutating func open(_ name: String, attributes: [String: String], selfClosing: Bool) {
        switch name {
        case "br":
            output += AttributedString("\n")
            atLineStart = true
            pendingSpace = false
            return
        case "hr", "img", "meta", "link", "input", "col", "area", "base", "wbr":
            if name == "hr" { lineBreak() }
            return
        default:
            break
        }

        if Self.blockTags.contains(name) { lineBreak() }
        var next = style
        switch name {
        case "b", "strong", "h1", "h2", "h3", "h4", "h5", "h6", "th": next.bold = true
        case "i", "em", "cite", "var": next.italic = true
        case "u", "ins": next.underline = true
        case "s", "strike", "del": next.strikethrough = true
        case "code", "tt", "kbd", "samp": next.code = true
        case "pre":
            next.code = true
            preDepth += 1
        case "a":
            if let href = attributes["href"].map(ChatRichText.decodeEntities),
               let url = URL(string: href.trimmingCharacters(in: .whitespacesAndNewlines)),
               ChatRichText.isSafeLink(url) {
                next.link = url
            }
        case "font":
            if let color = attributes["color"].flatMap(Self.color) { next.color = color }
        case "ul", "ol":
            lists.append((ordered: name == "ol", count: 0))
        case "li":
            if lists.isEmpty { lists.append((ordered: false, count: 0)) }
            lists[lists.count - 1].count += 1
            let list = lists[lists.count - 1]
            appendRaw(list.ordered ? "\(list.count). " : "• ", style: style)
        default:
            break
        }
        if let css = attributes["style"] { Self.apply(css: css, to: &next) }

        if !selfClosing {
            stack.append(Frame(tag: name, style: style))
            style = next
        }
    }

    private mutating func close(_ name: String) {
        guard let position = stack.lastIndex(where: { $0.tag == name }) else { return }
        for frame in stack[position...].reversed() {
            if frame.tag == "pre" { preDepth = max(0, preDepth - 1) }
            if frame.tag == "ul" || frame.tag == "ol" { _ = lists.popLast() }
        }
        style = stack[position].style
        stack.removeSubrange(position...)
        if Self.blockTags.contains(name) { lineBreak() }
    }

    private mutating func lineBreak() {
        if !atLineStart {
            output += AttributedString("\n")
            atLineStart = true
        }
        pendingSpace = false
    }

    // MARK: Text

    private mutating func appendText(_ raw: Substring) {
        guard skipTag == nil, !raw.isEmpty else { return }
        let decoded = ChatRichText.decodeEntities(String(raw))
        if preDepth > 0 {
            appendRaw(decoded, style: style)
            atLineStart = decoded.hasSuffix("\n")
            return
        }
        var text = ""
        for character in decoded {
            // A no-break space is kept as written; other whitespace collapses.
            if character.isWhitespace && character != "\u{00A0}" {
                if !atLineStart || !text.isEmpty { pendingSpace = true }
                continue
            }
            if pendingSpace && !(atLineStart && text.isEmpty) { text.append(" ") }
            pendingSpace = false
            text.append(character)
        }
        guard !text.isEmpty else { return }
        appendRaw(text, style: style)
        atLineStart = false
    }

    private mutating func appendRaw(_ text: String, style: Style) {
        var piece = AttributedString(text)
        var intent: InlinePresentationIntent = []
        if style.bold { intent.insert(.stronglyEmphasized) }
        if style.italic { intent.insert(.emphasized) }
        if style.code { intent.insert(.code) }
        if style.strikethrough { intent.insert(.strikethrough) }
        if !intent.isEmpty { piece.inlinePresentationIntent = intent }
        if style.underline { piece.underlineStyle = .single }
        if let link = style.link { piece.link = link }
        if let color = style.color { piece.foregroundColor = color }
        output += piece
        runs += 1
        if !text.isEmpty { atLineStart = false }
    }

    // MARK: Attributes and CSS

    private static func attributes(_ text: Substring) -> [String: String] {
        var result: [String: String] = [:]
        var index = text.startIndex
        func skipSpaces() { while index < text.endIndex, text[index].isWhitespace || text[index] == "/" { index = text.index(after: index) } }
        while index < text.endIndex {
            skipSpaces()
            guard index < text.endIndex else { break }
            let nameStart = index
            while index < text.endIndex, !text[index].isWhitespace, text[index] != "=", text[index] != "/" {
                index = text.index(after: index)
            }
            let name = text[nameStart..<index].lowercased()
            while index < text.endIndex, text[index].isWhitespace { index = text.index(after: index) }
            var value = ""
            if index < text.endIndex, text[index] == "=" {
                index = text.index(after: index)
                while index < text.endIndex, text[index].isWhitespace { index = text.index(after: index) }
                if index < text.endIndex, text[index] == "\"" || text[index] == "'" {
                    let quote = text[index]
                    index = text.index(after: index)
                    let valueStart = index
                    while index < text.endIndex, text[index] != quote { index = text.index(after: index) }
                    value = String(text[valueStart..<index])
                    if index < text.endIndex { index = text.index(after: index) }
                } else {
                    let valueStart = index
                    while index < text.endIndex, !text[index].isWhitespace { index = text.index(after: index) }
                    value = String(text[valueStart..<index])
                }
            }
            if !name.isEmpty { result[name] = value }
            if index == nameStart { index = text.index(after: index) }
        }
        return result
    }

    /// The parts of inline CSS that matter for chat: weight, style, decoration,
    /// monospaced families and color.
    private static func apply(css: String, to style: inout Style) {
        for declaration in css.split(separator: ";") {
            let parts = declaration.split(separator: ":", maxSplits: 1)
            guard parts.count == 2 else { continue }
            let property = parts[0].trimmingCharacters(in: .whitespaces).lowercased()
            let value = parts[1].trimmingCharacters(in: .whitespaces).lowercased()
            switch property {
            case "font-weight":
                if value == "bold" || value == "bolder" || (Int(value) ?? 0) >= 600 { style.bold = true }
                if value == "normal" || (Int(value).map { $0 < 600 } ?? false) { style.bold = false }
            case "font-style":
                style.italic = value == "italic" || value == "oblique"
            case "text-decoration", "text-decoration-line":
                if value.contains("underline") { style.underline = true }
                if value.contains("line-through") { style.strikethrough = true }
            case "font-family":
                if ["mono", "courier", "menlo", "consolas", "monaco"].contains(where: value.contains) { style.code = true }
            case "color":
                if let color = color(value) { style.color = color }
            default:
                break
            }
        }
    }

    private static let namedColors: [String: (Double, Double, Double)] = [
        "red": (1, 0, 0), "green": (0, 0.5, 0), "lime": (0, 1, 0), "blue": (0, 0, 1),
        "yellow": (1, 1, 0), "orange": (1, 0.65, 0), "purple": (0.5, 0, 0.5), "fuchsia": (1, 0, 1),
        "magenta": (1, 0, 1), "aqua": (0, 1, 1), "cyan": (0, 1, 1), "teal": (0, 0.5, 0.5),
        "navy": (0, 0, 0.5), "maroon": (0.5, 0, 0), "olive": (0.5, 0.5, 0), "gray": (0.5, 0.5, 0.5),
        "grey": (0.5, 0.5, 0.5), "silver": (0.75, 0.75, 0.75), "pink": (1, 0.75, 0.8),
        "white": (1, 1, 1), "black": (0, 0, 0),
    ]

    /// A CSS color, or nil for colors that would vanish in dark mode (near
    /// black, the Qt default) so those runs keep the adaptive label color.
    private static func color(_ value: String) -> Color? {
        let value = value.trimmingCharacters(in: .whitespaces).lowercased()
        var rgb: (Double, Double, Double)?
        if value.hasPrefix("#") {
            var hex = String(value.dropFirst())
            if hex.count == 3 { hex = hex.map { "\($0)\($0)" }.joined() }
            if hex.count == 6, let number = UInt32(hex, radix: 16) {
                rgb = (Double((number >> 16) & 0xFF) / 255, Double((number >> 8) & 0xFF) / 255, Double(number & 0xFF) / 255)
            }
        } else if value.hasPrefix("rgb(") {
            let numbers = value.dropFirst(4).dropLast().split(separator: ",")
                .compactMap { Double($0.trimmingCharacters(in: .whitespaces)) }
            if numbers.count == 3 { rgb = (numbers[0] / 255, numbers[1] / 255, numbers[2] / 255) }
        } else {
            rgb = namedColors[value]
        }
        guard let (red, green, blue) = rgb else { return nil }
        if red < 0.08 && green < 0.08 && blue < 0.08 { return nil }
        // Near white is invisible in light mode for the same reason.
        if red > 0.92 && green > 0.92 && blue > 0.92 { return nil }
        return Color(red: red, green: green, blue: blue)
    }
}

/// Plain text typed into the composer, as the HTML Mumble clients expect: the
/// official client escapes typed text and turns URLs into links.
enum ChatOutgoingText {
    static func html(from text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let detector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue) else {
            return escape(trimmed)
        }
        var out = ""
        var cursor = trimmed.startIndex
        for match in detector.matches(in: trimmed, range: NSRange(trimmed.startIndex..., in: trimmed)) {
            guard let range = Range(match.range, in: trimmed) else { continue }
            let written = trimmed[range]
            let lower = written.lowercased()
            guard lower.hasPrefix("http://") || lower.hasPrefix("https://") else { continue }
            out += escape(trimmed[cursor..<range.lowerBound])
            let escaped = escape(written)
            out += "<a href=\"\(escaped)\">\(escaped)</a>"
            cursor = range.upperBound
        }
        out += escape(trimmed[cursor...])
        return out
    }

    private static func escape(_ text: some StringProtocol) -> String {
        var out = ""
        for character in text {
            switch character {
            case "&": out += "&amp;"
            case "<": out += "&lt;"
            case ">": out += "&gt;"
            case "\"": out += "&quot;"
            case "\n": out += "<br/>"
            default: out.append(character)
            }
        }
        return out
    }
}

/// Parsed messages by their HTML, so scrolling never parses one twice.
final class ChatContentCache: @unchecked Sendable {
    static let shared = ChatContentCache()

    private final class Entry {
        let content: ChatMessageContent
        init(_ content: ChatMessageContent) { self.content = content }
    }
    private let cache = NSCache<NSString, Entry>()

    init() {
        cache.countLimit = 1_000
        cache.totalCostLimit = 32 * 1024 * 1024
    }

    func content(of html: String) -> ChatMessageContent {
        if let hit = cache.object(forKey: html as NSString) { return hit.content }
        let content = ChatRichText.content(of: html)
        cache.setObject(Entry(content), forKey: html as NSString,
                        cost: html.utf8.count + content.inlineImages.reduce(0) { $0 + $1.count })
        return content
    }
}
