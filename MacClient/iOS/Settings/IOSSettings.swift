import Foundation
import Observation
import SwiftUI

enum PTTStyle: String, CaseIterable, Identifiable, Sendable {
    case hold = "Hold"
    case toggle = "Toggle"

    var id: String { rawValue }
    var title: String {
        switch self {
        case .hold: String(localized: "Hold", comment: "Push-to-talk style")
        case .toggle: String(localized: "Toggle", comment: "Push-to-talk style")
        }
    }
}

enum AppearanceSetting: String, CaseIterable, Identifiable, Sendable {
    case system = "System"
    case light = "Light"
    case dark = "Dark"

    var id: String { rawValue }
    var title: String {
        switch self {
        case .system: String(localized: "System", comment: "Appearance")
        case .light: String(localized: "Light", comment: "Appearance")
        case .dark: String(localized: "Dark", comment: "Appearance")
        }
    }

    /// `nil` follows the system appearance.
    var colorScheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

/// iOS user settings, persisted in `UserDefaults` under `Swimble_iOS_` keys.
/// Every property writes through on change; `apply(to:)` pushes the audio and
/// network values into the live store.
@Observable
@MainActor
final class IOSSettings: StoreSettings {
    @ObservationIgnored private let defaults: UserDefaults

    private enum Key {
        static let transmitMode = "Swimble_iOS_TransmitMode"
        static let pttStyle = "Swimble_iOS_PTTStyle"
        static let vadThresholdDb = "Swimble_iOS_VadThresholdDb"
        static let micGain = "Swimble_iOS_MicGain"
        static let voiceProcessingEnabled = "Swimble_iOS_VoiceProcessing"
        static let outputVolume = "Swimble_iOS_OutputVolume"
        static let preferSpeaker = "Swimble_iOS_PreferSpeaker"
        static let duckOtherAudio = "Swimble_iOS_DuckOtherAudio"
        static let notifyMessages = "Swimble_iOS_NotifyMessages"
        static let notifyMentionsOnly = "Swimble_iOS_NotifyMentionsOnly"
        static let playJoinLeaveSounds = "Swimble_iOS_JoinLeaveSounds"
        static let appearance = "Swimble_iOS_Appearance"
        static let reconnectAutomatically = "Swimble_iOS_ReconnectAuto"
        static let forceTCP = "Swimble_iOS_ForceTCP"
        static let autoConnectLastUsedServer = "Swimble_iOS_AutoConnectLast"
        static let userSort = "Swimble_iOS_UserSort"
        static let filterHidesEmptyChannels = "Swimble_iOS_FilterHideEmpty"
        static let hapticFeedbackEnabled = "Swimble_iOS_Haptics"
    }

    // MARK: Voice

    var transmitMode: TransmitMode = .pushToTalk {
        didSet { defaults.set(transmitMode.rawValue, forKey: Key.transmitMode) }
    }
    var pttStyle: PTTStyle = .hold {
        didSet { defaults.set(pttStyle.rawValue, forKey: Key.pttStyle) }
    }
    var vadThresholdDb: Float = -45 {
        didSet { defaults.set(vadThresholdDb, forKey: Key.vadThresholdDb) }
    }
    var micGain: Float = 1.0 {
        didSet { defaults.set(micGain, forKey: Key.micGain) }
    }
    var voiceProcessingEnabled = true {
        didSet { defaults.set(voiceProcessingEnabled, forKey: Key.voiceProcessingEnabled) }
    }

    // MARK: Audio output

    var outputVolume: Float = 1.0 {
        didSet { defaults.set(outputVolume, forKey: Key.outputVolume) }
    }
    var preferSpeaker = true {
        didSet { defaults.set(preferSpeaker, forKey: Key.preferSpeaker) }
    }
    var duckOtherAudio = false {
        didSet { defaults.set(duckOtherAudio, forKey: Key.duckOtherAudio) }
    }

    // MARK: Notifications

