import AppKit
import CoreImage
import QuartzCore

@MainActor
enum Presence {
    static let frost = NSColor(srgbRed: 0xF2 / 255, green: 0xF3 / 255, blue: 0xF5 / 255, alpha: 1)
    static let surface = NSColor(srgbRed: 0x24 / 255, green: 0x28 / 255, blue: 0x2F / 255, alpha: 1)
    static let rule = NSColor(srgbRed: 0x3A / 255, green: 0x40 / 255, blue: 0x4A / 255, alpha: 1)
    static let attention = NSColor(srgbRed: 0xF0 / 255, green: 0xBE / 255, blue: 0x62 / 255, alpha: 1)
    static let glow = [0xFF5FA2, 0xFF9F43, 0xFFD66B, 0x5EF0B5, 0x6FB7FF, 0xA98BFF].map {
        NSColor(srgbRed: CGFloat($0 >> 16 & 0xFF) / 255, green: CGFloat($0 >> 8 & 0xFF) / 255, blue: CGFloat($0 & 0xFF) / 255, alpha: 1)
    }

    static var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

    static func font(_ size: CGFloat) -> NSFont {
        NSFont(name: "Geist", size: size) ?? .systemFont(ofSize: size, weight: .medium)
    }

    static func activeScreen() -> NSScreen? {
        let location = NSEvent.mouseLocation
        return NSScreen.screens.first(where: { $0.frame.contains(location) }) ?? NSScreen.main ?? NSScreen.screens.first
    }

    static func display(_ screen: NSScreen) -> String? {
        guard let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber,
              let uuid = CGDisplayCreateUUIDFromDisplayID(number.uint32Value)?.takeRetainedValue() else { return nil }
        return CFUUIDCreateString(nil, uuid) as String
    }

    static func float(_ panel: NSPanel) {
        panel.level = .statusBar
        panel.animationBehavior = .none
        panel.collectionBehavior = [.canJoinAllApplications, .canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]
        panel.hidesOnDeactivate = false
        panel.isMovable = false
        panel.isReleasedWhenClosed = false
        panel.backgroundColor = .clear
        panel.isOpaque = false
        panel.hasShadow = false
    }

    static func glass(_ frame: NSRect, radius: CGFloat) -> NSView {
        let glass = NSVisualEffectView(frame: frame)
        glass.material = .hudWindow
        glass.blendingMode = .behindWindow
        glass.state = .active
        glass.appearance = NSAppearance(named: .darkAqua)
        glass.wantsLayer = true
        glass.layer?.cornerRadius = radius
        glass.layer?.masksToBounds = true
        glass.layer?.backgroundColor = surface.withAlphaComponent(0.55).cgColor
        glass.layer?.borderColor = rule.withAlphaComponent(0.9).cgColor
        glass.layer?.borderWidth = 1
        return glass
    }

    static func circle(_ button: NSButton, symbol: String, label: String, ring: NSColor? = nil) {
        button.isBordered = false
        button.title = ""
        button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)?
            .withSymbolConfiguration(.init(pointSize: 11, weight: .bold))
        button.contentTintColor = frost
        button.imagePosition = .imageOnly
        button.wantsLayer = true
        button.layer?.cornerRadius = button.frame.height / 2
        button.layer?.backgroundColor = surface.withAlphaComponent(0.9).cgColor
        button.layer?.borderColor = (ring ?? rule).cgColor
        button.layer?.borderWidth = ring == nil ? 1 : 1.5
        button.setAccessibilityLabel(label)
        button.toolTip = label
    }
}

private final class PresencePanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

private final class FirstMouseButton: NSButton {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

@MainActor
private final class PanelAction: NSObject {
    private let run: @MainActor () -> Void

    init(_ run: @escaping @MainActor () -> Void) {
        self.run = run
    }

    @objc func fire() { run() }
}

private final class DragHandle: NSView {
    var began: (NSPoint) -> Void = { _ in }
    var moved: (NSPoint) -> Void = { _ in }
    var ended: (Bool) -> Void = { _ in }
    var hovered: (Bool) -> Void = { _ in }
    private var start: NSPoint?
    private var travelled = false

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    override func mouseEntered(with event: NSEvent) { hovered(true) }

