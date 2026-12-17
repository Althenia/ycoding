import AppKit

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
    static func press(_ panel: NSPanel, at start: NSPoint, dragTo end: NSPoint? = nil) {
        func send(_ type: NSEvent.EventType, _ point: NSPoint) {
            guard let event = NSEvent.mouseEvent(with: type, location: panel.convertPoint(fromScreen: point), modifierFlags: [],
                                                 timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
                                                 context: nil, eventNumber: 0, clickCount: 1, pressure: 1) else { return }
            panel.sendEvent(event)
        }
        send(.leftMouseDown, start)
        if let end { send(.leftMouseDragged, end) }
        send(.leftMouseUp, end ?? start)
    }
}

@main
struct PresenceTests {
    @MainActor
    static func main() async {
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        let suite = "app.ycoding.presence-tests.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suite), let screen = Presence.activeScreen(), let display = Presence.display(screen) else {
            print("FAIL: no display to present on")
            exit(1)
        }
        let report = Report()
        let until = Date(timeIntervalSinceNow: 0.5)
        while let event = NSApplication.shared.nextEvent(matching: .any, until: until, inMode: .default, dequeue: true) {
            NSApplication.shared.sendEvent(event)
        }
        let frontBefore = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let running: OrbGlow = Presence.reduceMotion ? .still : .animated
        let orbCenter = NSPoint(x: 124, y: 86)

        func fresh() -> PresenceSpots {
            defaults.removePersistentDomain(forName: suite)
            return PresenceSpots(defaults: defaults)
        }
        func panel(_ presence: ControlPanel, _ title: String) -> NSPanel {
            presence.panels.first { $0.title == title }!
        }
        func button(_ presence: ControlPanel, _ label: String) -> NSButton? {
            presence.panels.compactMap(\.contentView).flatMap(\.subviews).compactMap { $0 as? NSButton }
                .first { ($0.accessibilityLabel() ?? "").hasPrefix(label) }
        }
        func shown(_ presence: ControlPanel) -> [String] {
            presence.panels.filter(\.isVisible).map(\.title)
        }
        func offset(_ origin: NSPoint) -> CGPoint {
            CGPoint(x: origin.x - screen.frame.minX, y: origin.y - screen.frame.minY)
        }
        func untouchedFocus(_ scenario: Scenario, _ presence: ControlPanel) {
            scenario.expect(!NSApplication.shared.isActive, "the helper activated itself")
            scenario.expect(NSWorkspace.shared.frontmostApplication?.processIdentifier == frontBefore, "the frontmost app changed")
            scenario.expect(!presence.panels.contains(where: \.isKeyWindow), "a presence panel became key")
        }

        func drive(_ presence: ControlPanel, to phase: PresencePhase) {
            switch phase {
            case .connecting: break
            case .working: presence.acting(true)
            case .paused(let reason): presence.acting(true); presence.pause(reason)
            case .stopped: presence.acting(true); presence.stopped()
            }
        }

