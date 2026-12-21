import Foundation
import AVFoundation
import CoreMedia
import CoreVideo
import Observation
import VideoToolbox

// MARK: - Video surfaces (swimble.video, Swift side)
//
// Rust hands frames of plugin video surfaces to Swift through the C table in
// `rust-core/include/swimble_bridge.h` (`SwimbleVideoBridgeV1`), installed
// once at startup by `VideoSurfaceRegistry.installBridge()`:
//
//   plugin thread ──present_pixel_buffer / present_i420──▶ VideoFrameRouter
//        (borrowed buffer, retained by ARC / copied to a pooled NV12 buffer)
//   ──▶ VideoSurfaceSink.pending (latest frame wins) ──▶ present queue
//   ──▶ CMSampleBuffer (display immediately) ──▶ every attached
//        AVSampleBufferDisplayLayer renderer (VideoSurfaceView).
//
// Nothing on the frame path touches the MainActor. Metadata (label, kind,
// aspect), orientation and the visibility reports back to Rust live in the
// `@MainActor` `VideoSurfaceRegistry`.

/// Status codes of `swimble_plugin.h` (kept here so Swift does not depend on
/// how the C macros import).
enum SwimbleStatus {
    static let ok: Int32 = 0
    static let unsupported: Int32 = -1
    static let denied: Int32 = -2
    static let invalidArgument: Int32 = -3
    static let detached: Int32 = -4
    static let busy: Int32 = -5
    static let notFound: Int32 = -6
    static let timeout: Int32 = -7
    static let `internal`: Int32 = -10
}

/// `SWIMBLE_FRAME_*` flags of `push_pixel_buffer`.
enum SwimbleFrameFlags {
    static let key: UInt32 = 0x1
    static let mirrored: UInt32 = 0x2
}

/// How a surface's frames must be turned for display.
public struct VideoOrientation: Equatable, Hashable, Sendable {
    /// Clockwise rotation in degrees: 0, 90, 180 or 270.
    public var rotation: Int
    public var mirrored: Bool

    public static let identity = VideoOrientation(rotation: 0, mirrored: false)

    public init(rotation: Int, mirrored: Bool) {
        let normalized = ((rotation % 360) + 360) % 360
        self.rotation = [0, 90, 180, 270].contains(normalized) ? normalized : 0
        self.mirrored = mirrored
    }

    /// Width and height swap for 90 and 270 degrees.
    public var swapsAxes: Bool { rotation == 90 || rotation == 270 }
}

/// Metadata of a live surface (`create_surface` / `update_surface` JSON).
public struct VideoSurfaceInfo: Equatable, Sendable {
    public let surface: UInt64
    public let pluginKey: String
    public let conn: Int32
    public var label: String?
    /// "camera", "screen" or "other".
    public var kind: String
    /// Width / height, when the plugin declared it.
    public var aspect: Double?
    public var user: UInt32?

    static func parse(surface: UInt64, pluginKey: String, conn: Int32, json: String) -> VideoSurfaceInfo {
        var info = VideoSurfaceInfo(surface: surface, pluginKey: pluginKey, conn: conn, label: nil, kind: "other", aspect: nil, user: nil)
        guard let data = json.data(using: .utf8),
              let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return info }
        info.label = object["label"] as? String
        if let kind = object["kind"] as? String { info.kind = kind }
        if let aspect = (object["aspect"] as? NSNumber)?.doubleValue, aspect.isFinite, aspect > 0 { info.aspect = aspect }
        if let user = (object["user"] as? NSNumber)?.uint32Value { info.user = user }
        return info
    }
}

// MARK: - Registry (MainActor)

@Observable
@MainActor
public final class VideoSurfaceRegistry {
    public static let shared = VideoSurfaceRegistry()