    override func mouseExited(with event: NSEvent) {
        if start == nil { hovered(false) }
    }

    override func mouseDown(with event: NSEvent) {
        guard let point = screenPoint(event) else { return }
        start = point
        travelled = false
        began(point)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let start, let point = screenPoint(event) else { return }
        if hypot(point.x - start.x, point.y - start.y) >= 3 { travelled = true }
        moved(point)
    }

    override func mouseUp(with event: NSEvent) {
        guard start != nil else { return }
        start = nil
        ended(travelled)
    }

    override func accessibilityPerformPress() -> Bool {
        ended(false)
        return true
    }

    private func screenPoint(_ event: NSEvent) -> NSPoint? {
        window?.convertPoint(toScreen: event.locationInWindow)
    }
}

@MainActor
private enum Tint {
    static let cool = [Presence.glow[4], Presence.glow[5], Presence.glow[3], Presence.glow[4]]
    static let frost = [Presence.frost, Presence.rule, Presence.frost]
    static let amber = [Presence.attention, Presence.glow[1], Presence.glow[2], Presence.attention]

    static func colors(_ tint: PresenceTint) -> [CGColor] {
        switch tint {
        case .spectrum: (Presence.glow + [Presence.glow[0]]).map(\.cgColor)
        case .cool: cool.map(\.cgColor)
        case .frost: frost.map(\.cgColor)
        case .amber: amber.map(\.cgColor)
        case .dark: [Presence.rule.cgColor, Presence.surface.cgColor, Presence.rule.cgColor]
        }
    }

    static func spectrum(_ frame: CGRect) -> CAGradientLayer {
        let spectrum = CAGradientLayer()
        spectrum.type = .conic
        spectrum.colors = colors(.spectrum)
        spectrum.startPoint = CGPoint(x: 0.5, y: 0.5)
        spectrum.endPoint = CGPoint(x: 0.5, y: 0)
        spectrum.frame = frame
        return spectrum
    }
}

private enum Motion {
    static func loop(_ keyPath: String, from: Any? = nil, to: Any, duration: Double, reverses: Bool = false) -> CABasicAnimation {
        let animation = CABasicAnimation(keyPath: keyPath)
        animation.fromValue = from
        animation.toValue = to
        animation.duration = duration
        animation.autoreverses = reverses
        animation.repeatCount = .infinity
        animation.timingFunction = CAMediaTimingFunction(name: reverses ? .easeInEaseOut : .linear)
        return animation
    }

    static func once(_ animation: CAAnimation, hold: Bool = false) -> CAAnimation {
        if hold {
            animation.fillMode = .forwards
            animation.isRemovedOnCompletion = false
        }
        return animation
    }

    static func keys(_ layers: [CALayer]) -> Set<String> {
        Set(layers.flatMap { [$0] + ($0.sublayers ?? []) }.flatMap { $0.animationKeys() ?? [] })
    }
}

private final class OrbView: NSView {
    static let halo: CGFloat = 12
    private let body = CALayer()
    private let blobs = CALayer()
    private let disc = CALayer()
    private let frost = CALayer()
    private let acting = CAShapeLayer()
    private let glyph = CALayer()
    private let halo = CALayer()
    private let band = CAShapeLayer()
    private let ripple = CAShapeLayer()
    private let beam = CAGradientLayer()
    private let spectrum: CAGradientLayer
    private(set) var look: PresenceLook?
    private(set) var glyphName: String?

