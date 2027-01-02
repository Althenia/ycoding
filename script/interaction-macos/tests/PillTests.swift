import AppKit
import ScreenCaptureKit

@MainActor
final class Scenario {
    let name: String
    private(set) var failed = false

    init(_ name: String) { self.name = name }

    func expect(_ condition: Bool, _ detail: @autoclosure () -> String) {
        guard !condition else { return }
        failed = true
        print("  FAIL \(name): \(detail())")
    }
}

@MainActor
final class Report {
    private(set) var failed: [String] = []

    func run(_ name: String, _ body: (Scenario) async -> Void) async {
        let scenario = Scenario(name)
        await body(scenario)
        print("\(scenario.failed ? "FAIL" : "PASS"): \(name)")
        if scenario.failed { failed.append(name) }
    }
}

@MainActor
enum Pointer {
    static func press(_ panel: NSPanel, at start: NSPoint, dragTo end: NSPoint? = nil, button: NSEvent.EventType = .leftMouseDown) {
        func send(_ type: NSEvent.EventType, _ point: NSPoint) {
            guard let event = NSEvent.mouseEvent(with: type, location: panel.convertPoint(fromScreen: point), modifierFlags: [],
                                                 timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
                                                 context: nil, eventNumber: 0, clickCount: 1, pressure: 1) else { return }
            panel.sendEvent(event)
        }
        send(.leftMouseDown, start)
        if let end {
            send(.leftMouseDragged, NSPoint(x: start.x + (end.x - start.x) / 2, y: start.y + (end.y - start.y) / 2))
            send(.leftMouseDragged, end)
        }
        send(.leftMouseUp, end ?? start)
    }
}

@MainActor
func settle(_ seconds: TimeInterval) {
    let until = Date(timeIntervalSinceNow: seconds)
    while Date() < until {
        if let event = NSApplication.shared.nextEvent(matching: .any, until: Date(timeIntervalSinceNow: 0.01), inMode: .default, dequeue: true) {
            NSApplication.shared.sendEvent(event)
        }
    }
}

@MainActor
func near(_ a: CGFloat, _ b: CGFloat, _ tolerance: CGFloat = 0.6) -> Bool { abs(a - b) <= tolerance }

@MainActor
final class Backdrop {
    let window: NSWindow

    init(_ frame: NSRect) {
        window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.level = .floating
        window.isReleasedWhenClosed = false
        window.ignoresMouseEvents = true
        let view = NSView(frame: NSRect(origin: .zero, size: frame.size))
        view.wantsLayer = true
        let paper = CAGradientLayer()
        paper.frame = view.bounds
        paper.colors = [0x381933, 0xA03E61, 0xDB6776, 0x773661, 0x322450, 0x16172F].map {
            NSColor(srgbRed: CGFloat($0 >> 16 & 0xFF) / 255, green: CGFloat($0 >> 8 & 0xFF) / 255, blue: CGFloat($0 & 0xFF) / 255, alpha: 1).cgColor
        }
        paper.startPoint = CGPoint(x: 0.1, y: 1)
        paper.endPoint = CGPoint(x: 0.9, y: 0)
        view.layer?.addSublayer(paper)
        window.contentView = view
        window.orderFrontRegardless()
    }

    func capture(_ pill: LivePill, to path: String) async -> Bool {
        guard let shareable = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true),
              let screen = NSScreen.screens.first(where: { $0.frame.intersects(window.frame) }),
              let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber,
              let display = shareable.displays.first(where: { $0.displayID == number.uint32Value }) else { return false }
        let ids = Set([window.windowNumber] + pill.panels.map(\.windowNumber)).map(CGWindowID.init)
        let windows = shareable.windows.filter { ids.contains($0.windowID) }
        guard windows.count == ids.count else { return false }
        let filter = SCContentFilter(display: display, including: windows)
        let configuration = SCStreamConfiguration()
        let primary = NSScreen.screens[0].frame
        let local = CGRect(x: window.frame.minX - screen.frame.minX, y: primary.maxY - window.frame.maxY - (primary.maxY - screen.frame.maxY),
                           width: window.frame.width, height: window.frame.height)
        configuration.sourceRect = local
        configuration.width = Int(local.width * screen.backingScaleFactor)
        configuration.height = Int(local.height * screen.backingScaleFactor)
        configuration.showsCursor = false
        guard let image = try? await SCScreenshotManager.captureImage(contentFilter: filter, configuration: configuration),
              let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]) else { return false }
        return (try? png.write(to: URL(fileURLWithPath: path))) != nil
    }

    func close() { window.orderOut(nil) }
}