    /// Live surfaces by id.
    public private(set) var surfaces: [UInt64: VideoSurfaceInfo] = [:]
    /// Surfaces that ended (ids are never reused).
    public private(set) var endedSurfaces: Set<UInt64> = []
    /// Current display orientation per surface (from the frames).
    public private(set) var orientations: [UInt64: VideoOrientation] = [:]
    /// Displayed width / height of the latest frames per surface (measured,
    /// after rotation). Wins over the aspect the plugin declared, which is
    /// only a guess until the first frame (e.g. 16:9 for a 21:9 stream).
    public private(set) var frameAspects: [UInt64: Double] = [:]

    /// The aspect to lay a surface out with: measured, else declared.
    public func displayAspect(for surface: UInt64) -> Double? {
        frameAspects[surface] ?? surfaces[surface]?.aspect
    }

    /// Per surface, the state every attached view reported.
    @ObservationIgnored private var viewStates: [UInt64: [ObjectIdentifier: ViewState]] = [:]
    /// Last report sent to Rust per surface, to send only changes.
    @ObservationIgnored private var lastReports: [UInt64: VisibilityReport] = [:]
    @ObservationIgnored private var bridgeInstalled = false

    struct ViewState: Equatable {
        var visible: Bool
        var width: UInt32
        var height: UInt32
        var scale: Double
    }

    struct VisibilityReport: Equatable {
        var visible: Bool
        var width: UInt32
        var height: UInt32
        var scale: Double
    }

    private init() {}

    /// Install the C video table so Rust's `push_pixel_buffer` / `push_i420`
    /// reach Swift. Must run before plugins load (startup).
    public func installBridge() {
        guard !bridgeInstalled else { return }
        bridgeInstalled = VideoFrameRouter.installBridgeTable()
    }

    // MARK: Lifecycle (from the delegate, via PluginMediaHandler)

    func surfaceCreated(pluginKey: String, surface: UInt64, conn: Int32, json: String) {
        guard !endedSurfaces.contains(surface) else { return }
        let isNew = surfaces[surface] == nil
        surfaces[surface] = VideoSurfaceInfo.parse(surface: surface, pluginKey: pluginKey, conn: conn, json: json)
        // Views may have attached before the creation notice arrived.
        if isNew { sendReportIfChanged(surface: surface) }
    }

    func surfaceEnded(pluginKey: String, surface: UInt64) {
        surfaces.removeValue(forKey: surface)
        orientations.removeValue(forKey: surface)
        frameAspects.removeValue(forKey: surface)
        lastReports.removeValue(forKey: surface)
        endedSurfaces.insert(surface)
        VideoFrameRouter.shared.end(surface: surface)
        SystemPictureInPicture.shared.surfaceEnded(surface)
    }

    /// Every surface of a plugin ended (the plugin was disabled or removed).
    func endAll(pluginKey: String) {
        for (id, info) in surfaces where info.pluginKey == pluginKey {
            surfaceEnded(pluginKey: pluginKey, surface: id)
        }
    }

    func setFrameAspect(_ aspect: Double, for surface: UInt64) {
        guard !endedSurfaces.contains(surface), aspect.isFinite, aspect > 0, frameAspects[surface] != aspect else { return }
        frameAspects[surface] = aspect
    }

    func setOrientation(_ orientation: VideoOrientation, for surface: UInt64) {
        guard !endedSurfaces.contains(surface), orientations[surface] != orientation else { return }
        orientations[surface] = orientation
    }

    // MARK: Visibility (from VideoSurfaceView)

    /// A view showing `surface` changed visibility or size. Sizes are in
    /// points; `scale` is the window's backing scale factor.
    func updateView(_ view: ObjectIdentifier, surface: UInt64, visible: Bool, width: UInt32, height: UInt32, scale: Double) {
        let state = ViewState(visible: visible, width: width, height: height, scale: scale)
        guard viewStates[surface]?[view] != state else { return }
        viewStates[surface, default: [:]][view] = state
        sendReportIfChanged(surface: surface)
    }