    override init(frame: NSRect) {
        spectrum = Tint.spectrum(CGRect(origin: .zero, size: frame.size).insetBy(dx: 3, dy: 3))
        super.init(frame: frame)
        wantsLayer = true
        layerUsesCoreImageFilters = true
        let host = CALayer()
        body.frame = bounds
        host.addSublayer(body)

        halo.frame = bounds
        halo.opacity = 0
        band.frame = spectrum.bounds
        band.path = CGPath(ellipseIn: spectrum.bounds.insetBy(dx: 6, dy: 6), transform: nil)
        band.fillColor = nil
        band.strokeColor = NSColor.black.cgColor
        band.lineWidth = 7
        spectrum.mask = band
        halo.addSublayer(spectrum)
        if let blur = CIFilter(name: "CIGaussianBlur", parameters: [kCIInputRadiusKey: 4]) { halo.filters = [blur] }
        body.addSublayer(halo)

        let size = bounds.insetBy(dx: Self.halo, dy: Self.halo).size
        let local = CGRect(origin: .zero, size: size)
        let center = CGPoint(x: bounds.midX, y: bounds.midY)
        beam.frame = CGRect(x: center.x, y: center.y - 1.5, width: 64, height: 3)
        beam.anchorPoint = CGPoint(x: 0, y: 0.5)
        beam.position = center
        beam.startPoint = CGPoint(x: 0, y: 0.5)
        beam.endPoint = CGPoint(x: 1, y: 0.5)
        beam.colors = [NSColor.clear.cgColor, NSColor.clear.cgColor, Presence.glow[4].cgColor, Presence.glow[5].withAlphaComponent(0).cgColor]
        beam.locations = [0, 0.4, 0.55, 1]
        beam.cornerRadius = 1.5
        beam.isHidden = true
        body.addSublayer(beam)

        ripple.frame = bounds
        ripple.path = CGPath(ellipseIn: bounds.insetBy(dx: Self.halo, dy: Self.halo), transform: nil)
        ripple.fillColor = nil
        ripple.strokeColor = Presence.frost.withAlphaComponent(0.8).cgColor
        ripple.lineWidth = 1.5
        ripple.opacity = 0
        body.addSublayer(ripple)

        disc.frame = local.offsetBy(dx: Self.halo, dy: Self.halo)
        disc.cornerRadius = size.width / 2
        disc.masksToBounds = true
        disc.backgroundColor = Presence.surface.withAlphaComponent(0.6).cgColor
        body.addSublayer(disc)
        blobs.frame = local
        for (index, color) in [Presence.glow[0], Presence.glow[5], Presence.glow[4], Presence.glow[3]].enumerated() {
            let blob = CAGradientLayer()
            blob.type = .radial
            blob.colors = [color.withAlphaComponent(0.95).cgColor, color.withAlphaComponent(0).cgColor]
            blob.startPoint = CGPoint(x: 0.5, y: 0.5)
            blob.endPoint = CGPoint(x: 1, y: 1)
            let side = size.width * 0.9
            let angle = CGFloat(index) * .pi / 2
            blob.frame = CGRect(x: local.midX - side / 2 + cos(angle) * 8, y: local.midY - side / 2 + sin(angle) * 8, width: side, height: side)
            blobs.addSublayer(blob)
        }
        disc.addSublayer(blobs)
        frost.frame = local
        frost.backgroundColor = Presence.frost.withAlphaComponent(0.4).cgColor
        frost.opacity = 0
        disc.addSublayer(frost)
        let shine = CAGradientLayer()
        shine.type = .radial
        shine.colors = [NSColor.white.withAlphaComponent(0.55).cgColor, NSColor.white.withAlphaComponent(0).cgColor]
        shine.startPoint = CGPoint(x: 0.5, y: 0.5)
        shine.endPoint = CGPoint(x: 1, y: 1)
        shine.frame = CGRect(x: size.width * 0.12, y: size.height * 0.45, width: size.width * 0.5, height: size.height * 0.45)
        disc.addSublayer(shine)
        let edge = CALayer()
        edge.frame = local
        edge.cornerRadius = size.width / 2
        edge.borderWidth = 1
        edge.borderColor = Presence.frost.withAlphaComponent(0.35).cgColor
        disc.addSublayer(edge)
        let play = CGMutablePath()
        let side = size.width * 0.28
        play.move(to: CGPoint(x: local.midX - side * 0.4, y: local.midY - side / 2))
        play.addLine(to: CGPoint(x: local.midX - side * 0.4, y: local.midY + side / 2))
        play.addLine(to: CGPoint(x: local.midX + side * 0.55, y: local.midY))
        play.closeSubpath()
        acting.path = play
        acting.fillColor = Presence.frost.cgColor
        acting.opacity = 0
        disc.addSublayer(acting)
        glyph.frame = local.insetBy(dx: size.width * 0.3, dy: size.height * 0.3)
        glyph.contentsGravity = .resizeAspect
        disc.addSublayer(glyph)
        layer = host
        setAccessibilityElement(false)
    }

