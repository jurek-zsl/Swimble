import Foundation
import ScreenCaptureKit
import CoreMedia
import CoreVideo

/// `screen` / `window` capture: the user picks the content with
/// `SCContentSharingPicker` (no Screen Recording permission prompt), then an
/// `SCStream` delivers NV12 frames (and, with `"audio":true`, system audio
/// without Swimble's own output) to the host on dedicated queues.
final class ScreenCaptureService: NSObject, PluginCaptureService, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    let streamID: UInt64
    let request: CaptureRequest
    private let lifecycle: CaptureLifecycle

    private let controlQueue = DispatchQueue(label: "com.swimble.plugin-capture.screen.control")
    private let videoQueue = DispatchQueue(label: "com.swimble.plugin-capture.screen.video", qos: .userInteractive)
    private let audioQueue = DispatchQueue(label: "com.swimble.plugin-capture.screen.audio", qos: .userInteractive)

    // Guarded by `lock`.
    private let lock = NSLock()
    private var scStream: SCStream?
    private var stopRequested = false

    // Audio queue only.
    private let interleaver = CaptureAudioInterleaver()

    init(streamID: UInt64, request: CaptureRequest, onEvent: @escaping CaptureEventHandler) {
        self.streamID = streamID
        self.request = request
        self.lifecycle = CaptureLifecycle(onEvent: onEvent)
        super.init()
    }

    /// Screen capture starts from the picker (`ScreenPickerCoordinator`).
    func start() {}

    var isEnded: Bool { lifecycle.isEnded }

    /// The user cancelled the picker.
    func pickerCancelled() {
        lifecycle.ended(SwimbleStatus.denied)
    }

    /// The picker could not start.
    func pickerFailed() {
        lifecycle.ended(SwimbleStatus.internal)
    }

    /// True when `stream` is this service's SCStream.
    func owns(_ stream: SCStream) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return scStream === stream
    }

    /// Start capturing the picked content.
    func begin(filter: UncheckedSendableBox<SCContentFilter>) {
        controlQueue.async { self.begin(filter: filter.value) }
    }

    /// The user changed the shared content from the system's sharing menu.
    func update(filter: UncheckedSendableBox<SCContentFilter>) {
        lock.lock()
        let stream = scStream
        lock.unlock()
        stream?.updateContentFilter(filter.value) { @Sendable _ in }
    }

    private func begin(filter: SCContentFilter) {
        lock.lock()
        let stop = stopRequested
        lock.unlock()
        if stop || lifecycle.isEnded {
            lifecycle.ended(SwimbleStatus.ok)
            return
        }

        let (width, height) = Self.outputSize(filter: filter, request: request)
        let rate = request.frameRate
        let configuration = SCStreamConfiguration()
        configuration.width = width
        configuration.height = height
        configuration.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(rate.rounded()))
        configuration.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        configuration.queueDepth = 5
        configuration.showsCursor = true
        if request.audio {
            configuration.capturesAudio = true
            configuration.excludesCurrentProcessAudio = true
            configuration.sampleRate = 48_000
            configuration.channelCount = 2
        }

        let stream = SCStream(filter: filter, configuration: configuration, delegate: self)
        do {
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
            if request.audio {
                try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
            }
        } catch {
            lifecycle.ended(SwimbleStatus.internal)
            return
        }
        lock.lock()
        scStream = stream
        lock.unlock()

        let kind = request.kind
        let label = kind == .window ? String(localized: "Window") : String(localized: "Screen")
        let streamBox = UncheckedSendableBox(stream)
        stream.startCapture { @Sendable [self] error in
            if let error {
                self.clearStream()
                self.lifecycle.ended(CaptureErrors.status(for: error))
                return
            }
            self.lifecycle.started(.makeStarted(kind: kind, label: label, width: width, height: height, rate: rate))
            self.lock.lock()
            let stop = self.stopRequested
            self.lock.unlock()
            if stop { self.stopCapture(streamBox.value) }
        }
    }

    func stop() {
        lock.lock()
        stopRequested = true
        let stream = scStream
        lock.unlock()
        guard let stream else {
            // Still picking (or never picked): nothing runs yet.
            lifecycle.ended(SwimbleStatus.ok)
            return
        }
        stopCapture(stream)
    }

    private func stopCapture(_ stream: SCStream) {
        stream.stopCapture { @Sendable [self] _ in
            self.clearStream()
            self.lifecycle.ended(SwimbleStatus.ok)
        }
    }

    private func clearStream() {
        lock.lock()
        scStream = nil
        lock.unlock()
    }

    /// Pixel size of the picked content, fitted into the requested size
    /// (never upscaled), even, at most 8192.
    static func outputSize(filter: SCContentFilter, request: CaptureRequest) -> (Int, Int) {
        let scale = CGFloat(filter.pointPixelScale)
        var width = filter.contentRect.width * (scale > 0 ? scale : 1)
        var height = filter.contentRect.height * (scale > 0 ? scale : 1)
        if width < 2 || height < 2 {
            width = 1920
            height = 1080
        }
        var factor: CGFloat = 1
        if let maxWidth = request.width { factor = min(factor, CGFloat(maxWidth) / width) }
        if let maxHeight = request.height { factor = min(factor, CGFloat(maxHeight) / height) }
        factor = min(factor, 8192 / width, 8192 / height)
        let even = { (value: CGFloat) -> Int in max(2, Int(value) & ~1) }
        return (even(width * factor), even(height * factor))
    }

    // MARK: SCStreamOutput / SCStreamDelegate (capture queues)

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard !lifecycle.isEnded, CMSampleBufferIsValid(sampleBuffer) else { return }
        if type == .screen {
            guard Self.isCompleteFrame(sampleBuffer) else { return }
            if !deliverCaptureVideo(stream: streamID, sampleBuffer: sampleBuffer) { stop() }
        } else if type == .audio {
            if interleaver.deliver(sampleBuffer, stream: streamID) == SwimbleStatus.notFound { stop() }
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        clearStream()
        lifecycle.ended(CaptureErrors.status(for: error))
    }

    /// Only `.complete` frames carry new pixels (idle/blank frames do not).
    private static func isCompleteFrame(_ sampleBuffer: CMSampleBuffer) -> Bool {
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let first = attachments.first,
              let rawStatus = first[SCStreamFrameInfo.status] as? Int,
              let status = SCFrameStatus(rawValue: rawStatus) else { return false }
        return status == .complete
    }
}

