import Foundation
import Observation

public struct WhisperPreset: Codable, Identifiable, Equatable, Sendable {
    public var id = UUID()
    public var name = "Whisper"
    public var serverKey = ""
    public var channelId: UInt32?
    public var group = ""
    public var children = false
    public var links = false
    public var userHashes: [String] = []
    public var shortcut: PTTKeybind?
}
public enum ShortcutCommand: String, Codable, CaseIterable, Identifiable, Sendable {
    case pushToMute = "Push to mute", toggleTransmission = "Toggle transmission", joinChannel = "Join channel", toggleListening = "Toggle channel listening"
    case toggleLink = "Toggle channel link", sendText = "Send text", sendClipboard = "Send clipboard"
    case volumeUp = "Volume up", volumeDown = "Volume down"
    case nextTransmitMode = "Next transmit mode", usePushToTalk = "Use push-to-talk", useVoiceActivity = "Use voice activity", useContinuous = "Use continuous"
    case showWindow = "Show window", minimalWindow = "Toggle minimal window", search = "Search", openSettings = "Open settings"
    public var id: String { rawValue }

    /// Whether the action belongs to a channel, and so to one server.
    public var needsChannel: Bool { self == .joinChannel || self == .toggleListening || self == .toggleLink }

    public var title: String {
        switch self {
        case .pushToMute: String(localized: "Push-to-mute")
        case .toggleTransmission: String(localized: "Start or stop transmitting")
        case .joinChannel: String(localized: "Join a channel")
        case .toggleListening: String(localized: "Listen to a channel, or stop")
        case .toggleLink: String(localized: "Link a channel with yours, or unlink it")
        case .sendText: String(localized: "Send a text to your channel")
        case .sendClipboard: String(localized: "Send the copied text to your channel")
        case .volumeUp: String(localized: "Volume up")
        case .volumeDown: String(localized: "Volume down")
        case .nextTransmitMode: String(localized: "Switch how you transmit")
        case .usePushToTalk: String(localized: "Use push-to-talk")
        case .useVoiceActivity: String(localized: "Use voice activity")
        case .useContinuous: String(localized: "Always transmit")
        case .showWindow: String(localized: "Show the server window")
        case .minimalWindow: String(localized: "Switch to the minimal window, or back")
        case .search: String(localized: "Search channels and users")
        case .openSettings: String(localized: "Open the settings")
        }
    }
}
public struct ActionShortcut: Codable, Identifiable, Equatable, Sendable {
    public var id = UUID()
    public var command: ShortcutCommand = .pushToMute
    public var serverKey = ""
    public var channelId: UInt32 = 0
    public var shortcut: PTTKeybind?
    /// What `.sendText` sends. Optional, so shortcuts saved by older versions still load.
    public var text: String?
}

/// Preferences that both apps share. Credentials are deliberately absent. Changes
/// are heard at once; the settings window keeps the old `values` for Cancel.
@Observable @MainActor
public final class ClientPreferences {
    public static let shared = ClientPreferences()

    /// The part edited in the settings window.
    public struct Values: Codable, Equatable, Sendable {
        public var bitrateKbps = 64
        public var packetDurationMs = 20
        public var forwardErrorCorrection = true
        public var minimumDistance = 1.0
        public var maximumDistance = 50.0
        public var farVolume = 0.0
        public var positionalBloom = 0.25
        public var manualPositionEnabled = false
        public var manualX = 0.0
        public var manualY = 0.0
        public var manualZ = 0.0
        public var manualHeading = 0.0
        public var manualContext = ""
        public var pluginPaths: [String] = []
        public var whisperPresets: [WhisperPreset] = []
        public var shortcuts: [ActionShortcut] = []
        public var whispersOnlyFromFriends = false

        // The names in the saved file.
        private enum CodingKeys: String, CodingKey {
            case bitrateKbps
            case packetDurationMs
            case forwardErrorCorrection = "fec"
            case minimumDistance = "minDistance"
            case maximumDistance = "maxDistance"
            case farVolume
            case positionalBloom = "bloom"
            case manualPositionEnabled = "manual"
            case manualX = "x"
            case manualY = "y"
            case manualZ = "z"
            case manualHeading = "heading"
            case manualContext = "context"
            case pluginPaths = "plugins"
            case whisperPresets = "presets"
            case shortcuts
            case whispersOnlyFromFriends
        }

        public init() {}

        /// Every key is optional, so values saved by another version still load.
        public init(from decoder: any Decoder) throws {
            let saved = try decoder.container(keyedBy: CodingKeys.self)
            func read<Value: Decodable>(_ key: CodingKeys, into value: inout Value) {
                if let stored = try? saved.decodeIfPresent(Value.self, forKey: key) { value = stored }
            }
            read(.bitrateKbps, into: &bitrateKbps)
            read(.packetDurationMs, into: &packetDurationMs)
            read(.forwardErrorCorrection, into: &forwardErrorCorrection)
            read(.minimumDistance, into: &minimumDistance)
            read(.maximumDistance, into: &maximumDistance)
            read(.farVolume, into: &farVolume)
            read(.positionalBloom, into: &positionalBloom)
            read(.manualPositionEnabled, into: &manualPositionEnabled)
            read(.manualX, into: &manualX)
            read(.manualY, into: &manualY)
            read(.manualZ, into: &manualZ)
            read(.manualHeading, into: &manualHeading)
            read(.manualContext, into: &manualContext)
            read(.pluginPaths, into: &pluginPaths)
            read(.whisperPresets, into: &whisperPresets)
            read(.shortcuts, into: &shortcuts)
            read(.whispersOnlyFromFriends, into: &whispersOnlyFromFriends)
        }
    }