    required init?(coder: NSCoder) { nil }

    var isActing = false {
        didSet { acting.opacity = isActing && look?.animated == true ? 1 : 0 }
    }

    var glowing: OrbGlow {
        if halo.opacity == 0 { return .off }
        return Motion.keys([halo]).isEmpty ? .still : .animated
    }

    var motions: Set<String> { Motion.keys([body, halo, disc, blobs] + (blobs.sublayers ?? [])) }
    var beaming: Bool { !beam.isHidden }

    func apply(_ look: PresenceLook) {
        guard look != self.look else { return }
        let reviving = self.look?.motion == .retire
        self.look = look
        freeze()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        spectrum.colors = Tint.colors(look.tint)
        band.strokeEnd = look.motion == .gather && look.animated ? 0.3 : 1
        halo.opacity = look.glow == .off ? 0 : look.motion == .gather ? 0.6 : 0.85
        frost.opacity = look.tint == .frost ? 1 : 0
        blobs.opacity = look.tint == .frost ? 0.25 : look.tint == .dark ? 0.15 : 1
        disc.opacity = look.motion == .gather ? 0.7 : 1
        body.transform = look.motion == .stepBack ? CATransform3DMakeScale(0.8, 0.8, 1) : CATransform3DIdentity
        body.opacity = look.motion == .retire && look.animated ? 0 : 1
        if reviving { body.opacity = 1 }
        beam.isHidden = !(look.motion == .guide && beam.isHidden == false)
        acting.opacity = isActing && look.animated ? 1 : 0
        glyphName = look.animated ? nil : look.glyph
        glyph.contents = glyphName.flatMap(Self.symbol)
        CATransaction.commit()
        guard look.animated else { return }
        switch look.motion {
        case .gather:
            disc.add(Motion.once({
                let fade = CABasicAnimation(keyPath: "opacity")
                fade.fromValue = 0.15
                fade.toValue = 0.7
                fade.duration = 0.8
                return fade
            }()), forKey: "gather.fade")
            spectrum.add(Motion.loop("transform.rotation.z", to: -2 * CGFloat.pi, duration: 1.4), forKey: "gather")
        case .swirl, .guide:
            let slow = look.motion == .guide
            spectrum.add(Motion.loop("transform.rotation.z", to: -2 * CGFloat.pi, duration: slow ? 9 : 6), forKey: look.motion.rawValue)
            halo.add(Motion.loop("opacity", from: 0.45, to: 0.95, duration: slow ? 2.2 : 1.6, reverses: true), forKey: "breathe")
            swirl()
        case .stepBack:
            let step = CASpringAnimation(keyPath: "transform")
            step.fromValue = CATransform3DIdentity
            step.toValue = body.transform
            step.damping = 14
            step.initialVelocity = 0
            step.duration = step.settlingDuration
            body.add(step, forKey: "stepBack")
            frost.add({
                let fade = CABasicAnimation(keyPath: "opacity")
                fade.fromValue = 0
                fade.toValue = 1
                fade.duration = 0.4
                return fade
            }(), forKey: "stepBack.frost")
        case .nudge:
            let bounce = CAKeyframeAnimation(keyPath: "transform.translation.y")
            bounce.values = [0, 7, -2, 3, 0]
            bounce.keyTimes = [0, 0.3, 0.55, 0.8, 1]
            bounce.duration = 0.6
            body.add(bounce, forKey: "nudge")
            let breathe = Motion.loop("opacity", from: 0.35, to: 0.95, duration: 2.4, reverses: true)
            breathe.beginTime = CACurrentMediaTime() + 0.6
            halo.add(breathe, forKey: "breathe")
        case .retire:
            let implode = CAAnimationGroup()
            let shrink = CABasicAnimation(keyPath: "transform.scale")
            shrink.fromValue = 1
            shrink.toValue = 0.15
            let fade = CABasicAnimation(keyPath: "opacity")
            fade.fromValue = 1
            fade.toValue = 0
            implode.animations = [shrink, fade]
            implode.duration = 0.45
            implode.timingFunction = CAMediaTimingFunction(name: .easeIn)
            body.add(Motion.once(implode, hold: true), forKey: "retire")
        }
    }

