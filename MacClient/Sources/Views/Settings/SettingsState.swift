import SwiftUI
import AppKit

// MARK: - Enums for Settings

public enum LoopbackMode: String, CaseIterable, Identifiable, Sendable {
    case none = "None"
    case local = "Local Test"
    case server = "Server Test"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .none: String(localized: "Off")
        case .local: String(localized: "On this Mac")
        case .server: String(localized: "Through the server")
        }
    }

    /// The core's number for this mode.
    var coreMode: UInt32 {
        switch self {
        case .none: 0
        case .local: 1
        case .server: 2
        }
    }
}

public enum SoundfileMode: String, CaseIterable, Identifiable, Sendable {
    case defaultSound = "Default"
    case customSound = "Custom sound file"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .defaultSound: String(localized: "Different sounds")
        case .customSound: String(localized: "One sound file for everything")
        }
    }
}

public enum RecordingFileFormat: String, CaseIterable, Identifiable, Sendable {
    case wav, flac

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .wav: String(localized: "WAV")
        case .flac: String(localized: "FLAC (same quality, smaller)")
        }
    }
}

public enum ProxyChoice: String, CaseIterable, Identifiable, Sendable {
    case none, http, socks5

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .none: String(localized: "None")
        case .http: String(localized: "HTTP (CONNECT)")
        case .socks5: String(localized: "SOCKS5")
        }
    }

    var kind: ProxyKind {
        switch self {
        case .none: .none
        case .http: .http
        case .socks5: .socks5
        }
    }
}

public enum OverlayPositionPreset: String, CaseIterable, Identifiable, Sendable {
    case topLeft = "Top-Left"
    case topRight = "Top-Right"
    case bottomLeft = "Bottom-Left"
    case bottomRight = "Bottom-Right"
    case custom = "Custom"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .topLeft: String(localized: "Top left")
        case .topRight: String(localized: "Top right")
        case .bottomLeft: String(localized: "Bottom left")
        case .bottomRight: String(localized: "Bottom right")
        case .custom: String(localized: "Where you dragged it")
        }
    }
}

// MARK: - Data Models for Tables

/// What happens for one kind of event.
public struct EventNotificationItem: Identifiable, Sendable, Codable, Equatable {
    public var id: String { eventName }
    /// `StoreEvent.rawValue`; saved.
    public var eventName: String
    public var console: Bool
    public var notification: Bool
    public var tts: Bool
    public var soundfile: Bool

    public var title: String { StoreEvent(rawValue: eventName)?.title ?? eventName }

    public init(eventName: String, console: Bool = true, notification: Bool = true, tts: Bool = false, soundfile: Bool = true) {
        self.eventName = eventName
        self.console = console
        self.notification = notification
        self.tts = tts
        self.soundfile = soundfile
    }

    static func standard(_ event: StoreEvent) -> EventNotificationItem {
        switch event {
        case .connected, .disconnected, .userJoinedChannel, .userLeftChannel:
            EventNotificationItem(eventName: event.rawValue)
        case .youWereKicked, .youWereMuted, .textMessage, .privateMessage, .userKicked, .permissionDenied, .recording:
            EventNotificationItem(eventName: event.rawValue, tts: true)
        case .youMuted:
            EventNotificationItem(eventName: event.rawValue, notification: false)
        case .warning:
            EventNotificationItem(eventName: event.rawValue, notification: true, tts: false, soundfile: false)
        case .userMoved, .userConnected, .userDisconnected, .userStateChanged, .serverSuggestion, .information:
            EventNotificationItem(eventName: event.rawValue, notification: false, soundfile: false)
        }
    }

    /// The saved choices, with a row for every event this version knows, in its order.
    static func merged(_ saved: [EventNotificationItem]) -> [EventNotificationItem] {
        let byName = Dictionary(saved.map { ($0.eventName, $0) }, uniquingKeysWith: { first, _ in first })
        return StoreEvent.allCases.map { byName[$0.rawValue] ?? .standard($0) }
    }
}

