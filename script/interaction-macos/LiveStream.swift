import AppKit
import Carbon.HIToolbox
import ServiceManagement
import CoreMedia
import ScreenCaptureKit

struct FrameGate {
    private var latest: UInt64?

    mutating func accept(valid: Bool, image: Bool, complete: Bool, presentation: UInt64) -> Bool {
        guard valid, image, complete, latest.map({ presentation > $0 }) ?? true else { return false }
        latest = presentation
        return true
    }
}

struct VideoCadence {
    enum Step: Equatable {
        case deliver, replace, idle
        case schedule(at: UInt64)
    }

    let interval: UInt64
    let early: UInt64
    private var next: UInt64?
    private var pending = false

    init(interval: UInt64, early: UInt64) {
        self.interval = interval
        self.early = early
    }

    mutating func offer(at now: UInt64) -> Step {
        if pending { return .replace }
        guard let next, now + early < next else { return deliver(at: now) }
        pending = true
        return .schedule(at: next - early)
    }

    mutating func fire(at now: UInt64) -> Step {
        guard pending else { return .idle }
        pending = false
        return deliver(at: now)
    }

    private mutating func deliver(at now: UInt64) -> Step {
        next = next.flatMap { now < $0 + interval ? $0 + interval : nil } ?? now + interval
        return .deliver
    }
}

struct StreamFrame: Encodable, Sendable {
    let sequence: UInt64
    let capturedAt: UInt64
    let capturedAtMs: UInt64
    let width: Int
    let height: Int
    let jpeg: Data?

    var withoutImage: StreamFrame {
        StreamFrame(sequence: sequence, capturedAt: capturedAt, capturedAtMs: capturedAtMs, width: width, height: height, jpeg: nil)
    }
}

final class FrameSlot: @unchecked Sendable {
    private let lock = NSLock()
    private var sequence: UInt64 = 0
    private var newest: (sequence: UInt64, width: Int, height: Int, capturedAt: UInt64, encode: () -> Data?)?
    private var read = true
    private var closed = false
    private var delivered: UInt64 = 0
    private(set) var dropped: UInt64 = 0

    func close() {
        lock.withLock {
            closed = true
            newest = nil
        }
    }

    func publish(width: Int, height: Int, capturedAt: UInt64, encode: @escaping () -> Data?) {
        lock.withLock {
            guard !closed else { return }
            if !read { dropped += 1 }
            sequence += 1
            newest = (sequence, width, height, capturedAt, encode)
            read = false
        }
    }

    func latest(after: UInt64?) -> StreamFrame? {
        guard let frame = lock.withLock({ () -> (UInt64, Int, Int, UInt64, () -> Data?)? in
            let cursor = after.flatMap { $0 <= delivered ? $0 : nil }
            guard let newest, cursor.map({ newest.sequence > $0 }) ?? true else { return nil }
            read = true
            delivered = newest.sequence
            return newest
        }), let jpeg = frame.4() else { return nil }
        let age = Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) &- frame.3) / 1_000_000
        return StreamFrame(sequence: frame.0, capturedAt: frame.3, capturedAtMs: UInt64(max(0, Date.now.timeIntervalSince1970 * 1000 - age)),
                           width: frame.1, height: frame.2, jpeg: jpeg)
    }
}

final class FrameStream: NSObject, SCStreamOutput, @unchecked Sendable {
    static func cadence(_ fps: Double) -> Double? {
        fps.isFinite ? min(60, max(0.2, fps)) : nil
    }

    static func configuration(fps: Double, size: CGSize) -> SCStreamConfiguration {
        let configuration = SCStreamConfiguration()
        configuration.width = max(1, Int(size.width))
        configuration.height = max(1, Int(size.height))
        configuration.minimumFrameInterval = CMTime(seconds: 0.5 / fps, preferredTimescale: 1_000_000)
        configuration.queueDepth = 8
        configuration.capturesAudio = false
        configuration.showsCursor = false
        configuration.pixelFormat = kCVPixelFormatType_32BGRA
        configuration.ignoreShadowsSingleWindow = true
        return configuration
    }

    static let jpegLimit = 700_000

    let slot = FrameSlot()
    let startedAt = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    private let queue = DispatchQueue(label: "app.ycoding.interaction.stream", qos: .userInitiated)
    private let context = CIContext(options: [.cacheIntermediates: false])
    private var stream: SCStream?
    private var gate = FrameGate()
    private var cadence: VideoCadence
    private var pending: CMSampleBuffer?
    private var timer: DispatchSourceTimer?

    private init(fps: Double) {
        cadence = VideoCadence(interval: UInt64(1_000_000_000 / fps), early: UInt64(250_000_000 / fps))
    }