    func halt() {
        look = nil
        freeze()
        halo.opacity = 0
        beam.isHidden = true
    }

    func pulse() {
        guard let look, look.animated, look.motion == .swirl || look.motion == .guide else { return }
        let grow = CABasicAnimation(keyPath: "transform.scale")
        grow.fromValue = 1
        grow.toValue = 1.55
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0.9
        fade.toValue = 0
        let ring = CAAnimationGroup()
        ring.animations = [grow, fade]
        ring.duration = 0.6
        ring.timingFunction = CAMediaTimingFunction(name: .easeOut)
        ripple.add(ring, forKey: "ripple")
    }

    func point(_ angle: CGFloat?) {
        beam.removeAllAnimations()
        guard let angle, look?.motion == .guide else {
            beam.isHidden = true
            return
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        beam.isHidden = false
        beam.setAffineTransform(CGAffineTransform(rotationAngle: angle))
        CATransaction.commit()
        guard look?.animated == true else { return }
        let travel = CABasicAnimation(keyPath: "locations")
        travel.fromValue = [0, 0.3, 0.42, 0.6]
        travel.toValue = [0, 0.6, 0.85, 1]
        travel.duration = 0.9
        travel.repeatCount = .infinity
        beam.add(travel, forKey: "beam")
    }

    private func freeze() {
        for layer in [body, halo, spectrum, disc, frost, blobs] + (blobs.sublayers ?? []) {
            if let presented = layer.presentation(), layer.animation(forKey: "morph") != nil || layer.animation(forKey: "spin") != nil {
                layer.transform = presented.transform
            }
            layer.removeAllAnimations()
        }
    }

    private func swirl() {
        for (index, blob) in (blobs.sublayers ?? []).enumerated() {
            let angle = CGFloat(index) * .pi / 2 + .pi / 3
            let drift = Motion.loop("transform", to: CATransform3DScale(CATransform3DMakeTranslation(cos(angle) * 7, sin(angle) * 7, 0), 1.12, 0.92, 1),
                                    duration: 4 + Double(index) * 0.7, reverses: true)
            blob.add(drift, forKey: "morph")
        }
        blobs.add(Motion.loop("transform.rotation.z", to: 2 * CGFloat.pi, duration: 12), forKey: "spin")
    }

    private static func symbol(_ name: String) -> CGImage? {
        guard let image = NSImage(systemSymbolName: name, accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 14, weight: .bold).applying(.init(paletteColors: [Presence.frost]))) else { return nil }
        var rect = NSRect(origin: .zero, size: image.size)
        return image.cgImage(forProposedRect: &rect, context: nil, hints: nil)
    }
}

private final class DotView: NSView {
    private let spectrum: CAGradientLayer

    override init(frame: NSRect) {
        spectrum = Tint.spectrum(CGRect(origin: .zero, size: frame.size))
        super.init(frame: frame)
        wantsLayer = true
        spectrum.cornerRadius = frame.width / 2
        spectrum.masksToBounds = true
        spectrum.borderWidth = 1
        spectrum.borderColor = Presence.frost.withAlphaComponent(0.5).cgColor
        let host = CALayer()
        host.addSublayer(spectrum)
        layer = host
        setAccessibilityElement(false)
    }

    required init?(coder: NSCoder) { nil }

    var glowing: OrbGlow {
        if spectrum.opacity < 1 { return .off }
        return spectrum.animation(forKey: "breathe") == nil ? .still : .animated
    }

    func apply(_ look: PresenceLook?) {
        spectrum.removeAllAnimations()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        spectrum.colors = Tint.colors(look?.tint ?? .dark)
        spectrum.opacity = (look?.glow ?? .off) == .off ? 0.5 : 1
        CATransaction.commit()
        if look?.glow == .animated {
            spectrum.add(Motion.loop("opacity", from: 0.55, to: 1, duration: look?.motion == .nudge ? 2.4 : 1.6, reverses: true), forKey: "breathe")
        }
    }
}

@MainActor
final class ControlPanel {
    private static let size = NSSize(width: 248, height: 124)
    private static let orbFrame = NSRect(x: 86, y: 48, width: 76, height: 76)
    private static let orbCenter = NSPoint(x: 124, y: 86)
    private static let handleFrame = NSRect(x: 62, y: 60, width: 124, height: 52)
    private static let controlsFrame = NSRect(x: 184, y: 4, width: 58, height: 32)
    private static let dotFrame = NSRect(x: 112, y: 74, width: 24, height: 24)