    /// The view went away.
    func removeView(_ view: ObjectIdentifier, surface: UInt64) {
        guard viewStates[surface]?.removeValue(forKey: view) != nil else { return }
        if viewStates[surface]?.isEmpty == true { viewStates.removeValue(forKey: surface) }
        sendReportIfChanged(surface: surface)
    }

    /// Aggregate all views of a surface (visible if any is, largest size)
    /// and tell Rust when that changed.
    private func sendReportIfChanged(surface: UInt64) {
        guard let info = surfaces[surface] else { return }
        let states = viewStates[surface].map { Array($0.values) } ?? []
        let shown = states.filter(\.visible)
        let largest = shown.max { Double($0.width) * Double($0.height) < Double($1.width) * Double($1.height) }
        let report = VisibilityReport(visible: largest != nil,
                                      width: largest?.width ?? 0,
                                      height: largest?.height ?? 0,
                                      scale: largest?.scale ?? 1)
        // The plugin assumes "hidden" until told otherwise: skip the first
        // report while nothing shows the surface.
        if lastReports[surface] == nil && !report.visible { return }
        guard lastReports[surface] != report else { return }
        lastReports[surface] = report
        guard let manager = PluginCenter.shared.manager else { return }
        do {
            try manager.surfaceVisibility(pluginKey: info.pluginKey, surface: surface, visible: report.visible,
                                          width: report.width, height: report.height, scale: report.scale)
        } catch {
            // NotFound: the surface ended on the Rust side; the ended notice follows.
        }
    }
}

// MARK: - Frame router (any thread)

/// Holds an `AVSampleBufferVideoRenderer` for use off the main thread (the
/// renderer's enqueue/flush are documented as callable from any thread).
final class VideoRendererBox: @unchecked Sendable {
    let renderer: AVSampleBufferVideoRenderer
    /// Set for the Picture in Picture source (see `FrameSizeNormalizer`).
    private let normalizer: FrameSizeNormalizer?

    init(_ renderer: AVSampleBufferVideoRenderer, fixedFrameSize: Bool = false) {
        self.renderer = renderer
        self.normalizer = fixedFrameSize ? FrameSizeNormalizer() : nil
    }

    /// Show `sample` now; called on the present queue only.
    func enqueue(_ sample: CMSampleBuffer) {
        guard let sample = normalizer.map({ $0.normalize(sample) }) ?? sample else { return }
        if renderer.status == .failed || renderer.requiresFlushToResumeDecoding {
            renderer.flush()
        }
        if renderer.isReadyForMoreMediaData {
            renderer.enqueue(sample)
        }
    }
}

/// Keeps every frame a renderer gets at one pixel size. On macOS, AVKit lays
/// the Picture in Picture window out again whenever the source's frame size
/// changes, and leaves the picture off-centre; so the PiP source gets frames
/// scaled (letterboxed if the shape changes) to the size it started with, at
/// least 1280 pixels on the long side. Frames already that size pass through
/// untouched. Used on the present queue only.
final class FrameSizeNormalizer {
    private var size: (width: Int, height: Int)?
    private var pool: CVPixelBufferPool?
    private var session: VTPixelTransferSession?
    /// Whether `session` currently letterboxes (else it stretches).
    private var letterboxing = false

    static let minimumLongSide = 1280

