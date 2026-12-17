import AppKit
import ApplicationServices

struct OverlayRequest: Decodable, Sendable {
    let kind: String
    let controlID: String?
    let label: String?
}

enum OverlayLayout {
    static func shapes(kind: String, control: CGRect, label: String?, in size: CGSize) throws -> [OverlayShape] {
        let local = CGRect(origin: .zero, size: size)
        guard size.width >= 4, size.height >= 4, local.intersects(control) else { throw Refusal.invalidRequest }
        func clamp(_ rect: CGRect) -> CGRect {
            rect.intersection(CGRect(x: 0, y: 0, width: size.width - 1, height: size.height - 1))
        }
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: min(max(x, 0), size.width - 1), y: min(max(y, 0), size.height - 1))
        }
        let frame = clamp(control)
        let text = label.map { String(OverlayShape.sanitized($0).prefix(80)) }.flatMap { $0.isEmpty ? nil : $0 }
        switch kind {
        case "pointer":
            return [OverlayShape(kind: .pointer, rect: frame, points: [], label: nil)]
        case "spotlight":
            return [OverlayShape(kind: .spotlight, rect: clamp(frame.insetBy(dx: -6, dy: -6)), points: [], label: nil)]
        case "rectangle":
            return [OverlayShape(kind: .rectangle, rect: clamp(frame.insetBy(dx: -4, dy: -4)), points: [], label: nil)]
        case "label":
            guard let text else { throw Refusal.invalidRequest }
            let height: CGFloat = 22
            let width = min(size.width - 1, CGFloat(text.count) * 7.5 + 16)
            let y = frame.minY - height - 6 >= 0 ? frame.minY - height - 6 : min(frame.maxY + 6, size.height - height - 1)
            let x = min(max(frame.minX, 0), size.width - width - 1)
            return [OverlayShape(kind: .rectangle, rect: clamp(frame.insetBy(dx: -4, dy: -4)), points: [], label: nil),
                    OverlayShape(kind: .label, rect: clamp(CGRect(x: x, y: max(y, 0), width: width, height: height)), points: [], label: text)]
        case "arrow":
            let tip = point(frame.minX - 2, frame.midY)
            return [OverlayShape(kind: .arrow, rect: .zero, points: [point(tip.x - 64, tip.y - 40), tip], label: nil)]
        case "freehand":
            let ring = frame.insetBy(dx: -8, dy: -8)
            let points = (0...32).map { step -> CGPoint in
                let angle = CGFloat(step) / 32 * 2 * .pi
                return point(ring.midX + ring.width / 2 * cos(angle), ring.midY + ring.height / 2 * sin(angle))
            }
            return [OverlayShape(kind: .freehand, rect: .zero, points: points, label: nil)]
        default:
            throw Refusal.invalidRequest
        }
    }
}

private final class OverlayView: NSView {
    var shapes: [OverlayShape] = [] { didSet { needsDisplay = true } }
    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        let accent = NSColor(srgbRed: 103 / 255, green: 215 / 255, blue: 164 / 255, alpha: 1)
        let ink = NSColor(srgbRed: 27 / 255, green: 30 / 255, blue: 35 / 255, alpha: 1)
        for shape in shapes {
            switch shape.kind {
            case .spotlight:
                let dim = NSBezierPath(rect: bounds)
                dim.append(NSBezierPath(roundedRect: shape.rect, xRadius: 6, yRadius: 6).reversed)
                NSColor.black.withAlphaComponent(0.35).setFill()
                dim.fill()
                stroke(NSBezierPath(roundedRect: shape.rect, xRadius: 6, yRadius: 6), accent, ink)
            case .rectangle:
                stroke(NSBezierPath(roundedRect: shape.rect, xRadius: 6, yRadius: 6), accent, ink)
            case .pointer:
                let ring = NSBezierPath(ovalIn: CGRect(x: shape.rect.midX - 9, y: shape.rect.midY - 9, width: 18, height: 18))
                accent.withAlphaComponent(0.35).setFill()
                ring.fill()
                stroke(ring, accent, ink)
            case .label:
                let box = NSBezierPath(roundedRect: shape.rect, xRadius: 5, yRadius: 5)
                ink.withAlphaComponent(0.92).setFill()
                box.fill()
                let attributes: [NSAttributedString.Key: Any] = [
                    .font: NSFont(name: "Geist", size: 12) ?? .systemFont(ofSize: 12, weight: .semibold),
                    .foregroundColor: NSColor(srgbRed: 242 / 255, green: 243 / 255, blue: 245 / 255, alpha: 1),
                ]
                (shape.label ?? "").draw(in: shape.rect.insetBy(dx: 8, dy: 3), withAttributes: attributes)
            case .arrow:
                guard shape.points.count == 2 else { continue }
                let (from, to) = (shape.points[0], shape.points[1])
                let line = NSBezierPath()
                line.move(to: from)
                line.line(to: to)
                let angle = atan2(to.y - from.y, to.x - from.x)
                for side in [CGFloat.pi * 0.8, -CGFloat.pi * 0.8] {
                    line.move(to: to)
                    line.line(to: CGPoint(x: to.x + 12 * cos(angle + side), y: to.y + 12 * sin(angle + side)))
                }
                stroke(line, accent, ink)
            case .freehand:
                guard let first = shape.points.first else { continue }
                let line = NSBezierPath()
                line.move(to: first)
                for point in shape.points.dropFirst() { line.line(to: point) }
                stroke(line, accent, ink)
            }
        }
    }

    private func stroke(_ path: NSBezierPath, _ color: NSColor, _ outline: NSColor) {
        path.lineCapStyle = .round
        path.lineJoinStyle = .round
        path.lineWidth = 5
        outline.setStroke()
        path.stroke()
        path.lineWidth = 3
        color.setStroke()
        path.stroke()
    }
}