    private let decor: PresencePanel
    private let controls: PresencePanel
    private let handle: PresencePanel
    private let dot: PresencePanel
    private let orb = OrbView(frame: ControlPanel.orbFrame)
    private let dotView = DotView(frame: NSRect(x: 6, y: 6, width: 12, height: 12))
    private let grip = DragHandle(frame: NSRect(origin: .zero, size: ControlPanel.handleFrame.size))
    private let dotGrip = DragHandle(frame: NSRect(origin: .zero, size: ControlPanel.dotFrame.size))
    private let status = NSTextField(labelWithString: "")
    private let stopButton = FirstMouseButton(frame: NSRect(x: 30, y: 2, width: 28, height: 28))
    private let resumeButton = FirstMouseButton(frame: NSRect(x: 0, y: 2, width: 28, height: 28))
    private let minimizeButton = FirstMouseButton(frame: NSRect(x: 6, y: 14, width: 24, height: 24))
    private let hideButton = FirstMouseButton(frame: NSRect(x: 94, y: 14, width: 24, height: 24))
    private let mode: ControlMode
    private let spots: PresenceSpots
    private let reduceMotion: @MainActor () -> Bool
    private var actions: [PanelAction] = []
    private var phase = PresencePhase.connecting
    private var drag: (pointer: NSPoint, origin: NSPoint)?
    private var retired = false
    private var settling = ContinuousClock.now
    private var visibilityObserver: NSObjectProtocol?
    private var visibilityTimeout: Timer?
    private var visibilityWaiter: CheckedContinuation<Bool, Never>?
    private(set) var presentation = PresencePresentation.expanded
    private(set) var origin: NSPoint

    init?(mode: ControlMode = .background, spots: PresenceSpots = PresenceSpots(), reduceMotion: @escaping @MainActor () -> Bool = { Presence.reduceMotion },
          stop: @escaping () -> Void, resume: @escaping () -> Void = {}) {
        guard let screen = Presence.activeScreen() else { return nil }
        let area = screen.visibleFrame.insetBy(dx: PresenceSpot.margin, dy: PresenceSpot.margin)
        guard area.width >= Self.size.width, area.height >= Self.size.height else { return nil }
        let origin = PresenceSpot.origin(saved: Presence.display(screen).flatMap { spots.offset(display: $0) }, screen: screen.frame,
                                         visible: screen.visibleFrame, size: Self.size)
        self.origin = origin
        self.mode = mode
        self.spots = spots
        self.reduceMotion = reduceMotion
        decor = Self.panel(Self.decorFrame.offsetBy(dx: origin.x, dy: origin.y), title: "YCoding presence", clicks: false)
        controls = Self.panel(Self.controlsFrame.offsetBy(dx: origin.x, dy: origin.y), title: "YCoding Stop", clicks: true)
        handle = Self.panel(Self.handleFrame.offsetBy(dx: origin.x, dy: origin.y), title: "YCoding presence handle", clicks: true)
        dot = Self.panel(Self.dotFrame.offsetBy(dx: origin.x, dy: origin.y), title: "YCoding presence dot", clicks: true)

        let content = NSView(frame: NSRect(origin: .zero, size: Self.size))
        content.addSubview(orb)
        content.addSubview(Presence.glass(NSRect(x: 0, y: 0, width: Self.size.width, height: 40), radius: 20))
        status.frame = NSRect(x: 16, y: 11, width: Self.size.width - 90, height: 18)
        status.font = Presence.font(12)
        status.textColor = Presence.frost
        status.lineBreakMode = .byTruncatingTail
        content.addSubview(status)
        decor.contentView = content

        controls.setAccessibilityLabel("YCoding control")
        let buttons = NSView(frame: NSRect(origin: .zero, size: Self.controlsFrame.size))
        buttons.addSubview(resumeButton)
        buttons.addSubview(stopButton)
        controls.contentView = buttons

        handle.setAccessibilityLabel("YCoding presence")
        grip.setAccessibilityElement(false)
        grip.addSubview(minimizeButton)
        grip.addSubview(hideButton)
        handle.contentView = grip

        dot.setAccessibilityLabel("YCoding presence")
        dotGrip.addSubview(dotView)
        dotGrip.setAccessibilityElement(true)
        dotGrip.setAccessibilityRole(.button)
        dotGrip.setAccessibilityLabel("Show YCoding presence")
        dotGrip.toolTip = "Show YCoding presence"
        dot.contentView = dotGrip

        bind(stopButton, symbol: "stop.fill", label: "Stop control", ring: Presence.attention, stop)
        bind(resumeButton, symbol: "play.fill", label: "Resume control", resume)
        bind(minimizeButton, symbol: "minus", label: "Minimize presence") { [weak self] in self?.minimize() }
        bind(hideButton, symbol: "eye.slash", label: "Hide presence (Control-Option-Command-Space shows it)") { [weak self] in self?.conceal() }
        resumeButton.isHidden = true
        minimizeButton.alphaValue = 0
        hideButton.alphaValue = 0
        for drag in [grip, dotGrip] {
            drag.began = { [weak self] in self?.dragBegan($0) }
            drag.moved = { [weak self] in self?.dragMoved($0) }
        }
        grip.ended = { [weak self] travelled in self?.dragEnded(travelled) }
        grip.hovered = { [weak self] in self?.tools($0) }
        dotGrip.ended = { [weak self] travelled in
            self?.dragEnded(travelled)
            if !travelled { self?.expand() }
        }
        render()
    }

