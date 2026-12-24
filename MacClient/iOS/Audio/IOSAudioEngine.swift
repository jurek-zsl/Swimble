import AVFoundation
import Observation
import QuartzCore
import Synchronization
import UIKit

/// iOS voice engine: an `AVAudioSession` in `.playAndRecord` plus an `AVAudioEngine`
/// graph that feeds the microphone to Rust and plays Rust's mixed output, through
/// the same C bridge and handle lifecycle as `MacAudioEngine`. Session events
/// (interruptions, route changes, media-services resets) and connection changes go
/// through `AudioSessionPolicy`, whose actions this class carries out.
@Observable
@MainActor
final class IOSAudioEngine: VoiceAudioEngine {
    @ObservationIgnored private var engine = AVAudioEngine()
    @ObservationIgnored private var sourceNode: AVAudioSourceNode?
    @ObservationIgnored private var tapInstalled = false
    @ObservationIgnored private let client: MumbleClient
    @ObservationIgnored private let endpoint: IOSAudioEndpoint
    @ObservationIgnored private let transmitState = IOSTransmitState()
    @ObservationIgnored private let captureConfig = IOSCaptureConfig()
    @ObservationIgnored private let playbackConfig = IOSPlaybackConfig()
    @ObservationIgnored private var policy = AudioSessionPolicy(isConnected: false, isPTTHeld: false,
                                                                 wasMutedBeforeInterruption: false)
    @ObservationIgnored private var meterTimer: Timer?
    @ObservationIgnored private var reconnectTimer: Timer?
    /// Deadline `reconnectTimer` is armed for.
    @ObservationIgnored private var reconnectTimerDeadline: Date?
    @ObservationIgnored private var observers: [NSObjectProtocol] = []
    /// The store wants audio (between `start()` and `stop()`/`.stopEngine`).
    @ObservationIgnored private var shouldRun = false
    /// Why the last `.resume` attempt failed; `start()` rethrows it.
    @ObservationIgnored private var lastResumeError: Error?
    /// `isMuted` was raised by `.muteTransmit`, not by the store.
    @ObservationIgnored private var mutedForInterruption = false
    @ObservationIgnored private var applyingSessionMute = false

    private(set) var isRunning = false
    /// Pushed by Rust on every capture-gate edge (`onLocalTransmissionChanged`).
    private(set) var isTransmitting = false
    /// Sampled at 15 Hz only while a meter view demands it
    /// (`beginLevelMetering()`), written only on a new 0.5 dB step.
    private(set) var inputLevelDb: Float = -100
    var lastError: String?
    var onTransmissionChanged: (@Sendable (Bool) -> Void)?
    @ObservationIgnored private var transmissionEdges: TransmissionEdgeGate?
    @ObservationIgnored private var levelMeteringDemand = 0
    @ObservationIgnored private var levelStep: Float = .nan

    func bindTransmissionEdges(_ edges: TransmissionEdgeGate) {
        transmissionEdges = edges
        edges.setHandler { [weak self] transmitting in
            // Edges from before the last stop are dropped by the gate; a late
            // `true` while stopped is ignored (the worker's `false` follows).
            guard let self, self.isRunning || !transmitting else { return }
            self.setTransmitting(transmitting)
        }
    }