        for mode in [ControlMode.background, .attended, .showMe] {
            let grant = "\(mode.rawValue) grant"
            await report.run("\(grant): getting ready fades in dim behind a sweeping ring") { scenario in
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                scenario.expect(presence.texts == ["Getting ready"], "copy \(presence.texts)")
                scenario.expect(presence.look.motion == .gather && presence.look.tint == .spectrum, "look \(presence.look)")
                scenario.expect(presence.glow == running, "glow \(presence.glow)")
                if running == .animated {
                    scenario.expect(presence.motions.isSuperset(of: ["gather", "gather.fade"]), "motions \(presence.motions)")
                }
                untouchedFocus(scenario, presence)
                presence.hide()
            }

            if mode == .showMe {
                await report.run("\(grant): showing you turns cool and beams toward the highlighted control") { scenario in
                    guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                    scenario.expect(await presence.show(), "the presence did not reach the screen")
                    presence.acting(true)
                    scenario.expect(presence.texts == ["Showing you"], "copy \(presence.texts)")
                    scenario.expect(presence.look.motion == .guide && presence.look.tint == .cool, "look \(presence.look)")
                    scenario.expect(presence.glow == running, "glow \(presence.glow)")
                    presence.beam(toward: NSPoint(x: presence.origin.x - 400, y: presence.origin.y - 300))
                    scenario.expect(presence.beaming, "no beam toward the highlight")
                    if running == .animated {
                        scenario.expect(presence.motions.isSuperset(of: ["guide", "breathe", "beam"]), "motions \(presence.motions)")
                    }
                    presence.beam(toward: nil)
                    scenario.expect(!presence.beaming, "the beam outlived the highlight")
                    untouchedFocus(scenario, presence)
                    presence.hide()
                }
            } else {
                await report.run("\(grant): working swirls and ripples once per applied action") { scenario in
                    guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                    scenario.expect(await presence.show(), "the presence did not reach the screen")
                    presence.acting(true)
                    scenario.expect(presence.texts == ["Working"], "copy \(presence.texts)")
                    scenario.expect(presence.look.motion == .swirl && presence.look.tint == .spectrum, "look \(presence.look)")
                    scenario.expect(presence.glow == running, "glow \(presence.glow)")
                    if running == .animated {
                        scenario.expect(presence.motions.isSuperset(of: ["swirl", "breathe", "spin", "morph"]), "motions \(presence.motions)")
                        scenario.expect(!presence.motions.contains("ripple"), "rippled before any action applied")
                        presence.applied()
                        scenario.expect(presence.motions.contains("ripple"), "no ripple after an applied action")
                    }
                    scenario.expect(!presence.beaming, "a working orb beams")
                    untouchedFocus(scenario, presence)
                    presence.hide()
                }
            }

            await report.run("\(grant): stepping back freezes the swirl into frosted glass and shrinks the orb") { scenario in
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                drive(presence, to: .paused(.userTakeover))
                scenario.expect(presence.texts == ["Stepped back · ▶ resume"], "copy \(presence.texts)")
                scenario.expect(presence.look.motion == .stepBack && presence.look.tint == .frost, "look \(presence.look)")
                scenario.expect(presence.glow == .off, "glow \(presence.glow)")
                scenario.expect(presence.motions.isDisjoint(with: ["swirl", "spin", "morph", "breathe", "guide"]), "still swirling: \(presence.motions)")
                if running == .animated { scenario.expect(presence.motions.contains("stepBack"), "no step back: \(presence.motions)") }
                scenario.expect(button(presence, "Resume")?.isHidden == false, "no ▶ to resume")
                untouchedFocus(scenario, presence)
                presence.hide()
            }

            await report.run("\(grant): anything that needs you nudges once in amber, then breathes slowly") { scenario in
                let lines: [(PauseReason, String)] = [(.dialog, "Dialog needs you"), (.captcha, "CAPTCHA needs you"), (.sensitive, "Private field needs you"),
                                                      (.protected, "Protected app needs you"), (.foregroundRequired, "Waiting for window focus")]
                for (reason, line) in lines {
                    guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                    scenario.expect(await presence.show(), "the presence did not reach the screen")
                    drive(presence, to: .paused(reason))
                    scenario.expect(presence.texts == [line], "\(reason) copy \(presence.texts)")
                    scenario.expect(presence.look.motion == .nudge && presence.look.tint == .amber, "\(reason) look \(presence.look)")
                    scenario.expect(presence.glow == running, "\(reason) glow \(presence.glow)")
                    if running == .animated { scenario.expect(presence.motions.isSuperset(of: ["nudge", "breathe"]), "\(reason) motions \(presence.motions)") }
                    untouchedFocus(scenario, presence)
                    presence.hide()
                }
            }

            await report.run("\(grant): stopping implodes the orb, fades it and retires the presence") { scenario in
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                drive(presence, to: .stopped)
                scenario.expect(presence.texts == ["Stopped"], "copy \(presence.texts)")
                scenario.expect(presence.look.motion == .retire && presence.look.tint == .dark, "look \(presence.look)")
                scenario.expect(presence.glow == .off, "glow \(presence.glow)")
                if running == .animated { scenario.expect(presence.motions.contains("retire"), "no implode: \(presence.motions)") }
                scenario.expect(!shown(presence).contains("YCoding Stop"), "Stop still offered after stopping")
                untouchedFocus(scenario, presence)
                presence.hide()
                scenario.expect(shown(presence).isEmpty && !presence.visible, "the presence did not retire")
            }

            await report.run("\(grant): dragging the orb carries the pill and Stop along and saves the spot for this display") { scenario in
                let spots = fresh()
                var stops = 0
                guard let presence = ControlPanel(mode: mode, spots: spots, stop: { stops += 1 }) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                presence.acting(true)
                let before = presence.panels.map(\.frame)
                let origin = presence.origin
                let handle = panel(presence, "YCoding presence handle")
                let grab = NSPoint(x: handle.frame.midX, y: handle.frame.midY)
                Pointer.press(handle, at: grab, dragTo: NSPoint(x: grab.x - 240, y: grab.y - 160))
                let moved = zip(before, presence.panels.map(\.frame)).allSatisfy {
                    $1 == $0.offsetBy(dx: -240, dy: -160)
                }
                scenario.expect(moved, "panels did not move together: \(before) -> \(presence.panels.map(\.frame))")
                let landed = NSPoint(x: origin.x - 240, y: origin.y - 160)
                scenario.expect(presence.origin == landed, "origin \(presence.origin) != \(landed)")
                scenario.expect(spots.offset(display: display) == offset(landed), "saved \(String(describing: spots.offset(display: display)))")
                scenario.expect(stops == 0 && presence.visible, "dragging stopped control")
                untouchedFocus(scenario, presence)
                presence.hide()

                let next = ControlPanel(mode: mode, spots: spots, stop: {})
                scenario.expect(next?.origin == landed, "the next run opened at \(String(describing: next?.origin)) instead of \(landed)")
            }

            await report.run("\(grant): a drag past the screen edge keeps the whole presence on screen") { scenario in
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                let handle = panel(presence, "YCoding presence handle")
                let grab = NSPoint(x: handle.frame.midX, y: handle.frame.midY)
                Pointer.press(handle, at: grab, dragTo: NSPoint(x: grab.x + 5000, y: grab.y + 5000))
                let outside = presence.panels.filter { !screen.visibleFrame.contains($0.frame) }.map(\.title)
                scenario.expect(outside.isEmpty, "panels left the screen: \(outside)")
                untouchedFocus(scenario, presence)
                presence.hide()
            }

            await report.run("\(grant): the orb glows while control runs and goes dark when paused or stopped") { scenario in
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: {}) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                scenario.expect(presence.glow == running, "connecting glow \(presence.glow)")
                presence.acting(true)
                scenario.expect(presence.glow == running, "working glow \(presence.glow)")
                presence.pause(.userTakeover)
                scenario.expect(presence.glow == .off, "paused glow \(presence.glow)")
                presence.resume()
                scenario.expect(presence.glow == running, "resumed glow \(presence.glow)")
                presence.stopped()
                scenario.expect(presence.glow == .off, "stopped glow \(presence.glow)")
                presence.hide()
            }

