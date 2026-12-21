import Foundation
import Observation

/// Pure conversions between Swimble's settings and the values Mumble plugins
/// expect (`MUMBLE_TM_*`, `MUMBLE_SK_*`).
public enum HostMirrorMapping {
    /// `MUMBLE_SK_*` keys plugins may write (`setMumbleSetting_double`).
    public enum SettingsKey {
        public static let voiceHold: Int32 = 0
        public static let vadSilenceThreshold: Int32 = 1
        public static let vadSpeechThreshold: Int32 = 2
        public static let positionalMinimumDistance: Int32 = 3
        public static let positionalMaximumDistance: Int32 = 4
        public static let positionalBloom: Int32 = 5
        public static let positionalMinimumVolume: Int32 = 6
    }

    /// `MUMBLE_TM_CONTINOUS` 0, `MUMBLE_TM_VOICE_ACTIVATION` 1, `MUMBLE_TM_PUSH_TO_TALK` 2.
    public static func mumbleTransmissionMode(_ mode: TransmitMode) -> Int32 {
        switch mode {
        case .continuous: return 0
        case .voiceActivity: return 1
        case .pushToTalk: return 2
        }
    }

    public static func transmitMode(fromMumble value: Int32) -> TransmitMode? {
        switch value {
        case 0: return .continuous
        case 1: return .voiceActivity
        case 2: return .pushToTalk
        default: return nil
        }
    }

    /// Mumble counts voice hold in 10 ms frames.
    public static func voiceHoldFrames(seconds: Double) -> Int64 { Int64((max(0, seconds) * 100).rounded()) }
    public static func voiceHoldSeconds(frames: Int64) -> Double { Double(max(0, frames)) / 100 }

    /// Mumble's amplitude VAD level is `1 + dB/96` (0 = -96 dB, 1 = 0 dB).
    public static func mumbleVadThreshold(decibels: Double) -> Double { min(1, max(0, 1 + decibels / 96)) }
    public static func decibels(mumbleVadThreshold value: Double) -> Double { (min(1, max(0, value)) - 1) * 96 }
}

/// Swift side of the host mirror (`plugin_host/host_mirror.rs`): pushes the
/// Swift-owned values plugins can read (transmission mode, VAD, voice hold,
/// positional settings, self mute/deaf, local mutes) and applies the
/// write-backs plugins request through `PluginUiDelegate.apply_setting`.
@MainActor
public final class HostMirror {
    public static let shared = HostMirror()
    private var manager: PluginManagerFfi?
    private init() {}

    func attach(manager: PluginManagerFfi) {
        self.manager = manager
        pushSettings()
        observeSettings()
    }

    // MARK: Swift → host

    /// Re-push whenever any mirrored setting changes (Observation, re-armed after each change).
    private func observeSettings() {
        withObservationTracking {
            let state = SettingsState.shared
            let preferences = ClientPreferences.shared
            _ = (state.transmitMode, state.voiceHold, state.silenceBelowDb, state.speechAboveDb)
            _ = (preferences.minimumDistance, preferences.maximumDistance, preferences.positionalBloom, preferences.farVolume)
        } onChange: {
            Task { @MainActor in
                HostMirror.shared.pushSettings()
                HostMirror.shared.observeSettings()
            }
        }
    }

    public func pushSettings() {
        guard let manager else { return }
        let state = SettingsState.shared
        let preferences = ClientPreferences.shared
        manager.setTransmissionMode(mode: HostMirrorMapping.mumbleTransmissionMode(state.transmitMode))
        manager.setVoiceHold(frames: HostMirrorMapping.voiceHoldFrames(seconds: state.voiceHold))
        manager.setVadThresholds(silence: HostMirrorMapping.mumbleVadThreshold(decibels: state.silenceBelowDb),
                                 speech: HostMirrorMapping.mumbleVadThreshold(decibels: state.speechAboveDb))
        manager.setPositionalSettings(minDistance: preferences.minimumDistance, maxDistance: preferences.maximumDistance,
                                      bloom: preferences.positionalBloom, minVolume: preferences.farVolume)
    }

