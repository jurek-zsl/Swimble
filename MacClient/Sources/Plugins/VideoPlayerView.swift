import SwiftUI
import AppKit

// MARK: - Native video player (sui `video` with `controls: true`)

/// A plugin video surface with native player chrome (swimble.ui v2,
/// rust-core/include/sui-1.md): title, subtitle and a "LIVE" pill on top, a
/// compact bottom bar with volume (speaker button + short slider), an "Info"
/// button for the plugin's `stats`, a gear pull-down with the plugin's `menu`
/// nodes, and fullscreen. The chrome hides ~2.5 s after the pointer stops
/// moving over the video and comes back on hover.
///
/// Events on the node's own id: `volume` (number, on slider release) and
/// `mute` (bool). Fullscreen is host-only: the same surface is shown in a
/// dedicated full-screen window with the same controls.
struct SUIVideoPlayerView: View {
    let node: SUINode
    let env: SUIEnvironment
    /// Set on the player inside the full-screen window.
    var fullscreenSession: VideoPlayerFullscreen? = nil

    @State private var controlsVisible = false
    @State private var hideTask: Task<Void, Never>?
    @State private var showsStats = false
    /// Optimistic volume/mute until the plugin answers with a new tree.
    @State private var pendingVolume: Double?
    @State private var pendingMuted: Bool?
    @State private var adjustingVolume = false
    /// The full-screen window opened from this (inline) player.
    @State private var fullscreen: VideoPlayerFullscreen?

    private var isFullscreen: Bool { fullscreenSession != nil }

    static let hideDelay: Duration = .milliseconds(2500)

