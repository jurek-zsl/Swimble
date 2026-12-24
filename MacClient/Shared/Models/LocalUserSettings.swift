import Foundation
import Observation

/// What this user changed for one other person, on this device only.
public struct LocalUserSetting: Codable, Equatable, Sendable {
    /// 0…2; the core applies it to their voice.
    public var volume: Float = 1
    public var isMuted = false
    public var ignoresText = false
    /// Their messages arrive but are never read out.
    public var ignoresSpeech = false

    public init(volume: Float = 1, isMuted: Bool = false, ignoresText: Bool = false, ignoresSpeech: Bool = false) {
        self.volume = volume
        self.isMuted = isMuted
        self.ignoresText = ignoresText
        self.ignoresSpeech = ignoresSpeech
    }

    /// What the core should play them at.
    public var effectiveVolume: Float { isMuted ? 0 : volume }
    public var isDefault: Bool { self == LocalUserSetting() }
}

/// Local settings for people with a certificate, by its hash, like Mumble's own
/// client. Someone without one only has settings while they stay connected
/// (`MumbleStore`), because a session number is given to the next person.
@Observable @MainActor
public final class LocalUserSettings {
    public static let shared = LocalUserSettings()
    private(set) var byCertificate: [String: LocalUserSetting] = [:]
    @ObservationIgnored private let defaults: UserDefaults
    private static let key = "Swimble_LocalUserSettings"

    init(defaults: UserDefaults = AppDefaults.standard) {
        self.defaults = defaults
        if let data = defaults.data(forKey: Self.key),
           let saved = try? JSONDecoder().decode([String: LocalUserSetting].self, from: data) { byCertificate = saved }
    }

    subscript(hash: String) -> LocalUserSetting {
        get { byCertificate[hash] ?? LocalUserSetting() }
        set {
            byCertificate[hash] = newValue.isDefault ? nil : newValue
            if let data = try? JSONEncoder().encode(byCertificate) { defaults.set(data, forKey: Self.key) }
        }
    }
}

/// The channels this user listens to on each server and how loud, restored
/// after a reconnect.
@MainActor
final class ListenerPreferences {
    static let shared = ListenerPreferences()
    private let defaults: UserDefaults
    private static let key = "Swimble_ChannelListeners"
    /// Server -> channel -> volume.
    private(set) var byServer: [String: [UInt32: Float]] = [:]

    init(defaults: UserDefaults = AppDefaults.standard) {
        self.defaults = defaults
        if let data = defaults.data(forKey: Self.key),
           let saved = try? JSONDecoder().decode([String: [UInt32: Float]].self, from: data) { byServer = saved }
    }

    func listeners(server: String) -> [UInt32: Float] { byServer[server] ?? [:] }

    func set(_ listeners: [UInt32: Float], server: String) {
        guard !server.isEmpty, self.listeners(server: server) != listeners else { return }
        byServer[server] = listeners.isEmpty ? nil : listeners
        if let data = try? JSONEncoder().encode(byServer) { defaults.set(data, forKey: Self.key) }
    }
}