    func beginLevelMetering() { levelMeteringDemand += 1; updateMeterTimer() }
    func endLevelMetering() { levelMeteringDemand = max(0, levelMeteringDemand - 1); updateMeterTimer() }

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
        let micDb = client.audioMetrics().micDb
        let step = (micDb * 2).rounded() / 2
        guard step != levelStep else { return }
        levelStep = step
        inputLevelDb = micDb
    }

    var isMuted = false {
        didSet {
            transmitState.setMuted(isMuted)
            // Anyone else writing the mute state takes it over from the interruption.
            if !applyingSessionMute { mutedForInterruption = false }
        }
    }
    var activeVoiceTargetId: UInt8? {
        didSet { transmitState.setActiveVoiceTargetId(activeVoiceTargetId) }
    }

    // MARK: Settings (Task 5 assigns these from IOSSettings)

    var voiceProcessingEnabled = true {
        didSet { if oldValue != voiceProcessingEnabled { restartIfRunning() } }
    }
    var preferSpeaker = false {
        didSet { if oldValue != preferSpeaker { restartIfRunning() } }
    }
    /// Lowers other apps' audio (`.duckOthers`) for as long as the session is active.
    var duckOtherAudio = false {
        didSet { if oldValue != duckOtherAudio { restartIfRunning() } }
    }
    var outputVolume: Float {
        get { playbackConfig.outputVolume }
        set { playbackConfig.outputVolume = newValue }
    }
    var micGain: Float {
        get { captureConfig.amplification }
        set { captureConfig.amplification = newValue }
    }
    var transmitMode: TransmitMode = .voiceActivity {
        didSet { transmitState.setMode(transmitMode) }
    }
    var vadThresholdDb: Float = -45 {
        didSet { transmitState.setVadThresholdDb(vadThresholdDb) }
    }

    init(client: MumbleClient) {
        self.client = client
        self.endpoint = IOSAudioEndpoint(client: client)
        transmitState.setMode(transmitMode)
        transmitState.setVadThresholdDb(vadThresholdDb)
        observeNotifications()
    }

    isolated deinit {
        meterTimer?.invalidate()
        reconnectTimer?.invalidate()
        engine.stop()
        for token in observers { NotificationCenter.default.removeObserver(token) }
    }

    // MARK: - Session configuration

    struct SessionConfiguration: Equatable {
        var category: AVAudioSession.Category
        var mode: AVAudioSession.Mode
        var options: AVAudioSession.CategoryOptions
    }

    nonisolated static func sessionConfiguration(voiceProcessing: Bool, preferSpeaker: Bool,
                                                 duckOthers: Bool = false) -> SessionConfiguration {
        var options: AVAudioSession.CategoryOptions = [.allowBluetoothHFP, .allowBluetoothA2DP]
        if preferSpeaker { options.insert(.defaultToSpeaker) }
        if duckOthers { options.insert(.duckOthers) }
        return SessionConfiguration(category: .playAndRecord, mode: voiceProcessing ? .voiceChat : .default, options: options)
    }

    private func activateSession() throws {
        let session = AVAudioSession.sharedInstance()
        let config = Self.sessionConfiguration(voiceProcessing: voiceProcessingEnabled, preferSpeaker: preferSpeaker,
                                               duckOthers: duckOtherAudio)
        try session.setCategory(config.category, mode: config.mode, options: config.options)
        try? session.setPreferredSampleRate(48_000)
        try? session.setPreferredIOBufferDuration(0.02)
        try session.setActive(true)
    }

    private func deactivateSession() {
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    // MARK: - VoiceAudioEngine

    func start() throws {
        shouldRun = true
        guard !isRunning else { return }
        if policy.isInterrupted {
            // The interruption may never have reported "ended": try to leave it now
            // rather than run the new connection silently.
            lastResumeError = nil
            perform(policy.handle(.resumeOpportunity))
            if let error = lastResumeError { throw error }
            return
        }
        try startGraph()
    }

    func stop() {
        // A dropped connection keeps the graph (and the app, in the background)
        // alive while the store reconnects; transmission is held off meanwhile.
        if policy.isInReconnectWindow && isRunning {
            holdForReconnect()
            return
        }
        shutDown()
    }

    func setPushToTalkActive(_ active: Bool) {
        policy.isPTTHeld = active
        transmitState.setPushToTalkActive(active, now: CACurrentMediaTime())
    }

    func setTemporaryMute(_ muted: Bool) { transmitState.setTemporaryMute(muted) }

    func connectionStatusDidChange(_ status: ConnectionStatus, willReconnect: Bool) {
        switch status {
        case .connected:
            transmitState.setConnectionHold(false)
            perform(policy.handle(.reconnected))
        case .disconnected, .failed:
            perform(policy.handle(.connectionLost(at: Date(), willReconnect: willReconnect)))
        case .connecting, .reconnecting:
            break
        }
        updateReconnectTimer()
    }

    // MARK: - Policy

    private func perform(_ actions: [AudioSessionAction]) {
        for action in actions {
            switch action {
            case .releasePTT:
                setPushToTalkActive(false)
            case .muteTransmit:
                if !isMuted {
                    setSessionMute(true)
                    mutedForInterruption = true
                }
            case .unmuteTransmit:
                if mutedForInterruption {
                    setSessionMute(false)
                    mutedForInterruption = false
                }
            case .pause:
                stopGraph()
            case .resume:
                resumeAfterInterruption()
            case .restartEngine:
                restartIfRunning()
            case .stopEngine:
                shutDown()
            }
        }
    }

    private func setSessionMute(_ muted: Bool) {
        applyingSessionMute = true
        isMuted = muted
        applyingSessionMute = false
    }

    /// Leaves the interruption only if the graph really runs again; otherwise it
    /// stays interrupted (transmit muted, PTT released) until the next opportunity.
    /// Without a connection there is nothing to resume, and `start()` retries later.
    private func resumeAfterInterruption() {
        guard shouldRun else { return }
        if !isRunning {
            do {
                try startGraph()
            } catch {
                lastResumeError = error
                lastError = String(localized: "Audio is interrupted: \(error.localizedDescription)")
                perform(policy.handle(.resumeFinished(succeeded: false)))
                return
            }
        }
        perform(policy.handle(.resumeFinished(succeeded: true)))
    }

    private func restartIfRunning() {
        guard shouldRun, !policy.isInterrupted else { return }
        stopGraph()
        do { try startGraph() } catch { lastError = error.localizedDescription }
    }

    private func holdForReconnect() {
        setPushToTalkActive(false)
        transmitState.setConnectionHold(true)
        setTransmitting(false)
    }

    private func shutDown() {
        shouldRun = false
        transmitState.setConnectionHold(false)
        let wasRunning = isRunning
        stopGraph()
        if wasRunning { deactivateSession() }
        updateReconnectTimer()
    }

    /// One-shot timer at the end of the reconnect window (the old 1 s poll acted
    /// up to 1 s after it). If it fires before the policy agrees the window is over,
    /// it re-arms for the same deadline.
    private func updateReconnectTimer() {
        let deadline = policy.reconnectWindowDeadline
        if deadline == reconnectTimerDeadline && (deadline == nil || reconnectTimer != nil) { return }
        reconnectTimer?.invalidate()
        reconnectTimer = nil
        reconnectTimerDeadline = deadline
        guard let deadline else { return }
        let timer = Timer(fire: deadline, interval: 0, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.reconnectTimer = nil
                self.perform(self.policy.handle(.tick(now: Date())))
                self.updateReconnectTimer()
            }
        }
        timer.tolerance = 0.5
        RunLoop.main.add(timer, forMode: .default)
        reconnectTimer = timer
    }

    // MARK: - Graph

    private func startGraph() throws {
        try activateSession()
        let microphoneAllowed = AVAudioApplication.shared.recordPermission != .denied
        let inputNode: AVAudioInputNode? = microphoneAllowed ? engine.inputNode : nil

        if let inputNode {
            do {
                try inputNode.setVoiceProcessingEnabled(voiceProcessingEnabled)
            } catch {
                print("[IOSAudioEngine] Notice: setVoiceProcessingEnabled(\(voiceProcessingEnabled)) error: \(error)")
            }
        }

        let outFormat = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
        let srcNode = Self.createSourceNode(endpoint: endpoint, format: outFormat, playbackConfig: playbackConfig)
        sourceNode = srcNode
        engine.attach(srcNode)
        engine.connect(srcNode, to: engine.mainMixerNode, format: outFormat)

        let captureFormat = inputNode?.outputFormat(forBus: 0)
        if let inputNode, let captureFormat, inputNode.isVoiceProcessingEnabled, captureFormat.sampleRate > 0 {
            // VoiceProcessingIO shares one clock for capture and playback.
            engine.connect(engine.mainMixerNode, to: engine.outputNode, format: captureFormat)
        }
        if let inputNode, let captureFormat, captureFormat.channelCount > 0, captureFormat.sampleRate > 0 {
            Self.installTap(on: inputNode, endpoint: endpoint, captureConfig: captureConfig, transmitState: transmitState)
            tapInstalled = true
        }

        do {
            try engine.start()
        } catch {
            print("[IOSAudioEngine] Start failed: \(error)")
            tearDownNodes()
            throw error
        }
        isRunning = true
        lastError = tapInstalled ? nil : String(localized: "Microphone unavailable; listening only.")
        swimble_audio_active(endpoint.handle, true)
        updateMeterTimer()
    }

    private func stopGraph() {
        meterTimer?.invalidate(); meterTimer = nil
        // Before deactivating Rust: edges posted until now belong to this run.
        transmissionEdges?.invalidate()
        guard isRunning else { swimble_audio_active(endpoint.handle, false); return }
        engine.stop()
        swimble_audio_active(endpoint.handle, false)
        tearDownNodes()
        transmitState.reset()
        isRunning = false
        setTransmitting(false)
        inputLevelDb = -100
        levelStep = .nan
    }

    private func tearDownNodes() {
        if tapInstalled {
            engine.inputNode.removeTap(onBus: 0)
            tapInstalled = false
        }
        if let srcNode = sourceNode {
            engine.disconnectNodeOutput(srcNode)
            engine.detach(srcNode)
            sourceNode = nil
        }
    }

    private func setTransmitting(_ transmitting: Bool) {
        guard isTransmitting != transmitting else { return }
        isTransmitting = transmitting
        onTransmissionChanged?(transmitting)
    }

    // MARK: - Notifications

    private func observeNotifications() {
        let center = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: session, queue: .main) { [weak self] note in
            let type = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt).flatMap(AVAudioSession.InterruptionType.init)
            let options = AVAudioSession.InterruptionOptions(rawValue: note.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0)
            MainActor.assumeIsolated { self?.handleInterruption(type: type, options: options) }
        })
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification, object: session, queue: .main) { [weak self] note in
            let reason = (note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt).flatMap(AVAudioSession.RouteChangeReason.init)
            MainActor.assumeIsolated {
                guard let self, let reason else { return }
                self.perform(self.policy.handle(.routeChanged(reason: reason)))
            }
        })
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: session, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.rebuildAfterMediaServicesReset() }
        })
        observers.append(center.addObserver(forName: .AVAudioEngineConfigurationChange, object: nil, queue: .main) { [weak self] note in
            let sender = (note.object as AnyObject?).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                guard let self, sender == ObjectIdentifier(self.engine), self.isRunning, !self.engine.isRunning else { return }
                self.restartIfRunning()
            }
        })
        observers.append(center.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.perform(self.policy.handle(.resumeOpportunity))
            }
        })
    }

    private func handleInterruption(type: AVAudioSession.InterruptionType?, options: AVAudioSession.InterruptionOptions) {
        switch type {
        case .began:
            policy.wasMutedBeforeInterruption = isMuted
            perform(policy.handle(.interruptionBegan))
        case .ended:
            let shouldResume = options.contains(.shouldResume)
            perform(policy.handle(.interruptionEnded(shouldResume: shouldResume)))
        default:
            break
        }
    }

    /// After a media-services reset every audio object is invalid: drop the
    /// graph without touching it and build a fresh engine.
    private func rebuildAfterMediaServicesReset() {
        meterTimer?.invalidate(); meterTimer = nil
        transmissionEdges?.invalidate()
        swimble_audio_active(endpoint.handle, false)
        sourceNode = nil
        tapInstalled = false
        engine = AVAudioEngine()
        transmitState.reset()
        isRunning = false
        setTransmitting(false)
        guard shouldRun, !policy.isInterrupted else { return }
        do { try startGraph() } catch { lastError = error.localizedDescription }
    }

    // MARK: - Real-time helpers (no actor state; allocation-free per callback)

    nonisolated private static func createSourceNode(endpoint: IOSAudioEndpoint, format: AVAudioFormat,
                                                     playbackConfig: IOSPlaybackConfig) -> AVAudioSourceNode {
        AVAudioSourceNode(format: format) { _, _, frameCount, list -> OSStatus in
            let buffers = UnsafeMutableAudioBufferListPointer(list)
            guard buffers.count >= 2,
                  let left = buffers[0].mData?.assumingMemoryBound(to: Float.self),
                  let right = buffers[1].mData?.assumingMemoryBound(to: Float.self) else { return noErr }
            swimble_audio_playback(endpoint.handle, left, right, frameCount, playbackConfig.outputVolume)
            return noErr
        }
    }

    nonisolated private static func installTap(on node: AVAudioInputNode, endpoint: IOSAudioEndpoint,
                                               captureConfig: IOSCaptureConfig, transmitState: IOSTransmitState) {
        node.installTap(onBus: 0, bufferSize: 960, format: nil) { buffer, _ in
            guard let channelData = buffer.floatChannelData else { return }
            let frameCount = Int(buffer.frameLength)
            guard frameCount > 0 else { return }
            let samples = channelData[0]
            let amp = captureConfig.amplification
            var sumSquares: Float = 0
            for i in 0..<frameCount { let s = samples[i] * amp; sumSquares += s * s }
            let rms = (sumSquares / Float(frameCount)).squareRoot()
            let db = 20 * log10(max(rms, 1e-5))
            let result = transmitState.processAudio(db: db, now: CACurrentMediaTime())
            swimble_audio_capture(endpoint.handle, samples, UInt32(frameCount), UInt32(buffer.format.sampleRate), amp,
                                  result.shouldTransmit ? Int32(result.target ?? 0) : -1)
        }
    }
}

