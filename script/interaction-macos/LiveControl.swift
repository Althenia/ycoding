import CoreGraphics
import Foundation

enum ControlMode: String, Codable, Sendable {
    case background, attended, showMe = "show_me"

    init?(wire: String?) {
        guard let wire else { self = .background; return }
        self.init(rawValue: wire)
    }

    var allowsMutation: Bool { self != .showMe }
}

struct HelperCapabilities: Encodable, Equatable, Sendable {
    let protocolVersion: Int
    let modes: [ControlMode]
    let overlay: Bool
    let visual: Bool
    let inputInhibit: Bool
    let escapeChord: Bool

    private enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol", modes, overlay, visual, inputInhibit, escapeChord
    }

    struct Reply: Encodable {
        let modes: [ControlMode]
        let overlay: Bool
        let visual: Bool
        let permissions: [String: String]
    }

    func reply(accessibility: Bool, screenRecording: Bool) -> Reply {
        Reply(modes: modes, overlay: overlay, visual: visual, permissions: [
            "accessibility": accessibility ? "granted" : "missing",
            "screenRecording": screenRecording ? "granted" : "missing",
        ])
    }

    static func negotiate(_ version: Int) -> HelperCapabilities? {
        switch version {
        case 3: HelperCapabilities(protocolVersion: 3, modes: [.background], overlay: false, visual: false, inputInhibit: false, escapeChord: false)
        case 4: HelperCapabilities(protocolVersion: 4, modes: [.background, .attended, .showMe], overlay: true, visual: true,
                                   inputInhibit: true, escapeChord: true)
        default: nil
        }
    }
}

final class IntentGate: @unchecked Sendable {
    private let lock = NSLock()
    private var current: UInt64 = 0

    func raise(_ revision: UInt64) {
        lock.withLock { current = max(current, revision) }
    }

    func supersede() -> UInt64 {
        lock.withLock {
            current &+= 1
            return current
        }
    }

    func admit(_ revision: UInt64?) throws {
        try lock.withLock {
            guard let revision, revision >= current else { throw Refusal.staleIntent }
            current = revision
        }
    }
}

final class InputBarrier: @unchecked Sendable {
    private let lock = NSLock()
    private var blocked = false
    private var yielded = false

    private var inhibited = false

    func block() { lock.withLock { blocked = true } }

    func inhibit(_ enabled: Bool) { lock.withLock { inhibited = enabled } }

    func yieldToUser() { lock.withLock { yielded = true } }

    func resume() { lock.withLock { yielded = false } }

    var isBlocked: Bool { lock.withLock { blocked } }

    func admit() throws {
        try lock.withLock {
            if blocked { throw Refusal.stopped }
            if inhibited { throw Refusal.paused }
            if yielded { throw Refusal.userTakeover }
        }
    }
}

final class AttendedSession: @unchecked Sendable {
    let target: InteractionTarget
    let mode: ControlMode
    private let barrier: InputBarrier
    private let intents: IntentGate
    let inputGuard: InputGuard?
    private let lock = NSLock()
    private var inFlight = false

    init(target: InteractionTarget, mode: ControlMode, barrier: InputBarrier, intents: IntentGate, guard inputGuard: InputGuard? = nil) {
        self.target = target
        self.mode = mode
        self.barrier = barrier
        self.intents = intents
        self.inputGuard = inputGuard
    }

    func perform<T>(intent: UInt64?, capturedAt: UInt64? = nil, check: @escaping () throws -> Void,
                    input: (() throws -> Void) throws -> T) throws -> T {
        guard mode.allowsMutation else { throw Refusal.readOnly }
        try barrier.admit()
        try intents.admit(intent)
        try inputGuard?.admit(capturedAt: capturedAt)
        try lock.withLock {
            guard !inFlight else { throw Refusal.busy }
            inFlight = true
        }
        defer { lock.withLock { inFlight = false } }
        var sent = false
        do {
            let result = try input {
                guard !sent else { throw Refusal.uncertain }
                try check()
                try barrier.admit()
                try intents.admit(intent)
                try inputGuard?.admit(capturedAt: capturedAt)
                sent = true
                inputGuard?.inputSent()
            }
            guard sent else { throw Refusal.unverified }
            return result
        } catch {
            guard sent else { throw error }
            throw Refusal.uncertain
        }
    }
}

