import Foundation

@MainActor
final class LocalControl {
    static let shared = LocalControl()
    private var started = false
    private(set) var status = ""
    func start() {
        guard !started else { return }
        started = true
        status = startLocalControl()
        // Rust calls the listener from its socket thread whenever a command is
        // queued (and once at registration if any are already waiting), so the
        // queue is drained on demand instead of by a polling timer.
        setLocalCommandListener(listener: LocalCommandRelay())
    }
    fileprivate func drain() {
        let commands = takeLocalCommands()
        guard !commands.isEmpty else { return }
        guard let store = GlobalPTT.shared.activeStore ?? MumbleStore.activeStores.first(where: { $0.connectionStatus == .connected }) else { return }
        for command in commands { execute(command, store: store) }
    }
    private func execute(_ command: String, store: MumbleStore) {
        switch command {
        case "mute": store.setSelfMute(true)
        case "unmute": store.setSelfMute(false)
        case "togglemute": store.toggleSelfMute()
        case "deaf": store.setSelfDeaf(true)
        case "undeaf": store.setSelfDeaf(false)
        case "toggledeaf": store.toggleSelfDeaf()
        case "starttalking": store.audioEngine.setPushToTalkActive(true)
        case "stoptalking": store.audioEngine.setPushToTalkActive(false)
        default:
            let parts = command.split(separator: " ")
            if parts.count == 2, let id = UInt32(parts[1]) {
                if parts[0] == "join" { store.joinChannel(channelId: id) }
                if parts[0] == "listen" { store.client.setChannelListening(channelId: id, listening: !store.isListening(to: id)) }
            }
        }
    }
}

private final class LocalCommandRelay: LocalCommandListener, Sendable {
    func onLocalCommandsAvailable() {
        Task { @MainActor in LocalControl.shared.drain() }
    }
}
