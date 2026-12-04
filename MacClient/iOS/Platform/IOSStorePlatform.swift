import AudioToolbox
import UIKit
import UserNotifications

/// iOS implementation of `StorePlatform`. Event cues follow `IOSEventNotifier`'s
/// decisions: system sounds while the app is in front, local notification banners
/// while it is not. The unread chat count goes on the app icon only while the app
/// is backgrounded; coming back to the foreground clears it and the delivered banners.
@MainActor
final class IOSStorePlatform: StorePlatform {
    /// The concrete settings object, shared with the settings screen.
    let iosSettings = IOSSettings()
    var settings: any StoreSettings { iosSettings }
    private weak var focusedStore: MumbleStore?

    private let notifier = IOSEventNotifier()
    private let presenter = NotificationPresenter()
    private var observers: [NSObjectProtocol] = []
    /// Notification permission is asked once per launch, the first time a connection succeeds.
    private var didRequestAuthorization = false
    /// Latest unread chat count from the store, shown on the icon once backgrounded.
    private var unreadCount = 0
    /// One "Disconnected" banner per drop: failed auto-reconnect attempts report the
    /// same event again and must not re-alert. Reset by a connection or by returning to the app.
    private var disconnectBannerPosted = false

    private static let disconnectedNotificationID = "swimble.disconnected"
    private static let chatThreadID = "swimble.chat"

    var isAppActive: Bool { UIApplication.shared.applicationState == .active }
    var pttFocusedStore: MumbleStore? { focusedStore }

    init() {
        // Banners are only posted while the app is not active, but a notification can land
        // while it is `.inactive` or just became active; show it rather than swallow it.
        UNUserNotificationCenter.current().delegate = presenter
        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.appBecameActive() }
        })
        observers.append(center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.applyBadge() }
        })
    }

    isolated deinit {
        for token in observers { NotificationCenter.default.removeObserver(token) }
    }

    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine {
        IOSAudioEngine(client: client)
    }

    func focusPTT(on store: MumbleStore?) {
        focusedStore = store
    }

    func setUnreadBadge(_ count: Int?) {
        unreadCount = count ?? 0
        applyBadge()
    }

    func performHaptic() {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
    }

    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?) {
        if eventName == "Connected" {
            disconnectBannerPosted = false
            requestNotificationAuthorizationIfNeeded()
        }
        var detail = detail
        if eventName == "Disconnected" {
            // The user's own disconnect is not news.
            guard !store.isUserInitiatedDisconnect else { return }
            detail = "Disconnected from \(store.activeBookmark?.name ?? "server")"
        }
        let myName = store.users.first { $0.sessionId == store.mySessionId }?.name ?? ""
        let decision = notifier.decide(eventName: eventName, detail: detail, isAppActive: isAppActive,
                                       settings: iosSettings, myName: myName)
        switch decision {
        case .none:
            break
        case .sound(let id):
            AudioServicesPlaySystemSound(id)
        case .banner(let title, let body):
            let isDisconnect = eventName == "Disconnected"
            if isDisconnect {
                guard !disconnectBannerPosted else { return }
                disconnectBannerPosted = true
            }
            postBanner(title: title, body: body, isDisconnect: isDisconnect)
        }
    }

    func playWhisperCue() {
        AudioServicesPlaySystemSound(IOSEventNotifier.whisperCueSound)
    }

    func playPrioritySpeakerCue(isActive: Bool) {
        AudioServicesPlaySystemSound(IOSEventNotifier.prioritySpeakerCueSound(isActive: isActive))
    }

    func speak(_ text: String) {}

    // MARK: - Notifications and badge

    private func postBanner(title: String, body: String, isDisconnect: Bool) {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        // Message banners stack in one thread; the disconnect banner replaces itself.
        content.threadIdentifier = isDisconnect ? Self.disconnectedNotificationID : Self.chatThreadID
        let request = UNNotificationRequest(
            identifier: isDisconnect ? Self.disconnectedNotificationID : UUID().uuidString,
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request) { _ in }
    }

    /// Asks for alert, sound and badge once, and only while the user hasn't decided yet.
    private func requestNotificationAuthorizationIfNeeded() {
        guard !didRequestAuthorization else { return }
        didRequestAuthorization = true
        Task {
            let center = UNUserNotificationCenter.current()
            guard await center.notificationSettings().authorizationStatus == .notDetermined else { return }
            _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
        }
    }

    private func applyBadge() {
        let count = IOSEventNotifier.badgeCount(unread: unreadCount, isAppActive: isAppActive)
        UNUserNotificationCenter.current().setBadgeCount(count)
    }

    private func appBecameActive() {
        disconnectBannerPosted = false
        UNUserNotificationCenter.current().removeAllDeliveredNotifications()
        applyBadge()
    }
}

/// Lets a banner that arrives while the app is `.inactive` still appear.
private final class NotificationPresenter: NSObject, UNUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: UNUserNotificationCenter,
                                willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }
}