    private static var decorFrame: NSRect { NSRect(origin: .zero, size: size) }

    private static func panel(_ frame: NSRect, title: String, clicks: Bool) -> PresencePanel {
        let panel = PresencePanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        Presence.float(panel)
        panel.ignoresMouseEvents = !clicks
        if clicks { panel.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1) }
        panel.title = title
        return panel
    }

    private func bind(_ button: NSButton, symbol: String, label: String, ring: NSColor? = nil, _ run: @escaping @MainActor () -> Void) {
        let action = PanelAction(run)
        actions.append(action)
        Presence.circle(button, symbol: symbol, label: label, ring: ring)
        button.target = action
        button.action = #selector(PanelAction.fire)
    }

    var visible: Bool {
        if retired { return false }
        return switch presentation {
        case .expanded: controls.isVisible && (controls.occlusionState.contains(.visible) || ContinuousClock.now < settling)
        case .minimized: dot.isVisible
        case .hidden: true
        }
    }

    var panels: [NSPanel] { [decor, controls, handle, dot] }
    var texts: [String] { [status.stringValue] }
    var look: PresenceLook { PresenceLook.of(phase, mode: mode, reduceMotion: reduceMotion()) }
    var glow: OrbGlow { presentation == .minimized ? dotView.glowing : orb.glowing }
    var motions: Set<String> { orb.motions }
    var glyph: String? { orb.glyphName }
    var beaming: Bool { orb.beaming }

    private static func onScreen(_ panel: NSPanel) -> Bool { panel.isVisible && panel.occlusionState.contains(.visible) }

    private func render() {
        status.stringValue = PresenceCopy.status(phase, mode: mode)
        status.setAccessibilityLabel("YCoding \(status.stringValue)")
        if retired {
            orb.halt()
            dotView.apply(nil)
        } else {
            orb.apply(look)
            dotView.apply(look)
        }
        let paused = if case .paused = phase { true } else { false }
        status.textColor = paused && look.motion == .nudge ? Presence.attention : Presence.frost
        resumeButton.isHidden = !paused
    }

    private func present() {
        settling = .now + .seconds(1)
        let expanded = presentation == .expanded && !retired
        for panel in [decor, controls, handle] {
            if expanded { panel.orderFrontRegardless() } else { panel.orderOut(nil) }
        }
        if presentation == .minimized, !retired { dot.orderFrontRegardless() } else { dot.orderOut(nil) }
        render()
    }

    func minimize() {
        guard !retired, presentation == .expanded else { return }
        presentation = .minimized
        present()
    }