    static func start(_ target: InteractionTarget, scope: String, fps requested: Double) async throws -> FrameStream {
        guard let fps = cadence(requested), scope == "window" || scope == "display" else { throw Refusal.invalidRequest }
        guard CGPreflightScreenCaptureAccess() else { throw Refusal.permissionMissing }
        try WindowHost.verifyTarget(target)
        let shareable = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
        guard let window = shareable.windows.first(where: {
            $0.windowID == target.windowID && $0.owningApplication?.processID == target.pid
                && $0.owningApplication?.bundleIdentifier == target.bundleID
        }), window.frame.width >= 1, window.frame.height >= 1 else { throw Refusal.targetChanged }
        let filter: SCContentFilter
        let size: CGSize
        if scope == "window" {
            filter = SCContentFilter(desktopIndependentWindow: window)
            size = window.frame.size
        } else {
            guard let display = shareable.displays.first(where: { $0.frame.intersects(window.frame) }) else { throw Refusal.targetChanged }
            let own = shareable.applications.filter {
                $0.processID == getpid() || $0.bundleIdentifier.hasPrefix("app.ycoding.")
            }
            filter = SCContentFilter(display: display, excludingApplications: own, exceptingWindows: [])
            size = display.frame.size
        }
        let scale = min(2, 1280 / size.width, 1280 / size.height)
        let stream = FrameStream(fps: fps)
        let capture = SCStream(filter: filter, configuration: configuration(fps: fps, size: CGSize(width: size.width * scale,
                                                                                                    height: size.height * scale)),
                               delegate: nil)
        try capture.addStreamOutput(stream, type: .screen, sampleHandlerQueue: stream.queue)
        try await capture.startCapture()
        stream.stream = capture
        return stream
    }

    func stop() {
        slot.close()
        let capture = queue.sync { () -> SCStream? in
            timer?.cancel()
            timer = nil
            pending = nil
            defer { stream = nil }
            return stream
        }
        capture?.stopCapture { _ in }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen else { return }
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]]
        let status = (attachments?.first?[.status] as? Int).flatMap(SCFrameStatus.init(rawValue:))
        let presentation = CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(sample), timescale: 1_000_000_000,
                                              method: .roundTowardZero)
        guard presentation.isValid, presentation.value > 0,
              gate.accept(valid: CMSampleBufferIsValid(sample), image: CMSampleBufferGetImageBuffer(sample) != nil,
                          complete: status == .complete, presentation: UInt64(presentation.value)) else { return }
        switch cadence.offer(at: clock_gettime_nsec_np(CLOCK_UPTIME_RAW)) {
        case .deliver: publish(sample)
        case .replace: pending = sample
        case let .schedule(at: due):
            pending = sample
            let now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
            let timer = DispatchSource.makeTimerSource(queue: queue)
            timer.schedule(deadline: .now() + .nanoseconds(Int(due > now ? due - now : 0)))
            timer.setEventHandler { [weak self] in self?.fire() }
            self.timer?.cancel()
            self.timer = timer
            timer.resume()
        case .idle: break
        }
    }

    private func fire() {
        timer = nil
        guard cadence.fire(at: clock_gettime_nsec_np(CLOCK_UPTIME_RAW)) == .deliver, let sample = pending else { return }
        pending = nil
        publish(sample)
    }

    private func publish(_ sample: CMSampleBuffer) {
        guard let pixels = CMSampleBufferGetImageBuffer(sample) else { return }
        let time = CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(sample), timescale: 1_000_000_000, method: .roundTowardZero)
        let image = CIImage(cvPixelBuffer: pixels)
        let context = context
        slot.publish(width: CVPixelBufferGetWidth(pixels), height: CVPixelBufferGetHeight(pixels), capturedAt: UInt64(time.value)) {
            [0.6, 0.35].lazy.compactMap { quality in
                context.jpegRepresentation(of: image, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!,
                                           options: [kCGImageDestinationLossyCompressionQuality as CIImageRepresentationOption: quality])
            }.first { $0.count <= FrameStream.jpegLimit }
        }
    }
}

final class InputGuard: @unchecked Sendable {
    enum Kind: Hashable {
        case pointer, keyboard, click
    }

    struct Quiet {
        let pointer: TimeInterval
        let keyboard: TimeInterval
        let click: TimeInterval

        static let standard = Quiet(pointer: 0.3, keyboard: 0.5, click: 0.5)

        func period(_ kind: Kind) -> TimeInterval {
            switch kind {
            case .pointer: pointer
            case .keyboard: keyboard
            case .click: click
            }
        }
    }

    struct Hold: Hashable {
        fileprivate let id: UInt64
    }

