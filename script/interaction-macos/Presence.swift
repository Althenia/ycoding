import AppKit
import CoreImage
import QuartzCore

@MainActor
enum Presence {
    static var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }
    static var textScale: CGFloat { min(max(NSFont.preferredFont(forTextStyle: .body).pointSize / 13, 1), 2) }
    static var solid: Bool {
        NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast || NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency
    }

    static func color(_ hex: Int, _ alpha: CGFloat = 1) -> NSColor {
        NSColor(srgbRed: CGFloat(hex >> 16 & 0xFF) / 255, green: CGFloat(hex >> 8 & 0xFF) / 255, blue: CGFloat(hex & 0xFF) / 255, alpha: alpha)
    }

    static let ink = color(0xFFFCFF)
    static let microphone: NSImage = {
        let image = NSImage(size: NSSize(width: 20, height: 20), flipped: true) { bounds in
            guard let context = NSGraphicsContext.current?.cgContext else { return false }
            context.scaleBy(x: bounds.width / 24, y: bounds.height / 24)
            context.setStrokeColor(NSColor.black.cgColor)
            context.setLineWidth(1.85)
            context.setLineCap(.round)
            context.addPath(CGPath(roundedRect: CGRect(x: 8.5, y: 2, width: 7, height: 13), cornerWidth: 3.5, cornerHeight: 3.5, transform: nil))
            context.move(to: CGPoint(x: 5, y: 10.5))
            context.addArc(center: CGPoint(x: 12, y: 11.5), radius: 7, startAngle: .pi, endAngle: 0, clockwise: true)
            context.addLine(to: CGPoint(x: 19, y: 10.5))
            context.move(to: CGPoint(x: 12, y: 19))
            context.addLine(to: CGPoint(x: 12, y: 22))
            context.strokePath()
            return true
        }
        image.isTemplate = true
        return image
    }()
    static let spectrum: [(Int, Double)] = [(0xFF72C3, 0), (0xFFB379, 0.09), (0xFFF0C3, 0.13), (0xFF68A8, 0.21), (0xEA73FF, 0.27),
                                           (0x957CFF, 0.36), (0x77DFFF, 0.42), (0xBAF5FF, 0.46), (0x8590FF, 0.53), (0xE783FE, 0.60),
                                           (0xFFC078, 0.68), (0xFF80A4, 0.74), (0xED92FF, 0.83), (0x91CFFF, 0.91), (0xFF72C3, 1)]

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
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]
        panel.hidesOnDeactivate = false
        panel.isMovable = false
        panel.isReleasedWhenClosed = false
        panel.backgroundColor = .clear
        panel.isOpaque = false
        panel.hasShadow = false
    }

    static func conic() -> CAGradientLayer {
        let layer = CAGradientLayer()
        layer.type = .conic
        layer.colors = spectrum.map { color($0.0).cgColor }
        layer.locations = spectrum.map { NSNumber(value: $0.1) }
        let start = 24 * CGFloat.pi / 180
        layer.startPoint = CGPoint(x: 0.5, y: 0.5)
        layer.endPoint = CGPoint(x: 0.5 + 0.5 * sin(start), y: 0.5 + 0.5 * cos(start))
        return layer
    }

    static func rounded(_ rect: CGRect, _ radius: CGFloat) -> CGPath {
        let radius = min(radius, rect.width / 2, rect.height / 2)
        return CGPath(roundedRect: rect, cornerWidth: radius, cornerHeight: radius, transform: nil)
    }
}

final class PillPanel: NSPanel {
    var fieldRequested = false
    override var canBecomeKey: Bool { fieldRequested && isVisible }
    override var canBecomeMain: Bool { false }

    override func resignKey() {
        fieldRequested = false
        super.resignKey()
    }
}

private final class GlowPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

private final class PillButton: NSButton {
    var secondary: (() -> Void)?

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func rightMouseDown(with event: NSEvent) {
        guard let secondary else { return super.rightMouseDown(with: event) }
        secondary()
    }

    func style(symbol: String, size: CGFloat, weight: NSFont.Weight = .semibold, tint: NSColor, fill: NSColor, label: String) {
        isBordered = false
        title = ""
        imagePosition = .imageOnly
        image = symbol == "mic" ? Presence.microphone : NSImage(systemSymbolName: symbol, accessibilityDescription: label)?.withSymbolConfiguration(.init(pointSize: size, weight: weight))
        contentTintColor = tint
        wantsLayer = true
        layer?.cornerRadius = frame.height / 2
        layer?.backgroundColor = fill.cgColor
        setAccessibilityLabel(label)
        toolTip = label
    }
}

private protocol DragHost: AnyObject {
    @MainActor func dragBegan(_ point: NSPoint)
    @MainActor func dragMoved(_ point: NSPoint) -> Bool
    @MainActor func dragEnded() -> Bool
}

private final class PillField: NSTextField {
    weak var host: (any DragHost)?
    var activated: () -> Void = {}
    private var tracking = false

    var focusable = false {
        didSet {
            isEditable = focusable
            isSelectable = focusable
        }
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        guard !focusable || window?.isKeyWindow != true, let point = window?.convertPoint(toScreen: event.locationInWindow) else {
            return super.mouseDown(with: event)
        }
        tracking = true
        host?.dragBegan(point)
    }

    override func mouseDragged(with event: NSEvent) {
        guard tracking, let point = window?.convertPoint(toScreen: event.locationInWindow) else { return super.mouseDragged(with: event) }
        _ = host?.dragMoved(point)
    }

