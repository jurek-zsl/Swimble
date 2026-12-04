import Foundation

func cleanChatMessageText(from text: String) -> String {
    return text
        // Remove full <img> tags
        .replacingOccurrences(of: #"(?i)<img\b[^>]*>"#, with: "", options: .regularExpression)
        // Remove markdown images
        .replacingOccurrences(of: #"!\[.*?\]\([^\)]+\)"#, with: "", options: .regularExpression)
        // Remove <a> tags that wrap data: URIs
        .replacingOccurrences(of: #"(?i)<a\b[^>]*?\bhref=["\']data:image\/[^"\']+["\'][^>]*>.*?<\/a>"#, with: "", options: .regularExpression)
        // Remove raw data:image URIs that might remain in chat
        .replacingOccurrences(of: #"(?i)data:image\/[^;,]+(?:;[^;,]+)*;base64,[A-Za-z0-9+\/=\s%]+"#, with: "", options: .regularExpression)
        // Remove empty <a> tags
        .replacingOccurrences(of: #"(?i)<a\b[^>]*?>\s*<\/a>"#, with: "", options: .regularExpression)
        // Remove trailing line breaks
        .replacingOccurrences(of: #"(?i)<br\s*\/?>\s*$"#, with: "", options: .regularExpression)
        .trimmingCharacters(in: .newlines)
}
