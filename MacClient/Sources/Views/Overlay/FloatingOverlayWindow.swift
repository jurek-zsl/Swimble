import SwiftUI
import AppKit

/// Someone in the overlay's list.
struct OverlayMember: Identifiable, Equatable {
    let id: UInt32
    let name: String
    let isMe: Bool
    let isTalking: Bool
    let talkingState: TalkingState
    let isMuted: Bool
    let isDeafened: Bool
    let isPrioritySpeaker: Bool

    /// You first, then whoever talks, then by name.
    @MainActor static func members(of store: MumbleStore) -> [OverlayMember] {
        let me = store.users.first { $0.sessionId == store.mySessionId }
        let myself = OverlayMember(id: store.mySessionId ?? 0, name: String(localized: "\(me.map(store.displayName) ?? String(localized: "You")) (you)"), isMe: true,
                                   isTalking: store.audioEngine.isTransmitting, talkingState: store.isWhispering ? .whisper : .talking,
                                   isMuted: store.isSelfMuted, isDeafened: store.isSelfDeafened, isPrioritySpeaker: me?.isPrioritySpeaker ?? false)
        let others = store.users.filter { $0.sessionId != store.mySessionId && $0.channelId == store.myChannelId }.map { user in
            let talking = store.talking.person(user.sessionId)
            return OverlayMember(id: user.sessionId, name: store.displayName(user), isMe: false, isTalking: talking.isTalking, talkingState: talking.state ?? .passive,
                          isMuted: user.isMuted || user.isSelfMuted || store.isUserLocallyMuted(sessionId: user.sessionId),
                          isDeafened: user.isDeafened || user.isSelfDeafened, isPrioritySpeaker: user.isPrioritySpeaker)
        }
        return [myself] + others.sorted { $0.isTalking == $1.isTalking ? $0.name.localizedStandardCompare($1.name) == .orderedAscending : $0.isTalking }
    }

    /// What its color and symbols mean, in words.
    var stateText: String {
        var states: [String] = []
        if isTalking { states.append(String(localized: "Talking")) }
        if isMuted { states.append(String(localized: "Muted")) }
        if isDeafened { states.append(String(localized: "Deafened")) }
        if isPrioritySpeaker { states.append(String(localized: "Priority Speaker")) }
        return states.formatted(.list(type: .and))
    }
}

private struct OverlayMemberRow: View {
    let member: OverlayMember

    var body: some View {
        HStack(spacing: 7) {
            SpeakingOrbView(isTalking: member.isTalking, talkingState: member.talkingState, size: 8)
            Text(verbatim: member.name).font(.callout.weight(member.isTalking ? .semibold : .regular)).foregroundStyle(member.isMe ? Color.accentColor : .primary).lineLimit(1)
            Spacer(minLength: 4)
            if member.isPrioritySpeaker { Image(systemName: "star.fill").foregroundStyle(.yellow) }
            if member.isMuted { Image(systemName: "mic.slash.fill").foregroundStyle(.red) }
            if member.isDeafened { Image(systemName: "headphones.slash").foregroundStyle(.red) }
        }
        .font(.caption)
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(member.isTalking ? Color.green.opacity(0.14) : .clear, in: .rect(cornerRadius: 6))
        .help(Text(verbatim: member.stateText))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: member.name))
        .accessibilityValue(Text(verbatim: member.stateText))
    }
}

/// What the overlay window shows: the active server window, or a hint without one.
/// The window takes the height this needs.
struct FloatingOverlayRoot: View {
    private var settings: SettingsState { .shared }

    var body: some View {
        let store = GlobalPTT.shared.activeStore
        Group {
            if let store {
                FloatingOverlayView(store: store).id(ObjectIdentifier(store))
            } else {
                Text("No server window is open").font(.callout).foregroundStyle(.secondary).frame(maxWidth: .infinity, minHeight: 40).glassEffect(.regular, in: .capsule)
            }
        }
        .frame(width: (store?.connectionStatus == .connected ? 340 : 240) + (settings.showFpsCounter ? 60 : 0) + (settings.showCurrentTime ? 76 : 0))
        .fixedSize()
        .onGeometryChange(for: CGSize.self) { $0.size } action: { FloatingOverlayManager.shared.resize(to: $0) }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .respectsReduceMotion()
    }
}

