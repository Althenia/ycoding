import AppKit
import ApplicationServices

struct OverlayPoint: Decodable, Equatable, Sendable {
    let x: Double
    let y: Double
}

struct OverlayRequest: Decodable, Sendable {
    let kind: String
    let controlID: String?
    let label: String?
    let points: [OverlayPoint]?
    let id: String?
    let expiresMs: Int?
}

enum Ink {
    static let color = NSColor(srgbRed: 255 / 255, green: 223 / 255, blue: 142 / 255, alpha: 1)
    static let shadow = NSColor(srgbRed: 29 / 255, green: 7 / 255, blue: 28 / 255, alpha: 0.6)
    static let width: CGFloat = 3.3
    static let labelHeight: CGFloat = 32

    static var labelFont: NSFont {
        NSFont(name: "Noteworthy-Bold", size: 24) ?? NSFont(name: "BradleyHandITCTT-Bold", size: 24) ?? .systemFont(ofSize: 24, weight: .bold)
    }

    static func labelWidth(_ text: String) -> CGFloat {
        ceil((text as NSString).size(withAttributes: [.font: labelFont]).width) + 8
    }

    static func length(_ points: [CGPoint]) -> CGFloat {
        zip(points, points.dropFirst()).reduce(0) { $0 + hypot($1.1.x - $1.0.x, $1.1.y - $1.0.y) }
    }

    static func prefix(_ points: [CGPoint], fraction: CGFloat) -> [CGPoint] {
        guard let first = points.first else { return [] }
        let fraction = min(max(fraction, 0), 1)
        if fraction >= 1 { return points }
        var remaining = length(points) * fraction
        var result = [first]
        for (from, to) in zip(points, points.dropFirst()) {
            let span = hypot(to.x - from.x, to.y - from.y)
            if remaining >= span {
                result.append(to)
                remaining -= span
                continue
            }
            if remaining > 0, span > 0 {
                let t = remaining / span
                result.append(CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t))
            }
            break
        }
        return result
    }

    static func smooth(_ points: [CGPoint], samples: Int = 8) -> [CGPoint] {
        guard points.count > 2 else { return points }
        let samples = points.count > 64 ? min(samples, 2) : samples
        var result: [CGPoint] = []
        for index in 0..<(points.count - 1) {
            let p0 = points[max(index - 1, 0)], p1 = points[index], p2 = points[index + 1], p3 = points[min(index + 2, points.count - 1)]
            for step in 0..<samples {
                let t = CGFloat(step) / CGFloat(samples), t2 = t * t, t3 = t2 * t
                func axis(_ a: CGFloat, _ b: CGFloat, _ c: CGFloat, _ d: CGFloat) -> CGFloat {
                    0.5 * (2 * b + (c - a) * t + (2 * a - 5 * b + 4 * c - d) * t2 + (3 * b - a - 3 * c + d) * t3)
                }
                result.append(CGPoint(x: axis(p0.x, p1.x, p2.x, p3.x), y: axis(p0.y, p1.y, p2.y, p3.y)))
            }
        }
        result.append(points[points.count - 1])
        return result
    }

    static func bezier(_ p0: CGPoint, _ c1: CGPoint, _ c2: CGPoint, _ p1: CGPoint, steps: Int = 16) -> [CGPoint] {
        (1...steps).map { step in
            let t = CGFloat(step) / CGFloat(steps), u = 1 - t
            return CGPoint(x: u * u * u * p0.x + 3 * u * u * t * c1.x + 3 * u * t * t * c2.x + t * t * t * p1.x,
                           y: u * u * u * p0.y + 3 * u * u * t * c1.y + 3 * u * t * t * c2.y + t * t * t * p1.y)
        }
    }

    static func quadratic(_ p0: CGPoint, _ c: CGPoint, _ p1: CGPoint, steps: Int = 12) -> [CGPoint] {
        (1...steps).map { step in
            let t = CGFloat(step) / CGFloat(steps), u = 1 - t
            return CGPoint(x: u * u * p0.x + 2 * u * t * c.x + t * t * p1.x, y: u * u * p0.y + 2 * u * t * c.y + t * t * p1.y)
        }
    }

    static func ring(around target: CGRect) -> [CGPoint] {
        let a = target.width / 2 + 13, b = target.height / 2 + 11
        func p(_ dx: CGFloat, _ dy: CGFloat) -> CGPoint { CGPoint(x: target.midX + dx, y: target.midY + dy) }
        func reflect(_ control: CGPoint, about joint: CGPoint) -> CGPoint { CGPoint(x: 2 * joint.x - control.x, y: 2 * joint.y - control.y) }
        let start = p(-a * 0.56, -b + 2)
        let first = (p(-a * 0.04, -b - 5), p(a * 0.89, -b - 3), p(a, -3))
        let second = (reflect(first.1, about: first.2), p(a * 0.43, b + 4), p(-a * 0.16, b))
        let third = (p(-a * 0.75, b - 1), p(-a - 4, b * 0.57), p(-a, -2))
        let fourth = (reflect(third.1, about: third.2), p(-a * 0.41, -b - 5), p(a * 0.34, -b + 1))
        return [start] + bezier(start, first.0, first.1, first.2) + bezier(first.2, second.0, second.1, second.2)
            + bezier(second.2, third.0, third.1, third.2) + bezier(third.2, fourth.0, fourth.1, fourth.2)
    }

    static func arrow(from tail: CGPoint, to tip: CGPoint) -> (shaft: [CGPoint], head: [CGPoint]) {
        let span = hypot(tip.x - tail.x, tip.y - tail.y)
        guard span > 0 else { return ([tip], [tip]) }
        let u = CGPoint(x: (tip.x - tail.x) / span, y: (tip.y - tail.y) / span)
        let n = CGPoint(x: -u.y, y: u.x)
        func at(_ along: CGFloat, _ across: CGFloat) -> CGPoint { CGPoint(x: tip.x + u.x * along + n.x * across, y: tip.y + u.y * along + n.y * across) }
        let start = at(-span, 8)
        let shaft = [start] + quadratic(start, at(-span * 0.49, -9), tip).dropLast() + [tip]
        let headStart = at(-13, -10)
        let head = [headStart] + quadratic(headStart, at(-6, -3), at(1, 0), steps: 6) + [at(-13, 8)]
        return (shaft, head)
    }
}