    /// `sample` at the fixed size; `nil` if a frame could not be converted.
    func normalize(_ sample: CMSampleBuffer) -> CMSampleBuffer? {
        guard let source = CMSampleBufferGetImageBuffer(sample) else { return sample }
        let width = CVPixelBufferGetWidth(source), height = CVPixelBufferGetHeight(source)
        guard width > 0, height > 0 else { return sample }
        if size == nil { setUp(width: width, height: height) }
        guard let size, let pool, let session else { return sample }
        if width == size.width && height == size.height { return sample }
        var output: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &output) == kCVReturnSuccess,
              let output else { return nil }
        // A shape that barely differs (a sender rounding its size) is
        // stretched: the distortion is invisible and there are no bars.
        // Otherwise letterbox, painting the buffer black first: VideoToolbox
        // leaves the bars as they were, and a fresh (zeroed) NV12 buffer is
        // bright green there.
        let shape = (Double(width) / Double(height)) / (Double(size.width) / Double(size.height))
        let letterbox = abs(shape - 1) > 0.02
        if letterbox != letterboxing {
            VTSessionSetProperty(session, key: kVTPixelTransferPropertyKey_ScalingMode,
                                 value: letterbox ? kVTScalingMode_Letterbox : kVTScalingMode_Normal)
            letterboxing = letterbox
        }
        if letterbox { Self.fillBlack(output) }
        guard VTPixelTransferSessionTransferImage(session, from: source, to: output) == noErr else { return nil }
        return VideoSampleFactory.makeSampleBuffer(output)
    }

    /// Paint a video-range NV12 buffer black (Y 16, CbCr 128).
    private static func fillBlack(_ buffer: CVPixelBuffer) {
        guard CVPixelBufferLockBaseAddress(buffer, []) == kCVReturnSuccess else { return }
        defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
        for plane in 0..<min(CVPixelBufferGetPlaneCount(buffer), 2) {
            guard let base = CVPixelBufferGetBaseAddressOfPlane(buffer, plane) else { continue }
            let bytes = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane) * CVPixelBufferGetHeightOfPlane(buffer, plane)
            memset(base, plane == 0 ? 16 : 128, bytes)
        }
    }

    private func setUp(width: Int, height: Int) {
        var w = width, h = height
        let long = max(w, h)
        if long < Self.minimumLongSide {
            let factor = Double(Self.minimumLongSide) / Double(long)
            w = Int((Double(w) * factor).rounded())
            h = Int((Double(h) * factor).rounded())
        }
        // NV12 needs even dimensions.
        w += w % 2
        h += h % 2
        var newSession: VTPixelTransferSession?
        guard VTPixelTransferSessionCreate(allocator: kCFAllocatorDefault, pixelTransferSessionOut: &newSession) == noErr,
              let newSession,
              let newPool = VideoSampleFactory.makeNV12Pool(width: w, height: h) else { return }
        VTSessionSetProperty(newSession, key: kVTPixelTransferPropertyKey_ScalingMode, value: kVTScalingMode_Normal)
        letterboxing = false
        session = newSession
        pool = newPool
        size = (w, h)
    }

    deinit {
        if let session { VTPixelTransferSessionInvalidate(session) }
    }
}

/// Routes frames from Rust's plugin threads to the surfaces' sinks. All state
/// is behind `lock`; it never calls into the MainActor synchronously.
final class VideoFrameRouter: @unchecked Sendable {
    static let shared = VideoFrameRouter()

    /// Serial queue that wraps frames and enqueues them to the renderers.
    let presentQueue = DispatchQueue(label: "com.swimble.plugin-video.present", qos: .userInteractive,
                                     autoreleaseFrequency: .workItem)

    private let lock = NSLock()
    private var sinks: [UInt64: VideoSurfaceSink] = [:]
    private var ended: Set<UInt64> = []

    private init() {}

    /// Install `SwimbleVideoBridgeV1` (copied by Rust). Returns success.
    static func installBridgeTable() -> Bool {
        var table = SwimbleVideoBridgeV1(
            struct_size: UInt32(MemoryLayout<SwimbleVideoBridgeV1>.size),
            ctx: nil,
            present_pixel_buffer: swimbleVideoPresentPixelBuffer,
            present_i420: swimbleVideoPresentI420
        )
        return swimble_bridge_install(&table) == SwimbleStatus.ok
    }

    /// The sink of a live surface, created on first use (frames can arrive
    /// before the delegate's `surface_created` reaches the main thread).
    func sink(for surface: UInt64) -> VideoSurfaceSink? {
        lock.lock()
        defer { lock.unlock() }
        if let sink = sinks[surface] { return sink }
        guard surface != 0, !ended.contains(surface) else { return nil }
        let sink = VideoSurfaceSink(surface: surface, queue: presentQueue)
        sinks[surface] = sink
        return sink
    }