    static func hidIdle(_ kind: Kind) -> TimeInterval {
        let types: [CGEventType] = switch kind {
        case .pointer: [.mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged, .scrollWheel]
        case .keyboard: [.keyDown, .keyUp, .flagsChanged]
        case .click: [.leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp]
        }
        return types.map { CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: $0) }.min() ?? .infinity
    }

    let quiet: Quiet
    private let idle: (Kind) -> TimeInterval
    private let now: () -> UInt64
    private let lock = NSLock()
    private var notBefore: UInt64 = 0
    private var stream = false
    private var counter: UInt64 = 0
    private var holds: [UInt64: () -> Void] = [:]

    init(quiet: Quiet = .standard, idle: @escaping (Kind) -> TimeInterval = InputGuard.hidIdle,
         now: @escaping () -> UInt64 = { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }) {
        self.quiet = quiet
        self.idle = idle
        self.now = now
    }

    var streaming: Bool {
        get { lock.withLock { stream } }
        set { lock.withLock { stream = newValue } }
    }

    var pictureRequiredAfter: UInt64 { lock.withLock { notBefore } }

    func requirePicture(after time: UInt64) {
        lock.withLock { notBefore = max(notBefore, time) }
    }

    func admit(capturedAt: UInt64?) throws {
        let busy = idle(.pointer) < quiet.pointer || idle(.keyboard) < quiet.keyboard || idle(.click) < quiet.click
        let stale = lock.withLock {
            capturedAt.map { $0 < notBefore } ?? stream
        }
        guard busy || stale else { return }
        trip()
        throw Refusal.staleInputContext
    }

    func inputSent() {
        requirePicture(after: now() + 1)
    }

    func hold(_ release: @escaping () -> Void) -> Hold {
        lock.withLock {
            counter += 1
            holds[counter] = release
            return Hold(id: counter)
        }
    }

    func finish(_ hold: Hold) {
        _ = lock.withLock { holds.removeValue(forKey: hold.id) }
    }

    @discardableResult
    func trip() -> Int {
        let releases = lock.withLock { () -> [() -> Void] in
            defer { holds.removeAll() }
            notBefore = max(notBefore, now() + 1)
            return Array(holds.values)
        }
        releases.forEach { $0() }
        return releases.count
    }
}

enum ShortcutAgent {
    struct Shortcut: Equatable {
        let keyCode: UInt32
        let modifiers: [String]
    }

    static let label = "app.ycoding.interaction.agent"
    #if YCODING_INTERACTION_TEST_APPROVAL
    static let notification = Notification.Name("app.ycoding.interaction.shortcut.test-approval")
    #else
    static let notification = Notification.Name("app.ycoding.interaction.shortcut")
    #endif
    static let shortcut = Shortcut(keyCode: 49, modifiers: ["control", "option", "command"])
    static let launchAgent: [String: Any] = [
        "Label": label,
        "BundleProgram": "Contents/MacOS/ycoding-interaction",
        "ProgramArguments": ["ycoding-interaction", "--shortcut-agent"],
        "RunAtLoad": true,
        "LimitLoadToSessionType": "Aqua",
        "ProcessType": "Interactive",
    ]

    @MainActor
    static func run() -> Never {
        let app = NSApplication.shared
        _ = app.setActivationPolicy(.prohibited)
        var handler: EventHandlerRef?
        var pressed = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        let installed = InstallEventHandler(GetApplicationEventTarget(), { _, _, _ in
            DistributedNotificationCenter.default().postNotificationName(ShortcutAgent.notification, object: nil, userInfo: nil,
                                                                         deliverImmediately: true)
            return noErr
        }, 1, &pressed, nil, &handler)
        var key: EventHotKeyRef?
        let modifiers = UInt32(controlKey | optionKey | cmdKey)
        let registered = RegisterEventHotKey(shortcut.keyCode, modifiers, EventHotKeyID(signature: OSType(0x5943_4943), id: 1),
                                             GetApplicationEventTarget(), OptionBits(kEventHotKeyExclusive), &key)
        guard installed == noErr, registered == noErr else {
            FileHandle.standardError.write(Data("shortcut unavailable: \(registered == noErr ? installed : registered)\n".utf8))
            _exit(registered == OSStatus(eventHotKeyExistsErr) ? 75 : 1)
        }
        app.run()
        _exit(0)
    }

    static func manage(_ action: String) -> Int32 {
        let service = SMAppService.agent(plistName: "\(label).plist")
        do {
            switch action {
            case "register": try service.register()
            case "unregister": try service.unregister()
            case "status": break
            default: return 64
            }
        } catch {
            FileHandle.standardError.write(Data("login agent \(action) failed: \(error.localizedDescription)\n".utf8))
            return 1
        }
        let status = switch service.status {
        case .enabled: "enabled"
        case .requiresApproval: "requiresApproval"
        case .notFound: "notFound"
        default: "notRegistered"
        }
        FileHandle.standardOutput.write(Data("\(status)\n".utf8))
        return 0
    }
}