// MARK: - Settings State Store

/// All settings of the Mac app. Every window edits this one draft, so two windows
/// can't overwrite each other. Edits are saved by `applyToAll()` and undone by
/// `revert()`; the draft also covers `ClientPreferences` and the key bindings.
@Observable
@MainActor
public final class SettingsState: StoreSettings {
    public static let shared = SettingsState()

    // 1. Audio Input
    public var audioInputDevice: String = ""
    public var transmitMode: TransmitMode = .voiceActivity
    public var voiceHold: Double = 0.20
    public var silenceBelowDb: Double = -50.0
    public var speechAboveDb: Double = -35.0
    public var pttHoldTime: Double = 0.05
    /// Double-push window in seconds; 0 disables. Double-tapping PTT latches transmission until the next push.
    public var pttDoublePushTime: Double = 0.0
    public var pttAudioCue: Bool = false
    public var pttOnCuePath: String = ""
    public var pttOffCuePath: String = ""
    public var maxAmplification: Double = 2.0
    public var echoCancellation: Bool = true
    public var airPodsAudioLockEnabled: Bool = true
    public var muteMicrophoneCue: Bool = true
    public var muteCuePath: String = ""
    public var highlightMicIconWhenOpen: Bool = true
    public var idleActionTimeoutMinutes: Int = 5
    public var idleActionType: IdleActionType = .doNothing
    /// Where the AFK action moves you: a channel name or a path like "Lobby/AFK".
    public var afkChannelName: String = "AFK"
    public var undoIdleActionOnActivity: Bool = true

    // 2. Audio Output
    public var audioOutputDevice: String = ""
    public var defaultJitterBufferMs: Double = 10.0
    public var outputVolumePercent: Double = 100.0
    public var audioDuckingEnabled: Bool = false
    public var hapticFeedbackEnabled: Bool = true
    public var spatialAudioEnabled: Bool = false
    public var mumbleLinkEnabled: Bool = false
    /// Empty: the Swimble folder in Music.
    public var recordingFolderPath: String = ""
    public var recordingFormat: RecordingFileFormat = .wav
    public var recordsSpeakersSeparately: Bool = false
    public var loopbackMode: LoopbackMode = .none
    public var liveCaptions: Bool = false
    /// Empty: the language of the system.
    public var captionLanguage: String = ""

    // 3. User Interface
    public var accentColorName: String = "Cyan" {
        didSet { for store in MumbleStore.activeStores where store.accentColorName != accentColorName { store.accentColorName = accentColorName } }
    }
    public var uiTheme: String = "System Default"
    public var displayQuitConfirmation: Bool = false
    public var includeUnreadCountInTaskbar: Bool = true
    public var userSort: UserSortMode = .alphabetically
    public var hoverUserShowsVolume: Bool = true
    public var alwaysShowChannelUserCount: Bool = true
    public var filterHidesEmptyChannels: Bool = false
    public var showsNicknamesOnly: Bool = true
    public var usesMinimalWindow: Bool = false
    public var keepsMinimalWindowInFront: Bool = true
    public var showTalkingStatusInTray: Bool = true
    public var showUserNameWhenTalking: Bool = false
    public var highlightFavoriteEntriesOnTop: Bool = true

    // 4. Shortcuts
    public var enableGlobalShortcuts: Bool = true
    public var handleSideMouseButtons: Bool = true

    // 5. Network
    public var useTcpCompatibilityMode: Bool = false
    public var reconnectAutomatically: Bool = true
    public var autoConnectLastUsedServer: Bool = false
    public var doNotEmbedExternalImages: Bool = false
    public var clearUserCommentsOnExit: Bool = false
    public var clearChatWindowOnExit: Bool = false
    public var hideOsInfoFromServers: Bool = false
    public var prioritizesVoice: Bool = true
    public var checkForUpdatesOnStartup: Bool = true

