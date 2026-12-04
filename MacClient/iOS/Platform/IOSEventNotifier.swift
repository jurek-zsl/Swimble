import AudioToolbox
import Foundation

/// What to do about one store event.
enum NotifierDecision: Equatable {
    case none
    case sound(SystemSoundID)
    case banner(title: String, body: String)
}

/// Pure decision logic for iOS event cues. `IOSStorePlatform.dispatchEvent` carries
/// the decision out (system sound or local notification); nothing here touches
/// UIKit or UserNotifications, so every rule is unit-testable.
///
/// Rules:
/// - Background: a channel or private message posts a banner when `notifyMessages`
///   is on. With `notifyMentionsOnly`, channel messages need the message text to
///   mention `myName` (see `mentions`); private messages always notify.
///   "Disconnected" always posts
///   a banner. Join/leave and everything else stay silent.
/// - Foreground: no banners. Messages play a short sound under the same message
///   settings; join/leave play a sound when `playJoinLeaveSounds` is on.
struct IOSEventNotifier {
    // System sound IDs (AudioServices). Short, built-in, no bundled assets.
    /// 1007: "Tri-tone" style received-message sound.
    static let messageSound: SystemSoundID = 1007
    /// 1054: short rising positive-acknowledge beep.
    static let joinSound: SystemSoundID = 1054
    /// 1053: short falling negative-acknowledge beep.
    static let leaveSound: SystemSoundID = 1053
    /// 1057: "Tink", a light tick when someone whispers to you.
    static let whisperCueSound: SystemSoundID = 1057
    /// 1113 (begin video record) when a priority speaker starts, 1114 (end video record) when they stop.
    static func prioritySpeakerCueSound(isActive: Bool) -> SystemSoundID { isActive ? 1113 : 1114 }

    /// Banner bodies are cut to this many characters (including the ellipsis).
    static let maxBannerBodyLength = 200

    @MainActor
    func decide(eventName: String, detail: String, isAppActive: Bool,
                settings: IOSSettings, myName: String) -> NotifierDecision {
        switch eventName {
        case "Text message received", "Private text message received":
            guard settings.notifyMessages else { return .none }
            // A private message is addressed to me, so mentions-only never filters it.
            if settings.notifyMentionsOnly, eventName == "Text message received",
               !Self.mentions(myName, in: detail) { return .none }
            if isAppActive { return .sound(Self.messageSound) }
            return .banner(title: eventName, body: Self.truncated(detail))
        case "Disconnected":
            return isAppActive ? .none : .banner(title: eventName, body: Self.truncated(detail))
        case "User joined channel":
            return isAppActive && settings.playJoinLeaveSounds ? .sound(Self.joinSound) : .none
        case "User left channel":
            return isAppActive && settings.playJoinLeaveSounds ? .sound(Self.leaveSound) : .none
        default:
            return .none
        }
    }

    /// Whether `detail` ("\(sender): \(text)") mentions `name` in the message text:
    /// case-insensitive, literal (no regex), on word boundaries, and never in the
    /// sender prefix. A blank name matches nothing. Without a ": " the whole string is the text.
    static func mentions(_ name: String, in detail: String) -> Bool {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return false }
        var text = Substring(detail)
        if let separator = detail.range(of: ": ") { text = detail[separator.upperBound...] }
        var searchStart = text.startIndex
        while let found = text.range(of: name, options: .caseInsensitive, range: searchStart ..< text.endIndex) {
            let before = found.lowerBound > text.startIndex ? text[text.index(before: found.lowerBound)] : nil
            let after = found.upperBound < text.endIndex ? text[found.upperBound] : nil
            if !isWordCharacter(before), !isWordCharacter(after) { return true }
            searchStart = text.index(after: found.lowerBound)
        }
        return false
    }

    private static func isWordCharacter(_ c: Character?) -> Bool {
        guard let c else { return false }
        return c.isLetter || c.isNumber || c == "_"
    }

    /// Cuts to `maxBannerBodyLength` characters (grapheme clusters), ending in "…".
    static func truncated(_ text: String) -> String {
        guard text.count > maxBannerBodyLength else { return text }
        return String(text.prefix(maxBannerBodyLength - 1)) + "…"
    }

    /// App-icon badge: the unread chat count while backgrounded, nothing while the app is in front.
    static func badgeCount(unread: Int?, isAppActive: Bool) -> Int {
        isAppActive ? 0 : max(unread ?? 0, 0)
    }
}