    func end(surface: UInt64) {
        lock.lock()
        ended.insert(surface)
        let sink = sinks.removeValue(forKey: surface)
        lock.unlock()
        sink?.close()
    }

    func attach(surface: UInt64, view: ObjectIdentifier, renderer: VideoRendererBox) {
        sink(for: surface)?.attach(view: view, renderer: renderer)
    }

    func detach(surface: UInt64, view: ObjectIdentifier) {
        lock.lock()
        let sink = sinks[surface]
        lock.unlock()
        sink?.detach(view: view)
    }
}

/// One surface: the latest undisplayed frame, the attached renderers and the
/// NV12 pool for I420 frames.
final class VideoSurfaceSink: @unchecked Sendable {
    let surface: UInt64
    private let queue: DispatchQueue

    // Guarded by `lock`.
    private let lock = NSLock()
    private var pending: CVPixelBuffer?
    private var drainScheduled = false
    private var renderers: [ObjectIdentifier: VideoRendererBox] = [:]
    private var orientation = VideoOrientation.identity
    private var frameAspect: Double = 0
    private var closed = false

    // Present queue only.
    private var lastSample: CMSampleBuffer?

    // Guarded by `poolLock` (the host never presents one surface concurrently,
    // the lock only makes that independent of the host).
    private let poolLock = NSLock()
    private var pool: CVPixelBufferPool?
    private var poolWidth = 0
    private var poolHeight = 0
    /// Frames dropped because the pool had no free buffer (under poolLock).
    private var droppedFrames = 0

    init(surface: UInt64, queue: DispatchQueue) {
        self.surface = surface
        self.queue = queue
    }