    public var proxyKind: ProxyChoice = .none
    public var proxyHost: String = ""
    public var proxyPort: Int = 1080
    public var proxyUsername: String = ""
    /// Kept in the Keychain, never in the preferences.
    public var proxyPassword: String = ""

    // 6. Messages
    /// What happens for each kind of event, in the order of `StoreEvent`.
    public var eventsMatrix: [EventNotificationItem] = StoreEvent.allCases.map(EventNotificationItem.standard)
    public var soundCuesEnabled: Bool = true
    public var whisperCueEnabled: Bool = true
    /// Sounds for what the user does, and for what happens on the server.
    public var cueVolumePercent: Double = 100.0
    public var eventVolumePercent: Double = 100.0
    public var soundfileMode: SoundfileMode = .defaultSound
    public var customSoundFilePath: String = ""
    public var ttsEnabled: Bool = false
    public var ttsReadsMessages: Bool = true
    public var ttsReadsActivity: Bool = true
    public var ttsRate: Double = 0.5
    /// Empty: the voice of the system language.
    public var ttsVoiceIdentifier: String = ""
    public var ttsVolumePercent: Double = 85.0
    public var ttsLengthThreshold: Int = 150
    public var ttsReadMessageText: Bool = true
    public var ttsSaysWhoWrote: Bool = true
    public var ttsSaysWhenPrivate: Bool = false
    public var ttsReadsOwnMessages: Bool = false
    public var maxChatBlockCount: Int = 5000
    public var savesChatHistory: Bool = false

    // 7. Overlay
    public var overlayEnabled: Bool = false
    public var overlayPositionPreset: OverlayPositionPreset = .topRight
    public var showFpsCounter: Bool = false
    public var showCurrentTime: Bool = false
    public var overlayColorHex: String = "#00E5FF"

    // MARK: Table of settings

    /// One setting: where it is saved, which tab resets it, and how to copy it.
    private struct Field {
        let tab: SettingsTab
        let path: PartialKeyPath<SettingsState>
        let load: @MainActor (SettingsState, UserDefaults) -> Void
        let save: @MainActor (SettingsState, UserDefaults) -> Void
        let copy: @MainActor (_ from: SettingsState, _ to: SettingsState) -> Void
        let isEqual: @MainActor (SettingsState, SettingsState) -> Bool
    }

    private static func field<Value: Equatable & Sendable>(_ tab: SettingsTab, _ key: String, _ path: ReferenceWritableKeyPath<SettingsState, Value>) -> Field {
        field(tab, key, path, encode: { $0 }, decode: { $0 as? Value })
    }

    private static func field<Value: RawRepresentable & Equatable & Sendable>(_ tab: SettingsTab, _ key: String, _ path: ReferenceWritableKeyPath<SettingsState, Value>) -> Field where Value.RawValue == String {
        field(tab, key, path, encode: \.rawValue, decode: { ($0 as? String).flatMap(Value.init(rawValue:)) })
    }

    private static func field<Value: Equatable & Sendable>(_ tab: SettingsTab, _ key: String, _ path: ReferenceWritableKeyPath<SettingsState, Value>,
                                                encode: @escaping @Sendable (Value) -> Any?, decode: @escaping @Sendable (Any) -> Value?) -> Field {
        Field(tab: tab, path: path,
              load: { state, defaults in if let value = defaults.object(forKey: key).flatMap(decode) { state[keyPath: path] = value } },
              save: { state, defaults in defaults.set(encode(state[keyPath: path]), forKey: key) },
              copy: { from, to in to[keyPath: path] = from[keyPath: path] },
              isEqual: { $0[keyPath: path] == $1[keyPath: path] })
    }