    var body: some View {
        let fill = node.string("fit") == "fill"
        let stats = node.stats
        // While this inline player has a full-screen window open, it lets go
        // of its own layer. Otherwise a second renderer sits in the covered
        // main window, where its queue is never drained: it pins frame
        // buffers and the full-screen picture stutters and repeats.
        Group {
            if fullscreen == nil {
                VideoPlayerSurface(surface: node.surfaceId, fill: fill)
            } else {
                Color.black
                    .overlay {
                        Label("Playing in full screen", systemImage: "arrow.up.left.and.arrow.down.right")
                            .font(.caption)
                            .foregroundStyle(.white.opacity(0.7))
                    }
            }
        }
            .modifier(VideoPlayerFrame(node: node, fill: fill, fullscreen: isFullscreen))
            .overlay {
                chrome
                    .opacity(controlsVisible ? 1 : 0)
                    .allowsHitTesting(controlsVisible)
            }
            .overlay(alignment: .topTrailing) {
                if showsStats, !stats.isEmpty {
                    VideoPlayerStatsOverlay(stats: stats, compact: !isFullscreen)
                        .padding(8)
                        .padding(.top, hasTopBar ? (isFullscreen ? 44 : 34) : 0)
                        .transition(.opacity)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: isFullscreen ? 0 : 10, style: .continuous))
            .contentShape(Rectangle())
            .onContinuousHover { phase in
                switch phase {
                case .active:
                    revealControls()
                case .ended:
                    scheduleHide(after: .milliseconds(600))
                }
            }
            .onTapGesture(count: 2) { toggleFullscreen() }
            .onChange(of: node) { _, newNode in
                if !adjustingVolume { pendingVolume = nil }
                pendingMuted = nil
                fullscreen?.update(node: newNode, env: env)
            }
            .onAppear {
                if isFullscreen { revealControls() }
            }
            .onDisappear {
                hideTask?.cancel()
                fullscreen?.close()
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel(node.string("title") ?? String(localized: "Video"))
    }

    // MARK: Chrome

    private var hasTopBar: Bool {
        node.string("title") != nil || node.string("subtitle") != nil || (node.bool("live") ?? false)
    }

    private var chrome: some View {
        VStack(spacing: 0) {
            if hasTopBar { topBar }
            Spacer(minLength: 0)
            bottomBar
        }
        .foregroundStyle(.white)
        .animation(.easeInOut(duration: 0.2), value: controlsVisible)
    }

    private var topBar: some View {
        HStack(alignment: .center, spacing: 6) {
            if node.bool("live") ?? false {
                VideoPlayerLivePill(large: isFullscreen)
            }
            VStack(alignment: .leading, spacing: 1) {
                if let title = node.string("title") {
                    Text(title)
                        .font(.system(size: isFullscreen ? 15 : 12, weight: .semibold))
                        .lineLimit(1)
                }
                if let subtitle = node.string("subtitle") {
                    Text(subtitle)
                        .font(.system(size: isFullscreen ? 12 : 10))
                        .foregroundStyle(.white.opacity(0.75))
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 0)
        }
        .shadow(color: .black.opacity(0.35), radius: 2, y: 1)
        .padding(.horizontal, 10)
        .padding(.top, isFullscreen ? 14 : 8)
        .padding(.bottom, 16)
        .background(LinearGradient(colors: [.black.opacity(0.55), .clear], startPoint: .top, endPoint: .bottom))
    }

    private var bottomBar: some View {
        HStack(spacing: 2) {
            if showsVolume { volumeControls }
            Spacer(minLength: 4)
            ForEach(node.actionNodes) { action in
                let label = action.string("label") ?? ""
                let destructive = action.string("role") == "destructive"
                Button {
                    env.send(action.nodeId ?? "", SUIEvent.click)
                } label: {
                    VideoPlayerButtonLabel(symbol: action.string("symbol") ?? "questionmark.circle", large: isFullscreen)
                        .foregroundStyle(destructive ? Color.red : Color.white)
                }
                .buttonStyle(.plain)
                .disabled(action.bool("disabled") == true)
                .help(label)
                .accessibilityLabel(label)
            }
            if !node.stats.isEmpty {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) { showsStats.toggle() }
                } label: {
                    VideoPlayerButtonLabel(symbol: showsStats ? "info.circle.fill" : "info.circle", large: isFullscreen)
                }
                .buttonStyle(.plain)
                .help(showsStats ? "Hide Info" : "Info")
                .accessibilityLabel("Info")
            }
            let menu = node.menuNodes
            if !menu.isEmpty {
                Menu {
                    VideoPlayerMenuItems(nodes: menu, env: env)
                } label: {
                    VideoPlayerButtonLabel(symbol: "gearshape.fill", large: isFullscreen)
                        .foregroundStyle(.white)
                }
                .menuStyle(.button)
                .buttonStyle(.plain)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Settings")
                .accessibilityLabel("Settings")
            }
            if showsPictureInPictureButton {
                let inPiP = SystemPictureInPicture.shared.isShowing(node.surfaceId)
                Button {
                    togglePictureInPicture()
                } label: {
                    VideoPlayerButtonLabel(symbol: inPiP ? "pip.exit" : "pip.enter", large: isFullscreen)
                }
                .buttonStyle(.plain)
                .help(inPiP ? "Exit Picture in Picture" : "Picture in Picture")
                .accessibilityLabel(inPiP ? "Exit Picture in Picture" : "Picture in Picture")
            }
            Button {
                toggleFullscreen()
            } label: {
                VideoPlayerButtonLabel(symbol: isFullscreen ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right",
                                       large: isFullscreen)
            }
            .buttonStyle(.plain)
            .help(isFullscreen ? "Exit Full Screen (Esc)" : "Full Screen")
            .accessibilityLabel(isFullscreen ? "Exit Full Screen" : "Full Screen")
        }
        .padding(.horizontal, 6)
        .padding(.top, 16)
        .padding(.bottom, isFullscreen ? 12 : 4)
        .background(LinearGradient(colors: [.clear, .black.opacity(0.6)], startPoint: .top, endPoint: .bottom))
    }

    // MARK: Volume

    /// The volume control needs `volume` and the node `id` its events report.
    private var showsVolume: Bool { node.nodeId != nil && node.number("volume") != nil }

    private var isMuted: Bool { pendingMuted ?? node.bool("muted") ?? false }

    private var currentVolume: Double {
        let maximum = node.volumeMax
        return min(max(pendingVolume ?? node.number("volume") ?? 0, 0), maximum)
    }

    private var speakerSymbol: String {
        let fraction = currentVolume / node.volumeMax
        if isMuted || currentVolume <= 0 { return "speaker.slash.fill" }
        if fraction < 0.34 { return "speaker.wave.1.fill" }
        if fraction < 0.67 { return "speaker.wave.2.fill" }
        return "speaker.wave.3.fill"
    }

