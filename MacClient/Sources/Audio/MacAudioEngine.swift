import Foundation
import AVFoundation
import AppKit
import Observation
import AudioToolbox
import CoreAudio
import Synchronization
import os

private let audioLog = Logger(subsystem: "com.swimble.Swimble", category: "audio")

/// One way of building the audio graph. `start()` tries these in order and
/// falls back to the next when a mode fails to start or produces no audio.
private struct AudioGraphMode: Equatable, CustomStringConvertible {
    var voiceProcessing: Bool
    var input: Bool
    var routeDevices: Bool
    /// Read the mic with an AVAudioSinkNode (every I/O cycle, a few ms)
    /// instead of a tap (macOS delivers taps in >= 100 ms buffers).
    var sinkCapture: Bool = false
    /// Echo cancellation without VPIO playback: a separate VoiceProcessingIO
    /// unit captures the mic while the engine plays stereo with no voice
    /// processing (the pattern Mumble and Chrome use).
    var splitCapture: Bool = false
    var description: String {
        let capture = !input ? "none" : splitCapture ? "vpio-unit" : sinkCapture ? "sink" : "tap"
        return "vpio=\(voiceProcessing) input=\(input) route=\(routeDevices) capture=\(capture)"
    }
}

/// Microphone processing shared by the sink-node and tap paths. Runs on the
/// CoreAudio I/O thread: no allocation, locks, or actor/ObjC access. Only
/// one capture callback is active at a time.
final class MicProcessor: @unchecked Sendable {
    /// Largest chunk handed to Rust in one call (its block holds 8192).
    static let chunkFrames = 4096
    private let endpoint: NativeAudioEndpoint
    private let transmitState: AudioTransmitState
    private let captureConfig: AudioCaptureConfig
    private let flow: AudioFlowCounters
    /// Scratch for de-interleaving channel 0 of interleaved input.
    private let scratch: UnsafeMutablePointer<Float>

    init(endpoint: NativeAudioEndpoint, transmitState: AudioTransmitState, captureConfig: AudioCaptureConfig, flow: AudioFlowCounters) {
        self.endpoint = endpoint
        self.transmitState = transmitState
        self.captureConfig = captureConfig
        self.flow = flow
        scratch = .allocate(capacity: Self.chunkFrames)
        scratch.initialize(repeating: 0, count: Self.chunkFrames)
    }
    deinit { scratch.deallocate() }

    /// Channel 0 of a CoreAudio buffer list (deinterleaved or interleaved).
    func process(list: UnsafePointer<AudioBufferList>, frames: Int, rate: UInt32) {
        let buffers = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: list))
        guard frames > 0, let first = buffers.first, let data = first.mData else { return }
        let samples = data.assumingMemoryBound(to: Float.self)
        let stride = Int(max(1, first.mNumberChannels))
        guard Int(first.mDataByteSize) >= frames * stride * MemoryLayout<Float>.size else { return }
        if stride == 1 {
            process(samples: samples, frames: frames, rate: rate)
            return
        }
        var offset = 0
        while offset < frames {
            let chunk = min(Self.chunkFrames, frames - offset)
            for i in 0..<chunk { scratch[i] = samples[(offset + i) * stride] }
            process(samples: scratch, frames: chunk, rate: rate)
            offset += chunk
        }
    }

    func process(samples: UnsafePointer<Float>, frames: Int, rate: UInt32) {
        guard frames > 0, rate > 0 else { return }
        flow.captured.add(1, ordering: .relaxed)
        let amp = captureConfig.amplification
        var sumSquares: Float = 0.0
        for i in 0..<frames { let sample = samples[i] * amp; sumSquares += sample * sample }
        let rms = sqrt(sumSquares / Float(frames))
        let db = 20.0 * log10(max(rms, 1e-5))
        let result = transmitState.processAudio(db: db, now: CACurrentMediaTime())
        let target: Int32 = result.shouldTransmit ? Int32(result.target ?? 0) : -1
        // Taps deliver ~100 ms (9600 frames at 96 kHz); the Rust capture
        // block holds 8192. Hand large buffers over in chunks.
        var offset = 0
        while offset < frames {
            let chunk = min(Self.chunkFrames, frames - offset)
            swimble_audio_capture(endpoint.handle, samples + offset, UInt32(chunk), rate, amp, target)
            offset += chunk
        }
    }
}

/// Something that keeps the user from hearing or being heard.
public struct AudioProblem: Equatable, Sendable {
    public var text: String
    /// Fixed in System Settings, not by trying again.
    public var isMicrophoneAccess: Bool
}

enum AudioEngineError: LocalizedError {
    case invalidInputFormat(String)
    case invalidOutputFormat(String)
    var errorDescription: String? {
        switch self {
        case .invalidInputFormat(let f): return String(localized: "The microphone reported an unusable audio format (\(f)).")
        case .invalidOutputFormat(let f): return String(localized: "The output device reported an unusable audio format (\(f)).")
        }
    }
}

/// Counters bumped from the CoreAudio threads so the watchdog can tell
/// whether the graph is actually moving audio.
final class AudioFlowCounters: Sendable {
    let captured = Atomic<UInt64>(0)
    let rendered = Atomic<UInt64>(0)
    func reset() { captured.store(0, ordering: .relaxed); rendered.store(0, ordering: .relaxed) }
}

