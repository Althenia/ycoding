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

    func block() { lock.withLock { blocked = true } }

    func yieldToUser() { lock.withLock { yielded = true } }

    func resume() { lock.withLock { yielded = false } }

    var isBlocked: Bool { lock.withLock { blocked } }

    func admit() throws {
        try lock.withLock {
            if blocked { throw Refusal.stopped }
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
        case .paused(.userTakeover): "Stepped back · ▶ resume"
        case .paused(.foregroundRequired): "Waiting for window focus"
        case .paused(.dialog): "Dialog needs you"
        case .paused(.captcha): "CAPTCHA needs you"
        case .paused(.sensitive): "Private field needs you"
        case .paused(.protected): "Protected app needs you"
        }
    }
}

enum PresenceMotion: String, Sendable {
    case gather, swirl, guide, stepBack, nudge, retire
}

enum PresenceTint: String, Sendable {
    case spectrum, cool, frost, amber, dark
}

enum OrbGlow: Equatable, Sendable {
    case off, animated, still
}

struct PresenceLook: Equatable, Sendable {
    let motion: PresenceMotion
    let tint: PresenceTint
    let animated: Bool

    static func of(_ phase: PresencePhase, mode: ControlMode, reduceMotion: Bool) -> PresenceLook {
        let (motion, tint): (PresenceMotion, PresenceTint) = switch phase {
        case .connecting: (.gather, .spectrum)
        case .working: mode == .showMe ? (.guide, .cool) : (.swirl, .spectrum)
        case .paused(.userTakeover): (.stepBack, .frost)
        case .paused: (.nudge, .amber)
        case .stopped: (.retire, .dark)
        }
        return PresenceLook(motion: motion, tint: tint, animated: !reduceMotion)
    }

    var glow: OrbGlow {
        if motion == .stepBack || motion == .retire { return .off }
        return animated ? .animated : .still
    }

    var glyph: String {
        switch motion {
        case .gather: "ellipsis"
        case .swirl: "play.fill"
        case .guide: "eye.fill"
        case .stepBack: "pause.fill"
        case .nudge: "exclamationmark"
        case .retire: "stop.fill"
        }
    }
}

enum PresencePresentation: Equatable, Sendable {
    case expanded, minimized, hidden
}

enum PresenceSpot {
    static let margin: CGFloat = 16

    static func clamp(_ origin: CGPoint, into visible: CGRect, size: CGSize) -> CGPoint {
        CGPoint(x: min(max(origin.x, visible.minX), visible.maxX - size.width),
                y: min(max(origin.y, visible.minY), visible.maxY - size.height))
    }

    static func origin(saved offset: CGPoint?, screen: CGRect, visible: CGRect, size: CGSize) -> CGPoint {
        guard let offset else {
            return CGPoint(x: visible.maxX - margin - size.width, y: visible.maxY - margin - size.height)
        }
        return clamp(CGPoint(x: screen.minX + offset.x, y: screen.minY + offset.y), into: visible, size: size)
    }
}

struct PresenceSpots {
    let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    func offset(display: String) -> CGPoint? {
        guard let pair = defaults.array(forKey: key(display)) as? [Double], pair.count == 2, pair.allSatisfy(\.isFinite) else { return nil }
        return CGPoint(x: pair[0], y: pair[1])
    }

    func save(_ offset: CGPoint, display: String) {
        defaults.set([Double(offset.x), Double(offset.y)], forKey: key(display))
    }

    private func key(_ display: String) -> String { "livePresence.\(display)" }
}