struct EscapeChord {
    private var last: UInt64?

    mutating func press(at nanoseconds: UInt64) -> Bool {
        if let last, nanoseconds >= last, nanoseconds - last <= 1_000_000_000 {
            self.last = nil
            return true
        }
        last = nanoseconds
        return false
    }
}

struct InputSample: Sendable {
    enum Kind: Sendable { case mouseMove, mouseDown, scroll, keyDown }
    enum Origin: Sendable { case own, physical, synthetic }

    let kind: Kind
    let keyCode: Int64
    let origin: Origin
    let pointerOwnerPID: pid_t?
    let frontPID: pid_t?
}

enum InputEffect: Equatable, Sendable {
    case none, takeover, stopControl
    case protected(PauseReason)
}

struct AttendedInputMonitor {
    static let escapeKey: Int64 = 53
    private static let protectedApps = ["com.apple.securityagent", "com.apple.usernotificationcenter", "com.apple.coreservices.uiagent",
                                        "com.apple.localauthentication.uiagent", "com.apple.coreauthd", "com.apple.systempreferences",
                                        "com.apple.settings", "com.apple.keychainaccess", "com.apple.passwords"]

    let target: pid_t
    let helper: pid_t
    let mode: ControlMode
    var ycoding: Set<pid_t>
    var suspended = false
    private var chord = EscapeChord()

    init(target: pid_t, helper: pid_t, mode: ControlMode, ycoding: Set<pid_t>) {
        self.target = target
        self.helper = helper
        self.mode = mode
        self.ycoding = ycoding.union([helper])
    }

    mutating func input(_ sample: InputSample, at nanoseconds: UInt64) -> InputEffect {
        if sample.origin == .own { return .none }
        if sample.kind == .keyDown, sample.keyCode == Self.escapeKey, sample.origin == .physical, chord.press(at: nanoseconds) {
            return .stopControl
        }
        if suspended || mode == .showMe { return .none }
        switch sample.kind {
        case .mouseMove: return sample.pointerOwnerPID == target ? .takeover : .none
        case .mouseDown, .scroll: return sample.pointerOwnerPID.map(ycoding.contains) == true ? .none : .takeover
        case .keyDown: return sample.frontPID.map(ycoding.contains) == true ? .none : .takeover
        }
    }

    func activation(_ pid: pid_t, bundleID: String?) -> InputEffect {
        if suspended || pid == target || ycoding.contains(pid) { return .none }
        let id = bundleID?.lowercased() ?? ""
        if Self.protectedApps.contains(where: { id == $0 || id.hasPrefix($0 + ".") }) { return .protected(.protected) }
        return mode == .showMe ? .none : .takeover
    }
}

struct WindowPlacement: Equatable, Sendable {
    let windowID: CGWindowID
    let bounds: CGRect
    let displayID: CGDirectDisplayID
    let scale: CGFloat
    let space: UInt64?
}

enum OverlayKind: String, Codable, Sendable {
    case pointer, spotlight, label, arrow, rectangle, freehand
}

struct OverlayShape: Codable, Equatable, Sendable {
    let kind: OverlayKind
    let rect: CGRect
    let points: [CGPoint]
    let label: String?

    static func sanitized(_ text: String) -> String {
        String(text.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) && $0.properties.generalCategory != .format })
    }

    func translated(by origin: CGPoint) -> OverlayShape {
        OverlayShape(kind: kind, rect: rect.offsetBy(dx: origin.x, dy: origin.y),
                     points: points.map { CGPoint(x: $0.x + origin.x, y: $0.y + origin.y) }, label: label)
    }
}

struct OverlayAnchor: Sendable {
    let placement: WindowPlacement
    let revision: String
    let shapes: [OverlayShape]

