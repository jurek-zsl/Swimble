import AVFAudio

/// The part of macOS that knows whether an app's microphone is muted, and
/// changes it when the user presses the stem of their AirPods.
protocol InputMuteSystem: Sendable {
    var isInputMuted: Bool { get }
    func setInputMuted(_ muted: Bool) throws
    func setInputMuteStateChangeHandler(_ handler: ((Bool) -> Bool)?) throws
}
extension AVAudioApplication: InputMuteSystem {}

/// Keeps muting in Swimble and muting on the headphones the same.
@MainActor
final class HeadphoneMute {
    static let shared = HeadphoneMute(system: AppDefaults.isTesting ? nil : AVAudioApplication.shared)

    private let system: (any InputMuteSystem)?
    private var isActive = false
    private var isApplying = false
    private var observer: NSObjectProtocol?
    /// What the headphones muted, and so also unmute.
    private var mutedSessions = NSHashTable<MumbleStore>.weakObjects()

    init(system: (any InputMuteSystem)?) { self.system = system }

    private var connected: [MumbleStore] { MumbleStore.activeStores.filter { $0.connectionStatus == .connected && !$0.isShutDown } }

    /// Swimble's state changed: tell macOS.
    func sync() {
        guard let system, !isApplying else { return }
        let stores = connected
        guard !stores.isEmpty else { return stop() }
        if !isActive { start(system) }
        let muted = stores.allSatisfy(\.isSelfMuted)
        if system.isInputMuted != muted { try? system.setInputMuted(muted) }
    }

    /// macOS's state changed. It can also be the echo of what we told it, so
    /// only the state now counts.
    func systemChanged() {
        guard let system, isActive else { return }
        let stores = connected, muted = system.isInputMuted
        guard !stores.isEmpty, muted != stores.allSatisfy(\.isSelfMuted) else { return }
        isApplying = true
        if muted {
            mutedSessions.removeAllObjects()
            for store in stores where !store.isSelfMuted { mutedSessions.add(store); store.setSelfMute(true) }
        } else {
            let before = stores.filter(mutedSessions.contains)
            let front = stores.first { $0 === GlobalPTT.shared.activeStore } ?? stores[0]
            for store in before.isEmpty ? [front] : before { store.setSelfMute(false) }
        }
        isApplying = false
    }

    private func start(_ system: any InputMuteSystem) {
        isActive = true
        try? system.setInputMuteStateChangeHandler(Self.handler())
        observer = NotificationCenter.default.addObserver(forName: AVAudioApplication.inputMuteStateChangeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.systemChanged() }
        }
    }

    private func stop() {
        guard isActive else { return }
        isActive = false
        mutedSessions.removeAllObjects()
        observer.map(NotificationCenter.default.removeObserver)
        observer = nil
        try? system?.setInputMuteStateChangeHandler(nil)
    }

    /// macOS calls this on a thread of its own.
    nonisolated private static func handler() -> (Bool) -> Bool {
        { _ in
            Task { @MainActor in HeadphoneMute.shared.systemChanged() }
            return true
        }
    }
}