    /// Kept for people, not part of the settings window.
    private struct People: Codable {
        var friends: Set<String>?
        var nicknames: [String: String]?
    }

    public var values = Values() { didSet { if values != oldValue { save() } } }
    public var friends: Set<String> = [] { didSet { save() } }
    public var nicknames: [String: String] = [:] { didSet { save() } }

    public var bitrateKbps: Int { get { values.bitrateKbps } set { values.bitrateKbps = newValue } }
    public var packetDurationMs: Int { get { values.packetDurationMs } set { values.packetDurationMs = newValue } }
    public var forwardErrorCorrection: Bool { get { values.forwardErrorCorrection } set { values.forwardErrorCorrection = newValue } }
    public var minimumDistance: Double { get { values.minimumDistance } set { values.minimumDistance = newValue } }
    public var maximumDistance: Double { get { values.maximumDistance } set { values.maximumDistance = newValue } }
    public var farVolume: Double { get { values.farVolume } set { values.farVolume = newValue } }
    public var positionalBloom: Double { get { values.positionalBloom } set { values.positionalBloom = newValue } }
    public var manualPositionEnabled: Bool { get { values.manualPositionEnabled } set { values.manualPositionEnabled = newValue } }
    public var manualX: Double { get { values.manualX } set { values.manualX = newValue } }
    public var manualY: Double { get { values.manualY } set { values.manualY = newValue } }
    public var manualZ: Double { get { values.manualZ } set { values.manualZ = newValue } }
    public var manualHeading: Double { get { values.manualHeading } set { values.manualHeading = newValue } }
    public var manualContext: String { get { values.manualContext } set { values.manualContext = newValue } }
    public var pluginPaths: [String] { get { values.pluginPaths } set { values.pluginPaths = newValue } }
    public var whisperPresets: [WhisperPreset] { get { values.whisperPresets } set { values.whisperPresets = newValue } }
    public var shortcuts: [ActionShortcut] { get { values.shortcuts } set { values.shortcuts = newValue } }
    public var whispersOnlyFromFriends: Bool { get { values.whispersOnlyFromFriends } set { values.whispersOnlyFromFriends = newValue } }

    private static let key = "Swimble_AdvancedPreferences"

    @ObservationIgnored private let defaults: UserDefaults

    init(defaults: UserDefaults = AppDefaults.standard) {
        self.defaults = defaults
        guard let data = defaults.data(forKey: Self.key) else { return }
        if let people = try? JSONDecoder().decode(People.self, from: data) {
            friends = people.friends ?? []
            nicknames = people.nicknames ?? [:]
        }
        if let saved = try? JSONDecoder().decode(Values.self, from: data) { values = saved }
    }

    private struct Saved: Encodable {
        let values: Values
        let people: People
        func encode(to encoder: any Encoder) throws {
            try values.encode(to: encoder)
            try people.encode(to: encoder)
        }
    }

    private func save() {
        if let data = try? JSONEncoder().encode(Saved(values: values, people: People(friends: friends, nicknames: nicknames))) {
            defaults.set(data, forKey: Self.key)
        }
        for store in MumbleStore.activeStores { apply(to: store) }
    }

    public func restoreDefaults(for tab: SettingsTab) {
        let factory = Values()
        switch tab {
        case .audioInput:
            values.bitrateKbps = factory.bitrateKbps
            values.packetDurationMs = factory.packetDurationMs
            values.forwardErrorCorrection = factory.forwardErrorCorrection
        case .audioOutput:
            var next = factory
            next.bitrateKbps = values.bitrateKbps
            next.packetDurationMs = values.packetDurationMs
            next.forwardErrorCorrection = values.forwardErrorCorrection
            next.pluginPaths = values.pluginPaths
            next.whisperPresets = values.whisperPresets
            next.shortcuts = values.shortcuts
            values = next
        case .shortcuts:
            values.whisperPresets = []
            values.shortcuts = []
        default: break
        }
    }

    public func apply(to store: MumbleStore) {
        store.client.acceptWhispersOnlyFrom(certificates: whispersOnlyFromFriends ? Array(friends) : nil)
        store.client.configureAudioQuality(bitrate: UInt32(max(6, min(128, bitrateKbps)) * 1000), packetMs: UInt32(packetDurationMs), fec: forwardErrorCorrection)
        store.client.configurePositioning(minimumDistance: Float(minimumDistance), maximumDistance: Float(maximumDistance), farVolume: Float(farVolume), bloom: Float(positionalBloom),
                                          manual: manualPositionEnabled, x: Float(manualX), y: Float(manualY), z: Float(manualZ), heading: Float(manualHeading), context: manualContext)
    }
    public func displayName(_ user: UserInfo) -> String { user.certHash.flatMap { nicknames[$0] }.flatMap { $0.isEmpty ? nil : $0 } ?? user.name }
    public func isFriend(_ user: UserInfo) -> Bool { user.certHash.map { friends.contains($0) } ?? false }
}