    init(placement: WindowPlacement, revision: String, shapes: [OverlayShape]) throws {
        let local = CGRect(origin: .zero, size: placement.bounds.size)
        guard !shapes.isEmpty, shapes.count <= 16 else { throw Refusal.invalidRequest }
        for shape in shapes {
            guard shape.points.count <= 256, (shape.label?.count ?? 0) <= 80,
                  shape.rect == .zero || local.contains(shape.rect),
                  shape.points.allSatisfy({ local.contains($0) }) else { throw Refusal.invalidRequest }
        }
        self.placement = placement
        self.revision = revision
        self.shapes = shapes.map { OverlayShape(kind: $0.kind, rect: $0.rect, points: $0.points, label: $0.label.map(OverlayShape.sanitized)) }
    }

    func project(onto current: WindowPlacement?, revision: String?) -> [OverlayShape]? {
        guard let current, revision == self.revision, current.windowID == placement.windowID,
              current.bounds.size == placement.bounds.size, current.displayID == placement.displayID,
              current.scale == placement.scale, current.space == placement.space else { return nil }
        return shapes.map { $0.translated(by: current.bounds.origin) }
    }
}

final class NewestOnly: @unchecked Sendable {
    private let lock = NSLock()
    private var generation: UInt64 = 0

    func begin() -> UInt64 {
        lock.withLock {
            generation &+= 1
            return generation
        }
    }

    func current(_ token: UInt64) -> Bool { lock.withLock { token == generation } }

    func cancel() { lock.withLock { generation &+= 1 } }
}

enum PresencePhase: Equatable, Sendable {
    case connecting, working, stopped
    case paused(PauseReason)
}

enum PresenceCopy {
    static func status(_ phase: PresencePhase, mode: ControlMode) -> String {
        switch phase {
        case .connecting: "Getting ready"
        case .working: mode == .showMe ? "Showing you" : "Working"
        case .stopped: "Stopped"
        case .paused(.userTakeover): "Paused. You have control"
        case .paused(.foregroundRequired): "Window needs attention"
        case .paused(.dialog): "Dialog needs you"
        case .paused(.captcha): "CAPTCHA needs you"
        case .paused(.sensitive): "Private field needs you"
        case .paused(.protected): "Protected app needs you"
        }
    }
}


enum VisualRoute: String, Sendable {
    case off, local, planner

    init(wire: String?) {
        self = wire.flatMap(VisualRoute.init(rawValue:)) ?? .off
    }
}

struct VisualCounts: Encodable, Equatable, Sendable {
    let captureStarts: UInt64
    let images: UInt64
    let imageBytes: UInt64
    let recognitions: UInt64
}

final class VisualMeter: @unchecked Sendable {
    private let lock = NSLock()
    private var starts: UInt64 = 0
    private var images: UInt64 = 0
    private var bytes: UInt64 = 0
    private var recognitions: UInt64 = 0

    func start(_ route: VisualRoute, scope: String) throws {
        guard route != .off, route == .local || scope == "window" else { throw Refusal.notAuthorized }
        lock.withLock { starts += 1 }
    }

    func deliver(_ frame: StreamFrame?, route: VisualRoute) -> StreamFrame? {
        guard let frame else { return nil }
        guard route == .planner, let jpeg = frame.jpeg else { return frame.withoutImage }
        lock.withLock {
            images += 1
            bytes += UInt64(jpeg.count)
        }
        return frame
    }

    func recognized() { lock.withLock { recognitions += 1 } }

    var counts: VisualCounts {
        lock.withLock { VisualCounts(captureStarts: starts, images: images, imageBytes: bytes, recognitions: recognitions) }
    }
}

enum PillPhase: String, Decodable, Sendable {
    case idle, listening, speaking, reading, acting, drawing, waiting, failed, done
}

struct PillStatus: Decodable, Equatable, Sendable {
    static let textLimit = 160

    let phase: PillPhase
    let text: String
    let level: Double?
    let decision: Bool?
    let voice: Bool?