    private var volumeControls: some View {
        let maximum = node.volumeMax
        let value = Binding<Double>(
            get: { currentVolume },
            set: { pendingVolume = min(max($0, 0), maximum) }
        )
        let percent = Int((currentVolume * 100).rounded())
        return HStack(spacing: 4) {
            Button {
                toggleMute()
            } label: {
                VideoPlayerButtonLabel(symbol: speakerSymbol, large: isFullscreen)
                    .contentTransition(.symbolEffect(.replace))
            }
            .buttonStyle(.plain)
            .help(isMuted ? "Unmute" : "Mute")
            .accessibilityLabel(isMuted ? "Unmute" : "Mute")

            Slider(value: value, in: 0...maximum, onEditingChanged: { editing in volumeEditingChanged(editing) })
                .controlSize(.mini)
                .tint(.white)
                .frame(width: isFullscreen ? 110 : 80)
                .opacity(isMuted ? 0.5 : 1)
                .help("Volume \(percent)%")
                .accessibilityLabel("Volume")
                .accessibilityValue("\(percent)%")

            if adjustingVolume {
                Text("\(percent)%")
                    .font(.system(size: 10, weight: .medium).monospacedDigit())
                    .foregroundStyle(.white.opacity(0.85))
                    .transition(.opacity)
            }
        }
    }

    private func volumeEditingChanged(_ editing: Bool) {
        adjustingVolume = editing
        if editing {
            revealControls()
            return
        }
        guard let id = node.nodeId else { return }
        let final = currentVolume
        pendingVolume = final
        env.send(id, SUIEvent.volume, .number(final))
        revealControls()
    }

    private func toggleMute() {
        guard let id = node.nodeId else { return }
        let muted = !isMuted
        pendingMuted = muted
        env.send(id, SUIEvent.mute, .bool(muted))
    }

    // MARK: Auto-hide

    private func revealControls() {
        if !controlsVisible {
            withAnimation(.easeOut(duration: 0.15)) { controlsVisible = true }
        }
        scheduleHide(after: Self.hideDelay)
    }

    private func scheduleHide(after delay: Duration) {
        hideTask?.cancel()
        hideTask = Task { @MainActor in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, !adjustingVolume else { return }
            withAnimation(.easeInOut(duration: 0.3)) { controlsVisible = false }
            if isFullscreen { NSCursor.setHiddenUntilMouseMoves(true) }
        }
    }

    // MARK: Picture in Picture

    /// Inline only (the full-screen player has its own window to leave first),
    /// for a live surface, on Macs that support system PiP.
    private var showsPictureInPictureButton: Bool {
        guard !isFullscreen, SystemPictureInPicture.isSupported, let surface = node.surfaceId, surface != 0 else { return false }
        return !VideoSurfaceRegistry.shared.endedSurfaces.contains(surface)
    }

    private func togglePictureInPicture() {
        let pip = SystemPictureInPicture.shared
        guard let surface = node.surfaceId else { return }
        if pip.isShowing(surface) {
            pip.stop(restore: true)
            return
        }
        fullscreen?.close()
        let title = node.string("title") ?? VideoSurfaceRegistry.shared.surfaces[surface]?.label
        pip.start(surface: surface, title: title, origin: NSApp.keyWindow)
    }

    // MARK: Fullscreen

    private func toggleFullscreen() {
        if let fullscreenSession {
            fullscreenSession.exit()
        } else if let fullscreen {
            fullscreen.exit()
        } else {
            let session = VideoPlayerFullscreen(node: node, env: env)
            fullscreen = session
            session.present(on: NSApp.keyWindow?.screen ?? NSScreen.main) {
                fullscreen = nil
            }
        }
    }
}

// MARK: - Pieces

/// The video itself. Uses the same layer view as `VideoSurfaceView` (several
/// views may show one surface at once), without its label pill: the player
/// draws the title in its own chrome.
private struct VideoPlayerSurface: View {
    let surface: UInt64?
    let fill: Bool

    var body: some View {
        let registry = VideoSurfaceRegistry.shared
        if let surface, surface != 0, !registry.endedSurfaces.contains(surface),
           SystemPictureInPicture.shared.isShowing(surface) {
            // Playing in system PiP: let go of this layer (like the inline
            // player does for its full-screen window).
            PictureInPicturePlaceholder(surface: surface)
        } else if let surface, surface != 0, !registry.endedSurfaces.contains(surface) {
            VideoSurfaceLayerView(surface: surface,
                                  orientation: registry.orientations[surface] ?? .identity,
                                  fill: fill)
        } else {
            Color.black
                .overlay {
                    Label("Video ended", systemImage: "video.slash")
                        .font(.caption)
                        .foregroundStyle(.white.opacity(0.7))
                }
                .accessibilityLabel("Video ended")
        }
    }
}