@MainActor
final class LiveOverlay {
    private let target: InteractionTarget
    private let panel: NSPanel
    private let view = OverlayView()
    private var anchor: OverlayAnchor?
    private var observer: AXObserver?
    private var tokens: [(NotificationCenter, NSObjectProtocol)] = []

    init(target: InteractionTarget) {
        self.target = target
        panel = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        panel.level = .floating
        panel.ignoresMouseEvents = true
        panel.sharingType = .none
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.animationBehavior = .none
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.collectionBehavior = [.fullScreenAuxiliary, .ignoresCycle, .transient]
        panel.setAccessibilityElement(false)
        panel.contentView = view
        for (center, name) in [(NSWorkspace.shared.notificationCenter, NSWorkspace.activeSpaceDidChangeNotification),
                               (NotificationCenter.default, NSApplication.didChangeScreenParametersNotification)] {
            tokens.append((center, center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.changed() }
            }))
        }
    }

    var windowNumber: Int { panel.windowNumber }
    var visible: Bool { panel.isVisible }
    var revision: String? { anchor?.revision }

    var focus: NSPoint? {
        guard panel.isVisible, let shape = view.shapes.first else { return nil }
        let center = shape.rect == .zero ? shape.points.last ?? .zero : CGPoint(x: shape.rect.midX, y: shape.rect.midY)
        return NSPoint(x: panel.frame.minX + center.x, y: panel.frame.maxY - center.y)
    }

    func show(_ anchor: OverlayAnchor) -> Bool {
        self.anchor = anchor
        watch()
        return reproject()
    }

    @discardableResult
    func reproject() -> Bool {
        guard let anchor, let current = WindowHost.placement(target), anchor.project(onto: current, revision: anchor.revision) != nil,
              let primary = NSScreen.screens.first?.frame else {
            clear()
            return false
        }
        let bounds = current.bounds
        panel.setFrame(NSRect(x: bounds.minX, y: primary.maxY - bounds.maxY, width: bounds.width, height: bounds.height), display: false)
        view.frame = NSRect(origin: .zero, size: bounds.size)
        view.shapes = anchor.shapes
        panel.orderFrontRegardless()
        return true
    }

    private var settling = false

    func changed() {
        reproject()
        guard !settling else { return }
        settling = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) { [weak self] in
            MainActor.assumeIsolated {
                self?.settling = false
                if self?.anchor != nil { self?.reproject() }
            }
        }
    }

    func clear() {
        anchor = nil
        view.shapes = []
        panel.orderOut(nil)
        if let observer { CFRunLoopRemoveSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(observer), .commonModes) }
        observer = nil
    }

    func close() {
        clear()
        for (center, token) in tokens { center.removeObserver(token) }
        tokens = []
    }

    private func watch() {
        guard observer == nil else { return }
        let app = AXUIElementCreateApplication(target.pid)
        guard let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement],
              let window = windows.first(where: { windowID($0) == target.windowID }) else { return }
        var created: AXObserver?
        let callback: AXObserverCallback = { _, _, _, refcon in
            guard let refcon else { return }
            let overlay = Unmanaged<LiveOverlay>.fromOpaque(refcon).takeUnretainedValue()
            MainActor.assumeIsolated { overlay.changed() }
        }
        guard AXObserverCreate(target.pid, callback, &created) == .success, let created else { return }
        let refcon = Unmanaged.passUnretained(self).toOpaque()
        for name in [kAXMovedNotification, kAXResizedNotification, kAXUIElementDestroyedNotification, kAXWindowMiniaturizedNotification] {
            AXObserverAddNotification(created, window, name as CFString, refcon)
        }
        CFRunLoopAddSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(created), .commonModes)
        observer = created
    }
}