extension IOSAudioEngine: MicrophoneAccessRestarting {
    /// Microphone access arrived after a listen-only start: rebuild the graph so
    /// capture begins. Does nothing while stopped or interrupted.
    func restartForMicrophoneAccess() {
        restartIfRunning()
    }
}

// MARK: - Thread-safe state shared with the audio threads (ported from MacAudioEngine)

final class IOSCaptureConfig: Sendable {
    private let bits = Atomic<UInt32>(Float(1.0).bitPattern)
    var amplification: Float {
        get { Float(bitPattern: bits.load(ordering: .relaxed)) }
        set { bits.store(max(0.1, min(10.0, newValue)).bitPattern, ordering: .relaxed) }
    }
}

final class IOSPlaybackConfig: Sendable {
    private let bits = Atomic<UInt32>(Float(1.0).bitPattern)
    var outputVolume: Float {
        get { Float(bitPattern: bits.load(ordering: .relaxed)) }
        set { bits.store(max(0.0, min(2.5, newValue)).bitPattern, ordering: .relaxed) }
    }
}

/// UI writes atomic controls; only the serialized capture callback changes the
/// hysteresis state. `reset()` is called after the engine stops.
final class IOSTransmitState: @unchecked Sendable {
    private let muted = Atomic<Bool>(false)
    private let temporaryMute = Atomic<Bool>(false)
    /// Connection dropped; the graph stays up for reconnect but must not transmit.
    private let connectionHold = Atomic<Bool>(false)
    private let mode = Atomic<Int>(0)
    private let ptt = Atomic<Bool>(false)
    private let silence = Atomic<UInt32>(Float(-50).bitPattern)
    private let speech = Atomic<UInt32>(Float(-35).bitPattern)
    private let voiceHold = Atomic<UInt64>(Double(0.2).bitPattern)
    private let pttHold = Atomic<UInt64>(Double(0).bitPattern)
    private let releaseTime = Atomic<UInt64>(Double(-1000).bitPattern)
    private let target = Atomic<Int32>(-1)
    private var transmitting = false
    private var lastVoiceTime = -1000.0

