import SwiftUI
import AppKit
import AVFoundation
import AVKit
import CoreMedia

// MARK: - System Picture in Picture (macOS)
//
// Plays one plugin video surface in the system Picture in Picture window
// (AVPictureInPictureController with an AVSampleBufferDisplayLayer content
// source). The manager, not the view that started it, owns the source layer:
// it lives in a `VideoSurfaceNSView` hosted by a tiny borderless helper panel,
// so PiP keeps running when the stage or server window is closed, minimized
// or the app goes to the background.
//
// The source view is attached to `VideoFrameRouter` like any other surface
// view, and reports the surface to `VideoSurfaceRegistry` as visible at the
// PiP window's render size (a visibility override: the helper panel's own
// occlusion and size never count), so the plugin keeps sending frames.
//
// While a surface plays in PiP, inline views of it (`VideoSurfaceView`,
// `SUIVideoPlayerView`) show `PictureInPicturePlaceholder` and release their
// own layers, as the player does for its full-screen window.

@Observable
@MainActor
final class SystemPictureInPicture {
    static let shared = SystemPictureInPicture()

    /// Whether this Mac supports system PiP at all.
    static var isSupported: Bool { AVPictureInPictureController.isPictureInPictureSupported() }

    /// How long to wait for `isPictureInPicturePossible` before giving up.
    static let startTimeout: Duration = .seconds(3)

    enum Phase: Equatable {
        case idle
        /// Waiting for AVKit to allow starting.
        case starting(UInt64)
        /// The surface shows in the system PiP window.
        case active(UInt64)

        var surface: UInt64? {
            switch self {
            case .idle: return nil
            case .starting(let surface), .active(let surface): return surface
            }
        }
    }

    private(set) var phase: Phase = .idle

    @ObservationIgnored private var session: SystemPictureInPictureSession?

    private init() {}

    /// Whether inline views of `surface` must give way to PiP (starting or active).
    func isShowing(_ surface: UInt64?) -> Bool {
        guard let surface, surface != 0 else { return false }
        return phase.surface == surface
    }

    var isActive: Bool {
        if case .active = phase { return true }
        return false
    }

    /// Play `surface` in system PiP, replacing any running PiP. `origin` is
    /// the window to bring back when the user presses the PiP window's
    /// restore button; `stageWindow` the plugin stage window it came from.
    /// `completion` reports whether PiP started (false: unsupported, the
    /// surface ended, AVKit never allowed it within the timeout, or it failed).
    func start(surface: UInt64,
               title: String?,
               origin: NSWindow?,
               stageWindow: PluginWindowID? = nil,
               completion: (@MainActor (Bool) -> Void)? = nil) {
        guard Self.isSupported, surface != 0,
              !VideoSurfaceRegistry.shared.endedSurfaces.contains(surface) else {
            completion?(false)
            return
        }
        // Already playing (or starting) this surface: nothing to do (e.g. the
        // stage button pressed again while its video is in PiP).
        if let session, session.surface == surface, phase.surface == surface {
            if let origin { session.origin = origin }
            if case .active = phase { completion?(true) } else { session.chainCompletion(completion) }
            return
        }
        // Only one system PiP at a time. The old PiP window closes
        // asynchronously; the new session waits for it before starting.
        var previous: AVPictureInPictureController?
        if let session {
            self.session = nil
            previous = session.tearDown()
        }
        let newSession = SystemPictureInPictureSession(surface: surface, title: title,
                                                       origin: origin, stageWindow: stageWindow)
        newSession.completion = completion
        session = newSession
        phase = .starting(surface)
        newSession.begin(after: previous)
    }

    /// End PiP. With `restore`, the app is brought forward to the window the
    /// video came from (the inline view picks the video up again).
    func stop(restore: Bool = false) {
        guard let session else { return }
        if restore { session.restoreRequested = true }
        session.stop()
    }

    // MARK: Session callbacks

    /// The surface ended (plugin stopped it, plugin disabled, connection gone).
    func surfaceEnded(_ surface: UInt64) {
        guard let session, session.surface == surface else { return }
        session.stop()
    }

