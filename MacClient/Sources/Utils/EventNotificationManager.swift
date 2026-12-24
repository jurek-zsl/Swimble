import Accessibility
import Foundation
import UserNotifications

/// Turns an event into a system notification, speech and a sound, each only if the
/// user chose it for that kind of event. The log line is written by the store.
@MainActor
public final class EventNotificationManager {
    public static let shared = EventNotificationManager()

    private var askedForPermission = false
    /// Takes notifications instead of the system, in tests.
    var output: ((_ title: String, _ body: String) -> Void)?

    private init() {}

    /// macOS asks the user the first time a notification is really wanted.
    public func requestNotificationPermissions() {
        guard !askedForPermission, !AppDefaults.isTesting else { return }
        askedForPermission = true
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { _, error in
            if let error { NSLog("Notifications are unavailable: %@", error.localizedDescription) }
        }
    }

    public func dispatch(_ notice: StoreNotice, store: MumbleStore) {
        guard !FocusFilterState.shared.isQuiet else { return }
        let settings = SettingsState.shared
        let route = settings.routing(for: notice.event)
        if route.notification { notify(notice, store: store) }
        if route.tts, let text = Self.speech(for: notice, settings: settings) {
            TTSEngine.shared.speak(text)
        } else if let text = notice.announcement {
            AccessibilityNotification.Announcement(text).post()
        }
        if route.soundfile { SoundManager.shared.play(for: notice, settings: settings) }
    }

    /// What to say about an event: nil when speech is off for it.
    static func speech(for notice: StoreNotice, settings: SettingsState) -> String? {
        guard settings.ttsEnabled, !notice.isSilent else { return nil }
        guard notice.event.isTextMessage else { return settings.ttsReadsActivity ? notice.spoken ?? notice.text : nil }
        guard settings.ttsReadsMessages else { return nil }
        let full = notice.spoken ?? notice.text
        let isTooLong = settings.ttsLengthThreshold > 0 && notice.text.count > settings.ttsLengthThreshold
        guard settings.ttsReadMessageText && !isTooLong else { return notice.spokenWithoutBody ?? notice.event.title }
        guard let message = notice.message else { return full }
        switch (settings.ttsSaysWhoWrote, settings.ttsSaysWhenPrivate && message.isPrivate) {
        case (true, false): return full
        case (true, true): return String(localized: "\(message.sender) says privately: \(message.body)")
        case (false, true): return String(localized: "Private message: \(message.body)")
        case (false, false): return message.body
        }
    }

    /// Reads back what the user wrote, if they want that.
    func speakOwnMessage(_ body: String) {
        let settings = SettingsState.shared
        guard !FocusFilterState.shared.isQuiet, settings.ttsEnabled, settings.ttsReadsMessages, settings.ttsReadsOwnMessages, settings.ttsReadMessageText,
              settings.ttsLengthThreshold <= 0 || body.count <= settings.ttsLengthThreshold else { return }
        TTSEngine.shared.speak(body)
    }

    private func notify(_ notice: StoreNotice, store: MumbleStore) {
        if let output { output(notice.event.title, notice.text); return }
        guard !AppDefaults.isTesting else { return }
        requestNotificationPermissions()
        let content = UNMutableNotificationContent()
        content.title = store.activeBookmark?.name ?? "Swimble"
        content.subtitle = notice.event.title
        content.body = notice.text
        content.sound = nil // `SoundManager` plays the one the user chose.
        let id = UUID().uuidString
        if let message = notice.message?.original {
            NotificationReplies.shared.remember(message, in: store, id: id)
            content.categoryIdentifier = NotificationReplies.messageCategory
        }
        // Several messages of one server are stacked.
        content.threadIdentifier = store.activeBookmark?.id.uuidString ?? ""
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
    }
}