enum Reveal {
    static let duration: TimeInterval = 1.12

    private static func window(_ kind: OverlayKind) -> (delay: TimeInterval, length: TimeInterval)? {
        switch kind {
        case .freehand: (0, 0.7)
        case .arrow: (0.51, 0.47)
        case .label: (0.84, 0.28)
        case .pointer, .spotlight, .rectangle: nil
        }
    }

    static func fraction(_ kind: OverlayKind, elapsed: TimeInterval, reducedMotion: Bool = false) -> CGFloat {
        guard !reducedMotion, let (delay, length) = window(kind) else { return 1 }
        if elapsed <= delay { return 0 }
        if elapsed >= delay + length { return 1 }
        let t = (elapsed - delay) / length
        return CGFloat(1 - (1 - t) * (1 - t))
    }
}

struct OverlayLayer: Equatable {
    let id: String
    var shapes: [OverlayShape]
    var shownAt: TimeInterval
    var expiresAt: TimeInterval?
}

struct OverlayModel {
    static let maximumLayers = 8
    static let maximumStrokes = 64
    static let maximumPoints = 2048

    private(set) var layers: [OverlayLayer] = []
    private(set) var pen: [[CGPoint]] = []
    private(set) var penActive = false
    private var area = CGSize.zero
    private var drawing = false

    var isEmpty: Bool { layers.isEmpty && pen.isEmpty }

    var nextExpiry: TimeInterval? { layers.compactMap(\.expiresAt).min() }

