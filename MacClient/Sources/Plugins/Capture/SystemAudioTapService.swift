import Foundation
import ScreenCaptureKit
import CoreMedia
import CoreAudio

/// `system_audio` capture: an SCStream over the main display that only
/// delivers audio, with Swimble's own output excluded
/// (`excludesCurrentProcessAudio`), so voice chat never loops back into what a
/// plugin shares. Needs the Screen Recording permission, which macOS asks for
/// on first use.
final class SystemAudioTapService: NSObject, PluginCaptureService, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    let streamID: UInt64
    private let request: CaptureRequest
    private let lifecycle: CaptureLifecycle

    private let controlQueue = DispatchQueue(label: "com.swimble.plugin-capture.system-audio.control")
    private let audioQueue = DispatchQueue(label: "com.swimble.plugin-capture.system-audio", qos: .userInteractive)
    private let discardQueue = DispatchQueue(label: "com.swimble.plugin-capture.system-audio.video", qos: .utility)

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

    func start() {
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { @Sendable [self] content, error in
            let box = UncheckedSendableBox((content, error))
            self.controlQueue.async { self.begin(content: box.value.0, error: box.value.1) }
        }
    }

    private func begin(content: SCShareableContent?, error: Error?) {
        if let error {
            lifecycle.ended(CaptureErrors.status(for: error))
            return
        }
        guard let display = content?.displays.first else {
            lifecycle.ended(SwimbleStatus.notFound)
            return
        }
        let filter = SCContentFilter(display: display, excludingApplications: [], exceptingWindows: [])
        let configuration = SCStreamConfiguration()
        // Video is required by SCStream; keep it tiny and slow and discard it.
        configuration.width = 2
        configuration.height = 2
        configuration.minimumFrameInterval = CMTime(value: 1, timescale: 1)
        configuration.queueDepth = 3
        configuration.showsCursor = false
        configuration.capturesAudio = true
        configuration.excludesCurrentProcessAudio = true
        configuration.sampleRate = 48_000
        configuration.channelCount = 2

        let stream = SCStream(filter: filter, configuration: configuration, delegate: self)
        do {
            try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: discardQueue)
        } catch {
            lifecycle.ended(SwimbleStatus.internal)
            return
        }
        lock.lock()
        if stopRequested {
            lock.unlock()
            lifecycle.ended(SwimbleStatus.ok)
            return
        }
        scStream = stream
        lock.unlock()

        let streamBox = UncheckedSendableBox(stream)
        stream.startCapture { @Sendable [self] error in
            if let error {
                self.clearStream()
                self.lifecycle.ended(CaptureErrors.status(for: error))
                return
            }
            self.lifecycle.started(.makeStarted(kind: .systemAudio, label: String(localized: "System Audio"), width: 0, height: 0, rate: 48_000))
            // A stop that raced the start.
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
            // Not started yet: `begin` sees `stopRequested`; if it never runs
            // (error path) the end is reported there.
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

    // MARK: SCStreamOutput / SCStreamDelegate

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .audio, !lifecycle.isEnded else { return }
        if interleaver.deliver(sampleBuffer, stream: streamID) == SwimbleStatus.notFound {
            // The host ended the stream (plugin disabled): stop.
            stop()
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        clearStream()
        lifecycle.ended(CaptureErrors.status(for: error))
    }
}

// MARK: - Shared capture helpers

enum CaptureErrors {
    /// Map a ScreenCaptureKit / AVFoundation error to a `swimble_status_t`.
    static func status(for error: any Error) -> Int32 {
        let nsError = error as NSError
        if nsError.domain == SCStreamErrorDomain {
            switch nsError.code {
            case SCStreamError.Code.userStopped.rawValue:
                return SwimbleStatus.ok
            case SCStreamError.Code.userDeclined.rawValue:
                return SwimbleStatus.denied
            default:
                return SwimbleStatus.internal
            }
        }
        return SwimbleStatus.internal
    }
}

/// Converts capture audio (32-bit float, planar or interleaved) to the
/// interleaved PCM `swimble_capture_deliver_audio` takes. Not thread-safe:
/// use one per audio queue.
final class CaptureAudioInterleaver {
    private var scratch: [Float] = []

    /// Deliver one audio sample buffer. Returns the host status, or nil when
    /// the buffer was not usable float PCM.
    func deliver(_ sampleBuffer: CMSampleBuffer, stream: UInt64) -> Int32? {
        guard CMSampleBufferIsValid(sampleBuffer), CMSampleBufferDataIsReady(sampleBuffer),
              let format = CMSampleBufferGetFormatDescription(sampleBuffer),
              let description = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee else { return nil }
        guard description.mFormatID == kAudioFormatLinearPCM,
              description.mFormatFlags & kAudioFormatFlagIsFloat != 0,
              description.mBitsPerChannel == 32,
              description.mChannelsPerFrame > 0,
              description.mSampleRate > 0 else { return nil }
        let frames = CMSampleBufferGetNumSamples(sampleBuffer)
        guard frames > 0 else { return nil }
        let channels = Int(description.mChannelsPerFrame)
        let rate = UInt32(description.mSampleRate)
        let planar = description.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        let pts = CaptureClock.microseconds(CMSampleBufferGetPresentationTimeStamp(sampleBuffer))
        let needed = frames * channels * MemoryLayout<Float>.size

        return try? sampleBuffer.withAudioBufferList { buffers, _ -> Int32? in
            if !planar || channels == 1 {
                guard buffers.count >= 1, let data = buffers[0].mData, Int(buffers[0].mDataByteSize) >= needed else { return nil }
                return swimble_capture_deliver_audio(stream, data.assumingMemoryBound(to: Float.self), frames,
                                                     UInt32(channels), rate, pts)
            }
            guard buffers.count == channels else { return nil }
            let count = frames * channels
            if scratch.count != count { scratch = [Float](repeating: 0, count: count) }
            for channel in 0..<channels {
                guard let data = buffers[channel].mData,
                      Int(buffers[channel].mDataByteSize) >= frames * MemoryLayout<Float>.size else { return nil }
                let samples = data.assumingMemoryBound(to: Float.self)
                scratch.withUnsafeMutableBufferPointer { out in
                    for frame in 0..<frames {
                        out[frame * channels + channel] = samples[frame]
                    }
                }
            }
            return scratch.withUnsafeBufferPointer { pcm in
                swimble_capture_deliver_audio(stream, pcm.baseAddress, frames, UInt32(channels), rate, pts)
            }
        }
    }
}
