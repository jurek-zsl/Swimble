import Foundation
import AVFoundation
import CoreMedia
import Observation

// MARK: - Plugin media handler

/// Swift side of `swimble.video` and `swimble.capture`: the
/// `PluginMediaHandling` installed in `PluginCenter`. Runs on the MainActor;
/// the capture services do their work on their own queues and report back
/// through `CaptureEventHandler` (hopping to the main thread in order).
///
/// Capture frames never pass through here: services hand them to the host
/// with `swimble_capture_deliver_video` / `_audio` on their capture queues.
@Observable
@MainActor
public final class PluginMediaHandler: PluginMediaHandling {
    public static let shared = PluginMediaHandler()

    /// Running host-driven captures, for the "‹Plugin›: sharing [Stop]" chip.
    public private(set) var activeCaptures: [PluginActiveCapture] = []

    @ObservationIgnored private var services: [UInt64: any PluginCaptureService] = [:]
    @ObservationIgnored private var requests: [UInt64: (pluginKey: String, request: CaptureRequest)] = [:]
    @ObservationIgnored private var deviceObservers: [NSObjectProtocol] = []
    @ObservationIgnored private var installed = false

    private init() {}

    /// Install the video bridge, register with `PluginCenter` and publish the
    /// capture device list. Call once, right after `startBootstrap` (before
    /// any plugin loads).
    public func install() {
        guard !installed else { return }
        installed = true
        VideoSurfaceRegistry.shared.installBridge()
        PluginCenter.shared.mediaHandler = self
        observeDevices()
        pushDevices()
    }

    // MARK: PluginMediaHandling

    public func captureRequested(pluginKey: String, stream: UInt64, requestJSON: String) {
        guard services[stream] == nil else { return }
        guard let request = CaptureRequest.parse(requestJSON) else {
            reportEnded(pluginKey: pluginKey, stream: stream, status: SwimbleStatus.invalidArgument)
            return
        }
        let handler: CaptureEventHandler = { event in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    PluginMediaHandler.shared.handle(event, pluginKey: pluginKey, stream: stream)
                }
            }
        }
        let service: any PluginCaptureService
        switch request.kind {
        case .screen, .window:
            let screen = ScreenCaptureService(streamID: stream, request: request, onEvent: handler)
            service = screen
            services[stream] = service
            requests[stream] = (pluginKey, request)
            ScreenPickerCoordinator.shared.pick(for: screen)
            return
        case .camera:
            service = CameraCaptureService(streamID: stream, request: request, onEvent: handler)
        case .systemAudio:
            service = SystemAudioTapService(streamID: stream, request: request, onEvent: handler)
        }
        services[stream] = service
        requests[stream] = (pluginKey, request)
        service.start()
    }

    public func captureStopRequested(pluginKey: String, stream: UInt64) {
        guard let service = services[stream] else {
            // Unknown or already ended: the host treats a second end as a no-op.
            reportEnded(pluginKey: pluginKey, stream: stream, status: SwimbleStatus.ok)
            return
        }
        if let screen = service as? ScreenCaptureService {
            ScreenPickerCoordinator.shared.cancel(screen)
        }
        service.stop()
    }

    public func surfaceCreated(pluginKey: String, surface: UInt64, conn: Int32, json: String) {
        VideoSurfaceRegistry.shared.surfaceCreated(pluginKey: pluginKey, surface: surface, conn: conn, json: json)
    }

    public func surfaceEnded(pluginKey: String, surface: UInt64) {
        VideoSurfaceRegistry.shared.surfaceEnded(pluginKey: pluginKey, surface: surface)
    }

    // MARK: Chip

    /// [Stop] on a host-driven capture chip.
    public func stopCapture(_ capture: PluginActiveCapture) {
        captureStopRequested(pluginKey: capture.pluginKey, stream: capture.stream)
    }

    // MARK: Service events

    private func handle(_ event: CaptureEvent, pluginKey: String, stream: UInt64) {
        switch event {
        case .started(let info):
            guard services[stream] != nil, let entry = requests[stream] else { return }
            activeCaptures.removeAll { $0.stream == stream }
            activeCaptures.append(PluginActiveCapture(stream: stream, pluginKey: pluginKey,
                                                      pluginName: PluginCenter.shared.displayName(for: pluginKey),
                                                      kind: entry.request.kind, label: info.label))
            do {
                try PluginCenter.shared.manager?.captureStarted(pluginKey: pluginKey, stream: stream, json: info.json)
            } catch {
                // The host already ended the stream (plugin disabled): stop capturing.
                services[stream]?.stop()
            }
        case .ended(let status):
            guard let service = services.removeValue(forKey: stream) else { return }
            requests.removeValue(forKey: stream)
            activeCaptures.removeAll { $0.stream == stream }
            if let screen = service as? ScreenCaptureService {
                ScreenPickerCoordinator.shared.forget(screen)
            }
            reportEnded(pluginKey: pluginKey, stream: stream, status: status)
        }
    }

    private func reportEnded(pluginKey: String, stream: UInt64, status: Int32) {
        try? PluginCenter.shared.manager?.captureEnded(pluginKey: pluginKey, stream: stream, status: status)
    }

    // MARK: Devices

    private func observeDevices() {
        let center = NotificationCenter.default
        for name in [AVCaptureDevice.wasConnectedNotification, AVCaptureDevice.wasDisconnectedNotification] {
            deviceObservers.append(center.addObserver(forName: name, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated {
                    PluginMediaHandler.shared.pushDevices()
                }
            })
        }
    }

    /// `set_capture_devices`: `[{"id","kind":"camera|microphone","name"}]`.
    func pushDevices() {
        guard let manager = PluginCenter.shared.manager else { return }
        var entries: [[String: String]] = []
        for device in CameraCaptureService.availableCameras() {
            entries.append(["id": device.uniqueID, "kind": "camera", "name": device.localizedName])
        }
        let microphones = AVCaptureDevice.DiscoverySession(deviceTypes: [.microphone], mediaType: .audio, position: .unspecified).devices
        for device in microphones {
            entries.append(["id": device.uniqueID, "kind": "microphone", "name": device.localizedName])
        }
        guard let data = try? JSONSerialization.data(withJSONObject: entries, options: [.sortedKeys]),
              let json = String(data: data, encoding: .utf8) else { return }
        try? manager.setCaptureDevices(json: json)
    }
}

