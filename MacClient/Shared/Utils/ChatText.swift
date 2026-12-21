import Foundation

/// Applied in order; compiled once instead of on every call.
private let chatCleanupPatterns = [
    // Remove full <img> tags
    #"(?i)<img\b[^>]*>"#,
    // Remove markdown images
    #"!\[.*?\]\([^\)]+\)"#,
    // Remove <a> tags that wrap data: URIs
    #"(?i)<a\b[^>]*?\bhref=["\']data:image\/[^"\']+["\'][^>]*>.*?<\/a>"#,
    // Remove raw data:image URIs that might remain in chat
    #"(?i)data:image\/[^;,]+(?:;[^;,]+)*;base64,[A-Za-z0-9+\/=\s%]+"#,
    // Remove empty <a> tags
    #"(?i)<a\b[^>]*?>\s*<\/a>"#,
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
