import Foundation

/// The licenses of everything Swimble is built from; scripts/third_party.py writes them.
enum ThirdPartyNotices {
    static var text: String? {
        Bundle.main.url(forResource: "ThirdPartyNotices", withExtension: "txt").flatMap { try? String(contentsOf: $0, encoding: .utf8) }
    }
    static let lines: [Substring] = (text ?? "").split(separator: "\n", omittingEmptySubsequences: false)
}