/// A running host-driven capture, shown as a sharing chip.
public struct PluginActiveCapture: Identifiable, Hashable, Sendable {
    public let stream: UInt64
    public let pluginKey: String
    public let pluginName: String
    public let kind: CaptureRequest.Kind
    public let label: String?
    public var id: UInt64 { stream }
}

// MARK: - Capture plumbing shared by the services

/// A `swimble.capture` start request:
/// `{"kind":"screen|window|camera|system_audio","picker":true,"device"?,"width"?,"height"?,"fps"?,"audio"?}`.
public struct CaptureRequest: Hashable, Sendable {
    public enum Kind: String, Hashable, Sendable {
        case screen
        case window
        case camera
        case systemAudio = "system_audio"
    }

    public var kind: Kind
    /// Screen and window capture always use the system picker; `false` is accepted but ignored.
    public var picker: Bool
    public var device: String?
    public var width: Int?
    public var height: Int?
    public var fps: Double?
    public var audio: Bool

    public static func parse(_ json: String) -> CaptureRequest? {
        guard let data = json.data(using: .utf8),
              let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let kindName = object["kind"] as? String,
              let kind = Kind(rawValue: kindName) else { return nil }
        func positive(_ key: String) -> Double? {
            guard let value = (object[key] as? NSNumber)?.doubleValue, value.isFinite, value > 0 else { return nil }
            return value
        }
        return CaptureRequest(kind: kind,
                              picker: (object["picker"] as? Bool) ?? true,
                              device: object["device"] as? String,
                              width: positive("width").map { Int(min($0, 8192)) },
                              height: positive("height").map { Int(min($0, 8192)) },
                              fps: positive("fps").map { min($0, 120) },
                              audio: (object["audio"] as? Bool) ?? false)
    }

    /// Frame rate to ask for (default 30, at most 60 for screens).
    var frameRate: Double { min(max(fps ?? 30, 1), 60) }
}

/// What a capture service reports (exactly one `.ended`, after at most one `.started`).
enum CaptureEvent: Sendable {
    struct Started: Sendable {
        /// `{"kind","label","width","height","rate"}` for `captureStarted`.
        let json: String
        let label: String?
    }

    case started(Started)
    /// A `swimble_status_t`: `SWIMBLE_OK` on a normal stop.
    case ended(Int32)

    static func makeStarted(kind: CaptureRequest.Kind, label: String?, width: Int, height: Int, rate: Double) -> CaptureEvent {
        var object: [String: Any] = ["kind": kind.rawValue, "width": width, "height": height, "rate": rate]
        if let label { object["label"] = label }
        let data = (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])) ?? Data("{}".utf8)
        return .started(Started(json: String(decoding: data, as: UTF8.self), label: label))
    }
}

typealias CaptureEventHandler = @Sendable (CaptureEvent) -> Void

/// A capture service. `start`/`stop` may be called from the MainActor;
/// services do the work on their own queues.
protocol PluginCaptureService: AnyObject, Sendable {
    func start()
    /// Stop capturing; `.ended(SWIMBLE_OK)` follows (once).
    func stop()
}

/// Wraps a non-Sendable value to move it between queues when the code makes
/// sure only one side uses it at a time.
struct UncheckedSendableBox<Value>: @unchecked Sendable {
    let value: Value
    init(_ value: Value) { self.value = value }
}

/// Exactly-once end reporting shared by the services.
final class CaptureLifecycle: @unchecked Sendable {
    private let lock = NSLock()
    private var startedReported = false
    private var endedReported = false
    private let onEvent: CaptureEventHandler

    init(onEvent: @escaping CaptureEventHandler) {
        self.onEvent = onEvent
    }

    var isEnded: Bool {
        lock.lock()
        defer { lock.unlock() }
        return endedReported
    }

    func started(_ event: CaptureEvent) {
        lock.lock()
        let send = !startedReported && !endedReported
        startedReported = true
        lock.unlock()
        if send { onEvent(event) }
    }

    /// Returns false when the stream had already ended.
    @discardableResult
    func ended(_ status: Int32) -> Bool {
        lock.lock()
        let send = !endedReported
        endedReported = true
        lock.unlock()
        if send { onEvent(.ended(status)) }
        return send
    }
}

enum CaptureClock {
    /// Presentation time in microseconds (host clock when unknown).
    static func microseconds(_ time: CMTime) -> Int64 {
        let value = time.isNumeric ? time : CMClockGetTime(CMClockGetHostTimeClock())
        let seconds = value.seconds
        guard seconds.isFinite else { return 0 }
        return Int64(seconds * 1_000_000)
    }
}

/// Feeds a capture video frame to the host. Returns false once the host no
/// longer knows the stream (it ended there), so the service can stop.
func deliverCaptureVideo(stream: UInt64, sampleBuffer: CMSampleBuffer) -> Bool {
    guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return true }
    let pts = CaptureClock.microseconds(CMSampleBufferGetPresentationTimeStamp(sampleBuffer))
    let status = swimble_capture_deliver_video(stream, Unmanaged.passUnretained(pixelBuffer).toOpaque(), pts, 0)
    return status != SwimbleStatus.notFound
}