    /// A store connected or disconnected (a reconnect in progress keeps
    /// PiP; disconnected or failed ends it). The Rust host ends surfaces when a
    /// plugin detaches, not when a connection goes away, so PiP of a surface
    /// tied to that connection ends here (rather than showing a frozen frame
    /// while the plugin keeps decoding for it).
    func connectionChanged(store: MumbleStore) {
        guard let session,
              let conn = VideoSurfaceRegistry.shared.surfaces[session.surface]?.conn, conn >= 0,
              store.client?.pluginConnectionId() == conn,
              store.connectionStatus == .disconnected || store.connectionStatus == .failed else { return }
        session.stop()
    }

    fileprivate func sessionDidStart(_ session: SystemPictureInPictureSession) {
        guard session === self.session else { return }
        phase = .active(session.surface)
    }

    fileprivate func sessionDidEnd(_ session: SystemPictureInPictureSession) {
        guard session === self.session else { return }
        self.session = nil
        phase = .idle
        if session.restoreRequested {
            bringBack(session)
        }
    }

    /// Bring the app forward with the window the video came from.
    private func bringBack(_ session: SystemPictureInPictureSession) {
        NSApp.activate()
        var target = session.origin
        if target?.isVisible != true && target?.isMiniaturized != true {
            target = nil
        }
        // A stage window moved to window mode since: raise its window.
        if target == nil, let stage = session.stageWindow,
           PluginCenter.shared.windows[stage] != nil,
           PluginCenter.shared.stageModes[stage] == .window {
            target = NSApp.windows.first { $0.isVisible && $0.canBecomeMain && $0.title == PluginCenter.shared.windows[stage]?.title }
        }
        if target == nil {
            target = NSApp.mainWindow ?? NSApp.windows.first { $0.canBecomeMain && ($0.isVisible || $0.isMiniaturized) }
        }
        guard let target else { return }
        if target.isMiniaturized { target.deminiaturize(nil) }
        target.makeKeyAndOrderFront(nil)
    }
}

// MARK: - Session

/// One PiP run: the helper panel, the source view, the controller and the
/// AVKit delegate proxy.
@MainActor
final class SystemPictureInPictureSession {
    let surface: UInt64
    let title: String?
    weak var origin: NSWindow?
    let stageWindow: PluginWindowID?
    var completion: (@MainActor (Bool) -> Void)?
    var restoreRequested = false

    /// Also report the start result to `next` (a second start request for
    /// the same surface while this one is still starting).
    func chainCompletion(_ next: (@MainActor (Bool) -> Void)?) {
        guard let next else { return }
        let first = completion
        completion = { started in
            first?(started)
            next(started)
        }
    }

    private var panel: NSPanel?
    private var sourceView: VideoSurfaceNSView?
    private var controller: AVPictureInPictureController?
    private var proxy: SystemPictureInPictureDelegateProxy?
    private var possibleObservation: NSKeyValueObservation?
    private var timeoutTask: Task<Void, Never>?
    /// The replaced session's controller while its PiP window closes.
    private var previousController: AVPictureInPictureController?
    private var previousObservation: NSKeyValueObservation?
    private var previousWaitTask: Task<Void, Never>?
    private var startRequested = false
    private var started = false
    private var ended = false

    /// Longer side of the source layer when PiP starts, in points. On macOS
    /// the PiP window shows a live copy of the source layer (a CALayerHost) at
    /// the layer's own size, unscaled, and takes its first size from it; a
    /// small layer shows as a small picture in a corner of the PiP window. The
    /// layer then follows the PiP window's size (`syncToPiPWindow`).
    private static let initialLongSide: CGFloat = 480
    /// Observes the PiP window's content view resizing.
    private var pipFrameObserver: NSObjectProtocol?
    /// While PiP runs: keeps the source layer's geometry ours (see `enforceGeometry`).
    private var geometryTask: Task<Void, Never>?
    /// Once `startPictureInPicture()` was called, how long to wait for AVKit's
    /// didStart / failedToStart before giving up.
    private static let startedTimeout: Duration = .seconds(10)
    /// How long to wait for a replaced PiP window to close.
    private static let previousTimeout: Duration = .seconds(2)

    init(surface: UInt64, title: String?, origin: NSWindow?, stageWindow: PluginWindowID?) {
        self.surface = surface
        self.title = title
        self.origin = origin
        self.stageWindow = stageWindow
    }

