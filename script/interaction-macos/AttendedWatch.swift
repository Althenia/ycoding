import AppKit

@MainActor
final class AttendedWatch {
    private var monitor: AttendedInputMonitor
    private let target: InteractionTarget
    private let overlay: LiveOverlay
    private let effect: (InputEffect) -> Void
    private let physical: (InputGuard.Kind) -> Void
    private var events: Any?
    private var activation: NSObjectProtocol?

    init(target: InteractionTarget, mode: ControlMode, ycoding: Set<pid_t>, overlay: LiveOverlay, physical: @escaping (InputGuard.Kind) -> Void,
         effect: @escaping (InputEffect) -> Void) {
        monitor = AttendedInputMonitor(target: target.pid, helper: getpid(), mode: mode, ycoding: ycoding)
        self.target = target
        self.overlay = overlay
        self.effect = effect
        self.physical = physical
        events = NSEvent.addGlobalMonitorForEvents(matching: [.mouseMoved, .leftMouseDown, .rightMouseDown, .otherMouseDown,
                                                              .leftMouseDragged, .scrollWheel, .keyDown]) { [weak self] event in
            MainActor.assumeIsolated { self?.observe(event) }
        }
        activation = NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didActivateApplicationNotification,
                                                                       object: nil, queue: .main) { [weak self] note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            MainActor.assumeIsolated {
                guard let self, let app else { return }
                self.effect(self.monitor.activation(app.processIdentifier, bundleID: app.bundleIdentifier))
            }
        }
    }

    var suspended: Bool {
        get { monitor.suspended }
        set { monitor.suspended = newValue }
    }

    static func origin(_ event: CGEvent?) -> InputSample.Origin {
        guard let event else { return .synthetic }
        if event.getIntegerValueField(.eventSourceUnixProcessID) == Int64(getpid()) { return .own }
        return event.getIntegerValueField(.eventSourceStateID) == Int64(CGEventSourceStateID.hidSystemState.rawValue) ? .physical : .synthetic
    }

    private func owner(at location: NSPoint) -> pid_t? {
        var number = NSWindow.windowNumber(at: location, belowWindowWithWindowNumber: 0)
        if number == overlay.windowNumber { number = NSWindow.windowNumber(at: location, belowWindowWithWindowNumber: number) }
        guard number > 0, let rows = CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(number)) as? [[String: Any]] else { return nil }
        return rows.first?[kCGWindowOwnerPID as String] as? pid_t
    }

    private func observe(_ event: NSEvent) {
        let kind: InputSample.Kind = switch event.type {
        case .mouseMoved, .leftMouseDragged: .mouseMove
        case .scrollWheel: .scroll
        case .keyDown: .keyDown
        default: .mouseDown
        }
        let location = NSEvent.mouseLocation
        var pointer: pid_t?
        if kind == .mouseDown || kind == .scroll {
            pointer = owner(at: location)
        } else if kind == .mouseMove, let bounds = WindowHost.placement(target)?.bounds, let primary = NSScreen.screens.first?.frame,
                  bounds.contains(CGPoint(x: location.x, y: primary.maxY - location.y)) {
            pointer = owner(at: location)
        }
        let origin = Self.origin(event.cgEvent)
        if origin == .physical { physical(kind == .keyDown ? .keyboard : kind == .mouseDown ? .click : .pointer) }
        let sample = InputSample(kind: kind, keyCode: kind == .keyDown ? Int64(event.keyCode) : 0, origin: origin,
                                 pointerOwnerPID: pointer, frontPID: NSWorkspace.shared.frontmostApplication?.processIdentifier)
        effect(monitor.input(sample, at: clock_gettime_nsec_np(CLOCK_UPTIME_RAW)))
    }

    func stop() {
        if let events { NSEvent.removeMonitor(events) }
        events = nil
        if let activation { NSWorkspace.shared.notificationCenter.removeObserver(activation) }
        activation = nil
    }
}