/// Who is talking in your channel, small enough to keep above a full-screen game.
struct FloatingOverlayView: View {
    let store: MumbleStore
    @State private var isCollapsed = false

    private var settings: SettingsState { .shared }
    private var overlay: FloatingOverlayManager { .shared }
    private var isConnected: Bool { store.connectionStatus == .connected }

    var body: some View {
        let members = isConnected ? OverlayMember.members(of: store) : []
        let speaker = members.first(where: \.isTalking)
        let isCard = isConnected && !isCollapsed
        VStack(spacing: 0) {
            header(members: members, speaker: isCard ? nil : speaker)
            if isCard {
                Divider().opacity(0.4).padding(.horizontal, 8)
                PluginOverlayContributionsView(store: store, placement: "top")
                ScrollView {
                    VStack(spacing: 2) {
                        ForEach(members) { member in
                            HStack(spacing: 2) {
                                OverlayMemberRow(member: member)
                                PluginOverlayUserBadges(store: store, session: member.id)
                            }
                        }
                    }
                    .padding(4)
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(maxHeight: 220)
                PluginOverlayContributionsView(store: store, placement: "bottom")
            }
        }
        // One piece of glass for all of it: glass can't be seen through other glass.
        .glassEffect(.regular.tint(speaker == nil ? nil : .green.opacity(0.1)), in: .rect(cornerRadius: isCard ? 14 : 20))
        .contextMenu { menu(count: members.count) }
    }

    private func header(members: [OverlayMember], speaker: OverlayMember?) -> some View {
        HStack(spacing: 8) {
            HStack(spacing: 6) {
                Capsule().fill(.secondary.opacity(0.5)).frame(width: 3.5, height: 14).accessibilityHidden(true)
                if let speaker {
                    SpeakingOrbView(isTalking: true, talkingState: speaker.talkingState, size: 8)
                    Text(verbatim: speaker.name).lineLimit(1).accessibilityLabel(Text("\(speaker.name) is talking"))
                } else if isConnected {
                    Text(verbatim: store.myChannel?.name ?? store.activeBookmark?.name ?? "").lineLimit(1)
                    Text(members.count, format: .number).foregroundStyle(.secondary).accessibilityLabel(Text("\(members.count) people in this channel"))
                } else {
                    Text(store.connectionStatus == .connecting ? "Connecting…" : "Not connected").foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .font(.callout.weight(.semibold))
            .frame(maxHeight: .infinity)
            .contentShape(.rect)
            .help("Drag to move the overlay")
            .gesture(DragGesture(minimumDistance: 1).onChanged { _ in overlay.handleDrag() }.onEnded { _ in overlay.endDrag() })

            Group {
                if settings.showFpsCounter {
                    Text("\(overlay.refreshRate) Hz")
                        .foregroundStyle(Color.swimbleHex(settings.overlayColorHex))
                        .accessibilityLabel(Text("Display refresh rate: \(overlay.refreshRate) Hz"))
                        .help("How often this display can redraw. This isn't your game's frame rate.")
                }
                if settings.showCurrentTime {
                    TimelineView(.everyMinute) { Text($0.date, style: .time) }.help("Current Time")
                }
            }
            .font(.callout.monospacedDigit())
            .fixedSize()

            HStack(spacing: 4) {
                if isConnected {
                    button("Mute Microphone", store.isSelfMuted ? "mic.slash.fill" : "mic.fill", isOn: store.isSelfMuted) { store.toggleSelfMute() }
                    button("Deafen Audio", store.isSelfDeafened ? "headphones.slash" : "headphones", isOn: store.isSelfDeafened) { store.toggleSelfDeaf() }
                    button(isCollapsed ? "Show Everyone" : "Show Only Who Talks", isCollapsed ? "chevron.down" : "chevron.up") { isCollapsed.toggle() }
                }
                button("Hide Overlay", "xmark") { overlay.hide() }
            }
        }
        .padding(.horizontal, 10)
        .frame(height: 40)
    }

    /// `isOn` is for the ones that switch something.
    private func button(_ title: LocalizedStringKey, _ symbol: String, isOn: Bool? = nil, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(.caption.bold()).foregroundStyle(isOn == true ? Color.red : .primary).frame(width: 24, height: 24)
                .background((isOn == true ? Color.red : .secondary).opacity(0.18), in: .circle)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(title)
        .accessibilityValue(isOn.map { $0 ? Text("On") : Text("Off") } ?? Text(verbatim: ""))
        .help(title)
    }

    @ViewBuilder private func menu(count: Int) -> some View {
        if isConnected {
            Text("\(count) people in this channel")
            Divider()
            Toggle("Mute Microphone", isOn: Binding(get: { store.isSelfMuted }, set: { _ in store.toggleSelfMute() }))
            Toggle("Deafen Audio", isOn: Binding(get: { store.isSelfDeafened }, set: { _ in store.toggleSelfDeaf() }))
            Divider()
            Toggle("Show Everyone", isOn: Binding(get: { !isCollapsed }, set: { isCollapsed = !$0 }))
            Divider()
        }
        Button("Reset Overlay Position") { overlay.resetPosition() }
        Button("Hide Overlay") { overlay.hide() }
    }
}

/// Custom hosting view enabling instant first-click interactions while running as a floating non-activating panel.
final class OverlayHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        return true
    }
}

final class FloatingOverlayPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    convenience init(contentRect: NSRect) {
        self.init(
            contentRect: contentRect,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        // The game can use an elevated window in another application's full-screen Space.
        level = .statusBar
        collectionBehavior = [.canJoinAllApplications, .canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        isMovableByWindowBackground = true
        isReleasedWhenClosed = false
    }
}

/// Window controller managing the always-on-top floating game overlay panel.
@MainActor
@Observable
public final class FloatingOverlayManager {
    public static let shared = FloatingOverlayManager()