/// Inline: the surface's aspect ratio (like a plain `video` node). Full
/// screen: the whole window (the layer letterboxes itself).
private struct VideoPlayerFrame: ViewModifier {
    let node: SUINode
    let fill: Bool
    let fullscreen: Bool
    @Environment(\.pluginContentFitsContainer) private var fitsContainer

    func body(content: Content) -> some View {
        if fullscreen {
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.black)
        } else {
            let aspect = node.aspectRatio ?? node.surfaceId.flatMap { VideoSurfaceRegistry.shared.displayAspect(for: $0) } ?? 16.0 / 9.0
            if fitsContainer {
                // Docked stage / PiP: letterbox inside the space given.
                content
                    .aspectRatio(CGFloat(aspect), contentMode: .fit)
                    .frame(minWidth: 120, minHeight: 68)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .modifier(StageLetterboxReporting(surface: node.surfaceId, aspect: aspect))
            } else {
                content
                    .aspectRatio(CGFloat(aspect), contentMode: fill ? .fill : .fit)
                    .frame(minWidth: 160, minHeight: 90)
            }
        }
    }
}

private struct VideoPlayerButtonLabel: View {
    let symbol: String
    var large = false

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: large ? 15 : 12, weight: .semibold))
            .frame(width: large ? 32 : 24, height: large ? 28 : 22)
            .contentShape(Rectangle())
    }
}

private struct VideoPlayerLivePill: View {
    var large = false

    var body: some View {
        Text("LIVE")
            .font(.system(size: large ? 11 : 9, weight: .heavy))
            .foregroundStyle(.white)
            .padding(.horizontal, large ? 6 : 5)
            .padding(.vertical, large ? 2 : 1.5)
            .background(Color.red, in: Capsule())
            .fixedSize()
            .accessibilityLabel("Live")
    }
}

/// The "Info" overlay: the plugin's `stats` rows in a translucent,
/// monospaced readout.
private struct VideoPlayerStatsOverlay: View {
    let stats: [SUIStat]
    let compact: Bool