    var notifyMessages = true {
        didSet { defaults.set(notifyMessages, forKey: Key.notifyMessages) }
    }
    var notifyMentionsOnly = false {
        didSet { defaults.set(notifyMentionsOnly, forKey: Key.notifyMentionsOnly) }
    }
    var playJoinLeaveSounds = true {
        didSet { defaults.set(playJoinLeaveSounds, forKey: Key.playJoinLeaveSounds) }
    }

    // MARK: Appearance

    var appearance: AppearanceSetting = .system {
        didSet { defaults.set(appearance.rawValue, forKey: Key.appearance) }
    }

    // MARK: Network

    var reconnectAutomatically = true {
        didSet { defaults.set(reconnectAutomatically, forKey: Key.reconnectAutomatically) }
    }
    var forceTCP = false {
        didSet { defaults.set(forceTCP, forKey: Key.forceTCP) }
    }

    // MARK: Other `StoreSettings` members

    var autoConnectLastUsedServer = false {
        didSet { defaults.set(autoConnectLastUsedServer, forKey: Key.autoConnectLastUsedServer) }
    }
    var userSort: UserSortMode = .alphabetically {
        didSet { defaults.set(userSort.rawValue, forKey: Key.userSort) }
    }
    var filterHidesEmptyChannels = false {
        didSet { defaults.set(filterHidesEmptyChannels, forKey: Key.filterHidesEmptyChannels) }
    }
    var hapticFeedbackEnabled = true {
        didSet { defaults.set(hapticFeedbackEnabled, forKey: Key.hapticFeedbackEnabled) }
    }

    // Fixed on iOS.
    let maxChatBlockCount = 5000
    let includeUnreadCountInTaskbar = true
    let idleActionType: IdleActionType = .doNothing
    let idleActionTimeoutMinutes = 5
    let undoIdleActionOnActivity = true
    let clearUserCommentsOnExit = false
    let clearChatWindowOnExit = false

    init(defaults: UserDefaults = AppDefaults.standard) {
        self.defaults = defaults
        func has(_ key: String) -> Bool { defaults.object(forKey: key) != nil }
        if let s = defaults.string(forKey: Key.transmitMode), let v = TransmitMode(rawValue: s) { transmitMode = v }
        if let s = defaults.string(forKey: Key.pttStyle), let v = PTTStyle(rawValue: s) { pttStyle = v }
        if has(Key.vadThresholdDb) { vadThresholdDb = defaults.float(forKey: Key.vadThresholdDb) }
        // Gains come from UserDefaults, which can hold anything: ignore non-numbers and keep the slider's 0...2 range.
        func gain(_ key: String) -> Float? {
            guard let n = defaults.object(forKey: key) as? NSNumber, n.floatValue.isFinite else { return nil }
            return min(max(n.floatValue, 0), 2)
        }
        if let v = gain(Key.micGain) { micGain = v }
        if has(Key.voiceProcessingEnabled) { voiceProcessingEnabled = defaults.bool(forKey: Key.voiceProcessingEnabled) }
        if let v = gain(Key.outputVolume) { outputVolume = v }
        if has(Key.preferSpeaker) { preferSpeaker = defaults.bool(forKey: Key.preferSpeaker) }
        if has(Key.duckOtherAudio) { duckOtherAudio = defaults.bool(forKey: Key.duckOtherAudio) }
        if has(Key.notifyMessages) { notifyMessages = defaults.bool(forKey: Key.notifyMessages) }
        if has(Key.notifyMentionsOnly) { notifyMentionsOnly = defaults.bool(forKey: Key.notifyMentionsOnly) }
        if has(Key.playJoinLeaveSounds) { playJoinLeaveSounds = defaults.bool(forKey: Key.playJoinLeaveSounds) }
        if let s = defaults.string(forKey: Key.appearance), let v = AppearanceSetting(rawValue: s) { appearance = v }
        if has(Key.reconnectAutomatically) { reconnectAutomatically = defaults.bool(forKey: Key.reconnectAutomatically) }
        if has(Key.forceTCP) { forceTCP = defaults.bool(forKey: Key.forceTCP) }
        if has(Key.autoConnectLastUsedServer) { autoConnectLastUsedServer = defaults.bool(forKey: Key.autoConnectLastUsedServer) }
        if let s = defaults.string(forKey: Key.userSort), let v = UserSortMode(rawValue: s) { userSort = v }
        if has(Key.filterHidesEmptyChannels) { filterHidesEmptyChannels = defaults.bool(forKey: Key.filterHidesEmptyChannels) }
        if has(Key.hapticFeedbackEnabled) { hapticFeedbackEnabled = defaults.bool(forKey: Key.hapticFeedbackEnabled) }
    }