    public private(set) var panel: NSPanel?
    public private(set) var isVisible: Bool = false
    /// Of the display the overlay is on, in Hz.
    public private(set) var refreshRate = 60
    @ObservationIgnored private var screenObserver: NSObjectProtocol?

    @ObservationIgnored private var initialMouseOffset: CGPoint? = nil
    private let userDefaultsXKey = "Swimble_Overlay_Position_X"
    private let userDefaultsYKey = "Swimble_Overlay_Position_Y"

    private init() {}

    public func toggle() {
        if isVisible && panel?.isVisible == true { hide() } else { show() }
    }

    /// Shows the overlay for whichever server window is active, now and later.
    public func show() {
        if panel == nil {
            let overlayView = FloatingOverlayRoot()
            let hosting = OverlayHostingView(rootView: overlayView)
            hosting.sizingOptions = []
            hosting.translatesAutoresizingMaskIntoConstraints = true
            hosting.autoresizingMask = [.width, .height]

            let size = hosting.fittingSize.width > 0 ? hosting.fittingSize : CGSize(width: 340, height: 40)
            let p = FloatingOverlayPanel(contentRect: NSRect(origin: loadInitialOrigin(size: size), size: size))
            p.contentView = hosting
            self.panel = p
            screenObserver = NotificationCenter.default.addObserver(forName: NSWindow.didChangeScreenNotification, object: p, queue: .main) { _ in
                MainActor.assumeIsolated { FloatingOverlayManager.shared.updateRefreshRate() }
            }
        }

        panel?.orderFrontRegardless()
        updateRefreshRate()
        isVisible = true
        rememberVisibility()
    }

    private func updateRefreshRate() {
        refreshRate = panel?.screen?.maximumFramesPerSecond ?? NSScreen.main?.maximumFramesPerSecond ?? 60
    }

    private func rememberVisibility() {
        if SettingsState.shared.overlayEnabled != isVisible { SettingsState.shared.set(\.overlayEnabled, to: isVisible) }
    }

    public func hide() {
        panel?.orderOut(nil)
        isVisible = false
        rememberVisibility()
    }

    /// Follows the size of the content. The top edge stays where it is.
    func resize(to size: CGSize) {
        guard let panel, panel.frame.size != size, size.width > 0, size.height > 0 else { return }
        var frame = panel.frame
        // While it is dragged, the pointer decides where it is.
        if initialMouseOffset == nil {
            frame.origin.y += frame.height - size.height
            if let visible = (panel.screen ?? NSScreen.main)?.visibleFrame { frame.origin.x = max(visible.minX, min(frame.origin.x, visible.maxX - size.width - 10)) }
        }
        frame.size = size
        panel.setFrame(frame, display: true)
    }

    // MARK: - Dragging & Window Position Management