            await report.run("\(grant): Minimize collapses the orb and pill to a glowing dot on the orb's spot") { scenario in
                var stops = 0
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: { stops += 1 }) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                presence.acting(true)
                guard let minimize = button(presence, "Minimize") else { return scenario.expect(false, "no Minimize control") }
                minimize.performClick(nil)
                scenario.expect(presence.presentation == .minimized, "presentation \(presence.presentation)")
                scenario.expect(shown(presence) == ["YCoding presence dot"], "shown panels \(shown(presence))")
                let dot = panel(presence, "YCoding presence dot").frame
                scenario.expect(dot.width <= 24 && dot.height <= 24, "dot is \(dot.size)")
                scenario.expect(NSPoint(x: dot.midX, y: dot.midY) == NSPoint(x: presence.origin.x + orbCenter.x, y: presence.origin.y + orbCenter.y),
                                "dot not centred on the orb")
                scenario.expect(presence.glow == running, "dot glow \(presence.glow)")
                scenario.expect(presence.visible && stops == 0, "minimizing ended control")
                untouchedFocus(scenario, presence)

                let origin = presence.origin
                let dotPanel = panel(presence, "YCoding presence dot")
                Pointer.press(dotPanel, at: NSPoint(x: dot.midX, y: dot.midY), dragTo: NSPoint(x: dot.midX - 100, y: dot.midY - 50))
                scenario.expect(presence.presentation == .minimized, "dragging the dot expanded it")
                scenario.expect(presence.origin == NSPoint(x: origin.x - 100, y: origin.y - 50), "the dot did not carry the presence")

