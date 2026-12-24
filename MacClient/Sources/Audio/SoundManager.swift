import AppKit
import Foundation

/// The short sounds of the app.
@MainActor
public final class SoundManager {
    public static let shared = SoundManager()

    /// Built-in sounds, by what they mean.
    public enum Cue: String, CaseIterable, Sendable {
        case on = "Pop"
        case off = "Basso"
        case deafened = "Funk"
        case undeafened = "Hero"
        case joined = "Tink"
        case left = "Bottle"
        case whisper = "Purr"
        case message = "Ping"
        case denied = "Sosumi"
        case notable = "Glass"
    }

    /// What a sound is about; each kind has its own volume.
    public enum Kind: Sendable { case ownAction, event }

    /// Takes the sound instead of the speakers, in tests.
    var output: ((_ name: String, _ volume: Float) -> Void)?

    private init() {}

    private func volume(of kind: Kind) -> Float {
        let settings = SettingsState.shared
        return Float(min(1, max(0, (kind == .event ? settings.eventVolumePercent : settings.cueVolumePercent) / 100)))
    }

    public func play(_ cue: Cue, as kind: Kind = .ownAction) {
        if let output { output(cue.rawValue, volume(of: kind)); return }
        // A sound that is still playing doesn't start again: many people joining
        // at once make one sound, not a wall of noise.
        guard let sound = NSSound(named: cue.rawValue) else { return }
        sound.volume = volume(of: kind)
        sound.play()
    }

    /// The sound for an event, unless the user turned that kind off.
    public func play(for notice: StoreNotice, settings: SettingsState) {
        guard settings.soundCuesEnabled else { return }
        if notice.event == .youMuted {
            guard settings.muteMicrophoneCue else { return }
            if settings.muteCuePath.isEmpty { play(Self.cue(for: notice)) } else { playSound(filePath: settings.muteCuePath) }
        } else if settings.soundfileMode == .customSound, !settings.customSoundFilePath.isEmpty {
            playSound(filePath: settings.customSoundFilePath, as: .event)
        } else {
            play(Self.cue(for: notice), as: .event)
        }
    }

    static func cue(for notice: StoreNotice) -> Cue {
        switch notice.event {
        case .connected: .undeafened
        case .disconnected, .warning: .off
        case .youWereKicked, .userKicked, .permissionDenied: .denied
        case .youWereMuted, .youMuted:
            if notice.isDeafen { notice.isOn == false ? .undeafened : .deafened } else { notice.isOn == false ? .on : .off }
        case .textMessage, .privateMessage: .message
        case .userJoinedChannel, .userConnected: .joined
        case .userLeftChannel, .userDisconnected: .left
        case .recording: .notable
        case .userMoved, .userStateChanged, .serverSuggestion, .information: .on
        }
    }

    public func playWhisper() {
        let settings = SettingsState.shared
        if settings.soundCuesEnabled, settings.whisperCueEnabled { play(.whisper, as: .event) }
    }

    public func playPrioritySpeaker(isActive: Bool) {
        if SettingsState.shared.soundCuesEnabled { play(isActive ? .notable : .on) }
    }

    public func playPermissionDenied() {
        if SettingsState.shared.soundCuesEnabled { play(.denied, as: .event) }
    }

    /// Sounds started from files, retained while they play.
    private var files: [NSSound] = []

    /// Plays a plugin sample at `volume` (0...1). Returns false if the file cannot be played.
    /// Plugin samples ignore the audio-cue switches: the plugin was enabled by the user.
    @discardableResult
    public func playSample(path: String, volume: Float) -> Bool {
        guard !path.isEmpty, let sound = NSSound(contentsOfFile: path, byReference: true) else { return false }
        sound.volume = max(0, min(1, volume))
        files.removeAll { !$0.isPlaying }
        if files.count >= 8 { files.removeFirst().stop() }
        files.append(sound)
        return sound.play()
    }

    @discardableResult
    public func playSound(filePath: String?, as kind: Kind = .ownAction) -> Bool {
        guard let filePath, !filePath.isEmpty else { return false }
        if let output { output(filePath, volume(of: kind)); return true }
        return playSample(path: filePath, volume: volume(of: kind))
    }
}