    mutating func show(id: String?, shapes: [OverlayShape], at now: TimeInterval, expiresMs: Int?) {
        let layer = OverlayLayer(id: id ?? "", shapes: shapes, shownAt: now, expiresAt: expiresMs.map { now + Double($0) / 1000 })
        if let index = layers.firstIndex(where: { $0.id == layer.id }) {
            layers[index] = layer
        } else {
            layers.append(layer)
            if layers.count > Self.maximumLayers { layers.removeFirst(layers.count - Self.maximumLayers) }
        }
    }

    mutating func clear(id: String) { layers.removeAll { $0.id == id } }

    mutating func clearLayers() { layers = [] }

    mutating func expire(at now: TimeInterval) { layers.removeAll { $0.expiresAt.map { $0 <= now } ?? false } }

    mutating func beginPen(in size: CGSize) {
        area = size
        penActive = true
    }

    mutating func endPen() {
        strokeEnded()
        penActive = false
    }

    mutating func strokeBegan(_ point: CGPoint) {
        guard penActive else { return }
        drawing = true
        pen.append([clamped(point)])
        if pen.count > Self.maximumStrokes { pen.removeFirst(pen.count - Self.maximumStrokes) }
    }

    mutating func strokeMoved(_ point: CGPoint) {
        guard penActive, drawing, var stroke = pen.popLast() else { return }
        let next = clamped(point)
        if let last = stroke.last, hypot(next.x - last.x, next.y - last.y) >= 2, stroke.count < Self.maximumPoints { stroke.append(next) }
        pen.append(stroke)
    }

    mutating func strokeEnded() { drawing = false }

    mutating func undo() {
        drawing = false
        _ = pen.popLast()
    }

    mutating func clear() {
        layers = []
        pen = []
        penActive = false
        drawing = false
    }

    private func clamped(_ point: CGPoint) -> CGPoint {
        CGPoint(x: min(max(point.x, 0), max(area.width - 1, 0)), y: min(max(point.y, 0), max(area.height - 1, 0)))
    }
}