                let moved = dotPanel.frame
                Pointer.press(dotPanel, at: NSPoint(x: moved.midX, y: moved.midY))
                scenario.expect(presence.presentation == .expanded, "clicking the dot left \(presence.presentation)")
                scenario.expect(Set(shown(presence)) == ["YCoding presence", "YCoding Stop", "YCoding presence handle"], "shown \(shown(presence))")
                scenario.expect(presence.origin == NSPoint(x: origin.x - 100, y: origin.y - 50), "expanding moved the presence")
                scenario.expect(presence.glow == running, "expanded glow \(presence.glow)")
                untouchedFocus(scenario, presence)
                presence.hide()
            }

            await report.run("\(grant): Hide removes every panel but keeps control until the shortcut brings Stop back") { scenario in
                var stops = 0
                guard let presence = ControlPanel(mode: mode, spots: fresh(), stop: { stops += 1 }) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                presence.acting(true)
                guard let hide = button(presence, "Hide") else { return scenario.expect(false, "no Hide control") }
                hide.performClick(nil)
                scenario.expect(presence.presentation == .hidden && shown(presence).isEmpty, "still shown: \(shown(presence))")
                scenario.expect(presence.visible && stops == 0, "hiding ended control")
                presence.reveal()
                scenario.expect(presence.presentation == .expanded && shown(presence).contains("YCoding Stop"), "Stop not back: \(shown(presence))")
                guard let stop = button(presence, "Stop control") else { return scenario.expect(false, "no Stop control") }
                stop.performClick(nil)
                scenario.expect(stops == 1, "Stop pressed \(stops) times")
                untouchedFocus(scenario, presence)
                presence.hide()
                scenario.expect(!presence.visible && shown(presence).isEmpty, "a retired presence still counts as shown")
            }
        }

        let stateful: [(String, PresencePhase, ControlMode)] = [
            ("getting ready", .connecting, .attended), ("working", .working, .attended), ("showing you", .working, .showMe),
            ("stepped back", .paused(.userTakeover), .attended), ("needs you", .paused(.dialog), .attended), ("stopped", .stopped, .attended),
        ]

        await report.run("Reduced Motion gives every state a static tint and its own glyph") { scenario in
            var glyphs: [String] = []
            for (name, phase, mode) in stateful {
                guard let presence = ControlPanel(mode: mode, spots: fresh(), reduceMotion: { true }, stop: {}) else { return scenario.expect(false, "no presence") }
                scenario.expect(await presence.show(), "the presence did not reach the screen")
                drive(presence, to: phase)
                scenario.expect(presence.motions.isEmpty, "\(name) still moves: \(presence.motions)")
                scenario.expect(presence.glow == (presence.look.glow == .off ? .off : .still), "\(name) glow \(presence.glow)")
                scenario.expect(presence.texts == [PresenceCopy.status(phase, mode: mode)], "\(name) copy changed under Reduced Motion: \(presence.texts)")
                if let glyph = presence.glyph { glyphs.append(glyph) } else { scenario.expect(false, "\(name) has no glyph") }
                presence.applied()
                scenario.expect(presence.motions.isEmpty, "\(name) rippled under Reduced Motion")
                untouchedFocus(scenario, presence)
                presence.hide()
            }
            scenario.expect(Set(glyphs).count == stateful.count, "glyphs do not tell the states apart: \(glyphs)")
        }

        await report.run("Every status line says what YCoding is doing in 24 characters or fewer") { scenario in
            let reasons: [PauseReason] = [.userTakeover, .foregroundRequired, .dialog, .captcha, .sensitive, .protected]
            for mode in [ControlMode.background, .attended, .showMe] {
                for phase in [PresencePhase.connecting, .working, .stopped] + reasons.map(PresencePhase.paused) {
                    let line = PresenceCopy.status(phase, mode: mode)
                    scenario.expect(line.count <= 24, "\(line) is \(line.count) characters")
                    scenario.expect(!line.lowercased().contains("you have control"), "\(line) still hands over control in words")
                }
            }
        }

        await report.run("A spot saved off screen opens clamped fully on screen") { scenario in
            let spots = fresh()
            spots.save(CGPoint(x: 100_000, y: -100_000), display: display)
            guard let presence = ControlPanel(spots: spots, stop: {}) else { return scenario.expect(false, "no presence") }
            let outside = presence.panels.filter { !screen.visibleFrame.contains($0.frame) }.map(\.title)
            scenario.expect(outside.isEmpty, "panels open off screen: \(outside)")
        }

        await report.run("A spot saved for another display leaves this display at its default corner") { scenario in
            let spots = fresh()
            spots.save(CGPoint(x: 40, y: 40), display: "another-display")
            let presence = ControlPanel(spots: spots, stop: {})
            let corner = NSPoint(x: screen.visibleFrame.maxX - 16 - 248, y: screen.visibleFrame.maxY - 16 - 124)
            scenario.expect(presence?.origin == corner, "opened at \(String(describing: presence?.origin)) instead of \(corner)")
        }

        defaults.removePersistentDomain(forName: suite)
        let erase = Process()
        erase.executableURL = URL(fileURLWithPath: "/usr/bin/defaults")
        erase.arguments = ["delete", suite]
        erase.standardError = FileHandle.nullDevice
        try? erase.run()
        erase.waitUntilExit()
        try? FileManager.default.removeItem(at: FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Preferences/\(suite).plist"))
        if !report.failed.isEmpty {
            print("\(report.failed.count) presence scenario(s) failed")
            exit(1)
        }
        print("presence scenarios passed")
    }
}
