import Foundation
import AVFoundation
import CoreMedia
import CoreVideo

/// `camera` capture: an `AVCaptureSession` with one camera input and an NV12
/// `AVCaptureVideoDataOutput`. Session work runs on `sessionQueue`; frames
/// arrive on `outputQueue` and go straight to the host.
final class CameraCaptureService: NSObject, PluginCaptureService, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    let streamID: UInt64
    private let request: CaptureRequest
    private let lifecycle: CaptureLifecycle

    private let sessionQueue = DispatchQueue(label: "com.swimble.plugin-capture.camera.session")
    private let outputQueue = DispatchQueue(label: "com.swimble.plugin-capture.camera.output", qos: .userInteractive)

    // Session queue only.
    private var session: AVCaptureSession?
    private var observers: [NSObjectProtocol] = []

    // Guarded by `lock`.
    private let lock = NSLock()
    private var stopRequested = false

    init(streamID: UInt64, request: CaptureRequest, onEvent: @escaping CaptureEventHandler) {
        self.streamID = streamID
        self.request = request
        self.lifecycle = CaptureLifecycle(onEvent: onEvent)
        super.init()
    }

    /// Cameras offered to plugins (`list_devices` and `"device"` ids).
    static func availableCameras() -> [AVCaptureDevice] {
        AVCaptureDevice.DiscoverySession(deviceTypes: [.builtInWideAngleCamera, .external, .continuityCamera],
                                         mediaType: .video, position: .unspecified).devices
    }

    func start() {
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            sessionQueue.async { self.configureAndRun() }
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { @Sendable [self] granted in
                if granted {
                    self.sessionQueue.async { self.configureAndRun() }
                } else {
                    self.lifecycle.ended(SwimbleStatus.denied)
                }
            }
        default:
            lifecycle.ended(SwimbleStatus.denied)
        }
    }

    func stop() {
        lock.lock()
        stopRequested = true
        lock.unlock()
        sessionQueue.async { self.teardown(status: SwimbleStatus.ok) }
    }

    private var isStopRequested: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopRequested
    }

    private func configureAndRun() {
        guard !isStopRequested, !lifecycle.isEnded else {
            lifecycle.ended(SwimbleStatus.ok)
            return
        }
        let device: AVCaptureDevice?
        if let id = request.device {
            device = AVCaptureDevice(uniqueID: id)
        } else {
            device = AVCaptureDevice.default(for: .video)
        }
        guard let device else {
            lifecycle.ended(SwimbleStatus.notFound)
            return
        }

        let session = AVCaptureSession()
        session.beginConfiguration()
        for preset in Self.presets(for: request) where session.canSetSessionPreset(preset) {
            session.sessionPreset = preset
            break
        }
        let input: AVCaptureDeviceInput
        do {
            input = try AVCaptureDeviceInput(device: device)
        } catch {
            session.commitConfiguration()
            lifecycle.ended(SwimbleStatus.denied)
            return
        }
        guard session.canAddInput(input) else {
            session.commitConfiguration()
            lifecycle.ended(SwimbleStatus.internal)
            return
        }
        session.addInput(input)

        let output = AVCaptureVideoDataOutput()
        output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange]
        output.alwaysDiscardsLateVideoFrames = true
        output.setSampleBufferDelegate(self, queue: outputQueue)
        guard session.canAddOutput(output) else {
            session.commitConfiguration()
            lifecycle.ended(SwimbleStatus.internal)
            return
        }
        session.addOutput(output)
        session.commitConfiguration()
        applyFrameRate(device)

        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil) { [weak self] _ in
            guard let self else { return }
            self.sessionQueue.async { self.teardown(status: SwimbleStatus.internal) }
        })
        observers.append(center.addObserver(forName: AVCaptureDevice.wasDisconnectedNotification, object: device, queue: nil) { [weak self] _ in
            guard let self else { return }
            self.sessionQueue.async { self.teardown(status: SwimbleStatus.notFound) }
        })

        self.session = session
        session.startRunning()
        guard session.isRunning else {
            teardown(status: SwimbleStatus.internal)
            return
        }
        let dimensions = CMVideoFormatDescriptionGetDimensions(device.activeFormat.formatDescription)
        lifecycle.started(.makeStarted(kind: .camera, label: device.localizedName,
                                       width: Int(dimensions.width), height: Int(dimensions.height),
                                       rate: request.frameRate))
        // A stop that arrived while configuring is queued behind us and tears down.
    }

    /// Stop the session (session queue) and report the end once.
    private func teardown(status: Int32) {
        if let session {
            session.stopRunning()
            self.session = nil
        }
        for observer in observers { NotificationCenter.default.removeObserver(observer) }
        observers.removeAll()
        lifecycle.ended(status)
    }

    private static func presets(for request: CaptureRequest) -> [AVCaptureSession.Preset] {
        let height = request.height ?? 720
        if height >= 1080 { return [.hd1920x1080, .hd1280x720, .high] }
        if height >= 720 { return [.hd1280x720, .high] }
        if height >= 480 { return [.vga640x480, .medium] }
        return [.qvga320x240, .low]
    }

    /// Ask for the requested frame rate when the active format supports it.
    private func applyFrameRate(_ device: AVCaptureDevice) {
        guard let fps = request.fps else { return }
        let supported = device.activeFormat.videoSupportedFrameRateRanges.contains { $0.minFrameRate <= fps && fps <= $0.maxFrameRate }
        guard supported else { return }
        do {
            try device.lockForConfiguration()
            device.activeVideoMinFrameDuration = CMTime(value: 1000, timescale: CMTimeScale((fps * 1000).rounded()))
            device.unlockForConfiguration()
        } catch {
            // Keep the format's default rate.
        }
    }

    // MARK: AVCaptureVideoDataOutputSampleBufferDelegate (output queue)

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard !lifecycle.isEnded else { return }
        if !deliverCaptureVideo(stream: streamID, sampleBuffer: sampleBuffer) { stop() }
    }
}
