import Foundation
import AudioToolbox
import CoreAudio
import os

private let captureLog = Logger(subsystem: "com.swimble.Swimble", category: "audio")

enum VoiceCaptureError: LocalizedError {
    case failed(String, OSStatus)
    var errorDescription: String? {
        switch self {
        case .failed(let step, let status): return String(localized: "Echo-cancelled capture failed to \(step) (error \(status)).")
        }
    }
}

/// Voice processing always ducks other audio on the output device a little,
/// even at the minimum level, and with advanced ducking whenever it hears
/// speech (including the user's own while muted). When the user turned
/// ducking off, undo it the way Chrome and WebRTC do: `AudioDeviceDuck`
/// with a level of 1.0. The symbol is exported by CoreAudio but not in the
/// public headers, so it is looked up at runtime.
enum OtherAudioDucking {
    private typealias DuckFunction = @convention(c) (AudioObjectID, Float32, UnsafePointer<AudioTimeStamp>?, Float32) -> OSStatus
    private static let duck: DuckFunction? = {
        guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "AudioDeviceDuck") else { return nil }
        return unsafeBitCast(symbol, to: DuckFunction.self)
    }()

    /// Restore full volume of other audio on `device`, now and again once
    /// voice processing has settled (it applies ducking as its I/O starts).
    static func undo(device: AudioDeviceID) {
        guard device != 0, let duck else { return }
        _ = duck(device, 1.0, nil, 0.1)
        for delay in [0.5, 2.0] {
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + delay) {
                _ = duck(device, 1.0, nil, 0.1)
            }
        }
    }
}

/// Microphone capture through Apple's echo canceller (VoiceProcessingIO)
/// without routing playback through it.
///
/// AVAudioEngine's voice processing makes the whole output path mono and
/// voice-band. Here the unit is used for capture only: its output element is
/// pointed at the device that actually plays Swimble's audio and renders
/// silence. On macOS VPIO cancels what that device plays, including audio
/// from other streams, so the normal stereo engine output is still removed
/// from the mic. Mumble (`openAUVoip`) and Chrome
/// (`OpenVoiceProcessingAU`) use the same arrangement.
final class VoiceCaptureUnit: @unchecked Sendable {
    static let sampleRate: Double = 48_000
    static let maxFrames: UInt32 = 8192

    private let processor: MicProcessor
    private let samples: UnsafeMutablePointer<Float>
    private let bufferList: UnsafeMutablePointer<AudioBufferList>
    /// Set before the unit starts and cleared after it stopped, so the
    /// render thread never sees it change while running.
    private var unit: AudioUnit?
    private(set) var inputDevice: AudioDeviceID = 0
    private(set) var outputDevice: AudioDeviceID = 0

    init(processor: MicProcessor) {
        self.processor = processor
        samples = .allocate(capacity: Int(Self.maxFrames))
        samples.initialize(repeating: 0, count: Int(Self.maxFrames))
        bufferList = .allocate(capacity: 1)
        bufferList.initialize(to: AudioBufferList(
            mNumberBuffers: 1,
            mBuffers: AudioBuffer(mNumberChannels: 1, mDataByteSize: Self.maxFrames * 4, mData: UnsafeMutableRawPointer(samples))
        ))
    }

    deinit {
        stop()
        bufferList.deallocate()
        samples.deallocate()
    }

    var isRunning: Bool { unit != nil }

    func start(inputDevice: AudioDeviceID, outputDevice: AudioDeviceID, duckOthers: Bool) throws {
        stop()
        var description = AudioComponentDescription(
            componentType: kAudioUnitType_Output,
            componentSubType: kAudioUnitSubType_VoiceProcessingIO,
            componentManufacturer: kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0
        )
        guard let component = AudioComponentFindNext(nil, &description) else {
            throw VoiceCaptureError.failed("find the voice processing unit", -1)
        }
        var created: AudioUnit?
        try Self.check(AudioComponentInstanceNew(component, &created), "create the voice processing unit")
        guard let instance = created else { throw VoiceCaptureError.failed("create the voice processing unit", -1) }

        do {
            var on: UInt32 = 1
            try Self.set(instance, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, 1, &on, "enable the microphone")
            try Self.set(instance, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0, &on, "enable the echo reference")
            // Element 1 is the microphone; element 0 is the speaker whose
            // output is cancelled. Without it VPIO uses the default output.
            var mic = inputDevice
            try Self.set(instance, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 1, &mic, "select the microphone")
            var speaker = outputDevice
            try Self.set(instance, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, &speaker, "select the echo reference device")

            var format = AudioStreamBasicDescription(
                mSampleRate: Self.sampleRate,
                mFormatID: kAudioFormatLinearPCM,
                mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | kAudioFormatFlagIsNonInterleaved,
                mBytesPerPacket: 4,
                mFramesPerPacket: 1,
                mBytesPerFrame: 4,
                mChannelsPerFrame: 1,
                mBitsPerChannel: 32,
                mReserved: 0
            )
            try Self.set(instance, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 1, &format, "set the microphone format")
            try Self.set(instance, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &format, "set the playback format")
            var maxFrames = Self.maxFrames
            _ = try? Self.set(instance, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maxFrames, "set the slice size")

            var input = AURenderCallbackStruct(inputProc: voiceCaptureInputProc, inputProcRefCon: Unmanaged.passUnretained(self).toOpaque())
            try Self.set(instance, kAudioOutputUnitProperty_SetInputCallback, kAudioUnitScope_Global, 0, &input, "install the microphone callback")
            // VPIO's own playback path stays silent; Swimble plays through
            // its normal stereo output.
            var silence = AURenderCallbackStruct(inputProc: voiceCaptureSilenceProc, inputProcRefCon: nil)
            try Self.set(instance, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &silence, "install the playback callback")

            try Self.check(AudioUnitInitialize(instance), "initialize")
            unit = instance
            self.inputDevice = inputDevice
            self.outputDevice = outputDevice
            setDucking(duckOthers: duckOthers)
            let status = AudioOutputUnitStart(instance)
            guard status == noErr else {
                unit = nil
                AudioUnitUninitialize(instance)
                throw VoiceCaptureError.failed("start", status)
            }
            captureLog.notice("Echo-cancelled capture running: mic \(inputDevice), echo reference \(outputDevice)")
        } catch {
            AudioComponentInstanceDispose(instance)
            self.inputDevice = 0
            self.outputDevice = 0
            throw error
        }
    }