    /// Every saved setting. A property missing here is neither saved nor undone.
    private static let fields: [Field] = [
        field(.audioInput, "Swimble_AudioInputDevice", \.audioInputDevice),
        field(.audioInput, "Swimble_TransmitMode", \.transmitMode),
        field(.audioInput, "Swimble_VoiceHold", \.voiceHold),
        field(.audioInput, "Swimble_SilenceBelowDb", \.silenceBelowDb),
        field(.audioInput, "Swimble_SpeechAboveDb", \.speechAboveDb),
        field(.audioInput, "Swimble_PttHold", \.pttHoldTime),
        field(.audioInput, "Swimble_PttDoublePush", \.pttDoublePushTime),
        field(.audioInput, "Swimble_PttAudioCue", \.pttAudioCue),
        field(.audioInput, "Swimble_PttOnCuePath", \.pttOnCuePath),
        field(.audioInput, "Swimble_PttOffCuePath", \.pttOffCuePath),
        field(.audioInput, "Swimble_MaxAmplification", \.maxAmplification),
        field(.audioInput, "Swimble_EchoCancellation", \.echoCancellation),
        field(.audioInput, "Swimble_AirPodsAudioLock", \.airPodsAudioLockEnabled),
        field(.audioInput, "Swimble_MuteMicCue", \.muteMicrophoneCue),
        field(.audioInput, "Swimble_MuteCuePath", \.muteCuePath),
        field(.audioInput, "Swimble_HighlightMic", \.highlightMicIconWhenOpen),
        field(.audioInput, "Swimble_IdleTimeout", \.idleActionTimeoutMinutes),
        field(.audioInput, "Swimble_IdleAction", \.idleActionType),
        field(.audioInput, "Swimble_AfkChannel", \.afkChannelName),
        field(.audioInput, "Swimble_UndoIdle", \.undoIdleActionOnActivity),
        field(.audioOutput, "Swimble_AudioOutputDevice", \.audioOutputDevice),
        field(.audioOutput, "Swimble_JitterBufferMs", \.defaultJitterBufferMs),
        field(.audioOutput, "Swimble_OutputVolume", \.outputVolumePercent),
        field(.audioOutput, "Swimble_AudioDucking", \.audioDuckingEnabled),
        field(.audioOutput, "Swimble_LiveCaptions", \.liveCaptions),
        field(.audioOutput, "Swimble_CaptionLanguage", \.captionLanguage),
        field(.audioOutput, "Swimble_RecordingFolder", \.recordingFolderPath),
        field(.audioOutput, "Swimble_RecordingFormat", \.recordingFormat),
        field(.audioOutput, "Swimble_RecordSpeakersSeparately", \.recordsSpeakersSeparately),
        field(.userInterface, "Swimble_HapticFeedback", \.hapticFeedbackEnabled),
        field(.audioOutput, "Swimble_SpatialAudio", \.spatialAudioEnabled),
        field(.audioOutput, "Swimble_MumbleLink", \.mumbleLinkEnabled),
        field(.audioOutput, "Swimble_LoopbackMode", \.loopbackMode),
        field(.userInterface, "Swimble_UiTheme", \.uiTheme),
        field(.userInterface, "Swimble_QuitConfirm", \.displayQuitConfirmation),
        field(.userInterface, "Swimble_UnreadBadge", \.includeUnreadCountInTaskbar),
        field(.userInterface, "Swimble_UserSort", \.userSort),
        field(.userInterface, "Swimble_HoverUserVol", \.hoverUserShowsVolume),
        field(.userInterface, "Swimble_ShowChannelCount", \.alwaysShowChannelUserCount),
        field(.userInterface, "Swimble_FilterHideEmpty", \.filterHidesEmptyChannels),
        field(.userInterface, "Swimble_NicknamesOnly", \.showsNicknamesOnly),
        field(.userInterface, "Swimble_MinimalWindow", \.usesMinimalWindow),
        field(.userInterface, "Swimble_MinimalInFront", \.keepsMinimalWindowInFront),
        field(.userInterface, "Swimble_TrayTalkingStatus", \.showTalkingStatusInTray),
        field(.userInterface, "Swimble_TrayUserName", \.showUserNameWhenTalking),
        field(.userInterface, "Swimble_HighlightFavorites", \.highlightFavoriteEntriesOnTop),
        field(.userInterface, "Swimble_AccentColor", \.accentColorName),
        field(.shortcuts, "Swimble_EnableGlobalShortcuts", \.enableGlobalShortcuts),
        field(.shortcuts, "Swimble_HandleSideMouse", \.handleSideMouseButtons),
        field(.network, "Swimble_TcpMode", \.useTcpCompatibilityMode),
        field(.network, "Swimble_ReconnectAuto", \.reconnectAutomatically),
        field(.network, "Swimble_AutoConnectLast", \.autoConnectLastUsedServer),
        field(.network, "Swimble_NoExternalImages", \.doNotEmbedExternalImages),
        field(.network, "Swimble_ClearCommentsExit", \.clearUserCommentsOnExit),
        field(.network, "Swimble_ClearChatExit", \.clearChatWindowOnExit),
        field(.network, "Swimble_HideOsInfo", \.hideOsInfoFromServers),
        field(.network, "Swimble_PrioritizeVoice", \.prioritizesVoice),
        field(.network, "Swimble_CheckUpdates", \.checkForUpdatesOnStartup),
        field(.network, "Swimble_ProxyKind", \.proxyKind),
        field(.network, "Swimble_ProxyHost", \.proxyHost),
        field(.network, "Swimble_ProxyPort", \.proxyPort),
        field(.network, "Swimble_ProxyUsername", \.proxyUsername),
        field(.messages, "Swimble_AudioCuesEnabled", \.soundCuesEnabled),
        field(.messages, "Swimble_WhisperCueEnabled", \.whisperCueEnabled),
        field(.messages, "Swimble_CueVolume", \.cueVolumePercent),
        field(.messages, "Swimble_EventVolume", \.eventVolumePercent),
        field(.messages, "Swimble_SoundfileMode", \.soundfileMode),
        field(.messages, "Swimble_CustomSoundFile", \.customSoundFilePath),
        field(.messages, "Swimble_TTS_Enabled", \.ttsEnabled),
        field(.messages, "Swimble_TTS_Chat", \.ttsReadsMessages),
        field(.messages, "Swimble_TTS_Events", \.ttsReadsActivity),
        field(.messages, "Swimble_TTS_Rate", \.ttsRate),
        field(.messages, "Swimble_TTS_Voice", \.ttsVoiceIdentifier),
        field(.messages, "Swimble_TtsVolume", \.ttsVolumePercent),
        field(.messages, "Swimble_TtsThreshold", \.ttsLengthThreshold),
        field(.messages, "Swimble_TtsReadMessage", \.ttsReadMessageText),
        field(.messages, "Swimble_TtsAuthor", \.ttsSaysWhoWrote),
        field(.messages, "Swimble_TtsPrivate", \.ttsSaysWhenPrivate),
        field(.messages, "Swimble_TtsOwnMessages", \.ttsReadsOwnMessages),
        field(.messages, "Swimble_MaxChatBlocks", \.maxChatBlockCount),
        field(.messages, "Swimble_ChatHistory", \.savesChatHistory),
        field(.overlay, "Swimble_OverlayEnabled", \.overlayEnabled),
        field(.overlay, "Swimble_OverlayPreset", \.overlayPositionPreset),
        field(.overlay, "Swimble_ShowFps", \.showFpsCounter),
        field(.overlay, "Swimble_ShowCurrentTime", \.showCurrentTime),
        field(.overlay, "Swimble_OverlayColor", \.overlayColorHex),
        field(.messages, "Swimble_EventsMatrix", \.eventsMatrix, encode: { try? JSONEncoder().encode($0) },
              decode: { ($0 as? Data).flatMap { try? JSONDecoder().decode([EventNotificationItem].self, from: $0) }.map(EventNotificationItem.merged) }),
    ]