final class Memory {
    var values: [String: Any] = [:]

    var placements: PillPlacements {
        PillPlacements(load: { [self] in values[$0] }, store: { [self] in values[$0] = $1 }, remove: { [self] in values[$0] = nil })
    }
}

@main
struct PillTests {
    @MainActor
    static func main() async {
        guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else {
            LocalMacTest.requireConsole()
            return await run()
        }
        await run()
    }

    @MainActor
    private static func run() async {
        setvbuf(stdout, nil, _IOLBF, 0)
        Thread.detachNewThread {
            Thread.sleep(forTimeInterval: 120)
            print("FAIL: pill scenarios did not finish within 120 s")
            exit(1)
        }
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        signal(SIGTERM) { _ in _exit(143) }
        let memory = Memory()
        guard let screen = Presence.activeScreen(), let display = Presence.display(screen) else {
            print("FAIL: no display to present on")
            exit(1)
        }
        let renders = ProcessInfo.processInfo.environment["PILL_RENDER_DIR"]
        let report = Report()
        settle(0.3)
        let frontBefore = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let visible = screen.visibleFrame
        let animated = !Presence.reduceMotion
        let home = NSRect(x: visible.midX - 151, y: visible.maxY - 16 - 46, width: 302, height: 46)

        final class Calls {
            var stops = 0, pauses = 0, resumes = 0, settings = 0
            var submitted: [String] = []
            var voice: [Bool] = []
        }
        func fresh() -> PillPlacements {
            memory.values.removeAll()
            return memory.placements
        }
        func make(_ placements: PillPlacements, reduceMotion: Bool? = nil, textScale: CGFloat = 1, calls: Calls = Calls()) -> LivePill {
            let reduceMotion = reduceMotion ?? !animated
            return LivePill(placements: placements, reduceMotion: { reduceMotion }, textScale: { textScale }, actions: LivePill.Actions(
                stop: { calls.stops += 1 }, pause: { calls.pauses += 1 }, resume: { calls.resumes += 1 }, stopAction: {}, takeOver: {},
                voice: { calls.voice.append($0) }, submit: { calls.submitted.append($0) }, draw: { _ in }, undo: {}, clearDrawing: {},
                settings: { calls.settings += 1 }))
        }
        func present(_ pill: LivePill) async -> Bool {
            let shown = Task { await pill.show() }
            settle(0.4)
            return await shown.value
        }
        func button(_ pill: LivePill, _ label: String) -> NSButton? {
            func all(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(all) }
            return pill.panels.compactMap(\.contentView).flatMap(all).compactMap { $0 as? NSButton }
                .first { $0.accessibilityLabel() == label && !$0.isHiddenOrHasHiddenAncestor }
        }
        func untouchedFocus(_ scenario: Scenario, _ pill: LivePill) {
            scenario.expect(!NSApplication.shared.isActive, "the helper activated itself")
            scenario.expect(NSWorkspace.shared.frontmostApplication?.processIdentifier == frontBefore, "the frontmost app changed")
            scenario.expect(!pill.panels.contains(where: \.isKeyWindow), "a pill panel became key")
        }
        func steady(_ scenario: Scenario, _ frame: NSRect, top: CGFloat, midX: CGFloat, size: NSSize) {
            scenario.expect(near(frame.maxY, top) && near(frame.midX, midX) && near(frame.width, size.width) && near(frame.height, size.height),
                            "frame \(frame) not \(size) under top \(top) centered at \(midX)")
        }
        let backdrop = Backdrop(NSRect(x: visible.midX - 300, y: visible.maxY - 260, width: 600, height: 260))
        defer { backdrop.close() }
        func render(_ pill: LivePill, _ name: String) async {
            guard let renders else { return }
            if !(await backdrop.capture(pill, to: "\(renders)/\(name).png")) { print("  render \(name) unavailable") }
        }

        await report.run("idle: one 302×46 control 16 pt below the usable top edge with only its label and microphone") { scenario in
            let pill = make(fresh())
            scenario.expect(await present(pill), "the pill did not reach the screen")
            steady(scenario, pill.frame, top: visible.maxY - 16, midX: visible.midX, size: NSSize(width: 302, height: 46))
            scenario.expect(pill.frame == home, "frame \(pill.frame) not \(home)")
            scenario.expect(near(pill.radius, 24), "radius \(pill.radius)")
            scenario.expect(pill.texts == ["Control computer"], "texts \(pill.texts)")
            scenario.expect(button(pill, "Start voice")?.image?.size == NSSize(width: 20, height: 20), "microphone is not the 20 pt outline")
            scenario.expect(button(pill, "Stop control") == nil, "idle shows Stop")
            scenario.expect(pill.edge == .off && pill.motions.isEmpty, "idle animates: \(pill.edge) \(pill.motions)")
            let clickable = pill.panels.filter { !$0.ignoresMouseEvents }
            scenario.expect(clickable.count == 1 && clickable[0].frame == pill.frame, "hit area is not the silhouette: \(clickable.map(\.frame))")
            scenario.expect(pill.panels.allSatisfy { $0.styleMask.contains(.nonactivatingPanel) && !$0.canBecomeMain && $0.styleMask.contains(.borderless) },
                            "a panel can activate")
            untouchedFocus(scenario, pill)
            await render(pill, "idle")
            pill.close()
            scenario.expect(!pill.visible && pill.panels.allSatisfy { !$0.isVisible }, "close left a panel on screen")
        }

        await report.run("idle: legacy orb coordinates are ignored on first pill launch") { scenario in
            let placements = fresh()
            memory.values["livePresence.\(display)"] = [12.0, 34.0]
            let pill = make(placements)
            _ = await present(pill)
            scenario.expect(pill.frame == home, "legacy offset moved the pill: \(pill.frame)")
            pill.close()
        }

        await report.run("active: a grant grows down and out to 444×110 around a steady top anchor with a running neon edge") { scenario in
            let calls = Calls()
            let pill = make(fresh(), calls: calls)
            _ = await present(pill)
            pill.bind(.attended)
            if animated, renders != nil {
                settle(0.10)
                await render(pill, "expansion")
            }
            settle(animated ? 0.6 : 0.05)
            steady(scenario, pill.frame, top: home.maxY, midX: home.midX, size: NSSize(width: 444, height: 110))
            scenario.expect(near(pill.radius, 31), "radius \(pill.radius)")
            scenario.expect(pill.edge == (animated ? .running : .still), "edge \(pill.edge)")
            if animated {
                scenario.expect(pill.motions.isSuperset(of: ["orbit", "bloom"]), "motions \(pill.motions)")
                scenario.expect(pill.timings["orbit"] == 4.4 && pill.timings["bloom"] == 2.4, "timings \(pill.timings)")
            }
            scenario.expect(pill.texts.contains("Getting ready"), "texts \(pill.texts)")
            scenario.expect(button(pill, "Stop control") != nil && button(pill, "Pause") != nil, "Stop or Pause missing")
            let clickable = pill.panels.filter { !$0.ignoresMouseEvents }
            scenario.expect(clickable.count == 1 && clickable[0].frame == pill.frame, "glow takes clicks: \(clickable.map(\.frame))")
            untouchedFocus(scenario, pill)
            await render(pill, "active")
            pill.apply(PillStatus(phase: .listening, text: "Where can I change parallel jobs?", level: 0.8))
            settle(0.1)
            scenario.expect(pill.texts.contains("Where can I change parallel jobs?"), "status \(pill.texts)")
            scenario.expect(pill.wave.max() ?? 0 > 10, "waveform ignored a real level: \(pill.wave)")
            await render(pill, "listening")
            pill.apply(PillStatus(phase: .listening, text: "Listening…", level: 0))
            scenario.expect((pill.wave.max() ?? 99) <= 6, "silent waveform still moves: \(pill.wave)")
            scenario.expect(!pill.motions.contains("wave"), "waveform animates without a level")
            pill.apply(PillStatus(phase: .acting, text: "Setting Parallel jobs to 8", level: nil))
            await render(pill, "acting")
            button(pill, "Pause")?.performClick(nil)
            scenario.expect(calls.pauses == 1, "Pause not requested")
            pill.pause(.userTakeover)
            settle(0.4)
            scenario.expect(pill.edge == .frozen, "pause did not freeze the edge: \(pill.edge)")
            scenario.expect(button(pill, "Resume") != nil, "no Resume")
            await render(pill, "paused")
            button(pill, "Resume")?.performClick(nil)
            scenario.expect(calls.resumes == 1, "Resume not requested")
            pill.resume()
            settle(0.4)
            scenario.expect(pill.edge == (animated ? .running : .still), "resume did not restart: \(pill.edge)")
            pill.apply(PillStatus(phase: .waiting, text: "Approve changing Parallel jobs from 4 to 8", level: nil, decision: true))
            await render(pill, "approval")
            pill.apply(PillStatus(phase: .failed, text: "Couldn't verify Parallel jobs. Check it and try again.", level: nil))
            await render(pill, "failure")
            button(pill, "Stop control")?.performClick(nil)
            scenario.expect(calls.stops == 1, "Stop control not requested once: \(calls.stops)")
            untouchedFocus(scenario, pill)
            pill.close()
        }

        await report.run("completion: a stopped grant shows its result, then collapses to the idle silhouette") { scenario in
            let pill = make(fresh())
            _ = await present(pill)
            pill.bind(.showMe)
            settle(0.6)
            pill.unbind(announce: true)
            settle(0.05)
            scenario.expect(pill.texts.contains("Stopped") && pill.frame.height > 100, "no brief result: \(pill.texts) \(pill.frame)")
            await render(pill, "stopped")
            settle(2.3)
            steady(scenario, pill.frame, top: home.maxY, midX: home.midX, size: NSSize(width: 302, height: 46))
            scenario.expect(pill.edge == .off && pill.motions.isEmpty, "collapsed pill still animates: \(pill.motions)")
            scenario.expect(pill.texts == ["Control computer"], "texts \(pill.texts)")
            scenario.expect(pill.visible, "the idle control disappeared")
            pill.close()
        }

        await report.run("drag: under 4 pt is a click, a longer drag moves and saves a normalized top-center anchor") { scenario in
            let placements = fresh()
            let pill = make(placements)
            _ = await present(pill)
            let glass = NSPoint(x: pill.frame.minX + 60, y: pill.frame.minY + 4)
            let placeholder = NSPoint(x: pill.frame.minX + 60, y: pill.frame.midY)
            let surface = pill.panels.first { !$0.ignoresMouseEvents }!
            Pointer.press(surface, at: glass, dragTo: NSPoint(x: glass.x + 3, y: glass.y))
            scenario.expect(pill.frame == home && placements.anchor() == nil, "a 3 pt press moved the pill: \(pill.frame)")
            Pointer.press(surface, at: placeholder, dragTo: NSPoint(x: placeholder.x - 220, y: placeholder.y - 140))
            scenario.expect(near(pill.frame.minX, home.minX - 220) && near(pill.frame.minY, home.minY - 140), "drag \(pill.frame)")
            guard let saved = placements.anchor() else { return scenario.expect(false, "drag end saved nothing") }
            scenario.expect(saved.display == display, "anchor display \(saved.display)")
            scenario.expect(near(CGFloat(saved.x), (pill.frame.midX - visible.minX) / visible.width, 0.001)
                            && near(CGFloat(saved.y), (visible.maxY - pill.frame.maxY) / visible.height, 0.001), "anchor \(saved)")
            let moved = pill.frame
            pill.close()
            let reopened = make(placements)
            _ = await present(reopened)
            scenario.expect(near(reopened.frame.minX, moved.minX) && near(reopened.frame.maxY, moved.maxY), "reopen lost the spot: \(reopened.frame)")
            reopened.bind(.attended)
            settle(0.6)
            steady(scenario, reopened.frame, top: moved.maxY, midX: moved.midX, size: NSSize(width: 444, height: 110))
            reopened.unbind(announce: false)
            settle(0.6)
            reopened.resetPosition()
            settle(0.1)
            scenario.expect(reopened.frame == home && placements.anchor() == nil, "reset kept \(reopened.frame) \(String(describing: placements.anchor()))")
            reopened.close()
        }

        await report.run("drag: expansion near an edge stays inside without overwriting the saved compact anchor") { scenario in
            let placements = fresh()
            placements.save(PillAnchor(display: display, x: Double((visible.maxX - 151 - visible.minX) / visible.width), y: 0.5))
            let saved = placements.anchor()
            let pill = make(placements)
            _ = await present(pill)
            let compact = pill.frame
            pill.bind(.attended)
            settle(0.6)
            scenario.expect(visible.contains(pill.frame) && near(pill.frame.maxY, compact.maxY), "expanded past the edge: \(pill.frame)")
            scenario.expect(placements.anchor() == saved, "expansion overwrote the anchor")
            pill.unbind(announce: false)
            settle(0.6)
            scenario.expect(near(pill.frame.minX, compact.minX) && near(pill.frame.maxY, compact.maxY), "collapse lost the spot: \(pill.frame)")
            pill.close()
        }

        await report.run("restore: a missing display opens at top center and keeps its saved spot") { scenario in
            let placements = fresh()
            let missing = PillAnchor(display: "00000000-0000-0000-0000-00000000DEAD", x: 0.1, y: 0.6)
            placements.save(missing)
            let pill = make(placements)
            _ = await present(pill)
            scenario.expect(pill.frame == home, "missing display moved the pill: \(pill.frame)")
            scenario.expect(placements.anchor() == missing, "missing display spot was dropped")
            pill.close()
        }

        await report.run("compose: a draft swaps the microphone for Send and submits once") { scenario in
            let calls = Calls()
            let pill = make(fresh(), calls: calls)
            _ = await present(pill)
            pill.type("Set parallel jobs to 8")
            scenario.expect(button(pill, "Send") != nil && button(pill, "Start voice") == nil, "draft kept the microphone")
            scenario.expect(pill.frame == home, "typing expanded the idle pill")
            button(pill, "Send")?.performClick(nil)
            scenario.expect(calls.submitted == ["Set parallel jobs to 8"], "submitted \(calls.submitted)")
            scenario.expect(button(pill, "Start voice") != nil, "Send did not clear the draft")
            button(pill, "Start voice")?.performClick(nil)
            scenario.expect(calls.voice == [true], "mic click did not request listening: \(calls.voice)")
            scenario.expect(button(pill, "Start voice") != nil && pill.frame == home, "mic showed listening before the recognizer confirmed it")
            pill.apply(PillStatus(phase: .failed, text: "Speech input is off. Turn it on in Voice & audio.", level: nil))
            scenario.expect(button(pill, "Start voice") != nil && pill.texts.contains("Speech input is off. Turn it on in Voice & audio."),
                            "disabled recognition was not shown truthfully: \(pill.texts)")
            pill.apply(PillStatus(phase: .listening, text: "Listening…", level: 0.2))
            settle(0.6)
            scenario.expect(button(pill, "Stop listening") != nil && pill.frame.height > 100, "confirmed listening not shown")
            button(pill, "Stop listening")?.performClick(nil)
            scenario.expect(calls.voice == [true, false] && button(pill, "Start voice") != nil, "ending voice did not release the mic: \(calls.voice)")
            pill.apply(PillStatus(phase: .listening, text: "Listening…", level: 0.2))
            pill.apply(PillStatus(phase: .idle, text: "", level: nil))
            scenario.expect(button(pill, "Start voice") != nil, "idle status left the mic active")
            settle(0.6)
            scenario.expect(pill.frame == home && pill.model.grant == nil, "ending voice expanded or granted: \(pill.frame)")
            pill.openSettings()
            scenario.expect(calls.settings == 1, "Voice & audio not reachable")
            scenario.expect(calls.stops == 0, "composing stopped control")
            pill.close()
        }

        await report.run("paused background: a mic press gets feedback and never resumes input") { scenario in
            let calls = Calls()
            let pill = make(fresh(), reduceMotion: true, calls: calls)
            defer { pill.close() }
            pill.bind(.background)
            scenario.expect(await present(pill), "covered grant has no pill")
            pill.pause(.userTakeover)
            let frame = pill.frame
            button(pill, "Start voice")?.performClick(nil)
            scenario.expect(calls.voice == [true] && !pill.model.listening, "mic did not request a local listener exactly once")
            scenario.expect(pill.model.line.contains("Paused") && pill.model.line.contains("Starting"), "waiting feedback missing: \(pill.model.line)")
            button(pill, "Start voice")?.performClick(nil)
            scenario.expect(calls.voice == [true], "repeated startup requested a second listener")
            pill.apply(PillStatus(phase: .failed, text: "Speech input is off. Check Voice & audio.", level: nil))
            scenario.expect(pill.model.line.contains("Paused") && pill.model.line.contains("Speech input is off"), "unavailable mic swallowed by pause")
            await render(pill, "paused-failed")
            button(pill, "Start voice")?.performClick(nil)
            pill.apply(PillStatus(phase: .listening, text: "Listening…", level: 0.5))
            scenario.expect(pill.model.line.contains("Paused") && pill.model.line.contains("Listening"), "paused listening concealed")
            scenario.expect(button(pill, "Stop listening") != nil && button(pill, "Resume") != nil && button(pill, "Stop control") != nil, "missing controls")
            await render(pill, "paused-listening")
            button(pill, "Stop listening")?.performClick(nil)
            scenario.expect(calls.voice == [true, true, false] && !pill.model.listening, "ending voice failed")
            scenario.expect(calls.resumes == 0 && calls.stops == 0 && calls.submitted.isEmpty, "voice changed the grant")
            scenario.expect(pill.model.paused && pill.edge == .frozen && pill.frame == frame, "mic changed the paused state or frame")
            untouchedFocus(scenario, pill)
        }

        await report.run("reduced motion: geometry changes instantly and nothing loops") { scenario in
            let pill = make(fresh(), reduceMotion: true)
            _ = await present(pill)
            pill.bind(.attended)
            steady(scenario, pill.frame, top: home.maxY, midX: home.midX, size: NSSize(width: 444, height: 110))
            scenario.expect(pill.edge == .still && pill.motions.isEmpty, "reduced motion animates: \(pill.motions)")
            pill.apply(PillStatus(phase: .speaking, text: "Use − or + to set the job limit.", level: 0.6))
            scenario.expect(pill.motions.isEmpty, "reduced motion waveform animates")
            pill.close()
        }

        func fields(_ pill: LivePill) -> [NSTextField] {
            func all(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(all) }
            return pill.panels.compactMap(\.contentView).flatMap(all).compactMap { $0 as? NSTextField }.filter { !$0.isHiddenOrHasHiddenAncestor }
        }
        func clipped(_ pill: LivePill) -> [String] {
            fields(pill).compactMap { field in
                let shown = field.stringValue.isEmpty ? field.placeholderAttributedString ?? NSAttributedString() : field.attributedStringValue
                guard shown.length > 0 else { return nil }
                let wraps = field.cell?.wraps ?? false
                let size = shown.boundingRect(with: CGSize(width: wraps ? field.bounds.width - 4 : .greatestFiniteMagnitude, height: .greatestFiniteMagnitude),
                                              options: [.usesLineFragmentOrigin, .usesFontLeading]).size
                let clamped = wraps && field.maximumNumberOfLines > 0 && field.cell?.truncatesLastVisibleLine == true
                let one = clamped
                    ? field.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: 100_000, height: 10_000)).height ?? size.height
                    : size.height
                let neededHeight = clamped ? min(size.height, one * CGFloat(field.maximumNumberOfLines)) : size.height
                let fits = ceil(neededHeight) <= field.bounds.height + 0.5 && (wraps || ceil(size.width) <= field.bounds.width - 4 + 0.5)
                let inside = field.convert(field.bounds, to: nil).insetBy(dx: 0.5, dy: 0.5)
                let body = field.window?.contentView?.bounds ?? .zero
                return fits && body.contains(inside) ? nil : "\(shown.string.prefix(40)) needs \(size) in \(field.bounds.size)"
            }
        }
        func reachable(_ scenario: Scenario, _ pill: LivePill, _ labels: [String]) {
            for label in labels {
                guard let control = button(pill, label), let body = control.window?.contentView else { scenario.expect(false, "\(label) missing"); continue }
                let frame = control.convert(control.bounds, to: body)
                scenario.expect(body.bounds.contains(frame), "\(label) at \(frame) leaves \(body.bounds)")
                let covered = fields(pill).contains { $0.convert($0.bounds, to: body).intersects(frame.insetBy(dx: 1, dy: 1)) }
                scenario.expect(!covered, "\(label) is covered by text")
            }
        }

        await report.run("accessibility: meaningful state changes are announced once each without taking focus") { scenario in
            let pill = make(fresh(), reduceMotion: true)
            var heard: [String] = []
            pill.announcer = { heard.append($0) }
            _ = await present(pill)
            pill.apply(PillStatus(phase: .listening, text: "Where can I change parallel jobs?", level: 0.4))
            pill.apply(PillStatus(phase: .listening, text: "Where can I change parallel jobs?", level: 0.7))
            scenario.expect(heard.isEmpty, "listening progress was announced: \(heard)")
            pill.bind(.attended)
            pill.acting(true)
            pill.apply(PillStatus(phase: .acting, text: "Setting Parallel jobs", level: nil))
            pill.pause(.userTakeover)
            pill.pause(.userTakeover)
            pill.resume()
            pill.apply(PillStatus(phase: .waiting, text: "Approve changing Parallel jobs from 4 to 8", level: nil))
            pill.apply(PillStatus(phase: .waiting, text: "Approve changing Parallel jobs from 4 to 8", level: nil))
            pill.apply(PillStatus(phase: .failed, text: "Couldn't verify Parallel jobs. It still shows 4.", level: nil))
            pill.unbind(announce: true)
            settle(0.1)
            scenario.expect(heard == ["Getting ready", "Paused. You have control", "Working", "Approve changing Parallel jobs from 4 to 8",
                                      "Couldn't verify Parallel jobs. It still shows 4.", "Stopped"], "announcements \(heard)")
            untouchedFocus(scenario, pill)
            pill.close()
        }

        await report.run("readability: a long failure shows two lines at the normal text size, keeps its full text and leaves the 444×110 shell and Pause and Stop alone") { scenario in
            let pill = make(fresh(), reduceMotion: true)
            _ = await present(pill)
            pill.bind(.attended)
            settle(0.05)
            steady(scenario, pill.frame, top: home.maxY, midX: home.midX, size: NSSize(width: 444, height: 110))
            let long = "Couldn't verify Parallel jobs. It still shows 4 after the change. Check the value in Build Settings and try again before the next build."
            pill.apply(PillStatus(phase: .failed, text: long, level: nil))
            settle(0.05)
            scenario.expect(pill.texts.contains(long), "texts \(pill.texts)")
            scenario.expect(near(pill.frame.maxY, home.maxY) && near(pill.frame.midX, home.midX) && near(pill.frame.width, 444) && near(pill.frame.height, 110)
                            && pill.statusLines == 2 && pill.statusLabel == long, "long failure frame \(pill.frame), \(pill.statusLines) lines, label \(String(describing: pill.statusLabel))")
            let failureField = fields(pill).first { $0.accessibilityRole() == .staticText }
            scenario.expect(failureField?.maximumNumberOfLines == 2 && failureField?.cell?.truncatesLastVisibleLine == true && failureField?.toolTip == long,
                            "long failure clamping maxLines=\(String(describing: failureField?.maximumNumberOfLines)) truncates=\(String(describing: failureField?.cell?.truncatesLastVisibleLine)) toolTip=\(String(describing: failureField?.toolTip))")
            scenario.expect(clipped(pill).isEmpty, "clipped \(clipped(pill))")
            reachable(scenario, pill, ["Pause", "Stop control"])
            await render(pill, "long-failure")
            pill.apply(PillStatus(phase: .acting, text: "Setting Parallel jobs", level: nil))
            settle(0.05)
            steady(scenario, pill.frame, top: home.maxY, midX: home.midX, size: NSSize(width: 444, height: 110))
            pill.close()
        }

        await report.run("status lines: compact keeps one line, expanded fits two lines in 110 pt and a third stays two at the normal size and grows at an enlarged size, full text kept") { scenario in
            let pill = make(fresh(), reduceMotion: true)
            _ = await present(pill)
            let typed = String(repeating: "a long instruction that must stay on one line ", count: 4)
            pill.type(typed)
            settle(0.05)
            scenario.expect(near(pill.frame.height, 46) && near(pill.frame.width, 302), "compact grew with a long draft: \(pill.frame)")
            pill.type("")
            pill.bind(.attended)
            settle(0.05)
            let one = "Setting Parallel jobs"
            let two = "Setting Parallel jobs to 8 in Build Settings, then checking the value after the change"
            let three = two + " and saving it to the project file"
            pill.apply(PillStatus(phase: .acting, text: one, level: nil))
            settle(0.05)
            scenario.expect(pill.statusLines == 1 && near(pill.frame.height, 110), "one line: \(pill.statusLines) lines, frame \(pill.frame)")
            pill.apply(PillStatus(phase: .acting, text: two, level: nil))
            settle(0.05)
            scenario.expect(pill.statusLines == 2 && near(pill.frame.height, 110) && clipped(pill).isEmpty, "two lines: \(pill.statusLines) lines, frame \(pill.frame), clipped \(clipped(pill))")
            pill.apply(PillStatus(phase: .acting, text: three, level: nil))
            settle(0.05)
            scenario.expect(pill.statusLines == 2 && near(pill.frame.height, 110) && near(pill.frame.maxY, home.maxY) && clipped(pill).isEmpty,
                            "three lines at the normal size: \(pill.statusLines) lines, frame \(pill.frame), clipped \(clipped(pill))")
            scenario.expect(pill.texts.contains(three) && pill.statusLabel == three, "full text lost: \(pill.texts) label \(String(describing: pill.statusLabel))")
            let normalField = fields(pill).first { $0.accessibilityRole() == .staticText }
            scenario.expect(normalField?.maximumNumberOfLines == 2 && normalField?.cell?.truncatesLastVisibleLine == true && normalField?.toolTip == three,
                            "normal status clamping maxLines=\(String(describing: normalField?.maximumNumberOfLines)) truncates=\(String(describing: normalField?.cell?.truncatesLastVisibleLine)) toolTip=\(String(describing: normalField?.toolTip))")
            pill.close()
            let scaled = make(fresh(), reduceMotion: true, textScale: 1.5)
            _ = await present(scaled)
            scaled.bind(.attended)
            scaled.apply(PillStatus(phase: .acting, text: two, level: nil))
            settle(0.05)
            let scaledField = fields(scaled).first { $0.accessibilityRole() == .staticText }
            scenario.expect(scaledField?.maximumNumberOfLines == 0 && scaledField?.toolTip == nil,
                            "enlarged status clamping maxLines=\(String(describing: scaledField?.maximumNumberOfLines)) toolTip=\(String(describing: scaledField?.toolTip))")
            scenario.expect(scaled.statusLines >= 3 && scaled.frame.height > 110 && scaled.texts.contains(two) && scaled.statusLabel == two && clipped(scaled).isEmpty,
                            "scaled: \(scaled.statusLines) lines, frame \(scaled.frame), clipped \(clipped(scaled))")
            scenario.expect(scaled.statusLines >= 3, "enlarged text kept the clamp")
            scaled.apply(PillStatus(phase: .acting, text: three, level: nil))
            settle(0.05)
            scenario.expect(scaled.statusLines >= 4 && scaled.texts.contains(three) && scaled.statusLabel == three && clipped(scaled).isEmpty,
                            "enlarged long status: \(scaled.statusLines) lines, clipped \(clipped(scaled))")
            scaled.close()
        }

        await report.run("enlarged text: a 1.5× text size scales the type, keeps every label readable and every control reachable") { scenario in
            let pill = make(fresh(), reduceMotion: true, textScale: 1.5)
            _ = await present(pill)
            settle(0.05)
            scenario.expect(fields(pill).allSatisfy { ($0.font?.pointSize ?? 0) >= 21 }, "fonts \(fields(pill).map { $0.font?.pointSize ?? 0 })")
            scenario.expect(near(pill.frame.maxY, home.maxY) && near(pill.frame.width, 302) && pill.frame.height >= 46, "idle frame \(pill.frame)")
            scenario.expect(clipped(pill).isEmpty, "idle clipped \(clipped(pill))")
            reachable(scenario, pill, ["Start voice"])
            pill.bind(.attended)
            pill.apply(PillStatus(phase: .waiting, text: "Approve changing Parallel jobs from 4 to 8", level: nil))
            settle(0.05)
            scenario.expect(near(pill.frame.maxY, home.maxY) && near(pill.frame.width, 444) && pill.frame.height > 110, "enlarged frame \(pill.frame)")
            scenario.expect(clipped(pill).isEmpty, "enlarged clipped \(clipped(pill))")
            reachable(scenario, pill, ["Pause", "Stop control", "Start voice"])
            await render(pill, "enlarged-approval")
            pill.close()
        }

        await report.run("geometry: narrow displays keep a 16 pt side margin") { scenario in
            let narrow = CGRect(x: 0, y: 0, width: 300, height: 500)
            let idle = PillGeometry.frame(anchor: nil, open: false, visible: narrow)
            let open = PillGeometry.frame(anchor: nil, open: true, visible: narrow)
            scenario.expect(idle.width == 268 && open.width == 268 && idle.maxY == 484 && open.maxY == 484 && idle.midX == 150,
                            "narrow \(idle) \(open)")
            let corner = PillGeometry.frame(anchor: PillAnchor(display: "d", x: 1, y: 1), open: true, visible: CGRect(x: -800, y: 0, width: 800, height: 600))
            scenario.expect(CGRect(x: -800, y: 0, width: 800, height: 600).contains(corner), "negative-origin corner \(corner)")
        }

        if !report.failed.isEmpty {
            print("\(report.failed.count) pill scenario(s) failed")
            exit(1)
        }
        print("pill scenarios passed")
    }
}