    func stop() {
        guard let unit else { return }
        AudioOutputUnitStop(unit)
        AudioUnitUninitialize(unit)
        AudioComponentInstanceDispose(unit)
        self.unit = nil
        inputDevice = 0
        outputDevice = 0
    }

    /// Other audio, Swimble's own stereo playback included, counts as
    /// "other audio" to VPIO. With ducking off, advanced (speech-driven)
    /// ducking is off too and the remaining minimum is undone afterwards
    /// (see `OtherAudioDucking`).
    func setDucking(duckOthers: Bool) {
        guard let unit else { return }
        var config = AUVoiceIOOtherAudioDuckingConfiguration(
            mEnableAdvancedDucking: DarwinBoolean(duckOthers),
            mDuckingLevel: duckOthers ? .default : .min
        )
        let status = AudioUnitSetProperty(
            unit, kAUVoiceIOProperty_OtherAudioDuckingConfiguration, kAudioUnitScope_Global, 0,
            &config, UInt32(MemoryLayout<AUVoiceIOOtherAudioDuckingConfiguration>.size)
        )
        if status != noErr { captureLog.error("Could not set VPIO ducking (error \(status))") }
    }

    /// Called on the CoreAudio I/O thread: pull the processed mic audio.
    fileprivate func render(flags: UnsafeMutablePointer<AudioUnitRenderActionFlags>, timeStamp: UnsafePointer<AudioTimeStamp>, frames: UInt32) -> OSStatus {
        guard let unit, frames > 0, frames <= Self.maxFrames else { return noErr }
        bufferList.pointee.mNumberBuffers = 1
        bufferList.pointee.mBuffers.mNumberChannels = 1
        bufferList.pointee.mBuffers.mDataByteSize = frames * 4
        bufferList.pointee.mBuffers.mData = UnsafeMutableRawPointer(samples)
        let status = AudioUnitRender(unit, flags, timeStamp, 1, frames, bufferList)
        guard status == noErr else { return status }
        processor.process(samples: samples, frames: Int(frames), rate: UInt32(Self.sampleRate))
        return noErr
    }

    private static func check(_ status: OSStatus, _ step: String) throws {
        guard status == noErr else { throw VoiceCaptureError.failed(step, status) }
    }

    private static func set<T>(_ unit: AudioUnit, _ property: AudioUnitPropertyID, _ scope: AudioUnitScope, _ element: AudioUnitElement, _ value: inout T, _ step: String) throws {
        let status = withUnsafePointer(to: &value) {
            AudioUnitSetProperty(unit, property, scope, element, $0, UInt32(MemoryLayout<T>.size))
        }
        try check(status, step)
    }
}

private func voiceCaptureInputProc(
    _ refCon: UnsafeMutableRawPointer,
    _ flags: UnsafeMutablePointer<AudioUnitRenderActionFlags>,
    _ timeStamp: UnsafePointer<AudioTimeStamp>,
    _ bus: UInt32,
    _ frames: UInt32,
    _ data: UnsafeMutablePointer<AudioBufferList>?
) -> OSStatus {
    Unmanaged<VoiceCaptureUnit>.fromOpaque(refCon).takeUnretainedValue().render(flags: flags, timeStamp: timeStamp, frames: frames)
}

private func voiceCaptureSilenceProc(
    _ refCon: UnsafeMutableRawPointer,
    _ flags: UnsafeMutablePointer<AudioUnitRenderActionFlags>,
    _ timeStamp: UnsafePointer<AudioTimeStamp>,
    _ bus: UInt32,
    _ frames: UInt32,
    _ data: UnsafeMutablePointer<AudioBufferList>?
) -> OSStatus {
    flags.pointee.insert(.unitRenderAction_OutputIsSilence)
    if let data {
        for buffer in UnsafeMutableAudioBufferListPointer(data) {
            if let bytes = buffer.mData { memset(bytes, 0, Int(buffer.mDataByteSize)) }
        }
    }
    return noErr
}