// MARK: - Picker

/// Presents the shared `SCContentSharingPicker`, one request at a time, and
/// routes its results to the waiting `ScreenCaptureService`. The picker's
/// observer callbacks may come on any thread; they hop to the MainActor.
@MainActor
final class ScreenPickerCoordinator: NSObject, SCContentSharingPickerObserver {
    static let shared = ScreenPickerCoordinator()

    private var waiting: [ScreenCaptureService] = []
    private var presenting: ScreenCaptureService?
    private var live: [ScreenCaptureService] = []
    private var observing = false

    private override init() {
        super.init()
    }

    func pick(for service: ScreenCaptureService) {
        waiting.append(service)
        presentNextIfIdle()
    }

    /// Stop requested before or while picking.
    func cancel(_ service: ScreenCaptureService) {
        waiting.removeAll { $0 === service }
    }

    /// The service ended.
    func forget(_ service: ScreenCaptureService) {
        waiting.removeAll { $0 === service }
        live.removeAll { $0 === service }
        updateActive()
    }

    private func presentNextIfIdle() {
        guard presenting == nil else { return }
        while let next = waiting.first, next.isEnded { waiting.removeFirst() }
        guard !waiting.isEmpty else {
            updateActive()
            return
        }
        let service = waiting.removeFirst()
        presenting = service
        let picker = SCContentSharingPicker.shared
        if !observing {
            picker.add(self)
            observing = true
        }
        var configuration = SCContentSharingPickerConfiguration()
        configuration.allowedPickerModes = service.request.kind == .window
            ? [.singleWindow]
            : [.singleDisplay, .singleWindow, .singleApplication]
        configuration.allowsChangingSelectedContent = true
        picker.defaultConfiguration = configuration
        picker.isActive = true
        picker.present()
    }

    /// The picker stays active while a request is pending or a picked stream runs.
    private func updateActive() {
        guard observing else { return }
        SCContentSharingPicker.shared.isActive = presenting != nil || !live.isEmpty
    }

    private func finishPresenting() {
        presenting = nil
        presentNextIfIdle()
        updateActive()
    }

    private func didCancel(isNewStream: Bool) {
        guard isNewStream, let service = presenting else { return }
        service.pickerCancelled()
        finishPresenting()
    }

    private func didPick(filter: UncheckedSendableBox<SCContentFilter>, stream: SCStream?) {
        if let stream {
            live.first(where: { $0.owns(stream) })?.update(filter: filter)
            return
        }
        guard let service = presenting else { return }
        if !service.isEnded {
            live.append(service)
            service.begin(filter: filter)
        }
        finishPresenting()
    }

    private func didFail() {
        guard let service = presenting else { return }
        service.pickerFailed()
        finishPresenting()
    }

    // MARK: SCContentSharingPickerObserver

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        let isNewStream = stream == nil
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                ScreenPickerCoordinator.shared.didCancel(isNewStream: isNewStream)
            }
        }
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        let filterBox = UncheckedSendableBox(filter)
        let streamBox = UncheckedSendableBox(stream)
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                ScreenPickerCoordinator.shared.didPick(filter: filterBox, stream: streamBox.value)
            }
        }
    }

    nonisolated func contentSharingPickerStartDidFailWithError(_ error: any Error) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                ScreenPickerCoordinator.shared.didFail()
            }
        }
    }
}
