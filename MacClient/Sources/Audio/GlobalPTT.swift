import Foundation
import CoreGraphics
import AppKit
import Observation
import Carbon

/// macOS-only parts of `PTTKeybind` (defined in Shared): display names from
/// Mac virtual key codes, AppKit modifier flags and live key state.
extension PTTKeybind {
    /// Builds a keybind whose display string is derived from the Mac key code and modifiers.
    public init(keyCode: UInt16, modifierFlags: UInt) {
        self.init(keyCode: keyCode, modifierFlags: modifierFlags,
                  displayString: Self.formatDisplayString(keyCode: keyCode, modifierFlags: modifierFlags))
    }

    /// Formats a shortcut combination into a clear, readable string (e.g. "Ctrl + Shift + Z").
    public static func formatDisplayString(keyCode: UInt16, modifierFlags: UInt) -> String {
        let flags = NSEvent.ModifierFlags(rawValue: modifierFlags)
        var parts: [String] = []

        if flags.contains(.control) { parts.append("Ctrl") }
        if flags.contains(.option) { parts.append("Opt") }
        if flags.contains(.shift) { parts.append("Shift") }
        if flags.contains(.command) { parts.append("Cmd") }

        let baseName = nameForKeyCode(keyCode)
        if isModifierKeyCode(keyCode) {
            return baseName
        }

        if parts.isEmpty {
            return baseName
        } else {
            parts.append(baseName)
            return parts.joined(separator: " + ")
        }
    }

    /// Formats active modifiers alone for dynamic live preview during shortcut recording (e.g. "Ctrl + Shift").
    public static func formatModifiersOnly(_ modifierFlags: UInt) -> String {
        let flags = NSEvent.ModifierFlags(rawValue: modifierFlags)
        var parts: [String] = []

        if flags.contains(.control) { parts.append("Ctrl") }
        if flags.contains(.option) { parts.append("Opt") }
        if flags.contains(.shift) { parts.append("Shift") }
        if flags.contains(.command) { parts.append("Cmd") }

        return parts.joined(separator: " + ")
    }

    public static func isModifierDown(keyCode: UInt16, modifierFlags: UInt) -> Bool {
        // Aggregate flags cannot distinguish left/right modifier releases.
        if keyCode == 57 { return NSEvent.ModifierFlags(rawValue: modifierFlags).contains(.capsLock) }
        if keyCode == 63 { return NSEvent.ModifierFlags(rawValue: modifierFlags).contains(.function) }
        return CGEventSource.keyState(.combinedSessionState, key: CGKeyCode(keyCode))
    }