    override func mouseUp(with event: NSEvent) {
        guard tracking else { return super.mouseUp(with: event) }
        tracking = false
        if host?.dragEnded() == false { activated() }
    }
}

private final class BodyView: NSView {
    weak var host: (any DragHost)?
    var contextMenu: () -> NSMenu? = { nil }
    var laidOut: () -> Void = {}

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }

    override func mouseDown(with event: NSEvent) {
        guard let point = window?.convertPoint(toScreen: event.locationInWindow) else { return }
        host?.dragBegan(point)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let point = window?.convertPoint(toScreen: event.locationInWindow) else { return }
        _ = host?.dragMoved(point)
    }

    override func mouseUp(with event: NSEvent) { _ = host?.dragEnded() }

    override func menu(for event: NSEvent) -> NSMenu? { contextMenu() }

    override func layout() {
        super.layout()
        laidOut()
    }
}

private final class GlowView: NSView {
    var laidOut: () -> Void = {}

    override func layout() {
        super.layout()
        laidOut()
    }
}

@MainActor
private final class MenuAction: NSObject {
    let run: () -> Void
    init(_ run: @escaping () -> Void) { self.run = run }
    @objc func fire() { run() }
}

@MainActor
final class LivePill: NSObject, NSTextFieldDelegate, DragHost {
    struct Actions {
        var stop: () -> Void
        var pause: () -> Void
        var resume: () -> Void
        var stopAction: () -> Void
        var takeOver: () -> Void
        var voice: (Bool) -> Void
        var submit: (String) -> Void
        var draw: (Bool) -> Void
        var undo: () -> Void
        var clearDrawing: () -> Void
        var settings: () -> Void
    }

    static func steerText(_ text: String) -> String? {
        let clean = OverlayShape.sanitized(text).replacingOccurrences(of: "  ", with: " ").trimmingCharacters(in: .whitespacesAndNewlines)
        return clean.isEmpty || clean.count > 4096 ? nil : clean
    }