@Observable
@MainActor
public final class MacAudioEngine: @unchecked Sendable {
    @ObservationIgnored private var engine = AVAudioEngine()
    @ObservationIgnored private var configObserver: NSObjectProtocol?
    @ObservationIgnored private let flow = AudioFlowCounters()
    @ObservationIgnored private var currentMode: AudioGraphMode?
    @ObservationIgnored private var fallbackModes: [AudioGraphMode] = []
    @ObservationIgnored private var requestingMicAccess = false
    @ObservationIgnored private var watchdogGeneration = 0
    @ObservationIgnored private var reportedMessages: Set<String> = []
    /// VoiceProcessingIO failed once; don't retry it until the echo
    /// cancellation setting changes.
    @ObservationIgnored private var voiceProcessingFailed = false
    /// The sink node delivered no microphone audio once; use the tap for the
    /// rest of the session.
    @ObservationIgnored private var sinkCaptureFailed = false
    @ObservationIgnored private var sinkNode: AVAudioSinkNode?
    @ObservationIgnored private var micProcessor: MicProcessor!
    /// Mic capture through Apple's echo canceller, separate from playback.
    @ObservationIgnored private var captureUnit: VoiceCaptureUnit!
    /// The separate echo-cancelling capture unit failed once; use the
    /// in-engine VPIO modes until the settings or devices change.
    @ObservationIgnored private var splitCaptureFailed = false
    @ObservationIgnored private var deviceListener: AudioObjectPropertyListenerBlock?
    /// When the split capture unit last started (to spot a restart loop).
    @ObservationIgnored private var splitStartedAt: CFTimeInterval = 0
    /// Devices as seen once split capture settled. The VPIO unit adds and
    /// removes its own hidden aggregate devices and can change what macOS
    /// reports as the default mic while it runs, so changes are measured
    /// against this snapshot, not against the devices it was started with.
    @ObservationIgnored private var splitBaseline: (input: AudioDeviceID?, output: AudioDeviceID)?
    @ObservationIgnored private var splitGeneration = 0
    @ObservationIgnored private var listenerRestarts: [CFTimeInterval] = []
    /// A short explanation when audio runs in a reduced mode (shown in Settings).
    public var statusNote: String?
    /// Posts user-visible audio problems (wired to the chat log by MumbleStore).
    @ObservationIgnored public var onStatusMessage: ((String) -> Void)?
    private var sourceNode: AVAudioSourceNode?
    /// Plays the test sound; nil when none is playing.
    private var testPlayer: AVAudioPlayerNode?
    public var isPlayingTestSound: Bool { testPlayer != nil }
    private let client: MumbleClient
    private let endpoint: NativeAudioEndpoint
    private var meterTimer: Timer?
    private var previewUsers = 0
    private var shouldRun = false
    private var restarting = false
    private var lifecycleObservers: [(NotificationCenter, NSObjectProtocol)] = []
    private var selectedInputUID = ""
    private var selectedOutputUID = ""
    private var routedInput = false
    private var routedOutput = false
    /// What keeps the user from hearing or being heard, until audio works again.
    public private(set) var problem: AudioProblem?
    @ObservationIgnored private var recoveryAttempts = 0
    /// Whether any input device is connected. A Mac mini has none of its own.
    @ObservationIgnored var hasMicrophone: @MainActor () -> Bool = {
        CoreAudioDeviceManager.shared.refreshDevices()
        return !CoreAudioDeviceManager.shared.inputDevices.isEmpty
    }
    /// Audio plays without a microphone because none is connected; the first one to appear is used.
    @ObservationIgnored private var awaitsMicrophone = false
    public var isPreviewing: Bool { previewUsers > 0 }
    public func beginPreview() { previewUsers += 1; try? start() }
    public func endPreview() { previewUsers = max(0, previewUsers - 1); if previewUsers == 0 && client.getMySession() == nil { stop() } }
    public func selectDevices(input: String, output: String) {
        guard selectedInputUID != input || selectedOutputUID != output else { return }
        selectedInputUID = input; selectedOutputUID = output
        sinkCaptureFailed = false
        splitCaptureFailed = false
        if isRunning { restartForHardwareChange() }
    }
    /// `resetFailures`: the hardware changed, so give the separate
    /// echo-cancelling capture another try.
    public func restartForHardwareChange(resetFailures: Bool = true) {
        guard shouldRun, !restarting else { return }
        if resetFailures { splitCaptureFailed = false }
        restarting = true; stopGraph()
        try? start()
        restarting = false
    }
    /// Starts from scratch, giving every mode that failed before another chance.
    public func retry() {
        voiceProcessingFailed = false
        sinkCaptureFailed = false
        splitCaptureFailed = false
        recoveryAttempts = 0
        reportedMessages.removeAll()
        if shouldRun { restartForHardwareChange() } else { try? start() }
    }
    /// No mode worked: try again when a device appears, and a few times by itself.
    private func recoverLater() {
        startDeviceListener()
        guard recoveryAttempts < 5 else { return }
        recoveryAttempts += 1
        let delay = Duration.seconds(2 * recoveryAttempts)
        Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard let self, self.shouldRun, !self.isRunning else { return }
            self.restartForHardwareChange()
        }
    }


    public var isRunning: Bool = false
    var playbackChannelCount: AVAudioChannelCount { engine.mainMixerNode.outputFormat(forBus: 0).channelCount }
    /// Live mic level, sampled at 15 Hz only while some view meters it
    /// (`beginLevelMetering()`); written only when it moves to another
    /// 0.5 dB step, so idle observers are not invalidated by noise.
    public var inputLevelDb: Float = -100.0
    /// Pushed by Rust on every capture-gate edge (`onLocalTransmissionChanged`).
    public var isTransmitting: Bool = false
    public var onTransmissionChanged: (@Sendable (Bool) -> Void)?
    @ObservationIgnored private var transmissionEdges: TransmissionEdgeGate?
    @ObservationIgnored private var levelMeteringDemand = 0
    @ObservationIgnored private var levelStep: Float = .nan

    public func bindTransmissionEdges(_ edges: TransmissionEdgeGate) {
        transmissionEdges = edges
        edges.setHandler { [weak self] transmitting in self?.applyLocalTransmission(transmitting) }
    }

    /// Edges posted before the last `stopGraph` never get here (gate generation);
    /// a late `true` from blocks the worker drained during a stop is ignored
    /// while stopped, and the worker's closing `false` always follows it.
    private func applyLocalTransmission(_ transmitting: Bool) {
        guard isRunning || !transmitting, isTransmitting != transmitting else { return }
        isTransmitting = transmitting
        onTransmissionChanged?(transmitting)
    }

    /// Views showing `inputLevelDb` (or the spectrum) hold a metering demand
    /// while visible; the meter timer runs only while demanded and running.
    public func beginLevelMetering() { levelMeteringDemand += 1; updateMeterTimer() }
    public func endLevelMetering() { levelMeteringDemand = max(0, levelMeteringDemand - 1); updateMeterTimer() }

    private func updateMeterTimer() {
        let wanted = isRunning && levelMeteringDemand > 0
        guard wanted != (meterTimer != nil) else { return }
        guard wanted else { meterTimer?.invalidate(); meterTimer = nil; return }
        let timer = Timer.scheduledTimer(withTimeInterval: 1.0 / 15.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.meterTick() }
        }
        timer.tolerance = 0.01
        meterTimer = timer
        meterTick()
    }

    private func meterTick() {
        let metrics = client.audioMetrics()
        let step = (metrics.micDb * 2).rounded() / 2
        if step != levelStep {
            levelStep = step
            inputLevelDb = metrics.micDb
        }
        spectrum.processMic(samples: metrics.micSamples, db: metrics.micDb)
        spectrum.processSpeaker(samples: metrics.speakerSamples)
    }

    // Configuration
    private let transmitState: AudioTransmitState

    public var isMuted: Bool = false {
        didSet {
            transmitState.setMuted(isMuted)
        }
    }

    public var vadThresholdDb: Float = -45.0 {
        didSet {
            transmitState.setVadThresholdDb(vadThresholdDb)
        }
    }
    public var isPushToTalk: Bool {
        get { transmitState.isPushToTalkMode }
        set { transmitState.setPushToTalk(newValue) }
    }
    public var isPushToTalkActive: Bool = false {
        didSet {
            transmitState.setPushToTalkActive(isPushToTalkActive)
        }
    }
    /// Mumble plugin API `requestMicrophoneActivationOverwrite`: while set,
    /// the microphone transmits as in continuous mode (mutes still apply).
    /// One global flag owned by the plugin host mirror.
    public var pluginMicActivationOverride: Bool = false {
        didSet {
            transmitState.setActivationOverride(pluginMicActivationOverride)
        }
    }
    public var activeVoiceTargetId: UInt8? = nil {
        didSet {
            transmitState.setActiveVoiceTargetId(activeVoiceTargetId)
        }
    }

    // Audio Settings Integration
    private let playbackConfig = AudioPlaybackConfig()

    public var outputVolume: Float {
        get { playbackConfig.outputVolume }
        set { playbackConfig.outputVolume = newValue }
    }

    private let captureConfig = AudioCaptureConfig()

    public var micAmplification: Float {
        get { captureConfig.amplification }
        set { captureConfig.amplification = newValue }
    }

    public var pttAudioCueEnabled: Bool = false
    public var pttOnCuePath: String = ""
    public var pttOffCuePath: String = ""

    public func configureFromSettings(state: SettingsState) {
        transmitState.configureTransmission(
            mode: state.transmitMode,
            silenceDb: Float(state.silenceBelowDb),
            speechDb: Float(state.speechAboveDb),
            voiceHold: state.voiceHold,
            pttHold: state.pttHoldTime
        )
        self.micAmplification = Float(max(0.1, state.maxAmplification))
        self.outputVolume = Float(max(0.0, state.outputVolumePercent / 100.0))
        self.pttAudioCueEnabled = state.pttAudioCue
        self.pttOnCuePath = state.pttOnCuePath
        self.pttOffCuePath = state.pttOffCuePath
        self.isVoiceProcessingEnabled = state.echoCancellation || state.audioDuckingEnabled
        self.isAudioDuckingEnabled = state.audioDuckingEnabled
        self.isAirPodsAudioLockEnabled = state.airPodsAudioLockEnabled
        client.setLoopbackMode(mode: state.loopbackMode == .server ? 2 : state.loopbackMode == .local ? 1 : 0)
    }
    public var isAirPodsAudioLockEnabled: Bool = true {
        didSet {
            if oldValue != isAirPodsAudioLockEnabled && isRunning { restartForHardwareChange() }
            AppDefaults.standard.set(isAirPodsAudioLockEnabled, forKey: "Swimble_AirPodsAudioLock")
        }
    }

    /// Controls whether macOS VoiceProcessingIO ducks (quiets) background applications like Spotify, games, or YouTube.
    /// Disabled selects Apple's minimum attenuation; enabled follows speech activity.
    public var isAudioDuckingEnabled: Bool = false {
        didSet {
            AppDefaults.standard.set(isAudioDuckingEnabled, forKey: "Swimble_AudioDucking")
            applyAudioDuckingConfig()
        }
    }

    /// Controls hardware voice processing (Acoustic Echo Cancellation, AGC, and Voice Isolation).
    public var isVoiceProcessingEnabled: Bool = true {
        didSet {
            guard oldValue != isVoiceProcessingEnabled else { return }
            AppDefaults.standard.set(isVoiceProcessingEnabled, forKey: "Swimble_VoiceProcessing")
            applyVoiceProcessingConfig()
        }
    }

    // Loopback Audio Test
    public let spectrum = AudioSpectrumAnalyzer()
    public init(client: MumbleClient) {
        self.client = client
        self.endpoint = NativeAudioEndpoint(client: client)
        self.transmitState = AudioTransmitState()
        if AppDefaults.standard.object(forKey: "Swimble_AirPodsAudioLock") != nil {
            self.isAirPodsAudioLockEnabled = AppDefaults.standard.bool(forKey: "Swimble_AirPodsAudioLock")
        } else if AppDefaults.standard.object(forKey: "MumbleGlass_AirPodsAudioLock") != nil {
            self.isAirPodsAudioLockEnabled = AppDefaults.standard.bool(forKey: "MumbleGlass_AirPodsAudioLock")
        } else {
            self.isAirPodsAudioLockEnabled = true
        }

        if AppDefaults.standard.object(forKey: "Swimble_AudioDucking") != nil {
            self.isAudioDuckingEnabled = AppDefaults.standard.bool(forKey: "Swimble_AudioDucking")
        } else {
            self.isAudioDuckingEnabled = false
        }

        if AppDefaults.standard.object(forKey: "Swimble_VoiceProcessing") != nil {
            self.isVoiceProcessingEnabled = AppDefaults.standard.bool(forKey: "Swimble_VoiceProcessing")
        } else {
            self.isVoiceProcessingEnabled = true
        }

        micProcessor = MicProcessor(endpoint: endpoint, transmitState: transmitState, captureConfig: captureConfig, flow: flow)
        captureUnit = VoiceCaptureUnit(processor: micProcessor)
        configureFromSettings(state: SettingsState.shared)
        let micOverride = PluginCenter.shared.micActivationOverride
        self.pluginMicActivationOverride = micOverride
        transmitState.setActivationOverride(micOverride)
        observeConfigurationChanges()
        observeLifecycle(NSWorkspace.willSleepNotification, center: NSWorkspace.shared.notificationCenter) { [weak self] in self?.stopGraph() }
        observeLifecycle(NSWorkspace.didWakeNotification, center: NSWorkspace.shared.notificationCenter) { [weak self] in self?.restartForHardwareChange() }
    }
    private func observeLifecycle(_ name: Notification.Name, center: NotificationCenter, object: AnyObject? = nil, action: @escaping @MainActor @Sendable () -> Void) {
        let token = center.addObserver(forName: name, object: object, queue: .main) { _ in Task { @MainActor in action() } }
        lifecycleObservers.append((center,token))
    }
    private func observeConfigurationChanges() {
        if let configObserver { NotificationCenter.default.removeObserver(configObserver) }
        configObserver = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self, self.isRunning, !self.engine.isRunning else { return }
                // Opening the capture unit can itself reconfigure the output
                // device and stop the engine; restarting would repeat that
                // forever, so use the in-engine VPIO modes instead.
                if self.currentMode?.splitCapture == true && CACurrentMediaTime() - self.splitStartedAt < 2 {
                    self.splitCaptureFailed = true
                    audioLog.notice("Engine reconfigured right after echo-cancelled capture started; using in-engine voice processing")
                    self.restartForHardwareChange(resetFailures: false)
                    return
                }
                audioLog.notice("Engine stopped after a configuration change; restarting")
                self.restartForHardwareChange()
            }
        }
    }

    /// Replaces the AVAudioEngine. Once VoiceProcessingIO or a device change
    /// failed on an engine, its I/O units can stay broken, so every fallback
    /// attempt starts from a fresh engine.
    private func rebuildEngine() {
        captureUnit.stop()
        stopDeviceListener()
        engine.stop()
        testPlayer?.stop()
        testPlayer = nil
        sourceNode = nil
        sinkNode = nil
        engine = AVAudioEngine()
        routedInput = false; routedOutput = false
        awaitsMicrophone = false
        observeConfigurationChanges()
    }

    isolated deinit {
        meterTimer?.invalidate(); captureUnit?.stop(); stopDeviceListener(); engine.stop()
        for (center,token) in lifecycleObservers { center.removeObserver(token) }
        if let configObserver { NotificationCenter.default.removeObserver(configObserver) }
    }

    public func applyAudioDuckingConfig() {
        guard isRunning, let mode = currentMode, mode.voiceProcessing else { return }
        if mode.splitCapture {
            captureUnit.setDucking(duckOthers: isAudioDuckingEnabled)
        } else {
            updateDuckingConfig(on: engine.inputNode)
        }
        undoDuckingIfDisabled()
    }

    /// With ducking turned off, restore other apps' volume that voice
    /// processing lowered anyway (its minimum is not zero).
    private func undoDuckingIfDisabled() {
        guard !isAudioDuckingEnabled, let mode = currentMode, mode.voiceProcessing else { return }
        let device = mode.splitCapture ? captureUnit.outputDevice : engine.outputNode.auAudioUnit.deviceID
        OtherAudioDucking.undo(device: device)
    }

    private func updateDuckingConfig(on node: AVAudioInputNode) {
        if #available(macOS 14.0, *) {
            var duckConfig = node.voiceProcessingOtherAudioDuckingConfiguration
            duckConfig.enableAdvancedDucking = ObjCBool(isAudioDuckingEnabled)
            duckConfig.duckingLevel = isAudioDuckingEnabled ? .default : .min
            node.voiceProcessingOtherAudioDuckingConfiguration = duckConfig
        }
    }

    public func applyVoiceProcessingConfig() {
        // The echo cancellation setting changed: allow VPIO again.
        voiceProcessingFailed = false
        sinkCaptureFailed = false
        splitCaptureFailed = false
        guard isRunning else { return }
        // VoiceProcessingIO changes require rebuilding a stopped graph.
        stop()
        do {
            try start()
        } catch {
            audioLog.error("Audio restart failed: \(error.localizedDescription, privacy: .public)")
        }
    }

    public func start() throws {
        guard !isRunning else { return }
        shouldRun = true

        let micStatus = AVCaptureDevice.authorizationStatus(for: .audio)
        if micStatus == .notDetermined && !requestingMicAccess && !AppDefaults.isTesting {
            // Ask first; play back meanwhile, then restart with the mic.
            requestingMicAccess = true
            AVCaptureDevice.requestAccess(for: .audio) { [weak self] granted in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.requestingMicAccess = false
                    audioLog.notice("Microphone access \(granted ? "granted" : "denied", privacy: .public)")
                    guard self.shouldRun else { return }
                    self.stopGraph()
                    self.shouldRun = true
                    try? self.start()
                }
            }
        }
        let micAllowed = micStatus == .authorized
        let micConnected = hasMicrophone()
        let wouldRoute = !selectedInputUID.isEmpty || !selectedOutputUID.isEmpty
            || (isAirPodsAudioLockEnabled && AirPodsAudioLock.shared.isBluetooth(deviceID: CoreAudioDeviceManager.shared.selectedOutputDeviceID))
        var modes: [AudioGraphMode] = []
        if micAllowed && micConnected {
            if isVoiceProcessingEnabled && !voiceProcessingFailed {
                // Preferred: echo-cancelled mic on its own unit, stereo
                // playback untouched. In-engine VPIO (mono playback) next.
                if !splitCaptureFailed {
                    modes.append(AudioGraphMode(voiceProcessing: true, input: true, routeDevices: true, splitCapture: true))
                }
                modes.append(AudioGraphMode(voiceProcessing: true, input: true, routeDevices: true))
            }
            modes.append(AudioGraphMode(voiceProcessing: false, input: true, routeDevices: true))
            if wouldRoute {
                modes.append(AudioGraphMode(voiceProcessing: false, input: true, routeDevices: false))
            }
        } else if !micConnected {
            audioLog.notice("No input device is connected")
        } else if micStatus != .notDetermined {
            audioLog.error("Microphone access is \(micStatus == .denied ? "denied" : "restricted", privacy: .public)")
        }
        // Each mic mode first with the low-latency sink node, then with a tap.
        modes = modes.flatMap { mode -> [AudioGraphMode] in
            if mode.splitCapture { return [mode] }
            var sink = mode; sink.sinkCapture = true
            return sinkCaptureFailed ? [mode] : [sink, mode]
        }
        // Last resort: playback only, so the user can at least hear others.
        if wouldRoute { modes.append(AudioGraphMode(voiceProcessing: false, input: false, routeDevices: true)) }
        modes.append(AudioGraphMode(voiceProcessing: false, input: false, routeDevices: false))
        try startFirstWorking(modes, micStatus: micStatus, wouldRoute: wouldRoute)
    }

    /// Tries each mode on a fresh engine until one starts.
    private func startFirstWorking(_ modes: [AudioGraphMode], micStatus: AVAuthorizationStatus, wouldRoute: Bool) throws {
        problem = nil
        statusNote = nil
        var lastFailure: Error?
        for (index, mode) in modes.enumerated() {
            if mode.voiceProcessing && voiceProcessingFailed { continue }
            if mode.splitCapture && splitCaptureFailed { continue }
            // Always start from a fresh engine: an engine whose I/O unit had
            // voice processing or a failed device change can stay broken.
            rebuildEngine()
            do {
                try startGraph(mode)
                currentMode = mode
                undoDuckingIfDisabled()
                fallbackModes = Array(modes.dropFirst(index + 1))
                recoveryAttempts = 0
                describeRunningMode(mode, micStatus: micStatus, wouldRoute: wouldRoute)
                scheduleWatchdog(micStatus: micStatus, wouldRoute: wouldRoute)
                return
            } catch {
                // A sink-mode failure may be the sink's fault; the tap
                // variant of the same mode decides about voice processing.
                if mode.splitCapture {
                    // Only the capture unit's own failure rules split mode
                    // out; an engine or missing-mic error is not its fault.
                    if error is VoiceCaptureError { splitCaptureFailed = true }
                } else if mode.voiceProcessing && !mode.sinkCapture {
                    voiceProcessingFailed = true
                }
                lastFailure = error
                audioLog.error("Audio start failed (\(mode.description, privacy: .public)): \(String(describing: error), privacy: .public)")
            }
        }
        let error = lastFailure ?? AudioEngineError.invalidOutputFormat("no modes")
        report(AudioProblem(text: String(localized: "Audio couldn't start: \(error.localizedDescription)"), isMicrophoneAccess: false))
        recoverLater()
        throw error
    }

    private func describeRunningMode(_ mode: AudioGraphMode, micStatus: AVAuthorizationStatus, wouldRoute: Bool) {
        let inputDevice = mode.splitCapture ? captureUnit.inputDevice : (engine.inputNodeIfUsed(mode.input)?.auAudioUnit.deviceID ?? 0)
        audioLog.notice("Audio running: \(mode.description, privacy: .public) input=\(inputDevice) output=\(self.engine.outputNode.auAudioUnit.deviceID) playbackFormat=\(self.engine.outputNode.inputFormat(forBus: 0).description, privacy: .public)")
        if !mode.input {
            if !hasMicrophone() {
                report(AudioProblem(text: String(localized: "No microphone detected. You can hear others, but they can't hear you."), isMicrophoneAccess: false))
                awaitsMicrophone = true
                startDeviceListener()
            } else if micStatus == .notDetermined {
                statusNote = String(localized: "Waiting for microphone permission.")
            } else if micStatus == .denied || micStatus == .restricted {
                statusNote = String(localized: "Microphone access is turned off for Swimble.")
                report(AudioProblem(text: String(localized: "Swimble can't use the microphone: access is turned off in System Settings ▸ Privacy & Security ▸ Microphone. You can hear others but they can't hear you."), isMicrophoneAccess: true))
            } else {
                statusNote = String(localized: "Playback only: the microphone could not be opened.")
                report(AudioProblem(text: String(localized: "Audio is running without the microphone, so others can't hear you. Check the selected input device."), isMicrophoneAccess: false))
            }
        } else if !mode.routeDevices && wouldRoute {
            statusNote = String(localized: "Using the system default devices: the selected devices could not be opened.")
            tell(String(localized: "Audio is using the system default microphone and speakers because the selected devices could not be opened."))
        } else if !mode.voiceProcessing && isVoiceProcessingEnabled {
            statusNote = String(localized: "Echo cancellation is unavailable on this device setup, so it is turned off for now.")
            tell(String(localized: "Echo cancellation could not start on this device setup, so audio is running without it."))
        } else if mode.voiceProcessing && !mode.splitCapture {
            statusNote = String(localized: "Echo cancellation is on, so playback is mono on this device setup.")
        } else {
            statusNote = nil
        }
    }

    /// Keeps the problem on screen and posts it to the chat.
    private func report(_ found: AudioProblem) {
        problem = found
        tell(found.text)
    }

    /// Posts a message to the chat once per app session.
    private func tell(_ message: String) {
        audioLog.notice("\(message, privacy: .public)")
        guard reportedMessages.insert(message).inserted else { return }
        onStatusMessage?(message)
    }

    /// A graph can start without moving any audio (for example when the I/O
    /// unit ends up on an unusable device). Check that the output is pulling
    /// and the microphone is delivering; otherwise fall back.
    private func scheduleWatchdog(micStatus: AVAuthorizationStatus, wouldRoute: Bool) {
        watchdogGeneration += 1
        let generation = watchdogGeneration
        flow.reset()
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(3))
            guard let self, self.watchdogGeneration == generation, self.isRunning, let mode = self.currentMode else { return }
            let rendered = self.flow.rendered.load(ordering: .relaxed)
            let captured = self.flow.captured.load(ordering: .relaxed)
            audioLog.notice("Audio watchdog: rendered=\(rendered) captured=\(captured) (\(mode.description, privacy: .public))")
            let outputStalled = rendered == 0
            let inputStalled = mode.input && captured == 0
            guard outputStalled || inputStalled else { return }
            // Keep what works: if only the mic stalled, try other mic modes;
            // if only playback stalled, don't give up the mic for it.
            var remaining = self.fallbackModes
            if inputStalled && !outputStalled { remaining.removeAll { !$0.input } }
            if outputStalled && !inputStalled && mode.input { remaining.removeAll { !$0.input } }
            // In split mode playback has no voice processing: an output
            // stall is not VPIO's fault, a mic stall is the capture unit's.
            if outputStalled && mode.voiceProcessing && !mode.splitCapture { self.voiceProcessingFailed = true }
            if inputStalled && mode.splitCapture { self.splitCaptureFailed = true }
            if inputStalled && !outputStalled && mode.sinkCapture && !self.sinkCaptureFailed {
                // Same setup with a tap next; keep using taps afterwards.
                self.sinkCaptureFailed = true
                var tap = mode; tap.sinkCapture = false
                remaining.removeAll { $0 == tap }
                remaining.insert(tap, at: 0)
            }
            if self.voiceProcessingFailed { remaining.removeAll { $0.voiceProcessing } }
            if self.sinkCaptureFailed { remaining.removeAll { $0.sinkCapture } }
            if self.splitCaptureFailed { remaining.removeAll { $0.splitCapture } }
            guard !remaining.isEmpty else {
                if inputStalled {
                    self.statusNote = String(localized: "No audio is arriving from the microphone.")
                    self.report(AudioProblem(text: String(localized: "No audio is arriving from the microphone. Check the input device and System Settings ▸ Privacy & Security ▸ Microphone."), isMicrophoneAccess: false))
                } else {
                    self.statusNote = String(localized: "The output device is not playing audio.")
                    self.report(AudioProblem(text: String(localized: "The audio output device is not playing anything. Try another output device."), isMicrophoneAccess: false))
                }
                return
            }
            audioLog.error("Audio stalled (output=\(outputStalled) input=\(inputStalled)); trying next mode")
            self.stopGraph()
            self.shouldRun = true
            // If none of the fallbacks starts, come back to the mode that ran.
            try? self.startFirstWorking(remaining + [mode], micStatus: micStatus, wouldRoute: wouldRoute)
        }
    }

    private func startGraph(_ mode: AudioGraphMode) throws {
        // In split mode the engine only plays (no voice processing, stereo);
        // the microphone goes through `captureUnit`.
        let engineInput = mode.input && !mode.splitCapture
        let engineVoiceProcessing = mode.voiceProcessing && !mode.splitCapture
        if mode.routeDevices { try configureDeviceRouting(voiceProcessing: engineVoiceProcessing, includeInput: engineInput) }

        // Touch inputNode only when the microphone is used: creating it makes
        // the engine open an input device.
        let inputNode: AVAudioInputNode? = engineInput ? engine.inputNode : nil
        if let inputNode {
            if engineVoiceProcessing {
                // Thrown errors fall back to a graph without voice processing.
                try inputNode.setVoiceProcessingEnabled(true)
                updateDuckingConfig(on: inputNode)
            } else if inputNode.isVoiceProcessingEnabled {
                try? inputNode.setVoiceProcessingEnabled(false)
            }
        }

        // A zero output format (no usable device) makes connect() raise an
        // Objective-C exception, so check it before building the graph.
        let hwOut = engine.outputNode.outputFormat(forBus: 0)
        guard hwOut.sampleRate > 0, hwOut.channelCount > 0 else {
            throw AudioEngineError.invalidOutputFormat(hwOut.description)
        }

        // Output source node pulling audio from the Rust ring buffer.
        // Created via nonisolated helper to avoid Swift 6 actor-isolation assertion crashes on CoreAudio threads.
        let outFormat = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
        let srcNode = Self.createSourceNode(endpoint: self.endpoint, format: outFormat, playbackConfig: self.playbackConfig, flow: flow)
        self.sourceNode = srcNode
        engine.attach(srcNode)
        engine.connect(srcNode, to: engine.mainMixerNode, format: outFormat)

        var captureFormat: AVAudioFormat?
        if let inputNode {
            captureFormat = try Self.captureFormat(client: inputNode.outputFormat(forBus: 0), hardware: inputNode.inputFormat(forBus: 0))
        }

        // VoiceProcessingIO shares one sample clock for capture and playback:
        // play at the capture rate. Its capture side can report several
        // channels, so the playback side is plain stereo at that rate.
        // Without voice processing the output keeps its hardware format.
        var playbackFormat: AVAudioFormat?
        if engineVoiceProcessing, let captureFormat {
            playbackFormat = AVAudioFormat(standardFormatWithSampleRate: captureFormat.sampleRate, channels: 2)
        }
        engine.connect(engine.mainMixerNode, to: engine.outputNode, format: playbackFormat)

        // Microphone: a sink node pulls every I/O cycle; a tap is the
        // fallback. Both are created via nonisolated helpers so the
        // callbacks don't inherit MainActor isolation.
        var micSink: AVAudioSinkNode?
        if let inputNode, let captureFormat {
            if mode.sinkCapture {
                let sink = Self.createSinkNode(processor: micProcessor, rate: UInt32(captureFormat.sampleRate))
                engine.attach(sink)
                engine.connect(inputNode, to: sink, format: captureFormat)
                micSink = sink
                sinkNode = sink
            } else {
                Self.installTap(on: inputNode, processor: micProcessor)
            }
        }

        let captureDescription = mode.splitCapture ? "voice-processing unit, \(Int(VoiceCaptureUnit.sampleRate)) Hz mono" : (captureFormat?.description ?? "none")
        audioLog.notice("Starting audio (\(mode.description, privacy: .public)) capture=\(captureDescription, privacy: .public) playback=\(self.engine.outputNode.inputFormat(forBus: 0).description, privacy: .public)")
        func teardown() {
            if let micSink {
                engine.disconnectNodeInput(micSink)
                engine.detach(micSink)
                sinkNode = nil
            } else {
                inputNode?.removeTap(onBus: 0)
            }
            engine.disconnectNodeOutput(srcNode)
            engine.detach(srcNode)
            self.sourceNode = nil
        }
        do {
            engine.prepare()
            try engine.start()
        } catch {
            teardown()
            throw error
        }
        if mode.splitCapture {
            // The capture unit's echo reference is the device the engine
            // actually plays on, so start it after the engine.
            let outputID = engine.outputNode.auAudioUnit.deviceID
            do {
                guard let inputID = resolvedCaptureDevice(outputID: outputID) else {
                    throw AudioEngineError.invalidInputFormat(String(localized: "no usable microphone"))
                }
                try captureUnit.start(inputDevice: inputID, outputDevice: outputID, duckOthers: isAudioDuckingEnabled)
            } catch {
                engine.stop()
                teardown()
                throw error
            }
            splitStartedAt = CACurrentMediaTime()
            startDeviceListener()
            takeSplitBaseline()
        }
        self.isRunning = true
        swimble_audio_active(endpoint.handle, true)
        updateMeterTimer()
    }

    /// The format in which an input node delivers the microphone. Connecting a
    /// node without a device raises an Objective-C exception, which Swift can't
    /// catch. Its client side doesn't show that: without a device it still says
    /// stereo at 44.1 kHz. Only the hardware side is then empty.
    nonisolated static func captureFormat(client: AVAudioFormat, hardware: AVAudioFormat) throws -> AVAudioFormat {
        guard hardware.sampleRate > 0, hardware.channelCount > 0 else {
            throw AudioEngineError.invalidInputFormat(hardware.description)
        }
        // MicProcessor reads Float32 samples.
        guard client.sampleRate > 0, client.channelCount > 0, client.commonFormat == .pcmFormatFloat32 else {
            throw AudioEngineError.invalidInputFormat(client.description)
        }
        return client
    }

    public func stop() { shouldRun = false; statusNote = nil; problem = nil; recoveryAttempts = 0; stopGraph() }
    private func stopGraph() {
        meterTimer?.invalidate(); meterTimer = nil
        // Before deactivating Rust: edges posted until now belong to this run.
        transmissionEdges?.invalidate()
        watchdogGeneration += 1
        captureUnit.stop()
        stopDeviceListener()
        splitBaseline = nil
        splitGeneration += 1
        guard isRunning else { swimble_audio_active(endpoint.handle, false); return }
        engine.stop()
        swimble_audio_active(endpoint.handle, false)
        if let testPlayer { testPlayer.stop(); engine.detach(testPlayer); self.testPlayer = nil }

        if let sink = sinkNode {
            engine.disconnectNodeInput(sink)
            engine.detach(sink)
            sinkNode = nil
        } else if let mode = currentMode, mode.input, !mode.splitCapture {
            engine.inputNode.removeTap(onBus: 0)
        }
        if let srcNode = sourceNode {
            engine.disconnectNodeOutput(srcNode)
            engine.detach(srcNode)
            self.sourceNode = nil
        }
        currentMode = nil
        self.transmitState.reset()
        self.isRunning = false
        if self.isTransmitting {
            self.isTransmitting = false
            self.onTransmissionChanged?(false)
        }
        self.inputLevelDb = -100.0
        self.levelStep = .nan
    }

    public func setTemporaryMute(_ muted: Bool) { transmitState.setTemporaryMute(muted) }

    public func setPushToTalkActive(_ active: Bool) {
        let changed = (self.isPushToTalkActive != active)
        self.isPushToTalkActive = active
        let now = CACurrentMediaTime()
        transmitState.setPushToTalkActive(active, now: now)

        if changed && pttAudioCueEnabled {
            if active {
                if !pttOnCuePath.isEmpty {
                    SoundManager.shared.playSound(filePath: pttOnCuePath)
                } else {
                    SoundManager.shared.play(.on)
                }
            } else {
                if !pttOffCuePath.isEmpty {
                    SoundManager.shared.playSound(filePath: pttOffCuePath)
                } else {
                    SoundManager.shared.play(.joined)
                }
            }
        }
    }

    /// A quiet repeated tone, about `seconds` long.
    /// It stops with `stopTestSound()` or by itself.
    public func playTestSound(seconds: Double = 0.6) {
        stopTestSound()
        do { try start() } catch { return }
        let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
        let half = 28_800, rounds = max(1, Int((seconds / 0.6).rounded()))
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(half)), let data = buffer.floatChannelData else { return }
        buffer.frameLength = AVAudioFrameCount(half)
        for i in 0..<half {
            let envelope = min(1.0, Double(i) / 240) * min(1.0, Double(half - i) / 2400)
            let value = Float(sin(2 * .pi * 440 * Double(i) / 48_000) * 0.12 * envelope)
            data[0][i] = value; data[1][i] = value
        }
        let player = AVAudioPlayerNode()
        testPlayer = player
        engine.attach(player); engine.connect(player, to: engine.mainMixerNode, format: format)
        for _ in 1..<max(1, rounds) { player.scheduleBuffer(buffer, completionHandler: nil) }
        let id = ObjectIdentifier(player)
        player.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            Task { @MainActor [weak self] in if self?.testPlayer.map(ObjectIdentifier.init) == id { self?.stopTestSound() } }
        }
        player.play()
    }

    public func stopTestSound() {
        guard let player = testPlayer else { return }
        testPlayer = nil
        player.stop()
        engine.detach(player)
    }

    private func configureDeviceRouting(voiceProcessing: Bool, includeInput: Bool) throws {
        let manager = CoreAudioDeviceManager.shared
        manager.refreshDevices()
        let input = manager.inputDevices.first { $0.uid == selectedInputUID || $0.name == selectedInputUID }
        let output = manager.outputDevices.first { $0.uid == selectedOutputUID || $0.name == selectedOutputUID }
        var inputID = input?.id ?? manager.selectedInputDeviceID
        let outputID = output?.id ?? manager.selectedOutputDeviceID
        let protectBluetooth = includeInput && selectedInputUID.isEmpty && isAirPodsAudioLockEnabled && AirPodsAudioLock.shared.isBluetooth(deviceID: outputID)
        if protectBluetooth, let builtIn = AirPodsAudioLock.shared.findBuiltInMicrophone() { inputID = builtIn }
        var routeInput = includeInput && (input != nil || protectBluetooth || routedInput)
        var routeOutput = output != nil || routedOutput

        // Only hand the I/O unit a device that is present, alive and has the
        // needed direction; anything else leaves the unit with no device.
        func usable(_ id: AudioDeviceID, needsInput: Bool, needsOutput: Bool) -> Bool {
            guard id != 0, Self.deviceIsAlive(id) else { return false }
            if needsInput && !manager.inputDevices.contains(where: { $0.id == id }) { return false }
            if needsOutput && !manager.outputDevices.contains(where: { $0.id == id }) { return false }
            return true
        }

        // Without voice processing, AVAudioEngine drives capture and playback
        // through ONE AUHAL unit. That unit can only use a device that has
        // both input and output (setting a microphone-only or speaker-only
        // device leaves it with none, and both directions go silent). So
        // here a device is routed only when it serves both directions;
        // otherwise the system defaults stay in place.
        let sharedUnit = includeInput && !voiceProcessing && engine.inputNode.auAudioUnit === engine.outputNode.auAudioUnit
        if sharedUnit && (routeInput || routeOutput) {
            let target = routeInput ? inputID : outputID
            let sameDevice = !(routeInput && routeOutput) || inputID == outputID
            if sameDevice && usable(target, needsInput: true, needsOutput: true) {
                let unit = engine.inputNode.auAudioUnit
                if unit.deviceID != target { try unit.setDeviceID(target) }
                routedInput = routeInput; routedOutput = routeOutput
            } else {
                audioLog.notice("Shared I/O unit: not routing to input=\(inputID) output=\(outputID); using system defaults")
                routeInput = false; routeOutput = false
            }
        } else {
            if routeInput {
                if usable(inputID, needsInput: true, needsOutput: false) {
                    let unit = engine.inputNode.auAudioUnit
                    if unit.deviceID != inputID { try unit.setDeviceID(inputID) }
                    routedInput = input != nil || protectBluetooth
                } else {
                    audioLog.error("Input device \(inputID) is not usable; keeping the default")
                    routeInput = false
                }
            }
            if routeOutput {
                if usable(outputID, needsInput: false, needsOutput: true) {
                    let unit = engine.outputNode.auAudioUnit
                    if unit.deviceID != outputID { try unit.setDeviceID(outputID) }
                    routedOutput = output != nil
                } else {
                    audioLog.error("Output device \(outputID) is not usable; keeping the default")
                    routeOutput = false
                }
            }
        }
        audioLog.notice("Routing: selected input=\(self.selectedInputUID, privacy: .public) output=\(self.selectedOutputUID, privacy: .public) -> inputID=\(routeInput ? inputID : 0) outputID=\(routeOutput ? outputID : 0) bluetoothLock=\(protectBluetooth) sharedUnit=\(sharedUnit)")
    }

    /// The microphone for split capture: the selected one, else the system
    /// default (or the built-in mic when the Bluetooth lock applies to
    /// `outputID`). Nil when it is gone or has no input.
    private func resolvedCaptureDevice(outputID: AudioDeviceID) -> AudioDeviceID? {
        let manager = CoreAudioDeviceManager.shared
        manager.refreshDevices()
        let selected = manager.inputDevices.first { $0.uid == selectedInputUID || $0.name == selectedInputUID }
        var id = selected?.id ?? manager.selectedInputDeviceID
        if selected == nil && isAirPodsAudioLockEnabled && AirPodsAudioLock.shared.isBluetooth(deviceID: outputID),
           let builtIn = AirPodsAudioLock.shared.findBuiltInMicrophone() {
            id = builtIn
        }
        if id == 0 || !Self.deviceIsAlive(id) || !manager.inputDevices.contains(where: { $0.id == id }) {
            // The selection is gone: fall back to the default microphone.
            id = manager.selectedInputDeviceID
            guard id != 0, Self.deviceIsAlive(id) else { return nil }
        }
        return id
    }

    private static let watchedHardwareProperties = [
        kAudioHardwarePropertyDefaultInputDevice,
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioHardwarePropertyDevices,
    ]

    /// The capture unit is pinned to device IDs; follow default-device
    /// changes and unplugged devices while split capture runs. Also waits
    /// for a microphone while there is none.
    private func startDeviceListener() {
        guard deviceListener == nil else { return }
        let block = Self.makeDeviceListener { [weak self] in
            Task { @MainActor [weak self] in
                // Let the engine's own output pick up the change first.
                try? await Task.sleep(for: .milliseconds(300))
                self?.devicesChanged()
            }
        }
        for selector in Self.watchedHardwareProperties {
            var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
            AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &address, DispatchQueue.main, block)
        }
        deviceListener = block
    }

    private func stopDeviceListener() {
        guard let block = deviceListener else { return }
        for selector in Self.watchedHardwareProperties {
            var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
            AudioObjectRemovePropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &address, DispatchQueue.main, block)
        }
        deviceListener = nil
    }

    /// Snapshot the devices once the capture unit has settled.
    private func takeSplitBaseline() {
        splitBaseline = nil
        splitGeneration += 1
        let generation = splitGeneration
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(1500))
            guard let self, self.splitGeneration == generation, self.isRunning, self.currentMode?.splitCapture == true else { return }
            let outputID = self.engine.outputNode.auAudioUnit.deviceID
            self.splitBaseline = (self.resolvedCaptureDevice(outputID: outputID), outputID)
        }
    }

    func devicesChanged() {
        if shouldRun, !isRunning, !restarting { restartForHardwareChange(); return }
        if awaitsMicrophone {
            if isRunning, !restarting, hasMicrophone() { restartForHardwareChange() }
            return
        }
        guard isRunning, !restarting, currentMode?.splitCapture == true else { return }
        let outputID = engine.outputNode.auAudioUnit.deviceID
        let alive = Self.deviceIsAlive(captureUnit.inputDevice) && Self.deviceIsAlive(captureUnit.outputDevice)
        var inputID: AudioDeviceID?
        if alive {
            // Still settling: changes now are the unit's own doing.
            guard let baseline = splitBaseline else { return }
            inputID = resolvedCaptureDevice(outputID: outputID)
            guard inputID != baseline.input || outputID != baseline.output else { return }
        }
        // Never let device notifications drive a restart loop.
        let now = CACurrentMediaTime()
        listenerRestarts = listenerRestarts.filter { now - $0 < 30 } + [now]
        guard listenerRestarts.count <= 3 else {
            audioLog.error("Audio devices keep changing; no longer following them until audio restarts")
            stopDeviceListener()
            return
        }
        audioLog.notice("Audio devices changed (mic \(inputID ?? 0), speaker \(outputID), alive=\(alive)); restarting echo-cancelled capture")
        restartForHardwareChange()
    }

    nonisolated private static func makeDeviceListener(_ handler: @escaping @Sendable () -> Void) -> AudioObjectPropertyListenerBlock {
        { _, _ in handler() }
    }

    nonisolated private static func deviceIsAlive(_ id: AudioDeviceID) -> Bool {
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceIsAlive,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var alive: UInt32 = 0
        var size = UInt32(MemoryLayout<UInt32>.size)
        return AudioObjectGetPropertyData(id, &address, 0, nil, &size, &alive) == noErr && alive != 0
    }

    // MARK: - Nonisolated CoreAudio Helpers (Swift 6 Thread-Safety)

    nonisolated private static func createSourceNode(endpoint: NativeAudioEndpoint, format: AVAudioFormat, playbackConfig: AudioPlaybackConfig, flow: AudioFlowCounters) -> AVAudioSourceNode {
        AVAudioSourceNode(format: format) { _, _, frameCount, list -> OSStatus in
            flow.rendered.add(1, ordering: .relaxed)
            let buffers = UnsafeMutableAudioBufferListPointer(list)
            guard buffers.count >= 2,
                  let left = buffers[0].mData?.assumingMemoryBound(to: Float.self),
                  let right = buffers[1].mData?.assumingMemoryBound(to: Float.self) else { return noErr }
            swimble_audio_playback(endpoint.handle, left, right, frameCount, playbackConfig.outputVolume)
            return noErr
        }
    }

    nonisolated private static func installTap(on node: AVAudioNode, processor: MicProcessor) {
        node.installTap(onBus: 0, bufferSize: 960, format: nil) { buffer, _ in
            let frames = Int(buffer.frameLength)
            processor.process(list: buffer.audioBufferList, frames: frames, rate: UInt32(buffer.format.sampleRate))
        }
    }

    nonisolated private static func createSinkNode(processor: MicProcessor, rate: UInt32) -> AVAudioSinkNode {
        AVAudioSinkNode { _, frameCount, list -> OSStatus in
            processor.process(list: list, frames: Int(frameCount), rate: rate)
            return noErr
        }
    }
}

