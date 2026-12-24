import SwiftUI
import AppKit
import AVFoundation

/// A plugin video surface (`{"type":"video","surface_id":N}` in `sui/1`),
/// rendered with `AVSampleBufferDisplayLayer`. Frames arrive straight from
/// the plugin host through `VideoFrameRouter`; this view only attaches its
/// layer and reports visibility and size back to the plugin.
public struct VideoSurfaceView: View {
    public let surfaceId: String
    private var fill = false

    public init(surfaceId: String) {
        self.surfaceId = surfaceId
    }

    /// `fit: "fill"` crops to fill the frame instead of letterboxing.
    public func contentFill(_ fill: Bool) -> VideoSurfaceView {
        var copy = self
        copy.fill = fill
        return copy
    }

    private var surface: UInt64? {
        UInt64(surfaceId.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    public var body: some View {
        let registry = VideoSurfaceRegistry.shared
        if let surface, surface != 0, !registry.endedSurfaces.contains(surface),
           SystemPictureInPicture.shared.isShowing(surface) {
            // Playing in system PiP: the PiP manager owns the only renderer.
            PictureInPicturePlaceholder(surface: surface, compact: true)
                .clipShape(RoundedRectangle(cornerRadius: 10))
        } else if let surface, surface != 0, !registry.endedSurfaces.contains(surface) {
            let info = registry.surfaces[surface]
            VideoSurfaceLayerView(surface: surface,
                                  orientation: registry.orientations[surface] ?? .identity,
                                  fill: fill)
                .clipShape(RoundedRectangle(cornerRadius: 10))
                .overlay(alignment: .bottomLeading) {
                    if let label = info?.label, !label.isEmpty {
                        Text(label)
                            .font(.caption.bold())
                            .lineLimit(1)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .glassEffect(.regular, in: .capsule)
                            .padding(6)
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(info?.label ?? String(localized: "Plugin video"))
        } else {
            RoundedRectangle(cornerRadius: 10)
                .fill(Color.secondary.opacity(0.12))
                .overlay {
                    Label("Video ended", systemImage: "video.slash")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .frame(minWidth: 80, minHeight: 45)
                .accessibilityLabel("Video ended")
        }
    }
}

/// AppKit host of the display layer.
struct VideoSurfaceLayerView: NSViewRepresentable {
    let surface: UInt64
    let orientation: VideoOrientation
    let fill: Bool

    func makeNSView(context: Context) -> VideoSurfaceNSView {
        VideoSurfaceNSView(surface: surface)
    }

    func updateNSView(_ nsView: VideoSurfaceNSView, context: Context) {
        nsView.update(surface: surface, orientation: orientation, fill: fill)
    }

    static func dismantleNSView(_ nsView: VideoSurfaceNSView, coordinator: ()) {
        nsView.detach()
    }
}

/// Layer-hosting view with one `AVSampleBufferDisplayLayer`. Reports
/// appear/disappear, resize, backing-scale and window occlusion changes to
/// `VideoSurfaceRegistry`, which forwards changes to Rust.
final class VideoSurfaceNSView: NSView {
    private(set) var surface: UInt64
    private let hostLayer = CALayer()
    private let displayLayer = AVSampleBufferDisplayLayer()
    private var orientation = VideoOrientation.identity
    private var occlusionObserver: NSObjectProtocol?
    private var attached = false

    /// The display layer, for system Picture in Picture
    /// (`AVPictureInPictureController.ContentSource`).
    var sampleBufferDisplayLayer: AVSampleBufferDisplayLayer { displayLayer }

    /// Picture in Picture: report the surface as visible at this size,
    /// whatever the hosting window's occlusion or this view's own size (the
    /// source view of system PiP lives in a tiny helper panel, while the
    /// picture is shown in the system PiP window).
    var visibilityOverride: VideoSurfaceVisibilityOverride? {
        didSet {
            if visibilityOverride != oldValue { reportVisibility() }
        }
    }

    private var viewKey: ObjectIdentifier { ObjectIdentifier(self) }

    /// Picture in Picture source: frames are kept at one pixel size.
    private let fixedFrameSize: Bool

    init(surface: UInt64, fixedFrameSize: Bool = false) {
        self.surface = surface
        self.fixedFrameSize = fixedFrameSize
        super.init(frame: .zero)
        hostLayer.backgroundColor = NSColor.black.cgColor
        hostLayer.masksToBounds = true
        displayLayer.videoGravity = .resizeAspect
        hostLayer.addSublayer(displayLayer)
        // Layer-hosting: assign the layer before turning on wantsLayer.
        layer = hostLayer
        wantsLayer = true
        attach()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    func update(surface newSurface: UInt64, orientation newOrientation: VideoOrientation, fill: Bool) {
        if newSurface != surface {
            detach()
            surface = newSurface
            displayLayer.sampleBufferRenderer.flush()
            attach()
        }
        let gravity: AVLayerVideoGravity = fill ? .resizeAspectFill : .resizeAspect
        if displayLayer.videoGravity != gravity { displayLayer.videoGravity = gravity }
        if newOrientation != orientation {
            orientation = newOrientation
            applyGeometry()
        }
        reportVisibility()
    }

    private func attach() {
        guard !attached else { return }
        attached = true
        VideoFrameRouter.shared.attach(surface: surface, view: viewKey,
                                       renderer: VideoRendererBox(displayLayer.sampleBufferRenderer,
                                                                  fixedFrameSize: fixedFrameSize))
    }

    /// The SwiftUI view went away: stop receiving frames and tell the plugin.
    func detach() {
        if attached {
            attached = false
            VideoFrameRouter.shared.detach(surface: surface, view: viewKey)
        }
        VideoSurfaceRegistry.shared.removeView(viewKey, surface: surface)
        observeOcclusion(of: nil)
    }

    // MARK: Geometry

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        applyGeometry()
        reportVisibility()
    }

    override func layout() {
        super.layout()
        applyGeometry()
    }

    /// Re-apply the display layer's geometry if something else changed it.
    /// AVKit re-lays out a PiP source layer when the video's size changes,
    /// which leaves the picture off-centre in the PiP window. Returns whether
    /// it had to fix anything.
    @discardableResult
    func enforceGeometry() -> Bool {
        let size = bounds.size
        let expectedBounds = CGRect(x: 0, y: 0,
                                    width: orientation.swapsAxes ? size.height : size.width,
                                    height: orientation.swapsAxes ? size.width : size.height)
        let expectedPosition = CGPoint(x: size.width / 2, y: size.height / 2)
        let anchorOK = displayLayer.anchorPoint == CGPoint(x: 0.5, y: 0.5)
        guard displayLayer.bounds != expectedBounds || displayLayer.position != expectedPosition || !anchorOK
                || displayLayer.superlayer !== hostLayer else { return false }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if displayLayer.superlayer !== hostLayer { hostLayer.addSublayer(displayLayer) }
        if !anchorOK { displayLayer.anchorPoint = CGPoint(x: 0.5, y: 0.5) }
        CATransaction.commit()
        applyGeometry()
        return true
    }

    private func applyGeometry() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let size = bounds.size
        displayLayer.setAffineTransform(.identity)
        displayLayer.bounds = CGRect(x: 0, y: 0,
                                     width: orientation.swapsAxes ? size.height : size.width,
                                     height: orientation.swapsAxes ? size.width : size.height)
        displayLayer.position = CGPoint(x: size.width / 2, y: size.height / 2)
        var transform = CGAffineTransform.identity
        if orientation.mirrored {
            transform = transform.scaledBy(x: -1, y: 1)
        }
        if orientation.rotation != 0 {
            // Clockwise on screen; Core Animation angles are counter-clockwise.
            transform = transform.concatenating(CGAffineTransform(rotationAngle: -CGFloat(orientation.rotation) * .pi / 180))
        }
        displayLayer.setAffineTransform(transform)
        CATransaction.commit()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        let scale = window?.backingScaleFactor ?? 2
        hostLayer.contentsScale = scale
        displayLayer.contentsScale = scale
        reportVisibility()
    }

    // MARK: Visibility

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        observeOcclusion(of: window)
        if window != nil { attach() }
        reportVisibility()
    }

    override func viewDidHide() {
        super.viewDidHide()
        reportVisibility()
    }

    override func viewDidUnhide() {
        super.viewDidUnhide()
        reportVisibility()
    }

    private func observeOcclusion(of window: NSWindow?) {
        if let occlusionObserver {
            NotificationCenter.default.removeObserver(occlusionObserver)
            self.occlusionObserver = nil
        }
        guard let window else { return }
        occlusionObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.reportVisibility()
            }
        }
    }

    private func reportVisibility() {
        guard attached else { return }
        if let visibilityOverride {
            VideoSurfaceRegistry.shared.updateView(viewKey, surface: surface, visible: true,
                                                   width: visibilityOverride.width,
                                                   height: visibilityOverride.height,
                                                   scale: visibilityOverride.scale)
            return
        }
        let size = bounds.size
        let onScreen = window?.occlusionState.contains(.visible) ?? false
        let visible = onScreen && !isHiddenOrHasHiddenAncestor && size.width >= 1 && size.height >= 1
        VideoSurfaceRegistry.shared.updateView(viewKey, surface: surface, visible: visible,
                                               width: UInt32(max(0, size.width.rounded())),
                                               height: UInt32(max(0, size.height.rounded())),
                                               scale: Double(window?.backingScaleFactor ?? 1))
    }
}

/// A forced visibility report (sizes in points, `scale` = pixels per point).
struct VideoSurfaceVisibilityOverride: Equatable {
    var width: UInt32
    var height: UInt32
    var scale: Double
}