enum OverlayLayout {
    static func shapes(kind: String, control: CGRect?, label: String?, points: [OverlayPoint]? = nil, in size: CGSize) throws -> [OverlayShape] {
        guard size.width >= 4, size.height >= 4 else { throw Refusal.invalidRequest }
        let local = CGRect(origin: .zero, size: size)
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: min(max(x, 0), size.width - 1), y: min(max(y, 0), size.height - 1))
        }
        func clamp(_ rect: CGRect) -> CGRect {
            rect.intersection(CGRect(x: 0, y: 0, width: size.width - 1, height: size.height - 1))
        }
        let text = label.map { String(OverlayShape.sanitized($0).prefix(80)) }.flatMap { $0.isEmpty ? nil : $0 }
        var explicit: [CGPoint]?
        if let points {
            let counts = ["pointer": 1...1, "label": 1...1, "freehand": 2...256, "arrow": 2...256, "rectangle": 2...256, "circle": 2...256, "underline": 2...256]
            guard let allowed = counts[kind], allowed.contains(points.count),
                  points.allSatisfy({ $0.x.isFinite && $0.y.isFinite && (0.0...1.0).contains($0.x) && (0.0...1.0).contains($0.y) }) else {
                throw Refusal.invalidRequest
            }
            explicit = points.map { point(CGFloat($0.x) * (size.width - 1), CGFloat($0.y) * (size.height - 1)) }
        }
        let frame: CGRect
        if let explicit {
            let box = explicit.reduce(CGRect.null) { $0.union(CGRect(origin: $1, size: .zero)) }
            frame = clamp(CGRect(x: box.midX - max(box.width, 8) / 2, y: box.midY - max(box.height, 8) / 2, width: max(box.width, 8), height: max(box.height, 8)))
        } else {
            guard let control, local.intersects(control) else { throw Refusal.invalidRequest }
            frame = clamp(control)
        }

        func guide(around halo: CGRect, caption: String) -> [OverlayShape] {
            let width = min(Ink.labelWidth(caption), size.width - 1)
            let height = Ink.labelHeight
            let gap: CGFloat = 8
            let reach: CGFloat = 36
            func guided(_ rect: CGRect, tail: CGPoint, tip: CGPoint) -> [OverlayShape] {
                [OverlayShape(kind: .arrow, rect: .zero, points: [point(tail.x, tail.y), point(tip.x, tip.y)], label: nil),
                 OverlayShape(kind: .label, rect: clamp(rect), points: [], label: caption)]
            }
            let right = CGRect(x: halo.maxX + gap + reach, y: max(frame.midY - 52, 0), width: width, height: height)
            if right.maxX <= size.width - 1 {
                return guided(right, tail: CGPoint(x: right.minX + min(63, width / 2), y: right.maxY + 4), tip: CGPoint(x: halo.maxX + gap, y: frame.midY))
            }
            let left = CGRect(x: halo.minX - gap - reach - width, y: max(frame.midY - 52, 0), width: width, height: height)
            if left.minX >= 0 {
                return guided(left, tail: CGPoint(x: left.maxX - min(63, width / 2), y: left.maxY + 4), tip: CGPoint(x: halo.minX - gap, y: frame.midY))
            }
            let x = min(max(frame.midX - width / 2, 0), size.width - 1 - width)
            let above = CGRect(x: x, y: halo.minY - 40 - height, width: width, height: height)
            if above.minY >= 0 {
                return guided(above, tail: CGPoint(x: above.midX, y: above.maxY + 4), tip: CGPoint(x: frame.midX, y: halo.minY - 6))
            }
            let below = CGRect(x: x, y: min(halo.maxY + 40, size.height - 1 - height), width: width, height: height)
            return guided(below, tail: CGPoint(x: below.midX, y: below.minY - 4), tip: CGPoint(x: frame.midX, y: min(halo.maxY + 6, below.minY - 4)))
        }

        func ring() -> OverlayShape {
            OverlayShape(kind: .freehand, rect: .zero, points: Ink.ring(around: frame).map { point($0.x, $0.y) }, label: nil)
        }
        let halo = frame.insetBy(dx: -13, dy: -11)
        switch kind {
        case "pointer":
            return [OverlayShape(kind: .pointer, rect: frame, points: [], label: nil)]
        case "spotlight":
            guard explicit == nil else { throw Refusal.invalidRequest }
            return [OverlayShape(kind: .spotlight, rect: clamp(frame.insetBy(dx: -6, dy: -6)), points: [], label: nil)]
        case "rectangle":
            return [OverlayShape(kind: .rectangle, rect: explicit == nil ? clamp(frame.insetBy(dx: -4, dy: -4)) : frame, points: [], label: nil)]
        case "label":
            guard let text else { throw Refusal.invalidRequest }
            if let at = explicit?.first {
                let width = min(Ink.labelWidth(text), size.width - 1)
                let rect = CGRect(x: min(at.x, size.width - 1 - width), y: min(max(at.y - Ink.labelHeight / 2, 0), size.height - 1 - Ink.labelHeight),
                                  width: width, height: Ink.labelHeight)
                return [OverlayShape(kind: .label, rect: rect, points: [], label: text)]
            }
            return guide(around: frame.insetBy(dx: -4, dy: -4), caption: text)
        case "arrow":
            if let explicit {
                guard let tail = explicit.first, let tip = explicit.last, tail != tip else { throw Refusal.invalidRequest }
                return [OverlayShape(kind: .arrow, rect: .zero, points: [tail, tip], label: nil)]
            }
            let tip = point(frame.minX - 2, frame.midY)
            return [OverlayShape(kind: .arrow, rect: .zero, points: [point(tip.x - 64, tip.y - 40), tip], label: nil)]
        case "freehand":
            return [explicit.map { OverlayShape(kind: .freehand, rect: .zero, points: $0, label: nil) } ?? ring()]
        case "circle":
            return [ring()] + (text.map { guide(around: halo, caption: $0) } ?? [])
        case "underline":
            let stroke: [CGPoint]
            if let explicit {
                stroke = explicit
            } else {
                let y = frame.maxY + 7
                let wobble: [CGFloat] = [0, 2.5, -1, 2, 0]
                stroke = Ink.smooth(wobble.enumerated().map { index, offset in
                    point(frame.minX - 4 + (frame.width + 8) * CGFloat(index) / CGFloat(wobble.count - 1), y + offset)
                })
            }
            let band = frame.insetBy(dx: -4, dy: 0)
            return [OverlayShape(kind: .freehand, rect: .zero, points: stroke, label: nil)]
                + (text.map { guide(around: CGRect(x: band.minX, y: frame.minY, width: band.width, height: frame.height + 16), caption: $0) } ?? [])
        default:
            throw Refusal.invalidRequest
        }
    }
}

