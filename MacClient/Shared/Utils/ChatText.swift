import Foundation

/// Applied in order; compiled once instead of on every call.
private let chatCleanupPatterns = [
    // Remove full <img> tags
    #"(?i)<img\b[^<>]*>"#,
    // Remove markdown images
    #"!\[[^\[\]]*\]\([^()]+\)"#,
    // Remove <a> tags that wrap data: URIs
    #"(?i)<a\b[^<>]*?\bhref=["\']data:image\/[^"\'<>]+["\'][^<>]*>[^<]*<\/a>"#,
    // Remove raw data:image URIs that might remain in chat
    #"(?i)data:image\/[^;,\s<>]{1,40}(?:;[^;,\s<>]{1,40}){0,4};base64,[A-Za-z0-9+\/=\s%]+"#,
    // Remove empty <a> tags
    #"(?i)<a\b[^<>]*>\s*<\/a>"#,
    // Remove trailing line breaks
    #"(?i)<br\s*\/?>\s*$"#,
]
nonisolated(unsafe) private let chatCleanupRegexes = chatCleanupPatterns.compactMap {
    try? NSRegularExpression(pattern: $0)
}

func cleanChatMessageText(from text: String) -> String {
    var out = text
    for re in chatCleanupRegexes {
        out = re.stringByReplacingMatches(in: out, range: NSRange(out.startIndex..., in: out), withTemplate: "")
    }
    return out.trimmingCharacters(in: .newlines)
}

/// The words of a chat message without markup, for notifications, speech and
/// anything else that shows plain text. An image alone becomes "(image)".
func plainChatText(fromHTML html: String) -> String {
    let content = ChatContentCache.shared.content(of: html)
    let text = String(content.text.characters)
    let hasImage = !content.inlineImages.isEmpty || !content.remoteImages.isEmpty || html.range(of: "<img", options: .caseInsensitive) != nil
    return text.isEmpty && hasImage ? String(localized: "(image)") : text
}

/// Plain text as message HTML.
func escapedChatHTML(_ text: String) -> String {
    text.replacingOccurrences(of: "&", with: "&amp;").replacingOccurrences(of: "<", with: "&lt;")
        .replacingOccurrences(of: ">", with: "&gt;").replacingOccurrences(of: "\"", with: "&quot;")
        .replacingOccurrences(of: "\n", with: "<br>")
}