    public func handleDrag() {
        guard let panel = panel else { return }
        let currentMouse = NSEvent.mouseLocation

        if initialMouseOffset == nil {
            initialMouseOffset = CGPoint(
                x: panel.frame.origin.x - currentMouse.x,
                y: panel.frame.origin.y - currentMouse.y
            )
        }

        guard let offset = initialMouseOffset else { return }
        let newOrigin = CGPoint(
            x: currentMouse.x + offset.x,
            y: currentMouse.y + offset.y
        )
        panel.setFrameOrigin(newOrigin)
    }

    public func endDrag() {
        initialMouseOffset = nil
        if let panel = panel {
            savePosition(panel.frame.origin)
            if SettingsState.shared.overlayPositionPreset != .custom { SettingsState.shared.set(\.overlayPositionPreset, to: .custom) }
        }
    }

    public func savePosition(_ origin: CGPoint) {
        AppDefaults.standard.set(origin.x, forKey: userDefaultsXKey)
        AppDefaults.standard.set(origin.y, forKey: userDefaultsYKey)
    }

    public func resetPosition() {
        SettingsState.shared.set(\.overlayPositionPreset, to: .topRight)
        applyPosition(preset: .topRight)
    }

    public func applyPosition(preset: OverlayPositionPreset) {
        guard let panel = panel, let screen = panel.screen ?? NSScreen.main else { return }
        guard let origin = Self.origin(for: preset, size: panel.frame.size, in: screen.visibleFrame) else { return }
        panel.setFrameOrigin(origin)
        savePosition(origin)
    }

    static func origin(for preset: OverlayPositionPreset, size: CGSize, in area: CGRect, margin: CGFloat = 32) -> CGPoint? {
        let left = area.minX + margin, right = area.maxX - size.width - margin
        let bottom = area.minY + margin, top = area.maxY - size.height - margin
        return switch preset {
        case .topLeft: CGPoint(x: left, y: top)
        case .topRight: CGPoint(x: right, y: top)
        case .bottomLeft: CGPoint(x: left, y: bottom)
        case .bottomRight: CGPoint(x: right, y: bottom)
        case .custom: nil
        }
    }

    private func loadInitialOrigin(size: CGSize) -> CGPoint {
        let preset = SettingsState.shared.overlayPositionPreset
        guard let area = NSScreen.main?.visibleFrame else { return .zero }
        // A corner is computed anew: the display may have changed since.
        if let origin = Self.origin(for: preset, size: size, in: area) { return origin }
        guard AppDefaults.standard.object(forKey: userDefaultsXKey) != nil, AppDefaults.standard.object(forKey: userDefaultsYKey) != nil else { return Self.origin(for: .topRight, size: size, in: area) ?? .zero }
        return ensureVisibleOnScreen(CGPoint(x: AppDefaults.standard.double(forKey: userDefaultsXKey), y: AppDefaults.standard.double(forKey: userDefaultsYKey)), size: size)
    }

    private func ensureVisibleOnScreen(_ origin: CGPoint, size: CGSize) -> CGPoint {
        let testRect = NSRect(origin: origin, size: size)
        for screen in NSScreen.screens {
            if screen.visibleFrame.intersects(testRect) {
                return origin
            }
        }
        // Fall back to main screen top-left if candidate is off-screen
        if let screen = NSScreen.main {
            let vf = screen.visibleFrame
            return CGPoint(x: vf.minX + 32, y: vf.maxY - size.height - 32)
        }
        return origin
    }
}

extension Color {
    public static func swimbleHex(_ hex: String) -> Color {
        var cleanHex = hex.trimmingCharacters(in: .whitespacesAndNewlines)
        if cleanHex.hasPrefix("#") {
            cleanHex.removeFirst()
        }
        guard cleanHex.count == 6, let intVal = UInt64(cleanHex, radix: 16) else {
            return .cyan
        }
        let r = Double((intVal >> 16) & 0xFF) / 255.0
        let g = Double((intVal >> 8) & 0xFF) / 255.0
        let b = Double(intVal & 0xFF) / 255.0
        return Color(red: r, green: g, blue: b)
    }

    public func toSwimbleHex() -> String {
        guard let components = NSColor(self).usingColorSpace(.sRGB) else {
            return "#00E5FF"
        }
        let r = Int(components.redComponent * 255.0)
        let g = Int(components.greenComponent * 255.0)
        let b = Int(components.blueComponent * 255.0)
        return String(format: "#%02X%02X%02X", r, g, b)
    }
}