    /// Latest frame wins: replaces an undisplayed frame and schedules one
    /// drain on the present queue. Never blocks beyond a short lock.
    func present(_ pixelBuffer: CVPixelBuffer, orientation newOrientation: VideoOrientation) {
        lock.lock()
        guard !closed else {
            lock.unlock()
            return
        }
        pending = pixelBuffer
        let orientationChanged = newOrientation != orientation
        orientation = newOrientation
        let width = Double(CVPixelBufferGetWidth(pixelBuffer)), height = Double(CVPixelBufferGetHeight(pixelBuffer))
        var aspect = width > 0 && height > 0 ? (newOrientation.swapsAxes ? height / width : width / height) : 0
        let aspectChanged = aspect > 0 && abs(aspect - frameAspect) > 0.001
        if aspectChanged { frameAspect = aspect } else { aspect = frameAspect }
        let schedule = !drainScheduled
        drainScheduled = true
        lock.unlock()

        if aspectChanged {
            let surface = self.surface
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    VideoSurfaceRegistry.shared.setFrameAspect(aspect, for: surface)
                }
            }
        }
        if orientationChanged {
            let surface = self.surface
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    VideoSurfaceRegistry.shared.setOrientation(newOrientation, for: surface)
                }
            }
        }
        if schedule {
            queue.async { self.drain() }
        }
    }

    private func drain() {
        lock.lock()
        let frame = pending
        pending = nil
        drainScheduled = false
        let targets = Array(renderers.values)
        let isClosed = closed
        lock.unlock()
        guard !isClosed, let frame, let sample = VideoSampleFactory.makeSampleBuffer(frame) else { return }
        lastSample = sample
        // One sample per renderer (cheap: they wrap the same pixel buffer),
        // so renderers never share one sample's attachments and timing.
        for (index, target) in targets.enumerated() {
            if index == 0 {
                target.enqueue(sample)
            } else if let copy = VideoSampleFactory.makeSampleBuffer(frame) {
                target.enqueue(copy)
            }
        }
    }

    func attach(view: ObjectIdentifier, renderer: VideoRendererBox) {
        lock.lock()
        renderers[view] = renderer
        lock.unlock()
        // Show the current picture right away.
        queue.async {
            if let sample = self.lastSample { renderer.enqueue(sample) }
        }
    }

    func detach(view: ObjectIdentifier) {
        lock.lock()
        renderers.removeValue(forKey: view)
        lock.unlock()
    }

    func close() {
        lock.lock()
        closed = true
        pending = nil
        renderers.removeAll()
        lock.unlock()
        queue.async { self.lastSample = nil }
        poolLock.lock()
        pool = nil
        poolLock.unlock()
    }

    /// Copy an I420 frame into a pooled IOSurface-backed NV12 buffer (before
    /// returning: the planes are borrowed) and present it.
    func presentI420(y: UnsafePointer<UInt8>, u: UnsafePointer<UInt8>, v: UnsafePointer<UInt8>,
                     strideY: Int, strideU: Int, strideV: Int,
                     width: Int, height: Int, rotation: Int) {
        guard let buffer = makeNV12Buffer(width: width, height: height) else { return }
        guard VideoSampleFactory.copyI420(into: buffer, y: y, u: u, v: v,
                                          strideY: strideY, strideU: strideU, strideV: strideV,
                                          width: width, height: height) else { return }
        present(buffer, orientation: VideoOrientation(rotation: rotation, mirrored: false))
    }

    private func makeNV12Buffer(width: Int, height: Int) -> CVPixelBuffer? {
        poolLock.lock()
        defer { poolLock.unlock() }
        if pool == nil || poolWidth != width || poolHeight != height {
            pool = VideoSampleFactory.makeNV12Pool(width: width, height: height)
            poolWidth = width
            poolHeight = height
        }
        guard let pool else { return nil }
        var buffer: CVPixelBuffer?
        // Bounded: when the renderers hold too many buffers the frame is dropped.
        let aux = [kCVPixelBufferPoolAllocationThresholdKey as String: 16] as CFDictionary
        let status = CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(kCFAllocatorDefault, pool, aux, &buffer)
        guard status == kCVReturnSuccess else {
            droppedFrames &+= 1
            if droppedFrames == 1 || droppedFrames % 300 == 0 {
                NSLog("Swimble: video surface dropped %d frame(s): no free buffer (status %d)", droppedFrames, status)
            }
            return nil
        }
        return buffer
    }
}

// MARK: - Buffer helpers