    /// Set up and start. `previous` is the controller of the PiP this one
    /// replaces, still closing: starting waits until it is inactive.
    func begin(after previous: AVPictureInPictureController? = nil) {
        let registry = VideoSurfaceRegistry.shared
        // The source view attaches to the frame router on init, exactly like
        // an inline surface view.
        // Fixed frame size: AVKit re-lays out the PiP window (off-centre) when
        // the source's resolution changes.
        let view = VideoSurfaceNSView(surface: surface, fixedFrameSize: true)
        let sourceSize = Self.initialSourceSize(aspect: registry.displayAspect(for: surface) ?? 16.0 / 9.0)
        view.frame = NSRect(origin: .zero, size: sourceSize)
        view.autoresizingMask = [.width, .height]
        // No black square behind the (tiny) helper panel's layer.
        view.layer?.backgroundColor = NSColor.clear.cgColor
        // Visible right away (the plugin may pause hidden surfaces), at a
        // sensible size until AVKit tells us the PiP window's render size.
        let aspect = registry.displayAspect(for: surface) ?? 16.0 / 9.0
        let width: Double = 640
        view.visibilityOverride = VideoSurfaceVisibilityOverride(width: UInt32(width),
                                                                 height: UInt32(max(1, (width / aspect).rounded())),
                                                                 scale: 2)
        sourceView = view
        observeOrientation()

        let panel = SystemPictureInPictureHelperPanel(contentRect: Self.helperFrame(size: sourceSize),
                                                      styleMask: [.borderless, .nonactivatingPanel],
                                                      backing: .buffered,
                                                      defer: false)
        panel.title = title ?? "Picture in Picture"
        panel.isReleasedWhenClosed = false
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.ignoresMouseEvents = true
        panel.hidesOnDeactivate = false
        // Cmd-H must not order out the source layer's window.
        panel.canHide = false
        panel.isFloatingPanel = true
        panel.becomesKeyOnlyIfNeeded = true
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        panel.isExcludedFromWindowsMenu = true
        panel.animationBehavior = .none
        let container = NSView(frame: NSRect(origin: .zero, size: sourceSize))
        container.autoresizingMask = [.width, .height]
        container.addSubview(view)
        panel.contentView = container
        panel.orderFrontRegardless()
        self.panel = panel

        let proxy = SystemPictureInPictureDelegateProxy(session: self)
        self.proxy = proxy
        let source = AVPictureInPictureController.ContentSource(sampleBufferDisplayLayer: view.sampleBufferDisplayLayer,
                                                                playbackDelegate: proxy)
        let controller = AVPictureInPictureController(contentSource: source)
        controller.delegate = proxy
        controller.requiresLinearPlayback = true
        self.controller = controller

        // Start once AVKit says it is possible (it needs the layer on screen
        // and, usually, a first frame). The closure may run on any thread
        // (@Sendable: no main-actor assumption); it hops to the main actor.
        possibleObservation = controller.observe(\.isPictureInPicturePossible, options: [.new]) { @Sendable [weak self] _, _ in
            guard let session = self else { return }
            Task { @MainActor in session.possibleMayHaveChanged() }
        }
        if let previous, previous.isPictureInPictureActive {
            waitForPrevious(previous)
        }
        armTimeout(Self.startTimeoutDuration)
        // Synchronously when possible already, so the start stays inside the
        // user's click.
        possibleMayHaveChanged()
    }

    private static var startTimeoutDuration: Duration { SystemPictureInPicture.startTimeout }