    init(phase: PillPhase, text: String, level: Double?, decision: Bool? = nil, voice: Bool? = nil) {
        self.phase = phase
        self.text = text
        self.level = level
        self.decision = decision
        self.voice = voice
    }

    var sanitized: PillStatus? {
        let clean = OverlayShape.sanitized(text).replacingOccurrences(of: "\n", with: " ").trimmingCharacters(in: .whitespaces)
        guard clean.count <= Self.textLimit, level.map({ $0.isFinite && (0...1).contains($0) }) ?? true else { return nil }
        return PillStatus(phase: phase, text: clean, level: level, decision: decision, voice: voice)
    }
}

enum PillEdge: Equatable, Sendable {
    case off, running, frozen, still
}

struct PillModel: Equatable, Sendable {
    var grant: ControlMode?
    var phase = PresencePhase.connecting
    var status: PillStatus?
    var listening = false
    var startingVoice = false
    var draft = false
    var focused = false
    private(set) var open = false

    var wantsOpen: Bool { grant != nil || listening || status.map { $0.phase != .idle } == true }

    mutating func settle() {
        open = wantsOpen || open && (draft || focused)
    }

    var paused: Bool { if case .paused = phase { grant != nil } else { false } }

    var line: String {
        if grant == .background {
            let prefix = paused ? "Paused. " : ""
            if let status, status.decision == true { return prefix + status.text }
            if startingVoice { return prefix + "Starting voice…" }
            if let status, status.phase == .listening || status.phase == .failed {
                return prefix + status.text
            }
        }
        if paused, let grant { return PresenceCopy.status(phase, mode: grant) }
        if let status, !status.text.isEmpty { return status.text }
        if let grant { return PresenceCopy.status(phase, mode: grant) }
        return listening ? "Listening…" : ""
    }

    var glyph: String? {
        if paused { return "pause.fill" }
        switch status?.phase {
        case .listening?, .speaking?: return nil
        case .reading?: return "text.viewfinder"
        case .drawing?: return "pencil.tip"
        case .waiting?: return "hand.raised"
        case .failed?: return "exclamationmark.triangle"
        case .done?: return "checkmark"
        case .acting?, .idle?, nil: return listening && status == nil ? nil : grant == .showMe ? "eye" : "cursorarrow.motionlines"
        }
    }

    var placeholder: String {
        guard open else { return "Control computer" }
        if paused { return "Type a new instruction" }
        return listening ? "Listening…" : "Ask a follow-up"
    }

    func edge(reduceMotion: Bool) -> PillEdge {
        guard open, grant != nil || listening || status != nil else { return .off }
        if paused { return .frozen }
        return reduceMotion ? .still : .running
    }
}

struct PillAnchor: Codable, Equatable, Sendable {
    let display: String
    let x: Double
    let y: Double

    var valid: Bool { [x, y].allSatisfy { $0.isFinite && (0...1).contains($0) } && !display.isEmpty }
}

enum PillGeometry {
    static let compact = CGSize(width: 302, height: 46)
    static let expanded = CGSize(width: 444, height: 110)
    static let compactRadius: CGFloat = 24
    static let expandedRadius: CGFloat = 31
    static let side: CGFloat = 16
    static let margins = (horizontal: CGFloat(12), top: CGFloat(7), bottom: CGFloat(9))
    static let dragThreshold: CGFloat = 4
    static let duration = 0.43
    static let glow: CGFloat = 30

    static func rim(open: CGFloat) -> CGFloat { 1 + 0.85 * min(max(open, 0), 1) }

    static func ease(_ time: Double) -> Double {
        let (x1, y1, x2, y2) = (0.22, 0.85, 0.25, 1.0)
        func curve(_ t: Double, _ a: Double, _ b: Double) -> Double { 3 * a * t * (1 - t) * (1 - t) + 3 * b * t * t * (1 - t) + t * t * t }
        let time = min(max(time, 0), 1)
        var low = 0.0
        var high = 1.0
        for _ in 0..<32 {
            let mid = (low + high) / 2
            if curve(mid, x1, x2) < time { low = mid } else { high = mid }
        }
        return curve((low + high) / 2, y1, y2)
    }