    static var savedPaths: Set<PartialKeyPath<SettingsState>> { Set(fields.map(\.path)) }

    // MARK: Draft and saved values

    private static let factory = SettingsState(empty: ())
    /// The values as last saved, for `revert()`.
    @ObservationIgnored private var saved: SettingsState?
    @ObservationIgnored private var savedPreferences: ClientPreferences.Values?
    @ObservationIgnored private var savedKeybinds: GlobalPTT.Keybinds?
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var proxyPasswordLoaded = false
    /// Why the last apply didn't save everything.
    public private(set) var problem: String?

    private init(empty: Void) { defaults = AppDefaults.standard }

    public init(defaults: UserDefaults = AppDefaults.standard) {
        self.defaults = defaults
        for field in Self.fields { field.load(self, defaults) }
        rememberAsSaved()
    }

    private func rememberAsSaved() {
        let copy = SettingsState(empty: ())
        for field in Self.fields { field.copy(self, copy) }
        copy.proxyPassword = proxyPassword
        saved = copy
    }

    /// Called when a settings window opens, so Cancel also covers the parts that
    /// live elsewhere. A second window joins the draft the first one started.
    public func beginEditing() {
        guard savedPreferences == nil else { return }
        savedPreferences = ClientPreferences.shared.values
        savedKeybinds = GlobalPTT.shared.keybinds
        loadProxyPassword()
        problem = nil
    }

