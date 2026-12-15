// Native iOS AVAudioEngine PCM playback plugin injected into AppDelegate.swift.
// Runs directly inside UIProcess with AVAudioSession.Category.playback, bypassing WKWebView's
// out-of-process WebKit.GPU AmbientSound / Silent-Switch mute / FaceID interruption issues.

export const IWR_AUDIO_PLUGIN_SWIFT = `import Foundation
import AVFoundation
import Capacitor

enum IwrAudioSessionCoordinator {
    private static let sessionQueue = DispatchQueue(label: "com.iwremote.audio.session")
    private static let stateLock = NSLock()
    private static var remotePlaybackActive = false

    static var isRemotePlaybackActive: Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return remotePlaybackActive
    }

    static func setRemotePlaybackActive(_ active: Bool) {
        stateLock.lock()
        remotePlaybackActive = active
        stateLock.unlock()
    }

    static func configureForRemotePlayback(completion: (() -> Void)? = nil) {
        sessionQueue.async {
            let session = AVAudioSession.sharedInstance()
            try? session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
            try? session.setActive(true, options: [])
            if let completion = completion {
                DispatchQueue.main.async {
                    completion()
                }
            }
        }
    }

    static func configureForRemotePlaybackSync() {
        sessionQueue.sync {
            let session = AVAudioSession.sharedInstance()
            try? session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
            try? session.setActive(true, options: [])
        }
    }
}

@objc(IwrAudioPlugin)
public class IwrAudioPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "IwrAudioPlugin"
    public let jsName = "IwrAudio"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "enqueue", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "stop", returnType: CAPPluginReturnPromise),
    ]

    private static let maxInFlight = 8
    private static let preRollTarget = 2

    private let audioQueue = DispatchQueue(label: "com.iwremote.audio.engine", qos: .userInteractive)
    private let observerLock = NSLock()
    private var observersRegistered = false
    private var observers: [NSObjectProtocol] = []

    private var engine: AVAudioEngine?
    private var playerNode: AVAudioPlayerNode?
    private var currentFormat: AVAudioFormat?
    private var currentSampleRate: Double = 0
    private var needsRebuild = true
    private var engineStartFailed = false
    private var isPlaying = false
    private var inFlightBuffers = 0
    private var preRoll: [AVAudioPCMBuffer] = []
    private var graphGeneration: UInt64 = 0

    override public func load() {
        super.load()
        registerObserversIfNeeded()
    }

    deinit {
        observerLock.lock()
        let activeObservers = observers
        observers.removeAll()
        observersRegistered = false
        observerLock.unlock()
        for obs in activeObservers {
            NotificationCenter.default.removeObserver(obs)
        }
        IwrAudioSessionCoordinator.setRemotePlaybackActive(false)
        if let player = playerNode, player.isPlaying {
            player.stop()
        }
        if let eng = engine, eng.isRunning {
            eng.stop()
        }
    }

    private func registerObserversIfNeeded() {
        observerLock.lock()
        defer { observerLock.unlock() }
        guard !observersRegistered else { return }
        observersRegistered = true

        let nc = NotificationCenter.default
        let configObs = nc.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: nil,
            queue: nil
        ) { [weak self] note in
            guard let self = self else { return }
            let changedObj = note.object as AnyObject?
            self.audioQueue.async { [weak self] in
                guard let self = self, let eng = self.engine else { return }
                if let obj = changedObj, obj !== eng {
                    return
                }
                self.graphGeneration &+= 1
                self.preRoll.removeAll()
                if let player = self.playerNode, player.engine != nil, player.isPlaying {
                    player.stop()
                }
                if eng.isRunning {
                    eng.stop()
                }
                self.inFlightBuffers = 0
                self.isPlaying = false
                IwrAudioSessionCoordinator.setRemotePlaybackActive(false)
                self.needsRebuild = true
            }
        }

        let interruptObs = nc.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: nil,
            queue: nil
        ) { [weak self] note in
            guard let self = self,
                  let userInfo = note.userInfo,
                  let typeValue = (userInfo[AVAudioSessionInterruptionTypeKey] as? NSNumber)?.uintValue,
                  let type = AVAudioSession.InterruptionType(rawValue: typeValue) else {
                return
            }
            self.audioQueue.async { [weak self] in
                guard let self = self else { return }
                switch type {
                case .began:
                    self.graphGeneration &+= 1
                    self.preRoll.removeAll()
                    if let player = self.playerNode, player.engine != nil {
                        player.stop()
                    }
                    if let eng = self.engine, eng.isRunning {
                        eng.stop()
                    }
                    self.inFlightBuffers = 0
                    self.isPlaying = false
                    IwrAudioSessionCoordinator.setRemotePlaybackActive(false)
                    self.needsRebuild = true
                case .ended:
                    self.graphGeneration &+= 1
                    self.preRoll.removeAll()
                    self.inFlightBuffers = 0
                    self.isPlaying = false
                    IwrAudioSessionCoordinator.setRemotePlaybackActive(false)
                    self.needsRebuild = true
                    self.engineStartFailed = false
                @unknown default:
                    break
                }
            }
        }

        observers.append(configObs)
        observers.append(interruptObs)
    }

    private func configureSession() {
        IwrAudioSessionCoordinator.configureForRemotePlaybackSync()
    }

    private func ensureGraph(sampleRate: Double) -> (AVAudioEngine, AVAudioPlayerNode, AVAudioFormat)? {
        if !needsRebuild,
           let eng = engine,
           let player = playerNode,
           let format = currentFormat,
           currentSampleRate == sampleRate {
            return (eng, player, format)
        }

        graphGeneration &+= 1
        preRoll.removeAll()
        if let oldPlayer = playerNode, oldPlayer.engine != nil {
            oldPlayer.stop()
        }
        if let oldEngine = engine, oldEngine.isRunning {
            oldEngine.stop()
        }
        playerNode = nil
        engine = nil
        currentFormat = nil
        isPlaying = false
        inFlightBuffers = 0

        configureSession()
        guard let format = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: sampleRate,
            channels: 2,
            interleaved: false
        ) else {
            return nil
        }

        let eng = AVAudioEngine()
        let player = AVAudioPlayerNode()
        eng.attach(player)
        eng.connect(player, to: eng.mainMixerNode, format: format)
        eng.prepare()

        engine = eng
        playerNode = player
        currentFormat = format
        currentSampleRate = sampleRate
        needsRebuild = false
        return (eng, player, format)
    }

    @objc func enqueue(_ call: CAPPluginCall) {
        guard let pcm16 = call.getString("pcm16"),
              let frames = call.getInt("frames"),
              frames > 0, frames <= 8192 else {
            call.reject("invalid_audio_frame")
            return
        }
        let sampleRate = call.getDouble("sampleRate") ?? 48000.0
        guard sampleRate.isFinite, sampleRate >= 8000.0, sampleRate <= 192000.0 else {
            call.reject("invalid_audio_sample_rate")
            return
        }
        guard let data = Data(base64Encoded: pcm16), data.count >= frames * 4 else {
            call.reject("invalid_audio_payload")
            return
        }

        registerObserversIfNeeded()
        audioQueue.async { [weak self] in
            guard let self = self,
                  let (eng, player, format) = self.ensureGraph(sampleRate: sampleRate),
                  let buf = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)) else {
                call.reject("audio_graph_unavailable")
                return
            }
            buf.frameLength = AVAudioFrameCount(frames)
            guard let channels = buf.floatChannelData else {
                call.reject("audio_buffer_unavailable")
                return
            }
            let leftPtr = channels[0]
            let rightPtr = channels[1]
            let scale: Float = 1.0 / 32768.0
            data.withUnsafeBytes { rawBuf in
                guard let base = rawBuf.baseAddress else { return }
                let bytes = base.assumingMemoryBound(to: UInt8.self)
                for i in 0..<frames {
                    let off = i * 4
                    let lBits = UInt16(bytes[off]) | (UInt16(bytes[off + 1]) << 8)
                    let rBits = UInt16(bytes[off + 2]) | (UInt16(bytes[off + 3]) << 8)
                    leftPtr[i] = Float(Int16(bitPattern: lBits)) * scale
                    rightPtr[i] = Float(Int16(bitPattern: rBits)) * scale
                }
            }

            if !eng.isRunning || self.engineStartFailed {
                self.configureSession()
                if !eng.isRunning {
                    do {
                        try eng.start()
                        self.engineStartFailed = false
                    } catch {
                        self.needsRebuild = true
                        self.engineStartFailed = true
                        self.preRoll.removeAll()
                        call.reject("audio_engine_start_failed", nil, error)
                        return
                    }
                } else {
                    self.engineStartFailed = false
                }
            }
            call.resolve(["ok": true])

            if self.isPlaying && self.inFlightBuffers <= 0 {
                self.isPlaying = false
            }
            if self.inFlightBuffers >= Self.maxInFlight {
                self.graphGeneration &+= 1
                player.stop()
                self.preRoll.removeAll()
                self.inFlightBuffers = 0
                self.isPlaying = false
            }

            let scheduleOne: (AVAudioPCMBuffer) -> Void = { [weak self] buffer in
                guard let self = self else { return }
                let gen = self.graphGeneration
                self.inFlightBuffers += 1
                player.scheduleBuffer(buffer, completionCallbackType: .dataConsumed) { [weak self] _ in
                    self?.audioQueue.async {
                        guard let self = self, self.graphGeneration == gen else { return }
                        self.inFlightBuffers = max(0, self.inFlightBuffers - 1)
                    }
                }
            }

            if !self.isPlaying {
                self.preRoll.append(buf)
                if self.preRoll.count >= Self.preRollTarget {
                    let batch = self.preRoll
                    self.preRoll.removeAll()
                    for b in batch {
                        scheduleOne(b)
                    }
                    player.play()
                    self.isPlaying = true
                    IwrAudioSessionCoordinator.setRemotePlaybackActive(true)
                }
            } else {
                scheduleOne(buf)
                if !player.isPlaying {
                    player.play()
                }
                IwrAudioSessionCoordinator.setRemotePlaybackActive(true)
            }
        }
    }

    @objc func stop(_ call: CAPPluginCall) {
        audioQueue.async { [weak self] in
            guard let self = self else {
                call.resolve()
                return
            }
            self.graphGeneration &+= 1
            self.preRoll.removeAll()
            if let player = self.playerNode, player.engine != nil {
                player.stop()
            }
            if let eng = self.engine, eng.isRunning {
                eng.stop()
            }
            self.inFlightBuffers = 0
            self.isPlaying = false
            self.engineStartFailed = false
            IwrAudioSessionCoordinator.setRemotePlaybackActive(false)
            call.resolve()
        }
    }
}
`;