final class OverlayCanvas: NSView {
    var model = OverlayModel() { didSet { needsDisplay = true } }
    var reducedMotion = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
    var clock: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    var penChanged: (() -> Void)?
    private var fixedNow: TimeInterval?

    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    var revealing: Bool {
        let now = clock()
        return !reducedMotion && model.layers.contains { now - $0.shownAt < Reveal.duration }
    }

    func render(at now: TimeInterval) -> NSBitmapImageRep {
        fixedNow = now
        defer { fixedNow = nil }
        let rep = bitmapImageRepForCachingDisplay(in: bounds)!
        cacheDisplay(in: bounds, to: rep)
        return rep
    }

    override func mouseDown(with event: NSEvent) {
        model.strokeBegan(convert(event.locationInWindow, from: nil))
        needsDisplay = true
    }

    override func mouseDragged(with event: NSEvent) {
        model.strokeMoved(convert(event.locationInWindow, from: nil))
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        model.strokeEnded()
        needsDisplay = true
        penChanged?()
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        let now = fixedNow ?? clock()
        for layer in model.layers {
            let elapsed = now - layer.shownAt
            for shape in layer.shapes { draw(shape, elapsed: elapsed, in: context) }
        }
        for stroke in model.pen { drawStroke(Ink.smooth(stroke), in: context) }
    }

    private func inked(_ context: CGContext, _ body: () -> Void) {
        context.saveGState()
        context.setShadow(offset: CGSize(width: 0, height: -1), blur: 2, color: Ink.shadow.cgColor)
        context.setStrokeColor(Ink.color.cgColor)
        context.setLineWidth(Ink.width)
        context.setLineCap(.round)
        context.setLineJoin(.round)
        body()
        context.restoreGState()
    }

    private func drawStroke(_ points: [CGPoint], in context: CGContext) {
        guard let first = points.first else { return }
        inked(context) {
            context.beginPath()
            context.move(to: first)
            if points.count == 1 { context.addLine(to: CGPoint(x: first.x + 0.1, y: first.y + 0.1)) }
            for point in points.dropFirst() { context.addLine(to: point) }
            context.strokePath()
        }
    }

    private func draw(_ shape: OverlayShape, elapsed: TimeInterval, in context: CGContext) {
        let fraction = Reveal.fraction(shape.kind, elapsed: elapsed, reducedMotion: reducedMotion)
        guard fraction > 0 else { return }
        switch shape.kind {
        case .spotlight:
            context.saveGState()
            context.addRect(bounds)
            context.addPath(CGPath(roundedRect: shape.rect, cornerWidth: 6, cornerHeight: 6, transform: nil))
            context.setFillColor(NSColor.black.withAlphaComponent(0.35).cgColor)
            context.fillPath(using: .evenOdd)
            context.restoreGState()
            inked(context) { context.addPath(CGPath(roundedRect: shape.rect, cornerWidth: 6, cornerHeight: 6, transform: nil)); context.strokePath() }
        case .rectangle:
            inked(context) { context.addPath(CGPath(roundedRect: shape.rect, cornerWidth: 6, cornerHeight: 6, transform: nil)); context.strokePath() }
        case .pointer:
            let ring = CGRect(x: shape.rect.midX - 9, y: shape.rect.midY - 9, width: 18, height: 18)
            context.saveGState()
            context.setFillColor(Ink.color.withAlphaComponent(0.35).cgColor)
            context.fillEllipse(in: ring)
            context.restoreGState()
            inked(context) { context.strokeEllipse(in: ring) }
        case .freehand:
            drawStroke(Ink.prefix(Ink.smooth(shape.points), fraction: fraction), in: context)
        case .arrow:
            guard shape.points.count == 2 else { return }
            let (shaft, head) = Ink.arrow(from: shape.points[0], to: shape.points[1])
            drawStroke(Ink.prefix(shaft, fraction: min(fraction / 0.8, 1)), in: context)
            if fraction > 0.8 { drawStroke(Ink.prefix(head, fraction: (fraction - 0.8) / 0.2), in: context) }
        case .label:
            context.saveGState()
            context.setAlpha(fraction)
            context.translateBy(x: shape.rect.minX, y: shape.rect.midY + 7 * (1 - fraction))
            context.rotate(by: -6 * .pi / 180)
            context.setShadow(offset: CGSize(width: 0, height: -1), blur: 2, color: Ink.shadow.cgColor)
            (shape.label ?? "").draw(at: CGPoint(x: 0, y: -Ink.labelHeight / 2), withAttributes: [.font: Ink.labelFont, .foregroundColor: Ink.color])
            context.restoreGState()
        }
    }
}