    /// Give up if neither started nor failed within `duration`.
    private func armTimeout(_ duration: Duration) {
        timeoutTask?.cancel()
        timeoutTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled, let self, !self.started, !self.ended else { return }
            NSLog("Swimble: system Picture in Picture did not start in time")
            self.finish(started: false)
        }
    }

    /// Keep the replaced controller alive until its PiP window is gone (or a
    /// short timeout), then start.
    private func waitForPrevious(_ previous: AVPictureInPictureController) {
        previousController = previous
        previousObservation = previous.observe(\.isPictureInPictureActive, options: [.new]) { @Sendable [weak self] _, _ in
            guard let session = self else { return }
            Task { @MainActor in session.previousMayHaveStopped() }
        }
        previousWaitTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: Self.previousTimeout)
            guard !Task.isCancelled, let self else { return }
            self.releasePrevious()
            self.possibleMayHaveChanged()
        }
    }

    private func previousMayHaveStopped() {
        guard let previousController, !previousController.isPictureInPictureActive else { return }
        releasePrevious()
        // The start timeout counts from now: the wait was not AVKit's fault.
        if !ended, !startRequested { armTimeout(Self.startTimeoutDuration) }
        possibleMayHaveChanged()
    }

    private func releasePrevious() {
        previousWaitTask?.cancel()
        previousWaitTask = nil
        previousObservation?.invalidate()
        previousObservation = nil
        previousController = nil
    }

    private func possibleMayHaveChanged() {
        guard !ended, !startRequested, previousController == nil,
              let controller, controller.isPictureInPicturePossible else { return }
        // Start only once the source layer shows a frame: starting on an
        // empty layer gives a blank (or badly laid out) PiP window. The start
        // timeout still applies while waiting.
        guard sourceView?.sampleBufferDisplayLayer.sampleBufferRenderer.displayedPixelBuffer() != nil else {
            Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(50))
                self?.possibleMayHaveChanged()
            }
            return
        }
        startRequested = true
        // From here didStart / failedToStart decide; only a much longer
        // safety timeout remains (a start in flight is never cut short).
        armTimeout(Self.startedTimeout)
        controller.startPictureInPicture()
    }

    /// Keep the source layer's orientation in step with the stream (inline
    /// views get it from SwiftUI updates; this view has none).
    private func observeOrientation() {
        guard !ended, let sourceView else { return }
        let surface = self.surface
        let orientation = withObservationTracking {
            VideoSurfaceRegistry.shared.orientations[surface] ?? .identity
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in self?.observeOrientation() }
        }
        sourceView.update(surface: surface, orientation: orientation, fill: false)
    }

    private static func initialSourceSize(aspect: Double) -> CGSize {
        let a = CGFloat(aspect.isFinite && aspect > 0 ? aspect : 16.0 / 9.0)
        return a >= 1
            ? CGSize(width: initialLongSide, height: (initialLongSide / a).rounded())
            : CGSize(width: (initialLongSide * a).rounded(), height: initialLongSide)
    }

    /// Bottom centre of the main screen (usually under the Dock). The panel is
    /// only on view until PiP starts; then it turns transparent.
    private static func helperFrame(size: CGSize) -> NSRect {
        let screen = NSScreen.main?.frame ?? NSRect(x: 0, y: 0, width: 800, height: 600)
        return NSRect(x: screen.midX - size.width / 2, y: screen.minY, width: size.width, height: size.height)
    }

    // MARK: PiP window (macOS 26 workarounds)

    /// The PiP window's content view (AVKit's private `PIPPanel`).
    private static func pipContentView() -> NSView? {
        NSApp.windows.first { String(describing: type(of: $0)).contains("PIPPanel") }?.contentView
    }

    /// macOS 26 draws an empty, opaque `AVPictureInPictureCALayerHostView`
    /// over the copied source layer, so the PiP window looks grey or black
    /// (Apple Developer Forums 821582, FB22411168). Hide it; does nothing if
    /// the private view is not there.
    private static func hideEmptyOverlay(in view: NSView) {
        if String(describing: type(of: view)) == "AVPictureInPictureCALayerHostView" { view.isHidden = true }
        for sub in view.subviews { hideEmptyOverlay(in: sub) }
    }

    /// Centre AVKit's content layer (the copy of the source picture) in its
    /// CALayerHost. When the stream's resolution changes AVKit moves it (logs
    /// showed its position going from the window's centre to elsewhere),
    /// leaving the picture off-centre. Returns whether it had to move it.
    private static func centreContentLayers(in layer: CALayer, depth: Int = 0) -> Bool {
        var moved = false
        for sub in layer.sublayers ?? [] {
            if String(describing: type(of: sub)).hasPrefix("AVSampleBuffer"), layer.bounds.width > 1 {
                let centre = CGPoint(x: layer.bounds.midX, y: layer.bounds.midY)
                let anchored = sub.anchorPoint == CGPoint(x: 0.5, y: 0.5)
                if !anchored || abs(sub.position.x - centre.x) > 0.5 || abs(sub.position.y - centre.y) > 0.5 {
                    CATransaction.begin()
                    CATransaction.setDisableActions(true)
                    if !anchored { sub.anchorPoint = CGPoint(x: 0.5, y: 0.5) }
                    sub.position = centre
                    CATransaction.commit()
                    moved = true
                }
            } else if depth < 6 {
                moved = centreContentLayers(in: sub, depth: depth + 1) || moved
            }
        }
        return moved
    }

    /// AVKit's video container layers inside the PiP window's copy of the
    /// source (`AVSampleBufferDisplayLayerVideoContainerLayer`).
    private static func videoContainerLayers(in layer: CALayer, into result: inout [CALayer], depth: Int = 0) {
        if String(describing: type(of: layer)) == "AVSampleBufferDisplayLayerVideoContainerLayer" { result.append(layer) }
        guard depth < 8 else { return }
        for sub in layer.sublayers ?? [] { videoContainerLayers(in: sub, into: &result, depth: depth + 1) }
    }

    /// The PiP window's views showing the copied source layer.
    private static func copyViews(in view: NSView, into result: inout [NSView]) {
        if String(describing: type(of: view)).contains("SampleBufferDisplayLayerHostView") { result.append(view) }
        for sub in view.subviews { copyViews(in: sub, into: &result) }
    }

    /// Fit the source layer to the PiP window (the PiP window shows it 1:1)
    /// and remove the empty overlay. Runs after start and on every resize.
    private func syncToPiPWindow() {
        guard !ended, started, let content = Self.pipContentView() else { return }
        Self.hideEmptyOverlay(in: content)
        // The view showing the copied source must fill the PiP window: AVKit
        // re-lays it out around the video's own size when the stream's
        // resolution changes, which leaves the picture off-centre.
        var copies: [NSView] = []
        Self.copyViews(in: content, into: &copies)
        for view in copies {
            guard let parent = view.superview, view.frame != parent.bounds else { continue }
            view.frame = parent.bounds
        }
        if let root = content.layer { _ = Self.centreContentLayers(in: root) }
        // When the stream's resolution changes, AVKit resizes the video
        // container inside the PiP window to the video's own size, centred on
        // itself, so the picture ends up off-centre and cropped. It must match
        // the PiP window (as AVKit sets it up at first).
        if let root = content.layer {
            var containers: [CALayer] = []
            Self.videoContainerLayers(in: root, into: &containers)
            let target = CGRect(origin: .zero, size: content.bounds.size)
            let center = CGPoint(x: target.midX, y: target.midY)
            for layer in containers where layer.bounds != target || layer.position != center {
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                layer.bounds = target
                layer.position = center
                CATransaction.commit()
            }
        }
        let size = content.bounds.size
        if size.width > 1, size.height > 1, let panel, panel.frame.size != size {
            var frame = panel.frame
            frame.size = size
            panel.setFrame(frame, display: true)
            let scale = content.window?.backingScaleFactor ?? 2
            sourceView?.visibilityOverride = VideoSurfaceVisibilityOverride(width: UInt32(size.width.rounded()),
                                                                            height: UInt32(size.height.rounded()),
                                                                            scale: Double(scale))
        }
        if pipFrameObserver == nil {
            content.postsFrameChangedNotifications = true
            pipFrameObserver = NotificationCenter.default.addObserver(forName: NSView.frameDidChangeNotification,
                                                                      object: content, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.syncToPiPWindow() }
            }
        }
    }

    /// End PiP (closing the PiP window), or give up while still starting.
    func stop() {
        guard !ended else { return }
        if started, let controller, controller.isPictureInPictureActive {
            // `didStop` follows and tears down.
            controller.stopPictureInPicture()
        } else {
            finish(started: started)
        }
    }

    // MARK: AVKit events (main thread)

    func didStart() {
        guard !ended else { return }
        started = true
        timeoutTask?.cancel()
        timeoutTask = nil
        // The PiP window shows a live copy of the source layer, so its own
        // window can turn invisible (it must stay open with the layer).
        panel?.alphaValue = 0
        // AVKit builds the PiP window's views asynchronously.
        syncToPiPWindow()
        // AVKit re-lays out the source layer when the stream's resolution
        // changes (e.g. after the plugin adapts to the PiP size), leaving the
        // picture off-centre; put it back. 4 checks a second, only while PiP
        // runs; a check that finds nothing to fix costs a few comparisons.
        geometryTask?.cancel()
        geometryTask = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, !self.ended else { return }
                self.sourceView?.enforceGeometry()
                // Also keeps the PiP window's own views in place.
                self.syncToPiPWindow()
            }
        }
        for delay in [0.1, 0.3, 0.8, 1.5] {
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                MainActor.assumeIsolated { self?.syncToPiPWindow() }
            }
        }
        SystemPictureInPicture.shared.sessionDidStart(self)
        let callback = completion
        completion = nil
        callback?(true)
    }

    func failedToStart(_ message: String) {
        NSLog("Swimble: system Picture in Picture failed to start: %@", message as NSString)
        finish(started: false)
    }

    func didStop() {
        finish(started: started)
    }

    func restoreUserInterface() {
        restoreRequested = true
    }

    func renderSizeChanged(width: Int32, height: Int32) {
        guard !ended, width > 0, height > 0 else { return }
        // Pixels of the PiP window: reported as points at scale 1.
        sourceView?.visibilityOverride = VideoSurfaceVisibilityOverride(width: UInt32(width), height: UInt32(height), scale: 1)
    }

    // MARK: Teardown

    private func finish(started: Bool) {
        guard !ended else { return }
        // Take the callback before tearDown clears it.
        let callback = started ? nil : completion
        completion = nil
        tearDown()
        callback?(false)
        SystemPictureInPicture.shared.sessionDidEnd(self)
    }

    /// Release everything (also used when another PiP replaces this one).
    /// Returns the controller if its PiP window is still closing, so a
    /// replacing session can wait for it.
    @discardableResult
    func tearDown() -> AVPictureInPictureController? {
        guard !ended else { return nil }
        ended = true
        timeoutTask?.cancel()
        timeoutTask = nil
        geometryTask?.cancel()
        geometryTask = nil
        possibleObservation?.invalidate()
        possibleObservation = nil
        if let pipFrameObserver {
            NotificationCenter.default.removeObserver(pipFrameObserver)
            self.pipFrameObserver = nil
        }
        releasePrevious()
        var stopping: AVPictureInPictureController?
        if let controller {
            controller.delegate = nil
            if controller.isPictureInPictureActive {
                controller.stopPictureInPicture()
                stopping = controller
            }
        }
        controller = nil
        proxy?.session = nil
        proxy = nil
        // Detach first: clearing the override on an attached view would
        // report the helper panel's own size to the plugin.
        sourceView?.detach()
        sourceView?.removeFromSuperview()
        sourceView = nil
        panel?.contentView = nil
        panel?.close()
        panel = nil
        completion = nil
        return stopping
    }
}

