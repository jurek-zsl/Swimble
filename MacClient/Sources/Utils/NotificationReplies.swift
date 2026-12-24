import AppKit
import UserNotifications

/// Answers a message from its notification, and opens its chat on a click.
@MainActor
final class NotificationReplies: NSObject, UNUserNotificationCenterDelegate {
    static let shared = NotificationReplies()
    static let messageCategory = "message", replyAction = "reply"

    private struct Pending {
        weak var store: MumbleStore?
        let server: UUID?
        let message: ChatMessage
    }
    /// What the notifications that can still be answered are about, oldest first.
    private var pending: [(id: String, about: Pending)] = []

    func start() {
        let center = UNUserNotificationCenter.current()
        let reply = UNTextInputNotificationAction(identifier: Self.replyAction, title: String(localized: "Reply"), options: [],
                                                  textInputButtonTitle: String(localized: "Send"), textInputPlaceholder: String(localized: "Message"))
        center.setNotificationCategories([UNNotificationCategory(identifier: Self.messageCategory, actions: [reply], intentIdentifiers: [])])
        center.delegate = self
    }

    func remember(_ message: ChatMessage, in store: MumbleStore, id: String) {
        pending.append((id, Pending(store: store, server: store.activeBookmark?.id, message: message)))
        if pending.count > 200 { pending.removeFirst() }
    }

    /// Sends the answer, or returns why it wasn't sent.
    func answer(_ text: String, to id: String) -> String? {
        guard let about = pending.first(where: { $0.id == id })?.about, let store = about.store, !store.isShutDown,
              store.activeBookmark?.id == about.server else { return String(localized: "You are no longer connected to that server.") }
        return store.reply(text, to: about.message)
    }

    func open(_ id: String) {
        guard let store = pending.first(where: { $0.id == id })?.about.store, !store.isShutDown else { return }
        SessionWindows.bringForward(store)
    }

    private func reportFailure(_ reason: String, text: String) {
        let content = UNMutableNotificationContent()
        content.title = String(localized: "Your reply wasn't sent")
        content.subtitle = reason
        content.body = text
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let id = response.notification.request.identifier, action = response.actionIdentifier
        let text = (response as? UNTextInputNotificationResponse)?.userText
        await MainActor.run {
            if action == Self.replyAction, let text {
                if let reason = answer(text, to: id) { reportFailure(reason, text: text) }
            } else if action == UNNotificationDefaultActionIdentifier {
                open(id)
            }
        }
    }
}