    private let body: PillPanel
    private let glow: GlowPanel
    private let bodyView = BodyView()
    private let glowView = GlowView()
    private let rim = CALayer()
    private let rimSpectrum = Presence.conic()
    private let skin = NSView()
    private let tint = CAGradientLayer()
    private let shade = CAShapeLayer()
    private let shadeMask = CAShapeLayer()
    private let radiance = CALayer()
    private let radianceClip = CALayer()
    private let radianceSpectrum = Presence.conic()
    private let progress = NSView()
    private let divider = CAGradientLayer()
    private let phaseIcon = NSImageView()
    private let waveHost = NSView()
    private var bars: [CALayer] = []
    private let status = NSTextField(wrappingLabelWithString: "")
    private let pauseButton = PillButton(frame: NSRect(x: 0, y: 0, width: 31, height: 31))
    private let stopButton = PillButton(frame: NSRect(x: 0, y: 0, width: 31, height: 31))
    private let command = NSView()
    private let field = PillField()
    private let mic = PillButton(frame: NSRect(x: 0, y: 0, width: 34, height: 34))
    private let send = PillButton(frame: NSRect(x: 0, y: 0, width: 29, height: 29))
    private let placements: PillPlacements
    private let reduceMotion: @MainActor () -> Bool
    private let textScale: @MainActor () -> CGFloat
    lazy var announcer: @MainActor (String) -> Void = { [weak self] text in
        guard let self else { return }
        NSAccessibility.post(element: self.bodyView, notification: .announcementRequested,
                             userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue])
    }
    private var announced: String?
    private var wasPaused = false
    private var placedHeight: CGFloat?
    private let actions: Actions
    private var menuActions: [MenuAction] = []
    private var home: String?
    private var drag: (pointer: NSPoint, origin: NSPoint, moved: Bool)?
    private var linger: Timer?
    private var voiceDeadline: Timer?
    private var morph: Timer?
    private var chord = EscapeChord()
    private var screens: NSObjectProtocol?
    private var shownEdge = PillEdge.off
    private var settling = ContinuousClock.now
    private var visibilityObserver: NSObjectProtocol?
    private var visibilityTimeout: Timer?
    private var visibilityWaiter: CheckedContinuation<Bool, Never>?
    private(set) var model = PillModel()
    private(set) var drawing = false
    private(set) var wave: [CGFloat] = []
    var canDraw = false

    init(placements: PillPlacements = PillPlacements(), reduceMotion: @escaping @MainActor () -> Bool = { Presence.reduceMotion },
         textScale: @escaping @MainActor () -> CGFloat = { Presence.textScale }, actions: Actions) {
        self.placements = placements
        self.reduceMotion = reduceMotion
        self.textScale = textScale
        self.actions = actions
        body = PillPanel(contentRect: NSRect(origin: .zero, size: PillGeometry.compact), styleMask: [.borderless, .nonactivatingPanel],
                         backing: .buffered, defer: false)
        glow = GlowPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        super.init()
        Presence.float(glow)
        glow.ignoresMouseEvents = true
        glow.title = "YCoding Live Control glow"
        glow.setAccessibilityElement(false)
        Presence.float(body)
        body.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        body.becomesKeyOnlyIfNeeded = true
        body.title = "Control computer"
        buildGlow()
        buildBody()
        screens = NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) {
            [weak self] _ in MainActor.assumeIsolated { self?.place(animated: false) }
        }
    }

    private func buildGlow() {
        glowView.wantsLayer = true
        glowView.layerUsesCoreImageFilters = true
        let host = CALayer()
        shade.fillColor = Presence.color(0x000000).cgColor
        shade.shadowColor = Presence.color(0x120922).cgColor
        shade.shadowOpacity = 0.38
        shade.shadowRadius = 14
        shade.shadowOffset = CGSize(width: 0, height: -8)
        shadeMask.fillRule = .evenOdd
        shade.mask = shadeMask
        host.addSublayer(shade)
        radiance.opacity = 0
        radianceClip.masksToBounds = true
        radianceClip.addSublayer(radianceSpectrum)
        radiance.addSublayer(radianceClip)
        if let blur = CIFilter(name: "CIGaussianBlur", parameters: [kCIInputRadiusKey: 12]) { radiance.filters = [blur] }
        host.addSublayer(radiance)
        glowView.layer = host
        glowView.laidOut = { [weak self] in self?.layoutGlow() }
        glow.contentView = glowView
    }

    private func buildBody() {
        bodyView.wantsLayer = true
        bodyView.host = self
        bodyView.contextMenu = { [weak self] in self?.menu() }
        bodyView.laidOut = { [weak self] in self?.layoutBody() }
        bodyView.setAccessibilityElement(true)
        bodyView.setAccessibilityRole(.group)
        bodyView.setAccessibilityLabel("Live Control. Drag to move.")
        rim.masksToBounds = true
        rim.opacity = 0
        rim.addSublayer(rimSpectrum)
        skin.wantsLayer = true
        skin.layer?.masksToBounds = true
        tint.startPoint = CGPoint(x: 0, y: 1)
        tint.endPoint = CGPoint(x: 1, y: 0)
        skin.layer?.addSublayer(tint)
        bodyView.addSubview(skin)
        bodyView.layer?.insertSublayer(rim, at: 0)

        progress.wantsLayer = true
        progress.alphaValue = 0
        progress.isHidden = true
        divider.startPoint = CGPoint(x: 0, y: 0.5)
        divider.endPoint = CGPoint(x: 1, y: 0.5)
        divider.colors = [Presence.color(0xFFFFFF, 0.15).cgColor, Presence.color(0xFFFFFF, 0.06).cgColor]
        progress.layer?.addSublayer(divider)
        phaseIcon.contentTintColor = Presence.color(0xE9C5FF)
        phaseIcon.imageScaling = .scaleProportionallyUpOrDown
        phaseIcon.setAccessibilityElement(false)
        progress.addSubview(phaseIcon)
        waveHost.wantsLayer = true
        waveHost.setAccessibilityElement(false)
        for index in 0..<5 {
            let bar = CALayer()
            bar.cornerRadius = 1.25
            bar.backgroundColor = Presence.color(index % 2 == 0 ? 0xF8B1DC : 0xC4A2FF).cgColor
            waveHost.layer?.addSublayer(bar)
            bars.append(bar)
        }
        progress.addSubview(waveHost)
        status.font = .systemFont(ofSize: 14, weight: .semibold)
        status.textColor = Presence.ink
        status.maximumNumberOfLines = 0
        status.lineBreakMode = .byWordWrapping
        status.cell?.wraps = true
        status.cell?.truncatesLastVisibleLine = true
        status.setAccessibilityRole(.staticText)
        progress.addSubview(status)
        pauseButton.target = self
        pauseButton.action = #selector(pauseClicked)
        stopButton.target = self
        stopButton.action = #selector(stopClicked)
        stopButton.style(symbol: "stop.fill", size: 12, weight: .bold, tint: Presence.color(0x211D27), fill: Presence.color(0xF6EFFA), label: "Stop control")
        stopButton.toolTip = "Stop control (Esc Esc)"
        progress.addSubview(pauseButton)
        progress.addSubview(stopButton)
        bodyView.addSubview(progress)

        field.host = self
        field.activated = { [weak self] in self?.focusField() }
        field.delegate = self
        field.focusable = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.textColor = Presence.ink
        field.cell?.isScrollable = true
        field.cell?.usesSingleLineMode = true
        field.setAccessibilityLabel("Control computer")
        command.addSubview(field)
        mic.target = self
        mic.action = #selector(micClicked)
        mic.secondary = { [weak self] in self?.openSettings() }
        command.addSubview(mic)
        send.target = self
        send.action = #selector(sendClicked)
        send.style(symbol: "arrow.up", size: 13, weight: .bold, tint: Presence.color(0x201824), fill: Presence.color(0xFDF7FF), label: "Send")
        send.isHidden = true
        command.addSubview(send)
        bodyView.addSubview(command)
        bodyView.setAccessibilityCustomActions(customActions())
        body.contentView = bodyView
    }

    var panels: [NSPanel] { [glow, body] }
    var frame: NSRect { body.frame }
    var radius: CGFloat { Self.radius(body.frame.height) }
    var edge: PillEdge { shownEdge }

    var statusLabel: String? { status.accessibilityLabel() }

    var statusLines: Int {
        guard let cell = status.cell, status.frame.height > 0 else { return 0 }
        let one = cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: 100_000, height: 10_000)).height
        return one > 0 ? Int((status.frame.height / one).rounded()) : 0
    }

    var texts: [String] {
        let typed = field.stringValue.isEmpty ? model.placeholder : field.stringValue
        return model.open ? [status.stringValue, typed] : [typed]
    }

    var motions: Set<String> {
        func keys(_ layer: CALayer) -> [String] { (layer.animationKeys() ?? []) + (layer.sublayers ?? []).flatMap(keys) }
        return Set([glowView.layer, bodyView.layer].compactMap { $0 }.flatMap(keys))
    }

    var timings: [String: Double] {
        var result: [String: Double] = [:]
        if let orbit = rimSpectrum.animation(forKey: "orbit") { result["orbit"] = orbit.duration }
        if let bloom = radiance.animation(forKey: "bloom") { result["bloom"] = bloom.duration }
        return result
    }

    var visible: Bool {
        body.isVisible && (body.occlusionState.contains(.visible) || ContinuousClock.now < settling)
    }

    private static func radius(_ height: CGFloat) -> CGFloat {
        let progress = min(max((height - PillGeometry.compact.height) / (PillGeometry.expanded.height - PillGeometry.compact.height), 0), 1)
        return PillGeometry.compactRadius + (PillGeometry.expandedRadius - PillGeometry.compactRadius) * progress
    }

    private func layoutBody() {
        let bounds = bodyView.bounds
        let radius = Self.radius(bounds.height)
        let open = (bounds.height - PillGeometry.compact.height) / (PillGeometry.expanded.height - PillGeometry.compact.height)
        let inset = PillGeometry.rim(open: open)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        rim.frame = bounds
        rim.cornerRadius = radius
        let side = max(bounds.width, bounds.height) * 1.52
        rimSpectrum.bounds = CGRect(x: 0, y: 0, width: side, height: side)
        rimSpectrum.position = CGPoint(x: bounds.midX, y: bounds.midY)
        skin.frame = bounds.insetBy(dx: inset, dy: inset)
        skin.layer?.cornerRadius = radius - inset
        tint.frame = skin.bounds
        skin.layer?.borderWidth = Presence.solid ? 1.5 : 1
        skin.layer?.borderColor = Presence.color(0xFFEFF5, Presence.solid ? 0.6 : 0.2).cgColor
        divider.frame = CGRect(x: 0, y: 0, width: max(0, progress.bounds.width - 8), height: 1)
        CATransaction.commit()
    }

    private func layoutGlow() {
        let bounds = glowView.bounds
        let silhouette = bounds.insetBy(dx: PillGeometry.glow, dy: PillGeometry.glow)
        let radius = Self.radius(silhouette.height)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        shade.frame = bounds
        shade.path = Presence.rounded(silhouette, radius)
        let ring = CGMutablePath()
        ring.addRect(bounds)
        ring.addPath(Presence.rounded(silhouette, radius))
        shadeMask.path = ring
        shadeMask.frame = bounds
        radiance.frame = bounds
        radianceClip.frame = silhouette.insetBy(dx: -5, dy: -5)
        radianceClip.cornerRadius = radius + 5
        let side = max(silhouette.width, silhouette.height) * 1.52
        radianceSpectrum.bounds = CGRect(x: 0, y: 0, width: side, height: side)
        radianceSpectrum.position = CGPoint(x: radianceClip.bounds.midX, y: radianceClip.bounds.midY)
        CATransaction.commit()
    }

    private func content(open: Bool, width: CGFloat, height: CGFloat? = nil, expansion: CGFloat? = nil) {
        let rows = rows(width: width)
        let height = height ?? (open ? 7 + rows.command + 2 + rows.lane + 5 : rows.command)
        let step = expansion ?? (open ? 1 : 0)
        command.frame = NSRect(x: 17 + 4 * step, y: 7 * step, width: width - 23 - 9 * step, height: rows.command)
        progress.frame = NSRect(x: 21, y: height - 5 - rows.lane, width: width - 34, height: rows.lane)
        let row = command.bounds
        mic.frame = NSRect(x: row.width - 34, y: (row.height - 34) / 2, width: 34, height: 34)
        send.frame = NSRect(x: row.width - 32, y: (row.height - 29) / 2, width: 29, height: 29)
        placeField()
        let lane = progress.bounds
        stopButton.frame = NSRect(x: lane.width - 31, y: (lane.height - 31) / 2, width: 31, height: 31)
        pauseButton.frame = NSRect(x: lane.width - 67, y: (lane.height - 31) / 2, width: 31, height: 31)
        phaseIcon.frame = NSRect(x: 1.5, y: (lane.height - 20) / 2, width: 20, height: 20)
        waveHost.frame = NSRect(x: 0, y: (lane.height - 22) / 2, width: 23, height: 22)
        let line = max(0, lane.width - 27 - 77)
        status.preferredMaxLayoutWidth = line
        let lines = min(lane.height - 2, statusHeight(width: line))
        status.frame = NSRect(x: 27, y: (lane.height - lines) / 2, width: line, height: lines)
        stopButton.layer?.cornerRadius = 15.5
        pauseButton.layer?.cornerRadius = 15.5
    }

    private func statusHeight(width: CGFloat) -> CGFloat {
        guard !status.stringValue.isEmpty, let cell = status.cell else { return 0 }
        let natural = ceil(cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: 10_000)).height)
        guard textScale() <= 1 else { return natural }
        let one = ceil(cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: 100_000, height: 10_000)).height)
        return min(natural, one * 2)
    }

    private func rows(width: CGFloat) -> (command: CGFloat, lane: CGFloat) {
        let field = ceil(self.field.cell?.cellSize.height ?? 19)
        let line = max(1, width - 34 - 27 - 77)
        let text = statusHeight(width: line)
        return (max(PillGeometry.compact.height, field + 27), max(50, text + 16))
    }

    private func height(open: Bool, width: CGFloat) -> CGFloat {
        let rows = rows(width: width)
        return open ? 7 + rows.command + 2 + rows.lane + 5 : rows.command
    }

    private func placeField() {
        let row = command.bounds
        let height = ceil(field.cell?.cellSize.height ?? 19)
        field.frame = NSRect(x: -1, y: (row.height - height) / 2, width: row.width - 38, height: height)
    }

    private func screen() -> (NSScreen, PillAnchor?)? {
        let shown = NSScreen.screens.compactMap { screen in Presence.display(screen).map { (screen, $0) } }
        if let anchor = placements.anchor(among: shown.map(\.1)), let screen = shown.first(where: { $0.1 == anchor.display })?.0 {
            return (screen, anchor)
        }
        if let home, let screen = NSScreen.screens.first(where: { Presence.display($0) == home }) { return (screen, nil) }
        guard let screen = Presence.activeScreen() else { return nil }
        home = Presence.display(screen)
        return (screen, nil)
    }

    private func place(animated: Bool) {
        guard drag == nil, let (screen, anchor) = screen() else { return }
        let standard = PillGeometry.frame(anchor: anchor, open: model.open, visible: screen.visibleFrame)
        let wanted = height(open: model.open, width: standard.width)
        let target = PillGeometry.fit(CGRect(x: standard.minX, y: standard.maxY - wanted, width: standard.width, height: wanted), into: screen.visibleFrame)
        placedHeight = wanted
        settling = .now + .seconds(1)
        morph?.invalidate()
        morph = nil
        let start = body.frame
        guard animated, !reduceMotion(), body.isVisible, start.size != target.size else { return apply(frame: target) }
        let began = CACurrentMediaTime()
        let timer = Timer(timeInterval: 1.0 / 60, repeats: true) { [weak self] timer in
            MainActor.assumeIsolated {
                guard let self else { return timer.invalidate() }
                let progress = min(1, (CACurrentMediaTime() - began) / PillGeometry.duration)
                let eased = CGFloat(PillGeometry.ease(progress))
                func mix(_ a: CGFloat, _ b: CGFloat) -> CGFloat { a + (b - a) * eased }
                self.apply(frame: CGRect(x: mix(start.minX, target.minX), y: mix(start.minY, target.minY),
                                         width: mix(start.width, target.width), height: mix(start.height, target.height)))
                if progress >= 1 {
                    timer.invalidate()
                    self.morph = nil
                }
            }
        }
        morph = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    private func apply(frame: CGRect) {
        body.setFrame(frame, display: true)
        glow.setFrame(frame.insetBy(dx: -PillGeometry.glow, dy: -PillGeometry.glow), display: true)
        let open = (frame.height - PillGeometry.compact.height) / (PillGeometry.expanded.height - PillGeometry.compact.height)
        content(open: open > 0.5, width: frame.width, height: frame.height, expansion: min(max(open, 0), 1))
        bodyView.layoutSubtreeIfNeeded()
        glowView.layoutSubtreeIfNeeded()
    }

    private func render(animated: Bool = true) {
        let wasOpen = model.open
        model.settle()
        let open = model.open
        let scale = textScale()
        status.maximumNumberOfLines = scale <= 1 ? 2 : 0
        status.font = .systemFont(ofSize: 14 * scale, weight: .semibold)
        if status.stringValue != model.line {
            status.stringValue = model.line
            apply(frame: body.frame)
        }
        status.setAccessibilityLabel(model.line)
        status.toolTip = scale <= 1 ? model.line : nil
        let placeholderColor = open ? Presence.color(0xC0B9CA) : Presence.color(0xFFEDF5, 0.94)
        let font: NSFont = .systemFont(ofSize: (open ? 14 : 15) * scale, weight: .regular)
        field.font = font
        field.placeholderAttributedString = NSAttributedString(string: model.placeholder, attributes: [.foregroundColor: placeholderColor, .font: font, .kern: -0.26])
        placeField()
        let empty = field.stringValue.isEmpty
        send.isHidden = empty
        mic.isHidden = !empty
        mic.style(symbol: "mic", size: 20, weight: .regular,
                  tint: model.listening ? Presence.color(0xF9B3DC) : Presence.color(0xFFEFF7),
                  fill: model.listening ? Presence.color(0xF5ADD7, 0.09) : .clear, label: model.listening ? "Stop listening" : "Start voice")
        mic.toolTip = model.listening ? "Stop listening (secondary click: Voice & audio)" : "Start voice (secondary click: Voice & audio)"
        pauseButton.style(symbol: model.paused ? "play.fill" : "pause.fill", size: 12, weight: .bold, tint: Presence.ink,
                          fill: Presence.color(0xFFFFFF, 0.063), label: model.paused ? "Resume" : "Pause")
        pauseButton.isHidden = model.grant == nil
        stopButton.isHidden = model.grant == nil && !model.listening
        stopButton.setAccessibilityLabel(model.grant == nil ? "End voice" : "Stop control")
        let glyph = model.glyph
        phaseIcon.isHidden = glyph == nil
        waveHost.isHidden = glyph != nil
        phaseIcon.image = glyph.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 17, weight: .medium)) }
        levels(model.status?.level)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        tint.colors = open
            ? [Presence.color(0x221D2B, 0.97), Presence.color(0x17131F, 0.97), Presence.color(0x21192A, 0.97)].map { $0.withAlphaComponent(Presence.solid ? 1 : 0.97).cgColor }
            : [Presence.color(0x534053, Presence.solid ? 1 : 0.73), Presence.color(0x402D44, Presence.solid ? 1 : 0.72)].map(\.cgColor)
        tint.locations = open ? [0, 0.72, 1] : [0, 1]
        CATransaction.commit()
        if wasOpen != open {
            if animated, !reduceMotion(), body.isVisible {
                progress.isHidden = false
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = open ? 0.28 : 0.17
                    progress.animator().alphaValue = open ? 1 : 0
                } completionHandler: { [weak self] in
                    MainActor.assumeIsolated {
                        guard let self else { return }
                        self.progress.isHidden = !self.model.open
                    }
                }
            } else {
                progress.alphaValue = open ? 1 : 0
                progress.isHidden = !open
            }
            place(animated: animated)
        } else if body.isVisible, let placedHeight, abs(placedHeight - height(open: open, width: body.frame.width)) > 0.5 {
            place(animated: animated)
        }
        setEdge(body.isVisible ? model.edge(reduceMotion: reduceMotion()) : .off)
        bodyView.setAccessibilityCustomActions(customActions())
        announce()
    }

    private func announce() {
        let resumed = wasPaused && !model.paused && model.grant != nil
        let stillPaused = wasPaused && model.paused
        wasPaused = model.paused
        if stillPaused && (model.listening || model.startingVoice) && model.status?.decision != true { return }
        let line = resumed ? model.grant.map { PresenceCopy.status(model.phase, mode: $0) } ?? model.line : model.line
        let meaningful: Bool
        if model.paused || resumed {
            meaningful = true
        } else if let phase = model.status?.phase {
            meaningful = [.waiting, .failed, .done].contains(phase)
        } else {
            meaningful = model.grant != nil && model.phase == .connecting
        }
        guard meaningful, !line.isEmpty else { return announced = nil }
        guard line != announced else { return }
        announced = line
        announcer(line)
    }

    private func levels(_ level: Double?) {
        let level = CGFloat(level ?? 0)
        let weights: [CGFloat] = [0.6, 0.9, 1, 0.8, 0.55]
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        wave = weights.enumerated().map { index, weight in
            let base: CGFloat = index == 0 || index == 4 ? 11 : 17
            return base * (0.3 + 0.87 * level * weight)
        }
        for (index, bar) in bars.enumerated() {
            bar.frame = CGRect(x: 1.5 + CGFloat(index) * 4.5, y: (22 - wave[index]) / 2, width: 2.5, height: wave[index])
        }
        CATransaction.commit()
    }

    private func setEdge(_ edge: PillEdge) {
        guard edge != shownEdge else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        let previous = shownEdge
        shownEdge = edge
        let spectra = [rimSpectrum, radianceSpectrum]
        let fade = !reduceMotion() && body.isVisible
        func opacity(_ layer: CALayer, _ value: Float) {
            if fade {
                let animation = CABasicAnimation(keyPath: "opacity")
                animation.fromValue = layer.presentation()?.opacity ?? layer.opacity
                animation.toValue = value
                animation.duration = 0.35
                layer.add(animation, forKey: "fade")
            }
            layer.opacity = value
        }
        switch edge {
        case .off:
            opacity(rim, 0)
            opacity(radiance, 0)
            radiance.removeAnimation(forKey: "bloom")
            for spectrum in spectra {
                spectrum.removeAnimation(forKey: "orbit")
                spectrum.speed = 1
                spectrum.timeOffset = 0
            }
            if !fade { [rim, radiance].forEach { $0.removeAllAnimations() } }
        case .still:
            opacity(rim, 1)
            opacity(radiance, 0.92)
            radiance.removeAnimation(forKey: "bloom")
            spectra.forEach { $0.removeAnimation(forKey: "orbit") }
        case .frozen:
            opacity(rim, 0.62)
            radiance.removeAnimation(forKey: "bloom")
            opacity(radiance, 0.28)
            for spectrum in spectra {
                let now = spectrum.convertTime(CACurrentMediaTime(), from: nil)
                spectrum.speed = 0
                spectrum.timeOffset = now
            }
        case .running:
            opacity(rim, 1)
            opacity(radiance, 0.92)
            for spectrum in spectra {
                if previous == .frozen, spectrum.animation(forKey: "orbit") != nil {
                    let paused = spectrum.timeOffset
                    spectrum.speed = 1
                    spectrum.timeOffset = 0
                    spectrum.beginTime = 0
                    spectrum.beginTime = spectrum.convertTime(CACurrentMediaTime(), from: nil) - paused
                    continue
                }
                let orbit = CABasicAnimation(keyPath: "transform.rotation.z")
                orbit.fromValue = 0
                orbit.toValue = -2 * CGFloat.pi
                orbit.duration = 4.4
                orbit.repeatCount = .infinity
                orbit.timingFunction = CAMediaTimingFunction(name: .linear)
                spectrum.add(orbit, forKey: "orbit")
            }
            let bloom = CABasicAnimation(keyPath: "opacity")
            bloom.fromValue = 0.77
            bloom.toValue = 1
            bloom.duration = 2.4
            bloom.autoreverses = true
            bloom.repeatCount = .infinity
            bloom.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
            radiance.add(bloom, forKey: "bloom")
        }
    }

    func show() async -> Bool {
        if !body.isVisible {
            place(animated: false)
            glow.orderFrontRegardless()
            body.orderFrontRegardless()
            settling = .now + .seconds(1)
            render(animated: false)
        }
        if body.isVisible && body.occlusionState.contains(.visible) { return true }
        return await withCheckedContinuation { continuation in
            settleVisibility(false)
            visibilityWaiter = continuation
            visibilityObserver = NotificationCenter.default.addObserver(forName: NSWindow.didChangeOcclusionStateNotification,
                object: body, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    if let body = self?.body, body.isVisible, body.occlusionState.contains(.visible) { self?.settleVisibility(true) }
                }
            }
            let timer = Timer(timeInterval: 1, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated { self?.settleVisibility(self.map { $0.body.isVisible && $0.body.occlusionState.contains(.visible) } == true) }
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

    func reveal() {
        Task { @MainActor in
            _ = await show()
        }
    }

    func close() {
        clearVoiceStart()
        model.listening = false
        morph?.invalidate()
        morph = nil
        linger?.invalidate()
        linger = nil
        settleVisibility(false)
        releaseFieldFocus(keepVisible: false)
        glow.orderOut(nil)
        body.orderOut(nil)
        setEdge(.off)
        [glowView.layer, bodyView.layer].compactMap { $0 }.forEach { layer in
            func strip(_ layer: CALayer) { layer.removeAllAnimations(); (layer.sublayers ?? []).forEach(strip) }
            strip(layer)
        }
    }

    func bind(_ mode: ControlMode) {
        clearVoiceStart()
        model.listening = false
        linger?.invalidate()
        linger = nil
        model.grant = mode
        model.phase = .connecting
        model.status = nil
        canDraw = mode != .background
        render()
    }

    func unbind(announce: Bool) {
        clearVoiceStart()
        let wasGranted = model.grant != nil
        model.grant = nil
        model.listening = false
        canDraw = false
        if drawing { drawing = false }
        model.status = announce && wasGranted ? PillStatus(phase: .done, text: "Stopped", level: nil) : nil
        releaseFieldFocus(keepVisible: true)
        render()
        if model.status != nil { scheduleCollapse() }
    }

    func apply(_ update: PillStatus) {
        guard let update = update.sanitized else { return }
        if model.grant == .background {
            if update.voice == true && model.status?.decision == true { return }
            if update.phase == .listening && update.voice == true && !model.startingVoice && !model.listening { return }
            if update.decision == true && (model.startingVoice || model.listening) { endVoice() }
            if update.decision == false && (model.startingVoice || model.listening || model.status?.voice == true && model.status?.phase == .failed) { return }
        }
        if [.listening, .idle, .failed].contains(update.phase) { clearVoiceStart() }
        linger?.invalidate()
        linger = nil
        model.status = update.phase == .idle && update.text.isEmpty ? nil : update
        if update.phase == .listening { model.listening = true }
        if update.phase == .idle || update.phase == .failed { model.listening = false }
        if update.phase == .acting, model.grant != nil, !model.paused { model.phase = .working }
        render()
        if model.grant == nil, update.phase == .done, update.decision != true { scheduleCollapse() }
    }

    func acting(_ active: Bool) {
        guard model.grant != nil else { return }
        if active || model.phase == .connecting { model.phase = .working }
        render()
    }

    func pause(_ reason: PauseReason) {
        guard model.grant != nil else { return }
        model.phase = .paused(reason)
        render()
    }

    func resume() {
        guard model.grant != nil else { return }
        model.phase = .working
        render()
    }

    func listening(_ enabled: Bool) {
        clearVoiceStart()
        model.listening = enabled
        render()
    }

    func penChanged(_ enabled: Bool) {
        drawing = enabled
        render()
    }

    private func scheduleCollapse() {
        linger?.invalidate()
        let timer = Timer(timeInterval: 1.5, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.model.grant == nil else { return }
                self.model.status = nil
                self.render()
            }
        }
        linger = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    func resetPosition() {
        placements.reset()
        if let current = NSScreen.screens.first(where: { $0.frame.contains(NSPoint(x: body.frame.midX, y: body.frame.maxY - 1)) }) {
            home = Presence.display(current)
        }
        place(animated: !reduceMotion())
    }

    func type(_ text: String) {
        field.stringValue = text
        controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: field))
    }

    func openSettings() { actions.settings() }

    func dragBegan(_ point: NSPoint) {
        drag = (point, body.frame.origin, false)
    }

    func dragMoved(_ point: NSPoint) -> Bool {
        guard var current = drag else { return false }
        let dx = point.x - current.pointer.x
        let dy = point.y - current.pointer.y
        if !current.moved, hypot(dx, dy) < PillGeometry.dragThreshold { return false }
        current.moved = true
        drag = current
        let wanted = CGRect(origin: CGPoint(x: current.origin.x + dx, y: current.origin.y + dy), size: body.frame.size)
        let screen = NSScreen.screens.first(where: { $0.frame.contains(point) }) ?? NSScreen.screens.first(where: { $0.frame.intersects(wanted) })
        let fitted = screen.map { PillGeometry.fit(wanted, into: $0.visibleFrame) } ?? wanted
        body.setFrameOrigin(fitted.origin)
        glow.setFrameOrigin(NSPoint(x: fitted.minX - PillGeometry.glow, y: fitted.minY - PillGeometry.glow))
        return true
    }

    func dragEnded() -> Bool {
        guard let finished = drag else { return false }
        drag = nil
        guard finished.moved else { return false }
        let top = NSPoint(x: body.frame.midX, y: body.frame.maxY - 1)
        guard let screen = NSScreen.screens.first(where: { $0.frame.contains(top) }) ?? NSScreen.screens.first(where: { $0.frame.intersects(body.frame) }),
              let display = Presence.display(screen) else { return true }
        let saved = PillGeometry.anchor(body.frame, display: display, visible: screen.visibleFrame)
        home = display
        placements.save(saved)
        return true
    }

    private func releaseFieldFocus(keepVisible: Bool) {
        let wasVisible = body.isVisible
        let wasKey = body.isKeyWindow
        body.fieldRequested = false
        field.focusable = false
        model.focused = false
        if field.currentEditor() != nil || body.firstResponder === field {
            body.makeFirstResponder(nil)
        }
        if wasKey {
            if keepVisible && wasVisible {
                settling = .now + .seconds(1)
            }
            body.orderOut(nil)
            if keepVisible && wasVisible {
                body.orderFrontRegardless()
            }
        }
    }

    private func focusField() {
        guard body.isVisible else { return }
        body.fieldRequested = true
        field.focusable = true
        body.makeKey()
        if !body.isKeyWindow || !body.makeFirstResponder(field) {
            releaseFieldFocus(keepVisible: true)
        }
    }

    func controlTextDidChange(_ notification: Notification) {
        model.draft = !field.stringValue.isEmpty
        render()
    }

    func controlTextDidBeginEditing(_ notification: Notification) {
        model.focused = true
        render()
    }

    func controlTextDidEndEditing(_ notification: Notification) {
        body.fieldRequested = false
        field.focusable = false
        model.focused = false
        render()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        switch selector {
        case #selector(NSResponder.insertNewline(_:)):
            sendClicked()
            return true
        case #selector(NSResponder.cancelOperation(_:)):
            escape()
            return true
        default:
            return false
        }
    }

    private func escape() {
        if chord.press(at: clock_gettime_nsec_np(CLOCK_UPTIME_RAW)), model.grant != nil {
            actions.stop()
            releaseFieldFocus(keepVisible: true)
            return
        }
        if drawing {
            actions.draw(false)
            return
        }
        if !field.stringValue.isEmpty {
            type("")
            return
        }
        releaseFieldFocus(keepVisible: true)
    }

    @objc private func sendClicked() {
        let text = field.stringValue
        guard let clean = Self.steerText(text) else { return }
        type("")
        actions.submit(clean)
    }

    @objc private func micClicked() {
        if model.listening { return endVoice() }
        guard !model.startingVoice, model.status?.decision != true else { return }
        model.startingVoice = true
        if model.grant == .background { render() }
        let timer = Timer(timeInterval: 15, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.model.startingVoice else { return }
                self.actions.voice(false)
                self.apply(PillStatus(phase: .failed, text: "Voice didn’t start. Open this Session on this Mac and check Voice & audio.", level: nil, voice: true))
            }
        }
        voiceDeadline = timer
        RunLoop.main.add(timer, forMode: .common)
        actions.voice(true)
    }

    private func clearVoiceStart() {
        voiceDeadline?.invalidate()
        voiceDeadline = nil
        model.startingVoice = false
    }

    private func endVoice() {
        clearVoiceStart()
        model.listening = false
        if model.status?.phase == .listening { model.status = nil }
        render()
        actions.voice(false)
    }

    @objc private func pauseClicked() {
        if model.paused { actions.resume() } else { actions.pause() }
    }

    @objc private func stopClicked() {
        if model.grant != nil {
            actions.stop()
        } else if model.listening {
            endVoice()
        }
    }

    func entries() -> [(String, String, Bool, () -> Void)] {
        let granted = model.grant != nil
        return [
            ("Stop control", "\u{1B}", granted, { [weak self] in self?.actions.stop() }),
            ("Stop action", "", granted, { [weak self] in self?.actions.stopAction() }),
            ("Take over", "", granted && model.grant != .showMe && !model.paused, { [weak self] in self?.actions.takeOver() }),
            (model.paused ? "Resume" : "Pause", "", granted, { [weak self] in self?.pauseClicked() }),
            ("End voice", "", model.listening, { [weak self] in self?.endVoice() }),
            (drawing ? "Stop drawing" : "Draw", "d", canDraw && granted, { [weak self] in
                guard let self else { return }
                self.actions.draw(!self.drawing)
            }),
            ("Undo stroke", "z", drawing, { [weak self] in self?.actions.undo() }),
            ("Clear drawing", "", canDraw && granted, { [weak self] in self?.actions.clearDrawing() }),
            ("Reset position", "", true, { [weak self] in self?.resetPosition() }),
            ("Voice & audio…", ",", true, { [weak self] in self?.openSettings() }),
        ]
    }

    private func menu() -> NSMenu {
        let menu = NSMenu(title: "Live Control")
        menu.autoenablesItems = false
        menuActions = []
        for (index, entry) in entries().enumerated() {
            if index == 5 || index == 8 { menu.addItem(.separator()) }
            let action = MenuAction(entry.3)
            menuActions.append(action)
            let item = NSMenuItem(title: entry.0, action: #selector(MenuAction.fire), keyEquivalent: entry.1 == "\u{1B}" ? "" : entry.1)
            item.target = action
            item.isEnabled = entry.2
            menu.addItem(item)
        }
        return menu
    }

    private func customActions() -> [NSAccessibilityCustomAction] {
        entries().filter(\.2).map { entry in
            let run = entry.3
            return NSAccessibilityCustomAction(name: entry.0) { run(); return true }
        }
    }

    func showMenu() {
        NSMenu.popUpContextMenu(menu(), with: NSEvent.mouseEvent(with: .rightMouseDown, location: NSPoint(x: 20, y: 20), modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: body.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
            pressure: 1) ?? NSEvent(), for: bodyView)
    }
}