    public func endEditing() {
        savedPreferences = nil
        savedKeybinds = nil
    }

    public var hasChanges: Bool {
        guard let saved else { return false }
        return Self.fields.contains { !$0.isEqual(self, saved) } || proxyPassword != saved.proxyPassword
            || (savedPreferences.map { $0 != ClientPreferences.shared.values } ?? false)
            || (savedKeybinds.map { $0 != GlobalPTT.shared.keybinds } ?? false)
    }

    /// Undoes every edit since the last save, including what is already heard or seen.
    public func revert() {
        if let saved {
            for field in Self.fields where !field.isEqual(self, saved) { field.copy(saved, self) }
            proxyPassword = saved.proxyPassword
        }
        if let savedPreferences { ClientPreferences.shared.values = savedPreferences }
        if let savedKeybinds { GlobalPTT.shared.keybinds = savedKeybinds }
        problem = nil
        applyEverywhere()
    }

    /// Saves the draft and uses it in every window.
    public func applyToAll() {
        problem = nil
        if proxyPasswordLoaded, proxyPassword != saved?.proxyPassword {
            if !KeychainHelper.saveProxyPassword(proxyPassword) {
                problem = String(localized: "The proxy password couldn't be saved to the Keychain.")
            }
        }
        applyEverywhere()
        saveToUserDefaults()
        if savedPreferences != nil { savedPreferences = ClientPreferences.shared.values }
        if savedKeybinds != nil { savedKeybinds = GlobalPTT.shared.keybinds }
    }

    /// Changes one setting outside the settings window: saved at once, without
    /// saving anything else that is still being edited there.
    public func set<Value: Equatable>(_ path: ReferenceWritableKeyPath<SettingsState, Value>, to value: Value) {
        self[keyPath: path] = value
        guard let field = Self.fields.first(where: { $0.path == path }) else { return }
        field.save(self, defaults)
        if let saved { field.copy(self, saved) }
    }

    public func saveToUserDefaults() {
        for field in Self.fields { field.save(self, defaults) }
        rememberAsSaved()
    }

    public func restoreDefaults(for tab: SettingsTab) {
        for field in Self.fields where field.tab == tab { field.copy(Self.factory, self) }
        ClientPreferences.shared.restoreDefaults(for: tab)
        if tab == .network { proxyPassword = "" }
        if tab == .shortcuts { GlobalPTT.shared.keybinds = GlobalPTT.Keybinds() }
    }