    public static func nameForKeyCode(_ keyCode: UInt16) -> String {
        if keyCode >= ControllerButtons.firstCode { return ControllerButtons.name(ofCode: keyCode) }
        if keyCode >= 1000 { return "Mouse \(Int(keyCode) - 999)" }
        switch keyCode {
        // Letters (ANSI)
        case 0: return "A"
        case 1: return "S"
        case 2: return "D"
        case 3: return "F"
        case 4: return "H"
        case 5: return "G"
        case 6: return "Z"
        case 7: return "X"
        case 8: return "C"
        case 9: return "V"
        case 11: return "B"
        case 12: return "Q"
        case 13: return "W"
        case 14: return "E"
        case 15: return "R"
        case 16: return "Y"
        case 17: return "T"
        case 31: return "O"
        case 32: return "U"
        case 34: return "I"
        case 35: return "P"
        case 37: return "L"
        case 38: return "J"
        case 40: return "K"
        case 45: return "N"
        case 46: return "M"

        // Number row
        case 18: return "1"
        case 19: return "2"
        case 20: return "3"
        case 21: return "4"
        case 23: return "5"
        case 22: return "6"
        case 26: return "7"
        case 28: return "8"
        case 25: return "9"
        case 29: return "0"

        // Symbols & Punctuation
        case 50: return "` (Tilde)"
        case 27: return "-"
        case 24: return "="
        case 33: return "["
        case 30: return "]"
        case 42: return "\\"
        case 41: return ";"
        case 39: return "'"
        case 43: return ","
        case 47: return "."
        case 44: return "/"

        // Whitespace & Controls
        case 49: return String(localized: "Space")
        case 36: return String(localized: "Return")
        case 48: return String(localized: "Tab")
        case 51: return String(localized: "Delete")
        case 117: return String(localized: "Forward Delete")
        case 53: return String(localized: "Escape")

        // Arrow keys
        case 123: return String(localized: "Left Arrow")
        case 124: return String(localized: "Right Arrow")
        case 125: return String(localized: "Down Arrow")
        case 126: return String(localized: "Up Arrow")

        // Navigation
        case 115: return String(localized: "Home")
        case 119: return String(localized: "End")
        case 116: return String(localized: "Page Up")
        case 121: return String(localized: "Page Down")

        // Modifier keys
        case 58: return String(localized: "Left Option")
        case 61: return String(localized: "Right Option")
        case 56: return String(localized: "Left Shift")
        case 60: return String(localized: "Right Shift")
        case 59: return String(localized: "Left Control")
        case 62: return String(localized: "Right Control")
        case 55: return String(localized: "Left Command")
        case 54: return String(localized: "Right Command")
        case 57: return String(localized: "Caps Lock")
        case 63: return String(localized: "Fn")

        // Function keys
        case 122: return "F1"
        case 120: return "F2"
        case 99: return "F3"
        case 118: return "F4"
        case 96: return "F5"
        case 97: return "F6"
        case 98: return "F7"
        case 100: return "F8"
        case 101: return "F9"
        case 109: return "F10"
        case 103: return "F11"
        case 111: return "F12"
        case 105: return "F13"
        case 107: return "F14"
        case 113: return "F15"
        case 106: return "F16"
        case 64: return "F17"
        case 79: return "F18"
        case 80: return "F19"
        case 90: return "F20"

        // Keypad
        case 65: return "Keypad ."
        case 67: return "Keypad *"
        case 69: return "Keypad +"
        case 75: return "Keypad /"
        case 76: return String(localized: "Keypad Enter")
        case 78: return "Keypad -"
        case 81: return "Keypad ="
        case 82: return "Keypad 0"
        case 83: return "Keypad 1"
        case 84: return "Keypad 2"
        case 85: return "Keypad 3"
        case 86: return "Keypad 4"
        case 87: return "Keypad 5"
        case 88: return "Keypad 6"
        case 89: return "Keypad 7"
        case 91: return "Keypad 8"
        case 92: return "Keypad 9"

        default:
            // Dynamic translation from active keyboard layout for international layouts
            if let inputSource = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
               let layoutData = TISGetInputSourceProperty(inputSource, kTISPropertyUnicodeKeyLayoutData) {
                let layoutPtr = unsafeBitCast(layoutData, to: CFData.self)
                if let layout = CFDataGetBytePtr(layoutPtr) {
                    var keysDown: UInt32 = 0
                    var chars = [UniChar](repeating: 0, count: 4)
                    var realLength: Int = 0
                    let result = layout.withMemoryRebound(to: UCKeyboardLayout.self, capacity: 1) { layoutHeader in
                        UCKeyTranslate(
                            layoutHeader,
                            keyCode,
                            UInt16(kUCKeyActionDisplay),
                            0,
                            UInt32(LMGetKbdType()),
                            OptionBits(kUCKeyTranslateNoDeadKeysBit),
                            &keysDown,
                            chars.count,
                            &realLength,
                            &chars
                        )
                    }
                    if result == noErr && realLength > 0 {
                        let str = String(utf16CodeUnits: chars, count: realLength).uppercased()
                        if !str.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            return str
                        }
                    }
                }
            }
            return "Key \(keyCode)"
        }
    }
}

/// Identifies which shortcut action is currently being recorded.
public enum KeybindAction: String, Sendable, CaseIterable {
    case ptt = "Push-to-Talk"
    case whisper = "Push-to-Whisper"
    case mute = "Toggle Mute"
    case deafen = "Toggle Deafen"
    case overlay = "Toggle Overlay"
    case custom = "Custom Action"
}

/// Global background Push-to-Talk and Hotkey manager leveraging CGEvent tap with fallback monitors.
@Observable
@MainActor
public final class GlobalPTT: @unchecked Sendable {
    public static let shared = GlobalPTT()