enum VideoSampleFactory {
    /// Wrap a pixel buffer in a ready CMSampleBuffer marked "display immediately".
    static func makeSampleBuffer(_ pixelBuffer: CVPixelBuffer) -> CMSampleBuffer? {
        var format: CMVideoFormatDescription?
        guard CMVideoFormatDescriptionCreateForImageBuffer(allocator: kCFAllocatorDefault,
                                                           imageBuffer: pixelBuffer,
                                                           formatDescriptionOut: &format) == 0,
              let format else { return nil }
        var timing = CMSampleTimingInfo(duration: .invalid,
                                        presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
                                        decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        guard CMSampleBufferCreateReadyWithImageBuffer(allocator: kCFAllocatorDefault,
                                                       imageBuffer: pixelBuffer,
                                                       formatDescription: format,
                                                       sampleTiming: &timing,
                                                       sampleBufferOut: &sample) == 0,
              let sample else { return nil }
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true),
           CFArrayGetCount(attachments) > 0 {
            let dictionary = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(dictionary,
                                 Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                                 Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
        }
        return sample
    }

    /// IOSurface-backed NV12 (video range) pool.
    static func makeNV12Pool(width: Int, height: Int) -> CVPixelBufferPool? {
        let pixelAttributes: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferWidthKey as String: width,
            kCVPixelBufferHeightKey as String: height,
            kCVPixelBufferIOSurfacePropertiesKey as String: [String: Any](),
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        let poolAttributes: [String: Any] = [
            kCVPixelBufferPoolMinimumBufferCountKey as String: 3,
        ]
        var pool: CVPixelBufferPool?
        let status = CVPixelBufferPoolCreate(kCFAllocatorDefault, poolAttributes as CFDictionary,
                                             pixelAttributes as CFDictionary, &pool)
        return status == kCVReturnSuccess ? pool : nil
    }

    /// Copy I420 planes into an NV12 buffer of the same size.
    static func copyI420(into buffer: CVPixelBuffer,
                         y: UnsafePointer<UInt8>, u: UnsafePointer<UInt8>, v: UnsafePointer<UInt8>,
                         strideY: Int, strideU: Int, strideV: Int,
                         width: Int, height: Int) -> Bool {
        guard CVPixelBufferGetPlaneCount(buffer) == 2,
              CVPixelBufferGetWidth(buffer) == width,
              CVPixelBufferGetHeight(buffer) == height else { return false }
        guard CVPixelBufferLockBaseAddress(buffer, []) == kCVReturnSuccess else { return false }
        defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
        guard let lumaBase = CVPixelBufferGetBaseAddressOfPlane(buffer, 0),
              let chromaBase = CVPixelBufferGetBaseAddressOfPlane(buffer, 1) else { return false }
        let lumaStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
        let chromaStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1)
        guard lumaStride >= width, chromaStride >= ((width + 1) / 2) * 2 else { return false }
        // The chroma interleave is per pixel: do it in optimized Rust, not
        // Swift (a Debug build runs it at -Onone, far below 60 fps).
        let status = swimble_video_i420_to_nv12(y, u, v, Int32(strideY), Int32(strideU), Int32(strideV),
                                                UInt32(width), UInt32(height),
                                                lumaBase.assumingMemoryBound(to: UInt8.self), lumaStride,
                                                chromaBase.assumingMemoryBound(to: UInt8.self), chromaStride)
        guard status == SwimbleStatus.ok else { return false }
        return true
    }
}

// MARK: - C entry points (SwimbleVideoBridgeV1)
//
// Called by Rust on plugin threads, concurrently for different surfaces and
// never re-entrantly. They are plain global functions so they convert to
// `@convention(c)` pointers without captures.

private func swimbleVideoPresentPixelBuffer(_ ctx: UnsafeMutableRawPointer?, _ surface: UInt64,
                                            _ buffer: UnsafeMutableRawPointer?, _ ptsUs: Int64, _ flags: UInt32) {
    guard let buffer, let sink = VideoFrameRouter.shared.sink(for: surface) else { return }
    // Plugin threads have no autorelease pool; nothing may pile up per frame.
    autoreleasepool {
        // Borrowed for the call: ARC retains it once stored as `pending`.
        let pixelBuffer = Unmanaged<CVPixelBuffer>.fromOpaque(buffer).takeUnretainedValue()
        sink.present(pixelBuffer, orientation: VideoOrientation(rotation: 0, mirrored: flags & SwimbleFrameFlags.mirrored != 0))
    }
}

private func swimbleVideoPresentI420(_ ctx: UnsafeMutableRawPointer?, _ surface: UInt64,
                                     _ y: UnsafePointer<UInt8>?, _ u: UnsafePointer<UInt8>?, _ v: UnsafePointer<UInt8>?,
                                     _ strideY: Int32, _ strideU: Int32, _ strideV: Int32,
                                     _ width: UInt32, _ height: UInt32, _ rotation: UInt32, _ ptsUs: Int64) {
    guard let y, let u, let v, width > 0, height > 0, width <= 8192, height <= 8192 else { return }
    let w = Int(width), h = Int(height)
    let chromaWidth = (w + 1) / 2
    guard Int(strideY) >= w, Int(strideU) >= chromaWidth, Int(strideV) >= chromaWidth else { return }
    guard let sink = VideoFrameRouter.shared.sink(for: surface) else { return }
    autoreleasepool {
        sink.presentI420(y: y, u: u, v: v,
                         strideY: Int(strideY), strideU: Int(strideU), strideV: Int(strideV),
                         width: w, height: h, rotation: Int(rotation))
    }
}