    public func restoreAllDefaults() {
        for tab in SettingsTab.allCases { restoreDefaults(for: tab) }
    }

    // MARK: Using the settings

    /// Brings a store that was just created up to the current settings.
    public func apply(to store: MumbleStore) {
        ClientPreferences.shared.apply(to: store)
        store.rearmIdleTimer()
        store.macAudioEngine.configureFromSettings(state: self)
        store.client?.configureSpatialAudio(spatial: spatialAudioEnabled, mumbleLink: mumbleLinkEnabled,
                                            jitterMs: UInt32(min(100, max(10, defaultJitterBufferMs))))
        store.macAudioEngine.selectDevices(input: audioInputDevice, output: audioOutputDevice)
        store.client?.configureNetwork(forceTcp: useTcpCompatibilityMode, hideOs: hideOsInfoFromServers,
                                       osVersion: ProcessInfo.processInfo.operatingSystemVersionString, prioritizeVoice: prioritizesVoice)
        store.client?.setLoopbackMode(mode: loopbackMode.coreMode)
        store.updateDockBadge()
        store.rebuildChannelTree()
        applyTheme()
    }

    /// For controls outside the settings window: every change is saved and used at once.
    func saving<Value: Equatable>(_ path: ReferenceWritableKeyPath<SettingsState, Value>) -> Binding<Value> {
        Binding(get: { self[keyPath: path] }, set: { self.set(path, to: $0); self.applyEverywhere() })
    }

    /// Lets the user hear and see audio settings before they are saved; `revert()` undoes it.
    func previewAudio() {
        for store in MumbleStore.activeStores {
            store.macAudioEngine.configureFromSettings(state: self)
            store.macAudioEngine.selectDevices(input: audioInputDevice, output: audioOutputDevice)
        }
    }

    private func applyEverywhere() {
        for store in MumbleStore.activeStores { apply(to: store) }
        applyTheme()
        LiveCaptions.shared.update()
        GlobalPTT.shared.syncWithSettings(state: self)
        let overlay = FloatingOverlayManager.shared
        overlay.applyPosition(preset: overlayPositionPreset)
        if overlayEnabled != overlay.isVisible { overlayEnabled ? overlay.show() : overlay.hide() }
    }

    func applyTheme() {
        NSApp?.appearance = switch uiTheme {
        case "Dark": NSAppearance(named: .darkAqua)
        case "Light": NSAppearance(named: .aqua)
        default: nil
        }
    }

    private func loadProxyPassword() {
        guard !proxyPasswordLoaded else { return }
        proxyPasswordLoaded = true
        proxyPassword = KeychainHelper.loadProxyPassword() ?? ""
        saved?.proxyPassword = proxyPassword
    }

    public var proxyConfiguration: ProxyConfig {
        let host = proxyHost.trimmingCharacters(in: .whitespaces)
        guard proxyKind != .none, !host.isEmpty else { return ProxyConfig(kind: .none, host: "", port: 0, username: "", password: "") }
        loadProxyPassword()
        return ProxyConfig(kind: proxyKind.kind, host: host, port: UInt16(clamping: proxyPort), username: proxyUsername, password: proxyPassword)
    }

    public var recordingOptions: RecordingOptions {
        RecordingOptions(format: recordingFormat == .flac ? .flac : .wav, separateSpeakers: recordsSpeakersSeparately)
    }
    public var recordingDirectory: URL {
        recordingFolderPath.isEmpty ? Self.defaultRecordingDirectory : URL(fileURLWithPath: recordingFolderPath, isDirectory: true)
    }

    public func routing(for event: StoreEvent) -> EventNotificationItem {
        eventsMatrix.first { $0.eventName == event.rawValue } ?? .standard(event)
    }

    public func logsToConsole(_ event: StoreEvent) -> Bool { routing(for: event).console }
}