    static func topOffset(in visible: CGRect) -> CGFloat { min(16, visible.height * 0.04) }

    static func size(open: Bool, visible: CGRect) -> CGSize {
        let size = open ? expanded : compact
        return CGSize(width: max(1, min(size.width, visible.width - side * 2)), height: size.height)
    }

    static func frame(anchor: PillAnchor?, open: Bool, visible: CGRect) -> CGRect {
        let size = size(open: open, visible: visible)
        let center = anchor.map { visible.minX + CGFloat($0.x) * visible.width } ?? visible.midX
        let top = anchor.map { visible.maxY - CGFloat($0.y) * visible.height } ?? visible.maxY - topOffset(in: visible)
        return fit(CGRect(x: center - size.width / 2, y: top - size.height, width: size.width, height: size.height), into: visible)
    }

    static func fit(_ frame: CGRect, into visible: CGRect) -> CGRect {
        let dx = min(margins.horizontal, max(0, (visible.width - frame.width) / 2))
        let spare = max(0, visible.height - frame.height)
        let top = min(margins.top, spare * margins.top / (margins.top + margins.bottom))
        let bottom = min(margins.bottom, spare * margins.bottom / (margins.top + margins.bottom))
        let area = CGRect(x: visible.minX + dx, y: visible.minY + bottom, width: visible.width - 2 * dx, height: visible.height - top - bottom)
        return CGRect(x: min(max(frame.minX, area.minX), area.maxX - frame.width),
                      y: min(max(frame.minY, area.minY), area.maxY - frame.height), width: frame.width, height: frame.height)
    }

    static func anchor(_ frame: CGRect, display: String, visible: CGRect) -> PillAnchor {
        PillAnchor(display: display, x: Double(min(max((frame.midX - visible.minX) / visible.width, 0), 1)),
                   y: Double(min(max((visible.maxY - frame.maxY) / visible.height, 0), 1)))
    }
}

struct PillPlacements {
    private static let key = "livePill.anchor.v1"
    private static let displaysKey = "livePill.anchors.v2"
    private let load: (String) -> Any?
    private let store: (String, Any) -> Void
    private let remove: (String) -> Void

    init(load: @escaping (String) -> Any?, store: @escaping (String, Any) -> Void, remove: @escaping (String) -> Void) {
        self.load = load
        self.store = store
        self.remove = remove
    }

    init(defaults: UserDefaults = .standard) {
        self.init(load: { defaults.object(forKey: $0) }, store: { defaults.set($1, forKey: $0) }, remove: { defaults.removeObject(forKey: $0) })
    }

    private func decoded(_ data: Data?) -> PillAnchor? {
        guard let data, let anchor = try? JSONDecoder().decode(PillAnchor.self, from: data), anchor.valid else { return nil }
        return anchor
    }

    private func perDisplay() -> [String: Data] {
        var spots = load(Self.displaysKey) as? [String: Data] ?? [:]
        if spots.isEmpty, let last = decoded(load(Self.key) as? Data), let data = try? JSONEncoder().encode(last) {
            spots[last.display] = data
        }
        return spots
    }

    func anchor() -> PillAnchor? { decoded(load(Self.key) as? Data) }

    func anchor(among displays: [String]) -> PillAnchor? {
        if let last = anchor(), displays.contains(last.display) { return last }
        let spots = perDisplay()
        for display in displays {
            if let spot = decoded(spots[display]), spot.display == display { return spot }
        }
        return nil
    }

    func save(_ anchor: PillAnchor) {
        guard anchor.valid, let data = try? JSONEncoder().encode(anchor) else { return }
        var spots = perDisplay()
        spots[anchor.display] = data
        store(Self.displaysKey, spots)
        store(Self.key, data)
    }

    func reset() {
        remove(Self.key)
        remove(Self.displaysKey)
    }
}