    public var activeRecordingAction: KeybindAction? = nil {
        didSet { if activeRecordingAction != nil { ControllerButtons.shared.start() } }
    }
    public var recordedModifiers: UInt = 0
    private var lastModifierKeyCode: UInt16? = nil

    public var isRecordingKeybind: Bool {
        get { activeRecordingAction != nil }
        set {
            activeRecordingAction = newValue ? .ptt : nil
            if !newValue {
                recordedModifiers = 0
                lastModifierKeyCode = nil
            }
        }
    }

    /// The keys for the built-in actions, saved whenever they change.
    public struct Keybinds: Equatable, Sendable {
        public var pushToTalk = PTTKeybind.defaultGrave
        public var whisper: PTTKeybind?
        public var mute: PTTKeybind?
        public var deafen: PTTKeybind?
        public var overlay: PTTKeybind?
        public init() {}
    }

    public var keybinds = Keybinds() {
        didSet { if keybinds != oldValue { saveKeybinds() } }
    }
    public var currentKeybind: PTTKeybind { get { keybinds.pushToTalk } set { keybinds.pushToTalk = newValue } }
    public var whisperKeybind: PTTKeybind? { get { keybinds.whisper } set { keybinds.whisper = newValue } }
    public var muteToggleKeybind: PTTKeybind? { get { keybinds.mute } set { keybinds.mute = newValue } }
    public var deafenToggleKeybind: PTTKeybind? { get { keybinds.deafen } set { keybinds.deafen = newValue } }
    public var overlayToggleKeybind: PTTKeybind? { get { keybinds.overlay } set { keybinds.overlay = newValue } }

    /// User bindings for plugin-declared shortcut actions: plugin key → action id → key.
    /// Plugins never see raw keys; presses are forwarded through PluginCenter.
    public var pluginShortcutBindings: [String: [String: PTTKeybind]] = [:] {
        didSet {
            if let data = PluginShortcutMapping.encode(pluginShortcutBindings) {
                AppDefaults.standard.set(data, forKey: "Swimble_PluginShortcuts")
            }
        }
    }
    private var pressedPluginActions: Set<PluginActionRef> = []

    public var isAccessibilityTrusted: Bool = false

    private var eventTap: CFMachPort?
    /// Notices when the user takes the keyboard permission away.
    private var permissionTimer: Timer?
    private var runLoopSource: CFRunLoopSource?
    private var localMonitor: Any?
    private var interruptionObservers: [NSObjectProtocol] = []
    private var globalMonitor: Any?
    /// The window that shortcuts, menus, the menu bar item, the overlay and
    /// `swimble-rpc` all control: the one last in front.
    public private(set) weak var activeStore: MumbleStore?
    public var customRecorder: ((PTTKeybind?) -> Void)?
    private var pressedKeys = Set<UInt16>()
    /// Set by a double push: keeps transmitting until the next push.
    private var doublePushLatched = false
    private var lastPTTPressTime: Date? = nil

    /// Applies the push-to-talk key with Mumble-style "double push" latching.
    private func applyPTT(_ store: MumbleStore, down: Bool, now: Date = Date()) {
        let window = SettingsState.shared.pttDoublePushTime
        if window <= 0 { doublePushLatched = false; lastPTTPressTime = nil }
        if !down {
            if !doublePushLatched { store.releaseTransmission(.pushToTalk) }
        } else if doublePushLatched {
            // Pushed again while latched: stop.
            doublePushLatched = false
            lastPTTPressTime = nil
            store.releaseTransmission(.pushToTalk)
        } else {
            if window > 0 {
                doublePushLatched = lastPTTPressTime.map { now.timeIntervalSince($0) <= window } ?? false
                lastPTTPressTime = doublePushLatched ? nil : now
            }
            store.holdTransmission(.pushToTalk)
        }
    }

    /// Lets go of everything a key started. For when releases can't be seen
    /// anymore: another window took over, or keyboard access was lost.
    func releaseEverything() {
        activeStore?.audioEngine.setTemporaryMute(false)
        activeStore?.releaseAllTransmission()
        pressedKeys.removeAll()
        doublePushLatched = false
        lastPTTPressTime = nil
        for action in pressedPluginActions { PluginCenter.shared.shortcutPressed(action, pressed: false) }
        pressedPluginActions.removeAll()
    }

