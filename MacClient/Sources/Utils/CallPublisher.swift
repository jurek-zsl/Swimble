import Foundation
import Observation
import WidgetKit

/// Tells the widgets and the Control Center buttons about the call, and does what they ask.
@MainActor
final class CallPublisher {
    static let shared = CallPublisher()
    private let link: CallLink?
    private var published: CallState?
    private var isWaiting = false

    init(link: CallLink? = AppDefaults.isTesting ? nil : .shared) { self.link = link }

    func start() {
        guard let link else { return }
        // Left behind by a crash.
        link.publish(nil)
        _ = link.takeRequest()
        CFNotificationCenterAddObserver(CFNotificationCenterGetDarwinNotifyCenter(), nil, { _, _, _, _, _ in
            Task { @MainActor in CallPublisher.shared.handleRequest() }
        }, link.requestName as CFString, nil, .deliverImmediately)
        observe()
        reload()
    }

    static func state(of store: MumbleStore?) -> CallState? {
        guard let store, store.connectionStatus == .connected, let channel = store.myChannel else { return nil }
        let others = store.users.filter { $0.channelId == channel.id && $0.sessionId != store.mySessionId }
        return CallState(server: store.sessionTitle, channel: channel.name, people: others.map(store.displayName).sorted(),
                         isMuted: store.isSelfMuted, isDeafened: store.isSelfDeafened)
    }

    /// Publishes now and after each change; many at once count as one.
    private func observe() {
        let state = withObservationTracking { Self.state(of: GlobalPTT.shared.activeStore) } onChange: {
            Task { @MainActor in CallPublisher.shared.changed() }
        }
        guard state != published else { return }
        published = state
        link?.publish(state)
        reload()
    }

    private func changed() {
        guard !isWaiting else { return }
        isWaiting = true
        Task {
            try? await Task.sleep(for: .milliseconds(200))
            isWaiting = false
            observe()
        }
    }

    private func reload() {
        WidgetCenter.shared.reloadAllTimelines()
        ControlCenter.shared.reloadAllControls()
    }

    func handleRequest(store: MumbleStore? = GlobalPTT.shared.activeStore) {
        guard let link, let request = link.takeRequest(), let store, store.connectionStatus == .connected else { return }
        if let mute = request.mute, mute != store.isSelfMuted { store.setSelfMute(mute) }
        if let deafen = request.deafen, deafen != store.isSelfDeafened { store.setSelfDeaf(deafen) }
        published = Self.state(of: store)
        link.publish(published)
        reload()
    }

    func quitting() {
        guard let link else { return }
        link.publish(nil)
        reload()
    }
}