    func expand() {
        guard !retired, presentation != .expanded else { return }
        presentation = .expanded
        present()
    }

    func conceal() {
        guard !retired else { return }
        presentation = .hidden
        present()
    }

    func reveal() { expand() }

    private func tools(_ shown: Bool) {
        for button in [minimizeButton, hideButton] {
            if reduceMotion() { button.alphaValue = shown ? 1 : 0 } else { button.animator().alphaValue = shown ? 1 : 0 }
        }
    }

    private func place(_ origin: NSPoint) {
        self.origin = origin
        settling = .now + .seconds(1)
        for (panel, frame) in [(decor, Self.decorFrame), (controls, Self.controlsFrame), (handle, Self.handleFrame), (dot, Self.dotFrame)] {
            panel.setFrameOrigin(NSPoint(x: origin.x + frame.minX, y: origin.y + frame.minY))
        }
    }

    private func screen(at point: NSPoint) -> NSScreen? {
        NSScreen.screens.first(where: { $0.frame.contains(point) })
    }

    private func dragBegan(_ pointer: NSPoint) {
        drag = (pointer, origin)
    }

    private func dragMoved(_ pointer: NSPoint) {
        guard let drag else { return }
        let center = NSPoint(x: origin.x + Self.size.width / 2, y: origin.y + Self.size.height / 2)
        guard let screen = screen(at: pointer) ?? screen(at: center) ?? Presence.activeScreen() else { return }
        let wanted = NSPoint(x: drag.origin.x + pointer.x - drag.pointer.x, y: drag.origin.y + pointer.y - drag.pointer.y)
        place(PresenceSpot.clamp(wanted, into: screen.visibleFrame, size: Self.size))
    }

    private func dragEnded(_ travelled: Bool) {
        drag = nil
        let center = NSPoint(x: origin.x + Self.size.width / 2, y: origin.y + Self.size.height / 2)
        guard travelled, let screen = screen(at: center), let display = Presence.display(screen) else { return }
        spots.save(CGPoint(x: origin.x - screen.frame.minX, y: origin.y - screen.frame.minY), display: display)
    }

    func acting(_ active: Bool) {
        orb.isActing = active
        if phase == .connecting || active { phase = .working }
        render()
    }

    func applied() {
        orb.pulse()
    }

    func beam(toward point: NSPoint?) {
        let center = NSPoint(x: origin.x + Self.orbCenter.x, y: origin.y + Self.orbCenter.y)
        orb.point(point.map { atan2($0.y - center.y, $0.x - center.x) })
    }

    func pause(_ reason: PauseReason) {
        orb.isActing = false
        phase = .paused(reason)
        render()
    }

    func resume() {
        phase = .working
        render()
    }

    func stopped() {
        orb.isActing = false
        phase = .stopped
        render()
        controls.orderOut(nil)
        handle.orderOut(nil)
        guard presentation == .expanded else { return hide() }
        Timer.scheduledTimer(withTimeInterval: 1.5, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.hide() }
        }
    }

    func show() async -> Bool {
        retired = false
        present()
        if Self.onScreen(controls) { return true }
        return await withCheckedContinuation { continuation in
            visibilityWaiter = continuation
            visibilityObserver = NotificationCenter.default.addObserver(forName: NSWindow.didChangeOcclusionStateNotification,
                object: controls, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    if let controls = self?.controls, Self.onScreen(controls) { self?.settleVisibility(true) }
                }
            }
            let timer = Timer(timeInterval: 1, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated { self?.settleVisibility(self.map { Self.onScreen($0.controls) } == true) }
            }
            visibilityTimeout = timer
            RunLoop.main.add(timer, forMode: .common)
        }
    }

    private func settleVisibility(_ value: Bool) {
        if let visibilityObserver { NotificationCenter.default.removeObserver(visibilityObserver) }
        visibilityObserver = nil
        visibilityTimeout?.invalidate()
        visibilityTimeout = nil
        let waiter = visibilityWaiter
        visibilityWaiter = nil
        waiter?.resume(returning: value)
    }

    func hide() {
        retired = true
        settleVisibility(false)
        render()
        for panel in panels { panel.orderOut(nil) }
    }
}