    public func focus(store: MumbleStore?) {
        guard activeStore !== store else { return }
        releaseEverything()
        activeStore = store
        if localMonitor == nil, !AppDefaults.isTesting { startMonitoring() }
        syncWithSettings(state: SettingsState.shared)
        PluginCenter.shared.focusDidChange(to: store)
    }
    private var lastToggleTimes: [KeybindAction: Date] = [:]

    private init() {
        func saved(_ key: String) -> PTTKeybind? {
            AppDefaults.standard.data(forKey: key).flatMap { try? JSONDecoder().decode(PTTKeybind.self, from: $0) }
        }
        var keys = Keybinds()
        keys.pushToTalk = saved("Swimble_PTTKeybind") ?? saved("MumbleGlass_PTTKeybind") ?? .defaultGrave
        keys.whisper = saved("Swimble_WhisperKeybind")
        keys.mute = saved("Swimble_MuteKeybind")
        keys.deafen = saved("Swimble_DeafenKeybind")
        keys.overlay = saved("Swimble_OverlayKeybind")
        keybinds = keys
        self.pluginShortcutBindings = PluginShortcutMapping.decode(AppDefaults.standard.data(forKey: "Swimble_PluginShortcuts"))
        self.isAccessibilityTrusted = Self.checkAccessibility(prompt: false)
    }