    /// Everything `apply(to:)` consumes; the settings screen re-applies when it changes.
    struct ApplySignature: Equatable {
        var transmitMode: TransmitMode
        var vadThresholdDb: Float
        var micGain: Float
        var voiceProcessingEnabled: Bool
        var outputVolume: Float
        var preferSpeaker: Bool
        var duckOtherAudio: Bool
        var forceTCP: Bool
        var userSort: UserSortMode
        var filterHidesEmptyChannels: Bool
    }

    var applySignature: ApplySignature {
        ApplySignature(transmitMode: transmitMode, vadThresholdDb: vadThresholdDb, micGain: micGain,
                       voiceProcessingEnabled: voiceProcessingEnabled, outputVolume: outputVolume,
                       preferSpeaker: preferSpeaker, duckOtherAudio: duckOtherAudio, forceTCP: forceTCP, userSort: userSort,
                       filterHidesEmptyChannels: filterHidesEmptyChannels)
    }

    func saveToUserDefaults() {
        defaults.set(transmitMode.rawValue, forKey: Key.transmitMode)
        defaults.set(pttStyle.rawValue, forKey: Key.pttStyle)
        defaults.set(vadThresholdDb, forKey: Key.vadThresholdDb)
        defaults.set(micGain, forKey: Key.micGain)
        defaults.set(voiceProcessingEnabled, forKey: Key.voiceProcessingEnabled)
        defaults.set(outputVolume, forKey: Key.outputVolume)
        defaults.set(preferSpeaker, forKey: Key.preferSpeaker)
        defaults.set(duckOtherAudio, forKey: Key.duckOtherAudio)
        defaults.set(notifyMessages, forKey: Key.notifyMessages)
        defaults.set(notifyMentionsOnly, forKey: Key.notifyMentionsOnly)
        defaults.set(playJoinLeaveSounds, forKey: Key.playJoinLeaveSounds)
        defaults.set(appearance.rawValue, forKey: Key.appearance)
        defaults.set(reconnectAutomatically, forKey: Key.reconnectAutomatically)
        defaults.set(forceTCP, forKey: Key.forceTCP)
        defaults.set(autoConnectLastUsedServer, forKey: Key.autoConnectLastUsedServer)
        defaults.set(userSort.rawValue, forKey: Key.userSort)
        defaults.set(filterHidesEmptyChannels, forKey: Key.filterHidesEmptyChannels)
        defaults.set(hapticFeedbackEnabled, forKey: Key.hapticFeedbackEnabled)
    }

    func apply(to store: MumbleStore) {
        if let engine = store.audioEngine as? IOSAudioEngine {
            engine.transmitMode = transmitMode
            engine.vadThresholdDb = vadThresholdDb
            engine.micGain = micGain
            engine.outputVolume = outputVolume
            engine.voiceProcessingEnabled = voiceProcessingEnabled
            engine.preferSpeaker = preferSpeaker
            engine.duckOtherAudio = duckOtherAudio
        }
        store.client?.configureNetwork(forceTcp: forceTCP, hideOs: false,
                                       osVersion: ProcessInfo.processInfo.operatingSystemVersionString, prioritizeVoice: true)
        store.rebuildChannelTree()
        saveToUserDefaults()
    }
}