    var body: some View {
        Grid(alignment: .leading, horizontalSpacing: 10, verticalSpacing: 2) {
            ForEach(Array(stats.enumerated()), id: \.offset) { _, stat in
                GridRow {
                    Text(stat.label)
                        .foregroundStyle(.white.opacity(0.65))
                    Text(stat.value)
                        .foregroundStyle(.white)
                }
            }
        }
        .font(.system(size: compact ? 10 : 12, design: .monospaced))
        .lineLimit(1)
        .textSelection(.enabled)
        .padding(8)
        .background(Color.black.opacity(0.6), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

/// The gear pull-down: the `menu` nodes, rendered like menu slots
/// (`PluginMenuItemsView`), plus `picker` nodes as checkmark submenus. Their
/// events carry their own node ids.
private struct VideoPlayerMenuItems: View {
    let nodes: [SUINode]
    let env: SUIEnvironment

    var body: some View {
        ForEach(nodes) { node in
            switch node.kind {
            case .picker:
                VideoPlayerMenuPicker(node: node, env: env)
            case .menu:
                Menu {
                    VideoPlayerMenuItems(nodes: node.children, env: env)
                } label: {
                    let title = node.string("label") ?? ""
                    if let symbol = node.string("symbol") { Label(title, systemImage: symbol) } else { Text(title) }
                }
            default:
                PluginMenuItemsView(items: PluginMenuItem.items(from: node)) { nodeId, action, value in
                    env.send(nodeId, action, value)
                }
            }
        }
    }
}

private struct VideoPlayerMenuPicker: View {
    let node: SUINode
    let env: SUIEnvironment

    var body: some View {
        if let id = node.nodeId {
            let selection = Binding<PluginJSON>(
                get: { env.state.value(for: node) ?? .null },
                set: { newValue in
                    env.state.set(newValue, for: node)
                    env.send(id, SUIEvent.change, newValue)
                }
            )
            Picker(node.string("label") ?? "", selection: selection) {
                ForEach(node.options) { option in
                    Text(option.label).tag(option.value)
                }
            }
            .pickerStyle(.menu)
            .disabled(node.isDisabled)
        }
    }
}

// MARK: - Full-screen window

/// A dedicated full-screen window showing the same node/surface with the same
/// player controls. Esc, the player's button or leaving full screen closes it.
@Observable
@MainActor
final class VideoPlayerFullscreen {
    private(set) var node: SUINode
    private(set) var env: SUIEnvironment

    @ObservationIgnored private var window: NSWindow?
    @ObservationIgnored private var delegate: VideoPlayerFullscreenWindowDelegate?
    @ObservationIgnored private var keyMonitor: Any?
    @ObservationIgnored private var onClosed: (@MainActor () -> Void)?
    @ObservationIgnored private var savedPresentationOptions: NSApplication.PresentationOptions?

    init(node: SUINode, env: SUIEnvironment) {
        self.node = node
        self.env = env
    }

    /// The inline player got a new tree.
    func update(node: SUINode, env: SUIEnvironment) {
        if self.node != node { self.node = node }
        self.env = env
    }

    /// Show the player in a borderless window covering `screen`, with the
    /// Dock and menu bar hidden. Native full screen (`toggleFullScreen`) is not
    /// used: its resize animation fights SwiftUI's window sizing and AppKit
    /// throws ("more Update Constraints in Window passes than there are views").
    func present(on screen: NSScreen?, onClosed: @escaping @MainActor () -> Void) {
        guard window == nil else { return }
        self.onClosed = onClosed
        let frame = (screen ?? NSScreen.main)?.frame ?? NSRect(x: 0, y: 0, width: 1280, height: 720)
        // No `screen:` argument: with it, the rect would be read relative to
        // that screen's origin instead of in global coordinates.
        let window = VideoPlayerFullscreenWindow(contentRect: frame,
                                                 styleMask: [.borderless],
                                                 backing: .buffered,
                                                 defer: false)
        window.title = node.string("title") ?? String(localized: "Video")
        window.isReleasedWhenClosed = false
        window.backgroundColor = .black
        window.collectionBehavior = [.fullScreenAuxiliary, .moveToActiveSpace]
        window.hidesOnDeactivate = false

        // A fixed-size hosting view: the window never takes its size from
        // the SwiftUI content, and safe-area changes cannot resize it.
        let hosting = NSHostingView(rootView: VideoPlayerFullscreenRoot(session: self).respectsReduceMotion())
        hosting.sizingOptions = []
        hosting.safeAreaRegions = []
        hosting.frame = NSRect(origin: .zero, size: frame.size)
        hosting.autoresizingMask = [.width, .height]
        window.contentView = hosting
        window.setFrame(frame, display: false)

        let delegate = VideoPlayerFullscreenWindowDelegate()
        delegate.onWillClose = { [weak self] in self?.windowWillClose() }
        window.delegate = delegate
        self.delegate = delegate
        self.window = window

        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            let keyCode = event.keyCode
            let number = event.windowNumber
            let handled = MainActor.assumeIsolated { () -> Bool in
                guard keyCode == 53, let self, let window = self.window, window.windowNumber == number else { return false }
                self.exit()
                return true
            }
            return handled ? nil : event
        }

        savedPresentationOptions = NSApp.presentationOptions
        NSApp.activate()
        NSApp.presentationOptions = [.autoHideDock, .autoHideMenuBar]
        window.makeKeyAndOrderFront(nil)
    }

    /// Leave full screen.
    func exit() {
        window?.close()
    }

    /// Close at once (the inline player went away).
    func close() {
        window?.close()
    }

    private func windowWillClose() {
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
            self.keyMonitor = nil
        }
        if let savedPresentationOptions {
            NSApp.presentationOptions = savedPresentationOptions
            self.savedPresentationOptions = nil
        }
        let closed = window
        window = nil
        closed?.delegate = nil
        delegate = nil
        // Tear the SwiftUI tree down so the surface view detaches.
        Task { @MainActor in
            closed?.contentView = nil
        }
        let callback = onClosed
        onClosed = nil
        callback?()
    }
}

@MainActor
private final class VideoPlayerFullscreenWindowDelegate: NSObject, NSWindowDelegate {
    var onWillClose: (@MainActor () -> Void)?

    func windowWillClose(_ notification: Notification) {
        onWillClose?()
    }
}

/// Borderless windows cannot become key by default; the full-screen player
/// must, for Esc and the controls.
private final class VideoPlayerFullscreenWindow: NSWindow {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { true }
}

private struct VideoPlayerFullscreenRoot: View {
    let session: VideoPlayerFullscreen

    var body: some View {
        SUIVideoPlayerView(node: session.node, env: session.env, fullscreenSession: session)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.black)
            .ignoresSafeArea()
    }
}