/// Borderless panels never become key or main; this one must not anyway.
private final class SystemPictureInPictureHelperPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

// MARK: - AVKit delegates

/// AVKit delegate and live-stream playback delegate. AVKit calls it on the
/// main thread; everything is forwarded to the MainActor session.
final class SystemPictureInPictureDelegateProxy: NSObject, AVPictureInPictureControllerDelegate,
    AVPictureInPictureSampleBufferPlaybackDelegate, @unchecked Sendable {
    /// Only touched on the main thread.
    nonisolated(unsafe) weak var session: SystemPictureInPictureSession?

    init(session: SystemPictureInPictureSession) {
        self.session = session
    }

    private func onMain(_ body: @escaping @MainActor @Sendable (SystemPictureInPictureSession) -> Void) {
        Task { @MainActor [weak self] in
            guard let session = self?.session else { return }
            body(session)
        }
    }

    // MARK: AVPictureInPictureControllerDelegate

    func pictureInPictureControllerDidStartPictureInPicture(_ pictureInPictureController: AVPictureInPictureController) {
        onMain { $0.didStart() }
    }

    func pictureInPictureController(_ pictureInPictureController: AVPictureInPictureController,
                                    failedToStartPictureInPictureWithError error: any Error) {
        let message = error.localizedDescription
        onMain { $0.failedToStart(message) }
    }

    func pictureInPictureControllerDidStopPictureInPicture(_ pictureInPictureController: AVPictureInPictureController) {
        onMain { $0.didStop() }
    }

    func pictureInPictureController(_ pictureInPictureController: AVPictureInPictureController,
                                    restoreUserInterfaceForPictureInPictureStopWithCompletionHandler completionHandler: @escaping (Bool) -> Void) {
        // The inline view takes the video back by itself once PiP ends;
        // `didStop` follows and brings the window forward.
        onMain { $0.restoreUserInterface() }
        completionHandler(true)
    }

    // MARK: AVPictureInPictureSampleBufferPlaybackDelegate (live, never paused)

    func pictureInPictureController(_ pictureInPictureController: AVPictureInPictureController, setPlaying playing: Bool) {
        // A live stream cannot be paused.
    }

    func pictureInPictureControllerTimeRangeForPlayback(_ pictureInPictureController: AVPictureInPictureController) -> CMTimeRange {
        CMTimeRange(start: .negativeInfinity, duration: .positiveInfinity)
    }

    func pictureInPictureControllerIsPlaybackPaused(_ pictureInPictureController: AVPictureInPictureController) -> Bool {
        false
    }

    func pictureInPictureController(_ pictureInPictureController: AVPictureInPictureController,
                                    didTransitionToRenderSize newRenderSize: CMVideoDimensions) {
        let width = newRenderSize.width, height = newRenderSize.height
        onMain { $0.renderSizeChanged(width: width, height: height) }
    }

    func pictureInPictureController(_ pictureInPictureController: AVPictureInPictureController,
                                    skipByInterval skipInterval: CMTime,
                                    completion completionHandler: @escaping () -> Void) {
        // Linear live playback: nothing to skip.
        completionHandler()
    }

    func pictureInPictureControllerShouldProhibitBackgroundAudioPlayback(_ pictureInPictureController: AVPictureInPictureController) -> Bool {
        false
    }
}