/// Thread-safe capture configuration for mic amplification on CoreAudio input callback.
final class AudioCaptureConfig: Sendable {
    private let bits = Atomic<UInt32>(Float(1.0).bitPattern)
    var amplification: Float {
        get { Float(bitPattern: bits.load(ordering: .relaxed)) }
        set { bits.store(max(0.1, min(10.0, newValue)).bitPattern, ordering: .relaxed) }
    }
}
final class AudioPlaybackConfig: Sendable {
    private let bits = Atomic<UInt32>(Float(1.0).bitPattern)
    var outputVolume: Float {
        get { Float(bitPattern: bits.load(ordering: .relaxed)) }
        set { bits.store(max(0.0, min(2.5, newValue)).bitPattern, ordering: .relaxed) }
    }
}

/// Thread-safe lock-protected state manager for audio processing and transmission.
final class AudioTransmitState: @unchecked Sendable {
    // UI writes atomic controls; only the serialized capture callback changes
    // hysteresis/meter state. reset() is called after engine.stop().
    private let muted = Atomic<Bool>(false)
    private let temporaryMute = Atomic<Bool>(false)
    private let mode = Atomic<Int>(0)
    private let ptt = Atomic<Bool>(false)
    private let activationOverride = Atomic<Bool>(false)
    private let silence = Atomic<UInt32>(Float(-50).bitPattern)
    private let speech = Atomic<UInt32>(Float(-35).bitPattern)
    private let voiceHold = Atomic<UInt64>(Double(0.2).bitPattern)
    private let pttHold = Atomic<UInt64>(Double(0).bitPattern)
    private let releaseTime = Atomic<UInt64>(Double(-1000).bitPattern)
    private let target = Atomic<Int32>(-1)
    private var transmitting = false
    private var lastVoiceTime = -1000.0
    private var lastMeterUpdateTime = 0.0
    var isPushToTalkMode: Bool { mode.load(ordering: .relaxed) == 1 }
    func setMuted(_ value: Bool) { muted.store(value, ordering: .relaxed) }
    func setTemporaryMute(_ value: Bool) { temporaryMute.store(value, ordering: .relaxed) }
    func setActivationOverride(_ value: Bool) { activationOverride.store(value, ordering: .relaxed) }
    func setPushToTalk(_ enabled: Bool) { mode.store(enabled ? 1 : 0, ordering: .relaxed) }
    func configureTransmission(mode: TransmitMode, silenceDb: Float, speechDb: Float, voiceHold: Double, pttHold: Double) {
        self.mode.store(mode == .pushToTalk ? 1 : mode == .continuous ? 2 : 0, ordering: .relaxed)
        silence.store(silenceDb.bitPattern, ordering: .relaxed); speech.store(speechDb.bitPattern, ordering: .relaxed)
        self.voiceHold.store(voiceHold.bitPattern, ordering: .relaxed); self.pttHold.store(pttHold.bitPattern, ordering: .relaxed)
    }
    func setPushToTalkActive(_ active: Bool, now: Double = CACurrentMediaTime()) {
        if ptt.exchange(active, ordering: .relaxed) && !active { releaseTime.store(now.bitPattern, ordering: .relaxed) }
    }
    func setVadThresholdDb(_ db: Float) { silence.store(db.bitPattern, ordering: .relaxed); speech.store((db+10).bitPattern, ordering: .relaxed) }
    func setActiveVoiceTargetId(_ id: UInt8?) { target.store(id.map(Int32.init) ?? -1, ordering: .relaxed) }
    func processAudio(db: Float, now: Double) -> (shouldTransmit: Bool, wasTransmitting: Bool, target: UInt8?, needsUiUpdate: Bool) {
        let before = transmitting
        if muted.load(ordering: .relaxed) || temporaryMute.load(ordering: .relaxed) { transmitting = false }
        else if ptt.load(ordering: .relaxed) || activationOverride.load(ordering: .relaxed) { transmitting = true }
        else {
            switch mode.load(ordering: .relaxed) {
            case 1: transmitting = ptt.load(ordering: .relaxed) || now - Double(bitPattern: releaseTime.load(ordering: .relaxed)) < Double(bitPattern: pttHold.load(ordering: .relaxed))
            case 2: transmitting = true
            default:
                let threshold = Float(bitPattern: (transmitting ? silence.load(ordering: .relaxed) : speech.load(ordering: .relaxed)))
                if db >= threshold { lastVoiceTime = now; transmitting = true }
                else { transmitting = before && now-lastVoiceTime < Double(bitPattern: voiceHold.load(ordering: .relaxed)) }
            }
        }
        let update = before != transmitting || now-lastMeterUpdateTime >= 1.0/15.0
        if update { lastMeterUpdateTime = now }
        let id = target.load(ordering: .relaxed)
        return (transmitting,before,id >= 0 ? UInt8(clamping: id) : nil,update)
    }
    func reset() { transmitting = false; lastVoiceTime = -1000; lastMeterUpdateTime = 0; releaseTime.store(Double(-1000).bitPattern, ordering: .relaxed) }
}

/// Arc ownership belongs to this endpoint; source/tap closures retain it until
/// CoreAudio releases the callbacks. Rust guards SPSC endpoints with nonblocking
/// atomic flags. No Swift actor state crosses this boundary.
final class NativeAudioEndpoint: @unchecked Sendable {
    let handle: UInt64
    init(client: MumbleClient) { handle = client.audioPortHandle() }
    deinit { swimble_audio_release(handle) }
}

private extension AVAudioEngine {
    /// The input node, only when the graph uses it (reading `inputNode`
    /// creates it and opens an input device).
    func inputNodeIfUsed(_ used: Bool) -> AVAudioInputNode? { used ? inputNode : nil }
}