    /// The window whose self state plugins see (Mumble has one global state).
    private var focusedStore: MumbleStore? {
        GlobalPTT.shared.activeStore ?? MumbleStore.activeStores.first
    }

    /// Self mute/deaf of the focused window (Mumble has one global state).
    public func pushSelfState(from store: MumbleStore) {
        manager?.setSelfMuteDeaf(muted: store.isSelfMuted || store.isSelfDeafened, deafened: store.isSelfDeafened)
    }

    // MARK: host → Swift (write-backs)

    /// Apply a plugin write-back (`apply_setting`). The result is echoed to
    /// the mirror by the regular push paths.
    public func apply(key: String, valueJSON: String) {
        let value = PluginJSON.parse(valueJSON)
        switch key {
        case "self_mute":
            // Only the focused window: it is the one plugins read from
            // (`pushSelfState`), and other windows keep their own choice.
            guard let muted = value?.boolValue, let store = focusedStore,
                  store.isSelfMuted != muted || (!muted && store.isSelfDeafened) else { return }
            if !muted && store.isSelfDeafened { store.setSelfDeaf(false) }
            store.setSelfMute(muted)
        case "self_deaf":
            guard let deafened = value?.boolValue, let store = focusedStore,
                  store.isSelfDeafened != deafened else { return }
            store.setSelfDeaf(deafened)
        case "transmission_mode":
            guard let raw = value?.intValue, let mode = HostMirrorMapping.transmitMode(fromMumble: Int32(clamping: raw)) else { return }
            let state = SettingsState.shared
            state.transmitMode = mode
            reconfigureAudio(state)
        case "local_mute":
            guard let obj = value?.objectValue, let conn = obj["conn"]?.intValue, let session = obj["session"]?.intValue,
                  let muted = obj["muted"]?.boolValue, let store = PluginCenter.shared.store(forConnection: Int32(clamping: conn)) else { return }
            store.setUserLocallyMuted(sessionId: UInt32(clamping: session), muted: muted)
        case "mic_activation_override":
            guard let active = value?.boolValue else { return }
            for store in MumbleStore.activeStores { (store.audioEngine as? MacAudioEngine)?.pluginMicActivationOverride = active }
        default:
            guard key.hasPrefix("mumble_setting:"), let settingKey = Int32(key.dropFirst("mumble_setting:".count)),
                  let number = value?.doubleValue else { return }
            applyMumbleSetting(settingKey, number)
        }
    }

    private func applyMumbleSetting(_ key: Int32, _ value: Double) {
        let state = SettingsState.shared
        let preferences = ClientPreferences.shared
        switch key {
        case HostMirrorMapping.SettingsKey.vadSilenceThreshold:
            state.silenceBelowDb = HostMirrorMapping.decibels(mumbleVadThreshold: value)
            reconfigureAudio(state)
        case HostMirrorMapping.SettingsKey.vadSpeechThreshold:
            state.speechAboveDb = HostMirrorMapping.decibels(mumbleVadThreshold: value)
            reconfigureAudio(state)
        case HostMirrorMapping.SettingsKey.positionalMinimumDistance: preferences.minimumDistance = value
        case HostMirrorMapping.SettingsKey.positionalMaximumDistance: preferences.maximumDistance = value
        case HostMirrorMapping.SettingsKey.positionalBloom: preferences.positionalBloom = value
        case HostMirrorMapping.SettingsKey.positionalMinimumVolume: preferences.farVolume = value
        default: break
        }
    }

    private func reconfigureAudio(_ state: SettingsState) {
        for store in MumbleStore.activeStores { (store.audioEngine as? MacAudioEngine)?.configureFromSettings(state: state) }
        state.saveToUserDefaults()
        pushSettings()
    }
}