extension UserDefaults {
    @objc dynamic var ScreenHighlights: Bool { object(forKey: "ScreenHighlights") as? Bool ?? true }
}

@MainActor
final class LiveOverlay {
    private let highlights: UserDefaults
    private var highlightWatch: NSKeyValueObservation?
    private let target: InteractionTarget
    private let placement: (InteractionTarget) -> WindowPlacement?
    private let panel: NSPanel
    private let canvas = OverlayCanvas()
    private var announcedPen = false
    var penChanged: ((Bool) -> Void)?
    private var anchor: OverlayAnchor?
    private var penPlacement: WindowPlacement?
    private var observer: AXObserver?
    private var tokens: [(NotificationCenter, NSObjectProtocol)] = []
    private var ticker: Timer?
    private var expiry: Timer?

    init(target: InteractionTarget, placement: @escaping (InteractionTarget) -> WindowPlacement? = WindowHost.placement,
         highlights: UserDefaults = .standard) {
        self.highlights = highlights
        self.target = target
        self.placement = placement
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
        panel.contentView = canvas
        for (center, name) in [(NSWorkspace.shared.notificationCenter, NSWorkspace.activeSpaceDidChangeNotification),
                               (NotificationCenter.default, NSApplication.didChangeScreenParametersNotification)] {
            tokens.append((center, center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.changed() }
            }))
        }
        highlightWatch = highlights.observe(\.ScreenHighlights) { [weak self] _, _ in
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.hideHighlightsIfOff() } }
        }
    }

    private func hideHighlightsIfOff() {
        guard !highlights.ScreenHighlights else { return }
        canvas.model.clearLayers()
        anchor = nil
        canvas.needsDisplay = true
        hideIfEmpty()
        schedule()
    }

    var windowNumber: Int { panel.windowNumber }
    var visible: Bool { panel.isVisible }
    var revision: String? { anchor?.revision }
    var penActive: Bool { canvas.model.penActive }
    var penStrokeCount: Int { canvas.model.pen.count }
    var passesPointer: Bool { panel.ignoresMouseEvents }

    var focus: NSPoint? {
        guard panel.isVisible, let shape = canvas.model.layers.last?.shapes.first else { return nil }
        let center = shape.rect == .zero ? shape.points.last ?? .zero : CGPoint(x: shape.rect.midX, y: shape.rect.midY)
        return NSPoint(x: panel.frame.minX + center.x, y: panel.frame.maxY - center.y)
    }

    func show(_ anchor: OverlayAnchor, id: String? = nil, expiresMs: Int? = nil) -> Bool {
        guard highlights.ScreenHighlights else {
            hideHighlightsIfOff()
            return false
        }
        if let current = self.anchor, current.revision != anchor.revision || current.placement != anchor.placement { canvas.model.clearLayers() }
        self.anchor = anchor
        canvas.model.show(id: id, shapes: anchor.shapes, at: canvas.clock(), expiresMs: expiresMs)
        watch()
        guard reproject() else { return false }
        schedule()
        return true
    }

    @discardableResult
    func beginPen() -> Bool {
        guard let placement = placement(target) else { return false }
        if let penPlacement, !Self.same(penPlacement, placement) { canvas.model.clear() }
        penPlacement = placement
        canvas.model.beginPen(in: placement.bounds.size)
        panel.ignoresMouseEvents = false
        announcePen()
        watch()
        return reproject()
    }

    func endPen() {
        canvas.model.endPen()
        panel.ignoresMouseEvents = true
        announcePen()
        hideIfEmpty()
    }

    private func announcePen() {
        let active = canvas.model.penActive
        guard active != announcedPen else { return }
        announcedPen = active
        penChanged?(active)
    }

    func undo() {
        canvas.model.undo()
        hideIfEmpty()
    }

    @discardableResult
    func reproject() -> Bool {
        guard let current = placement(target), let primary = NSScreen.screens.first?.frame else {
            clear()
            return false
        }
        let layersValid = anchor.map { $0.project(onto: current, revision: $0.revision) != nil } ?? canvas.model.layers.isEmpty
        let penValid = penPlacement.map { Self.same($0, current) } ?? canvas.model.pen.isEmpty
        guard layersValid, penValid, !canvas.model.isEmpty || canvas.model.penActive else {
            clear()
            return false
        }
        let bounds = current.bounds
        panel.setFrame(NSRect(x: bounds.minX, y: primary.maxY - bounds.maxY, width: bounds.width, height: bounds.height), display: false)
        canvas.frame = NSRect(origin: .zero, size: bounds.size)
        canvas.needsDisplay = true
        panel.orderFrontRegardless()
        return true
    }

    private static func same(_ a: WindowPlacement, _ b: WindowPlacement) -> Bool {
        a.windowID == b.windowID && a.bounds.size == b.bounds.size && a.displayID == b.displayID && a.scale == b.scale && a.space == b.space
    }

    private var settling = false

    func changed() {
        reproject()
        guard !settling else { return }
        settling = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) { [weak self] in
            MainActor.assumeIsolated {
                self?.settling = false
                if self?.anchor != nil || self?.canvas.model.isEmpty == false { self?.reproject() }
            }
        }
    }

    func clear(id: String) {
        canvas.model.clear(id: id)
        if canvas.model.layers.isEmpty { anchor = nil }
        hideIfEmpty()
        schedule()
    }

    func clear() {
        anchor = nil
        penPlacement = nil
        canvas.model.clear()
        panel.ignoresMouseEvents = true
        announcePen()
        panel.orderOut(nil)
        stopTimers()
        if let observer { CFRunLoopRemoveSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(observer), .commonModes) }
        observer = nil
    }

    func close() {
        clear()
        for (center, token) in tokens { center.removeObserver(token) }
        tokens = []
    }

    private func hideIfEmpty() {
        guard canvas.model.isEmpty, !canvas.model.penActive else { return }
        panel.orderOut(nil)
    }

    private func stopTimers() {
        ticker?.invalidate()
        ticker = nil
        expiry?.invalidate()
        expiry = nil
    }

    private func schedule() {
        stopTimers()
        if canvas.revealing {
            ticker = Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { [weak self] timer in
                MainActor.assumeIsolated {
                    guard let self, self.canvas.revealing else { timer.invalidate(); self?.ticker = nil; self?.canvas.needsDisplay = true; return }
                    self.canvas.needsDisplay = true
                }
            }
        }
        if let next = canvas.model.nextExpiry {
            expiry = Timer.scheduledTimer(withTimeInterval: max(next - canvas.clock(), 0), repeats: false) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.canvas.model.expire(at: self.canvas.clock())
                    if self.canvas.model.layers.isEmpty { self.anchor = nil }
                    self.hideIfEmpty()
                    self.schedule()
                }
            }
        }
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