    public func openAccessibilitySettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
    }

    /// Returns human-readable feedback while recording (e.g. "Ctrl + Shift + ..." or "Press a key…")
    public func recordingPreviewString(for action: KeybindAction) -> String {
        guard activeRecordingAction == action else { return "" }
        if recordedModifiers != 0 {
            let mods = PTTKeybind.formatModifiersOnly(recordedModifiers)
            return "\(mods) + …"
        }
        return String(localized: "Press a key…")
    }

    // MARK: - Accessibility Permissions

    public static func checkAccessibility(prompt: Bool) -> Bool {
        let key = "AXTrustedCheckOptionPrompt" as CFString
        let options = [key: prompt] as CFDictionary
        return AXIsProcessTrustedWithOptions(options)
    }

    public func requestAccessibility() {
        self.isAccessibilityTrusted = Self.checkAccessibility(prompt: true)
        if isAccessibilityTrusted && eventTap == nil {
            setupEventTap()
        }
    }

    public func refreshAccessibilityStatus() {
        let trusted = Self.checkAccessibility(prompt: false)
        if isAccessibilityTrusted != trusted { isAccessibilityTrusted = trusted }
        if trusted {
            if eventTap == nil { setupEventTap() }
        } else if eventTap != nil {
            accessWasLost()
        }
    }

    /// macOS stops delivering keys without telling: a key held at that moment
    /// would keep the microphone open.
    func accessWasLost() {
        releaseEverything()
        if let tap = eventTap { CGEvent.tapEnable(tap: tap, enable: false) }
        if let source = runLoopSource { CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes) }
        eventTap = nil
        runLoopSource = nil
    }

    public func syncWithSettings(state: SettingsState) {
        if state.enableGlobalShortcuts {
            if eventTap == nil && isAccessibilityTrusted {
                setupEventTap()
            } else if let tap = eventTap {
                CGEvent.tapEnable(tap: tap, enable: true)
            }
        } else {
            if let tap = eventTap { CGEvent.tapEnable(tap: tap, enable: false) }
            releaseEverything()
        }
    }

    // MARK: - Monitoring & Event Tap

    public func startMonitoring() {
        stopMonitoring()
        self.isAccessibilityTrusted = Self.checkAccessibility(prompt: false)

        // 1. In-app local event monitor for immediate foreground responsiveness & key recording
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged, .otherMouseDown, .otherMouseUp]) { [weak self] event in
            guard let self = self else { return event }
            if self.isRecordingKeybind {
                self.recordEvent(event)
                return nil // Prevent key combinations from triggering menu shortcuts or typing during recording
            }
            if self.eventTap == nil { self.handleNSEvent(event) }
            return event
        }

        // 2. Global background event monitor (fallback when CGEventTap is not yet initialized)
        globalMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged, .otherMouseDown, .otherMouseUp]) { [weak self] event in
            guard let self = self else { return }
            // If the event tap is active, avoid duplicate processing from the global monitor
            if self.eventTap != nil { return }
            self.handleNSEvent(event)
        }

        // Key releases are lost while the Mac sleeps, locks or shows another user.
        if interruptionObservers.isEmpty {
            let center = NSWorkspace.shared.notificationCenter
            for name in [NSWorkspace.willSleepNotification, NSWorkspace.screensDidSleepNotification, NSWorkspace.sessionDidResignActiveNotification] {
                interruptionObservers.append(center.addObserver(forName: name, object: nil, queue: .main) { _ in
                    MainActor.assumeIsolated { GlobalPTT.shared.releaseEverything() }
                })
            }
        }

        if usesController { ControllerButtons.shared.start() }

        // 3. CGEvent Tap for low-latency background game PTT (requires Accessibility)
        if isAccessibilityTrusted {
            setupEventTap()
        }
    }

    public func stopMonitoring() {
        if let tap = eventTap {
            CGEvent.tapEnable(tap: tap, enable: false)
            if let src = runLoopSource {
                CFRunLoopRemoveSource(CFRunLoopGetMain(), src, .commonModes)
                self.runLoopSource = nil
            }
            self.eventTap = nil
        }
        permissionTimer?.invalidate()
        permissionTimer = nil
        if let local = localMonitor {
            NSEvent.removeMonitor(local)
            self.localMonitor = nil
        }
        if let global = globalMonitor {
            NSEvent.removeMonitor(global)
            self.globalMonitor = nil
        }
    }

    private func setupEventTap() {
        let mask: CGEventMask = (1 << CGEventType.keyDown.rawValue) |
                                (1 << CGEventType.keyUp.rawValue) |
                                (1 << CGEventType.flagsChanged.rawValue) |
                                (1 << CGEventType.otherMouseDown.rawValue) |
                                (1 << CGEventType.otherMouseUp.rawValue)

        let selfPtr = Unmanaged.passUnretained(self).toOpaque()

        let tap = CGEvent.tapCreate(
            tap: .cghidEventTap,
            place: .headInsertEventTap,
            options: .listenOnly,
            eventsOfInterest: mask,
            callback: { proxy, type, event, refcon -> Unmanaged<CGEvent>? in
                guard let refcon = refcon else { return Unmanaged.passUnretained(event) }
                let ptt = Unmanaged<GlobalPTT>.fromOpaque(refcon).takeUnretainedValue()

                if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
                    // Releases may have been missed meanwhile.
                    DispatchQueue.main.async { ptt.releaseEverything() }
                    if let tapPort = ptt.eventTap, SettingsState.shared.enableGlobalShortcuts {
                        CGEvent.tapEnable(tap: tapPort, enable: true)
                    }
                    return Unmanaged.passUnretained(event)
                }

                let mouse = type == .otherMouseDown || type == .otherMouseUp
                let keyCode = mouse ? UInt16(1000 + event.getIntegerValueField(.mouseEventButtonNumber)) : UInt16(event.getIntegerValueField(.keyboardEventKeycode))
                let flags = UInt(event.flags.rawValue)
                let isModifier = (type == .flagsChanged)
                let isDown: Bool
                if isModifier {
                    isDown = PTTKeybind.isModifierDown(keyCode: keyCode, modifierFlags: flags)
                } else {
                    isDown = (type == .keyDown || type == .otherMouseDown)
                }

                DispatchQueue.main.async {
                    ptt.handleKeyEvent(
                        keyCode: keyCode,
                        modifierFlags: flags,
                        isDown: isDown,
                        isModifierEvent: isModifier
                    )
                }
                return Unmanaged.passUnretained(event)
            },
            userInfo: selfPtr
        )

        guard let tap = tap else {
            print("[GlobalPTT] Notice: Unable to create CGEvent tap (Accessibility permission required)")
            return
        }

        self.eventTap = tap
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        self.runLoopSource = source
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        permissionTimer?.invalidate()
        permissionTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { _ in
            MainActor.assumeIsolated { GlobalPTT.shared.refreshAccessibilityStatus() }
        }
        permissionTimer?.tolerance = 2
    }

    private func handleNSEvent(_ event: NSEvent) {
        let isModifier = (event.type == .flagsChanged)
        let mouse = event.type == .otherMouseDown || event.type == .otherMouseUp
        let flags = UInt(event.modifierFlags.rawValue)
        let isDown: Bool
        if isModifier {
            isDown = PTTKeybind.isModifierDown(keyCode: event.keyCode, modifierFlags: flags)
        } else {
            isDown = (event.type == .keyDown || event.type == .otherMouseDown)
        }

        handleKeyEvent(
            keyCode: mouse ? UInt16(1000 + event.buttonNumber) : event.keyCode,
            modifierFlags: flags,
            isDown: isDown,
            isModifierEvent: isModifier
        )
    }

    private func shouldDebounce(action: KeybindAction) -> Bool {
        let now = Date()
        if let last = lastToggleTimes[action], now.timeIntervalSince(last) < 0.25 {
            return true
        }
        lastToggleTimes[action] = now
        return false
    }

    func handleKeyEvent(keyCode: UInt16, modifierFlags: UInt, isDown: Bool, isModifierEvent: Bool) {
        // Do not process global shortcuts while actively recording a new keybind
        if isRecordingKeybind || !SettingsState.shared.enableGlobalShortcuts { return }
        if (1000..<ControllerButtons.firstCode).contains(keyCode) && !SettingsState.shared.handleSideMouseButtons { return }
        let firstPress = isDown ? pressedKeys.insert(keyCode).inserted : false
        if !isDown { pressedKeys.remove(keyCode) }
        handleAdvancedShortcuts(keyCode: keyCode, flags: modifierFlags, down: isDown, firstPress: firstPress)
        handlePluginShortcuts(keyCode: keyCode, flags: modifierFlags, down: isDown, firstPress: firstPress)

        guard let store = activeStore else { return }

        // 1. Push-to-talk
        if (store.audioEngine as? MacAudioEngine)?.isPushToTalk ?? (SettingsState.shared.transmitMode == .pushToTalk) {
            let change = Self.change(of: currentKeybind, keyCode: keyCode, flags: modifierFlags, isDown: isDown, isModifierEvent: isModifierEvent)
            // Key auto-repeat isn't a new push.
            if change == .pressed, firstPress || isModifierEvent {
                applyPTT(store, down: true)
            } else if change == .released, store.isTransmissionHeld(.pushToTalk) {
                applyPTT(store, down: false)
            }
        }

        // 2. Push-to-whisper: opens the microphone for the chosen whisper target only.
        if let key = whisperKeybind {
            switch Self.change(of: key, keyCode: keyCode, flags: modifierFlags, isDown: isDown, isModifierEvent: isModifierEvent) {
            case .pressed: if !store.isTransmissionHeld(.whisperKey) { store.holdTransmission(.whisperKey, target: 1) }
            case .released: store.releaseTransmission(.whisperKey)
            case nil: break
            }
        }

        // 3. Toggles
        guard firstPress else { return }
        let toggles: [(KeybindAction, PTTKeybind?, @MainActor () -> Void)] = [
            (.mute, muteToggleKeybind, { store.toggleSelfMute() }),
            (.deafen, deafenToggleKeybind, { store.toggleSelfDeaf() }),
            (.overlay, overlayToggleKeybind, { FloatingOverlayManager.shared.toggle() }),
        ]
        for (action, key, run) in toggles {
            guard let key, Self.change(of: key, keyCode: keyCode, flags: modifierFlags, isDown: isDown, isModifierEvent: isModifierEvent) == .pressed else { continue }
            if !shouldDebounce(action: action) { run() }
            break
        }
    }

    enum KeyChange { case pressed, released }

    /// What a key event means for a key combination. Letting go of the key or of one of
    /// its modifiers both end it.
    static func change(of keybind: PTTKeybind, keyCode: UInt16, flags: UInt, isDown: Bool, isModifierEvent: Bool) -> KeyChange? {
        if keybind.isModifierKey {
            guard isModifierEvent, keybind.keyCode == keyCode else { return nil }
            return isDown ? .pressed : .released
        }
        if !isModifierEvent, keybind.keyCode == keyCode {
            if !isDown { return .released }
            return keybind.matches(keyCode: keyCode, modifierFlags: flags) ? .pressed : nil
        }
        let needed = keybind.modifierFlags & PTTKeybind.relevantModifierMask
        return isModifierEvent && flags & needed != needed ? .released : nil
    }

    private func handleAdvancedShortcuts(keyCode: UInt16, flags: UInt, down: Bool, firstPress: Bool) {
        guard let store = activeStore else { return }
        let preferences = ClientPreferences.shared
        for item in preferences.shortcuts {
            if item.command.needsChannel && item.serverKey != store.serverPreferenceKey { continue }
            guard let key = item.shortcut, key.keyCode == keyCode,
                  !down || key.matches(keyCode: keyCode, modifierFlags: flags) else { continue }
            if item.command == .pushToMute { store.audioEngine.setTemporaryMute(down) }
            // A held volume key keeps changing the volume.
            else if firstPress || down && (item.command == .volumeUp || item.command == .volumeDown) { item.perform(in: store) }
        }
        for (index, preset) in preferences.whisperPresets.prefix(28).enumerated() {
            if down && !firstPress { continue }
            guard preset.serverKey == store.serverPreferenceKey else { continue }
            guard let key = preset.shortcut, key.keyCode == keyCode,
                  !down || key.matches(keyCode: keyCode, modifierFlags: flags) else { continue }
            let id = UInt32(index + 3), source = TransmissionSource.preset(index)
            guard down else { store.releaseTransmission(source); continue }
            do {
                let sessions = store.users.filter { $0.certHash.map(preset.userHashes.contains) == true }.map(\.sessionId)
                store.client.setVoiceTarget(config: VoiceTargetConfig(id: id, sessions: sessions, channelId: preset.channelId,
                    group: preset.group.isEmpty ? nil : preset.group, links: preset.links, children: preset.children))
            }
            store.holdTransmission(source, target: UInt8(id))
        }
    }

    // MARK: - Plugin Shortcuts

    /// Bind (or clear with nil) a plugin action and tell the host.
    public func setPluginShortcut(_ keybind: PTTKeybind?, pluginKey: String, actionId: String) {
        var actions = pluginShortcutBindings[pluginKey] ?? [:]
        actions[actionId] = keybind
        pluginShortcutBindings[pluginKey] = actions.isEmpty ? nil : actions
        PluginCenter.shared.pushShortcutBindings(pluginKey: pluginKey)
    }

    public func removePluginShortcuts(pluginKey: String) {
        pluginShortcutBindings.removeValue(forKey: pluginKey)
        pressedPluginActions = pressedPluginActions.filter { $0.pluginKey != pluginKey }
    }

    /// Presses go to every action bound to the combination; releases go to
    /// the actions this key started (the host drops releases of non-hold actions).
    private func handlePluginShortcuts(keyCode: UInt16, flags: UInt, down: Bool, firstPress: Bool) {
        guard !pluginShortcutBindings.isEmpty || !pressedPluginActions.isEmpty else { return }
        if down {
            guard firstPress else { return }
            for action in PluginShortcutMapping.actions(bindings: pluginShortcutBindings, keyCode: keyCode, flags: flags) {
                pressedPluginActions.insert(action)
                PluginCenter.shared.shortcutPressed(action, pressed: true)
            }
        } else {
            let released = pressedPluginActions.filter { pluginShortcutBindings[$0.pluginKey]?[$0.actionId]?.keyCode == keyCode }
            for action in released.sorted(by: { ($0.pluginKey, $0.actionId) < ($1.pluginKey, $1.actionId) }) {
                pressedPluginActions.remove(action)
                PluginCenter.shared.shortcutPressed(action, pressed: false)
            }
        }
    }

    func controllerButton(_ code: UInt16, isDown: Bool) {
        guard let action = activeRecordingAction else {
            return handleKeyEvent(keyCode: code, modifierFlags: 0, isDown: isDown, isModifierEvent: false)
        }
        guard isDown else { return }
        applyRecordedKeybind(PTTKeybind(keyCode: code, modifierFlags: 0), for: action)
        isRecordingKeybind = false
    }

    private var usesController: Bool {
        let own = [keybinds.pushToTalk, keybinds.whisper, keybinds.mute, keybinds.deafen, keybinds.overlay]
        let advanced = ClientPreferences.shared.shortcuts.map(\.shortcut) + ClientPreferences.shared.whisperPresets.map(\.shortcut)
        let plugins = pluginShortcutBindings.values.flatMap(\.values)
        return (own + advanced + plugins).contains { $0.map { $0.keyCode >= ControllerButtons.firstCode } == true }
    }

    private func recordEvent(_ event: NSEvent) {
        if event.type == .otherMouseDown && SettingsState.shared.handleSideMouseButtons {
            let code = UInt16(1000 + event.buttonNumber)
            if let action = activeRecordingAction { applyRecordedKeybind(PTTKeybind(keyCode: code, displayString: "Mouse \(event.buttonNumber + 1)"), for: action) }
            activeRecordingAction = nil; return
        }
        guard let action = activeRecordingAction else { return }

        let currentModifiers = UInt(event.modifierFlags.rawValue) & PTTKeybind.relevantModifierMask

        if event.type == .flagsChanged {
            self.recordedModifiers = currentModifiers

            if PTTKeybind.isModifierKeyCode(event.keyCode) {
                let isDown = PTTKeybind.isModifierDown(keyCode: event.keyCode, modifierFlags: UInt(event.modifierFlags.rawValue))
                if isDown {
                    self.lastModifierKeyCode = event.keyCode
                } else {
                    // Standalone modifier key was pressed and released without any other key
                    if let modKey = self.lastModifierKeyCode, currentModifiers == 0 {
                        let newKeybind = PTTKeybind(keyCode: modKey, modifierFlags: 0)
                        applyRecordedKeybind(newKeybind, for: action)
                        self.activeRecordingAction = nil
                        self.recordedModifiers = 0
                        self.lastModifierKeyCode = nil
                        return
                    }
                }
            }
            return
        }

        if event.type == .keyDown {
            // 1. Escape with no modifiers cancels recording
            if event.keyCode == 53 && currentModifiers == 0 {
                if action == .custom { customRecorder = nil }
                self.activeRecordingAction = nil
                self.recordedModifiers = 0
                self.lastModifierKeyCode = nil
                return
            }

            // 2. Delete / Backspace with no modifiers clears shortcut
            if event.keyCode == 51 && currentModifiers == 0 {
                applyRecordedKeybind(nil, for: action)
                self.activeRecordingAction = nil
                self.recordedModifiers = 0
                self.lastModifierKeyCode = nil
                return
            }

            // 3. Normal key pressed with or without modifiers -> Save combination!
            let newKeybind = PTTKeybind(keyCode: event.keyCode, modifierFlags: currentModifiers)
            applyRecordedKeybind(newKeybind, for: action)
            self.activeRecordingAction = nil
            self.recordedModifiers = 0
            self.lastModifierKeyCode = nil
        }
    }

    private func applyRecordedKeybind(_ keybind: PTTKeybind?, for action: KeybindAction) {
        switch action {
        case .custom: customRecorder?(keybind); customRecorder = nil
        case .ptt:
            self.currentKeybind = keybind ?? .defaultGrave
        case .whisper:
            self.whisperKeybind = keybind
        case .mute:
            self.muteToggleKeybind = keybind
        case .deafen:
            self.deafenToggleKeybind = keybind
        case .overlay:
            self.overlayToggleKeybind = keybind
        }
    }

    private func saveKeybinds() {
        let saved: [(String, PTTKeybind?)] = [
            ("Swimble_PTTKeybind", keybinds.pushToTalk), ("Swimble_WhisperKeybind", keybinds.whisper), ("Swimble_MuteKeybind", keybinds.mute),
            ("Swimble_DeafenKeybind", keybinds.deafen), ("Swimble_OverlayKeybind", keybinds.overlay),
        ]
        for (key, keybind) in saved {
            AppDefaults.standard.set(keybind.flatMap { try? JSONEncoder().encode($0) }, forKey: key)
        }
    }
}