// MARK: - Placeholder

/// Shown in place of a surface that plays in system PiP, with a button to
/// bring it back.
struct PictureInPicturePlaceholder: View {
    let surface: UInt64
    var compact = false

    var body: some View {
        let pip = SystemPictureInPicture.shared
        let starting = pip.phase == .starting(surface)
        Color.black
            .overlay {
                VStack(spacing: compact ? 4 : 8) {
                    Image(systemName: "pip")
                        .font(.system(size: compact ? 16 : 24, weight: .regular))
                    Text(starting ? "Starting Picture in Picture…" : "Playing in Picture in Picture")
                        .font(compact ? .caption2 : .caption)
                        .multilineTextAlignment(.center)
                    if !starting {
                        Button("Bring Back") {
                            SystemPictureInPicture.shared.stop(restore: true)
                        }
                        .controlSize(compact ? .mini : .small)
                        .buttonStyle(.glass)
                    }
                }
                .foregroundStyle(.white.opacity(0.75))
                .padding(8)
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Playing in Picture in Picture")
    }
}

// MARK: - Stage entry point

@MainActor
enum PluginStagePictureInPicture {
    /// The stage "Picture in Picture" button: system PiP for the stage
    /// window's primary video surface, else (no video, unsupported, failed)
    /// the in-app PiP panel.
    static func enter(_ id: PluginWindowID) {
        let fallback = {
            withAnimation(.snappy) { PluginCenter.shared.setStageMode(id, .pip) }
        }
        guard SystemPictureInPicture.isSupported, let video = primaryVideo(in: id), let surface = video.surfaceId else {
            fallback()
            return
        }
        let title = video.string("title")
            ?? VideoSurfaceRegistry.shared.surfaces[surface]?.label
            ?? PluginCenter.shared.windows[id]?.title
        SystemPictureInPicture.shared.start(surface: surface, title: title, origin: NSApp.keyWindow, stageWindow: id) { started in
            if !started { fallback() }
        }
    }

    /// The stage window's primary live video node: the first player
    /// (`controls: true`) in the tree, else the first plain `video` node.
    static func primaryVideo(in id: PluginWindowID) -> SUINode? {
        guard let root = PluginCenter.shared.entry(pluginKey: id.pluginKey, slot: id.slot)?.document?.root else { return nil }
        let registry = VideoSurfaceRegistry.shared
        var videos: [SUINode] = []
        collectVideos(root, into: &videos)
        let live = videos.filter { node in
            guard let surface = node.surfaceId, surface != 0 else { return false }
            return !registry.endedSurfaces.contains(surface)
        }
        return live.first(where: \.showsPlayerControls) ?? live.first
    }

    private static func collectVideos(_ node: SUINode, into result: inout [SUINode]) {
        if node.kind == .video { result.append(node) }
        for child in node.children { collectVideos(child, into: &result) }
    }
}