    func setMuted(_ value: Bool) { muted.store(value, ordering: .relaxed) }
    func setTemporaryMute(_ value: Bool) { temporaryMute.store(value, ordering: .relaxed) }
    func setConnectionHold(_ value: Bool) { connectionHold.store(value, ordering: .relaxed) }
    func setMode(_ value: TransmitMode) {
        mode.store(value == .pushToTalk ? 1 : value == .continuous ? 2 : 0, ordering: .relaxed)
    }
    func setPushToTalkActive(_ active: Bool, now: Double) {
        if ptt.exchange(active, ordering: .relaxed) && !active { releaseTime.store(now.bitPattern, ordering: .relaxed) }
    }
    func setVadThresholdDb(_ db: Float) {
        silence.store(db.bitPattern, ordering: .relaxed)
        speech.store((db + 10).bitPattern, ordering: .relaxed)
    }
    func setActiveVoiceTargetId(_ id: UInt8?) { target.store(id.map(Int32.init) ?? -1, ordering: .relaxed) }

    func processAudio(db: Float, now: Double) -> (shouldTransmit: Bool, target: UInt8?) {
        let before = transmitting
        if muted.load(ordering: .relaxed) || temporaryMute.load(ordering: .relaxed) || connectionHold.load(ordering: .relaxed) {
            transmitting = false
        } else if ptt.load(ordering: .relaxed) {
            transmitting = true
        } else {
            switch mode.load(ordering: .relaxed) {
            case 1:
                transmitting = now - Double(bitPattern: releaseTime.load(ordering: .relaxed))
                    < Double(bitPattern: pttHold.load(ordering: .relaxed))
            case 2:
                transmitting = true
            default:
                let threshold = Float(bitPattern: transmitting ? silence.load(ordering: .relaxed) : speech.load(ordering: .relaxed))
                if db >= threshold { lastVoiceTime = now; transmitting = true }
                else { transmitting = before && now - lastVoiceTime < Double(bitPattern: voiceHold.load(ordering: .relaxed)) }
            }
        }
        let id = target.load(ordering: .relaxed)
        return (transmitting, id >= 0 ? UInt8(clamping: id) : nil)
    }

    func reset() {
        transmitting = false
        lastVoiceTime = -1000
        releaseTime.store(Double(-1000).bitPattern, ordering: .relaxed)
    }
}

/// Owns the Rust audio port handle; source/tap closures retain it until
/// CoreAudio releases the callbacks.
final class IOSAudioEndpoint: Sendable {
    let handle: UInt64
    init(client: MumbleClient) { handle = client.audioPortHandle() }
    deinit { swimble_audio_release(handle) }
}
