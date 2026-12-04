import AVFoundation
import Observation
import SwiftUI

/// Whether the app may record from the microphone.
enum MicPermissionState: Equatable, Sendable {
    case undetermined, granted, denied
}

/// Reads and requests microphone permission. Tests use a fake.
@MainActor
protocol MicrophonePermissionProviding: AnyObject {
    var current: MicPermissionState { get }
    /// Shows the system prompt (only while undetermined); true when granted.
    func request() async -> Bool
}

/// The system microphone permission.
@MainActor
final class SystemMicrophonePermission: MicrophonePermissionProviding {
    var current: MicPermissionState {
        switch AVAudioApplication.shared.recordPermission {
        case .granted: .granted
        case .denied: .denied
        case .undetermined: .undetermined
        @unknown default: .undetermined
        }
    }

    func request() async -> Bool {
        await AVAudioApplication.requestRecordPermission()
    }
}

/// An engine that can rebuild its graph once the microphone becomes available
/// (it started listen-only while access was off or undecided).
@MainActor
protocol MicrophoneAccessRestarting: AnyObject {
    func restartForMicrophoneAccess()
}

/// State and actions behind the voice bar: push-to-talk (hold or toggle),
/// mute/deafen and the microphone-permission banner. One per process, shared
/// by every window; it guarantees push-to-talk never stays on when the scene
/// leaves the foreground, the connection drops, audio is interrupted, the
/// transmit mode changes or the control goes away.
@Observable
@MainActor
final class VoiceBarModel {
    @ObservationIgnored private let store: MumbleStore
    @ObservationIgnored private let settings: IOSSettings
    @ObservationIgnored private let permission: any MicrophonePermissionProviding
    @ObservationIgnored private let notificationCenter: NotificationCenter
    @ObservationIgnored private var observers: [NSObjectProtocol] = []

    /// Push-to-talk is on (held, or toggled on).
    private(set) var isPTTActive = false
    private(set) var micPermission: MicPermissionState
    /// A hardware-keyboard text field has focus, so Space types instead of talking.
    /// The chat field sets this.
    var isTextEntryFocused = false
    /// The permission check in progress, if any (tests await it).
    @ObservationIgnored private(set) var permissionCheck: Task<Void, Never>?

    init(store: MumbleStore, settings: IOSSettings,
         permission: any MicrophonePermissionProviding = SystemMicrophonePermission(),
         notificationCenter: NotificationCenter = .default) {
        self.store = store
        self.settings = settings
        self.permission = permission
        self.notificationCenter = notificationCenter
        self.micPermission = permission.current
        observeInterruptions()
    }

    isolated deinit {
        for token in observers { notificationCenter.removeObserver(token) }
    }

    private var engine: any VoiceAudioEngine { store.audioEngine }

    var showsMicBanner: Bool { micPermission == .denied }
    var showsPTTButton: Bool { settings.transmitMode == .pushToTalk }

    // MARK: Push-to-talk

    /// Finger (or Space) down on the talk control.
    func pttPressed() {
        guard settings.transmitMode == .pushToTalk else { return }
        switch settings.pttStyle {
        case .hold: setPTT(true)
        case .toggle: setPTT(!isPTTActive)
        }
    }

    /// Finger (or Space) up. Ends a hold; a toggle stays as it is.
    func pttReleased() {
        guard settings.pttStyle == .hold else { return }
        setPTT(false)
    }

    /// VoiceOver's activate action: flips push-to-talk in either style, since a
    /// VoiceOver user can't easily hold the control.
    func pttAccessibilityActivate() {
        guard settings.transmitMode == .pushToTalk else { return }
        setPTT(!isPTTActive)
    }

    /// The talk control left the screen: a hold can't outlive it.
    func pttControlDisappeared() {
        if settings.pttStyle == .hold { releasePTT() }
    }

    /// Transmit mode or push-to-talk style changed. The engine transmits while
    /// its PTT flag is set in any mode, so leaving push-to-talk must clear it.
    func pttSettingsChanged() {
        releasePTT()
    }

    func scenePhaseChanged(_ phase: ScenePhase) {
        switch phase {
        case .active:
            // Back from Settings, maybe with the microphone turned on.
            checkMicrophonePermission(requestIfUndetermined: false)
        case .inactive, .background:
            releasePTT()
        @unknown default:
            releasePTT()
        }
    }

    /// Call on every connection status change.
    func connectionStatusChanged(_ status: ConnectionStatus) {
        if status != .connected { releasePTT() }
        if status == .connecting || status == .connected {
            checkMicrophonePermission(requestIfUndetermined: true)
        }
    }

    /// Hardware keyboard Space. Returns whether the key was used.
    func spaceKey(isDown: Bool) -> Bool {
        guard !isTextEntryFocused, settings.transmitMode == .pushToTalk else { return false }
        if isDown { pttPressed() } else { pttReleased() }
        return true
    }

    private func releasePTT() {
        // Always tell the engine: it may still hold a press the model lost track of.
        engine.setPushToTalkActive(false)
        if isPTTActive {
            isPTTActive = false
            hapticIfEnabled()
        }
    }

    private func setPTT(_ active: Bool) {
        engine.setPushToTalkActive(active)
        guard isPTTActive != active else { return }
        isPTTActive = active
        hapticIfEnabled()
    }

    private func hapticIfEnabled() {
        if settings.hapticFeedbackEnabled { MumbleStore.platform.performHaptic() }
    }

    // MARK: Mute and deafen

    func toggleMute() { store.toggleSelfMute() }
    func toggleDeafen() { store.toggleSelfDeaf() }

    // MARK: Microphone permission

    /// Reads the permission, asking once if it's undecided. Never holds up or
    /// cancels the connection: without the microphone the session is listen-only.
    private func checkMicrophonePermission(requestIfUndetermined: Bool) {
        guard permissionCheck == nil else { return }
        let state = permission.current
        guard state == .undetermined, requestIfUndetermined else {
            updateMicPermission(state)
            return
        }
        permissionCheck = Task { [weak self] in
            guard let self else { return }
            let granted = await self.permission.request()
            self.updateMicPermission(granted ? .granted : .denied)
            self.permissionCheck = nil
        }
    }

    private func updateMicPermission(_ state: MicPermissionState) {
        let gained = state == .granted && micPermission != .granted
        if micPermission != state { micPermission = state }
        // The engine may have started listen-only; rebuild it so the microphone
        // is captured without reconnecting. The engine ignores this when idle.
        if gained { (engine as? MicrophoneAccessRestarting)?.restartForMicrophoneAccess() }
    }

    // MARK: Audio interruptions

    /// The engine drops push-to-talk when a call or Siri interrupts audio; follow
    /// it so a toggle doesn't look on while nothing is sent.
    private func observeInterruptions() {
        observers.append(notificationCenter.addObserver(
            forName: AVAudioSession.interruptionNotification, object: AVAudioSession.sharedInstance(), queue: .main
        ) { [weak self] note in
            let type = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt)
                .flatMap(AVAudioSession.InterruptionType.init)
            guard type == .began else { return }
            MainActor.assumeIsolated { self?.releasePTT() }
        })
    }
}
