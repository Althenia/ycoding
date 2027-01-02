import AppKit

final class Memory {
    var values: [String: Any] = [:]

    var placements: PillPlacements {
        PillPlacements(load: { [self] in values[$0] }, store: { [self] in values[$0] = $1 }, remove: { [self] in values[$0] = nil })
    }
}

@main
struct LiveControlTests {
    static func main() async throws {
        guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else {
            LocalMacTest.requireConsole()
            return try await run()
        }
        try await run()
    }

    @MainActor
    private static func run() async throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print("FAIL: \(message)") }
        }

        check(HelperCapabilities.negotiate(3) == HelperCapabilities(protocolVersion: 3, modes: [.background], overlay: false,
            visual: false, inputInhibit: false, escapeChord: false), "Protocol 3 must report background only")
        check(HelperCapabilities.negotiate(4)?.modes == [.background, .attended, .showMe], "Protocol 4 must report every mode")
        check(HelperCapabilities.negotiate(5) == nil && HelperCapabilities.negotiate(2) == nil, "Unknown protocol accepted")
        let encoded = String(decoding: try JSONEncoder().encode(HelperCapabilities.negotiate(4)!.reply(accessibility: true, screenRecording: false)),
                             as: UTF8.self)
        check(encoded.contains("\"show_me\"") && encoded.contains("\"screenRecording\":\"missing\"")
              && encoded.contains("\"accessibility\":\"granted\""), "Capability reply shape: \(encoded)")
        check(ControlMode(wire: nil) == .background, "A missing mode must stay background")
        check(ControlMode(wire: "attended") == .attended && ControlMode(wire: "show_me") == .showMe, "Known modes rejected")
        check(ControlMode(wire: "foreground") == nil && ControlMode(wire: "Attended") == nil && ControlMode(wire: "showMe") == nil,
              "Unknown mode treated as permission")

        let target = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.BuildSettings", windowID: 7)
        let barrier = InputBarrier()
        let intents = IntentGate()
        var inputs = 0
        func session(_ mode: ControlMode) -> AttendedSession {
            AttendedSession(target: target, mode: mode, barrier: barrier, intents: intents)
        }
        func mutate(_ attended: AttendedSession, intent: UInt64?) throws {
            _ = try attended.perform(intent: intent, check: {}) { admit in
                try admit()
                inputs += 1
            }
        }

        intents.raise(1)
        try mutate(session(.attended), intent: 1)
        check(inputs == 1, "Current intent did not dispatch")
        intents.raise(2)
        intents.raise(1)
        do { try mutate(session(.attended), intent: 1); check(false, "Obsolete intent dispatched") } catch Refusal.staleIntent {}
        do { try mutate(session(.attended), intent: nil); check(false, "Attended input without an intent dispatched") } catch Refusal.staleIntent {}
        check(inputs == 1, "Rejected intents reached input: \(inputs)")

        var stale = 0
        do {
            _ = try session(.attended).perform(intent: 2, check: {}) { admit in
                intents.raise(3)
                stale += 1
                try admit()
                inputs += 1
            }
            check(false, "Correction during planning did not invalidate the gesture")
        } catch Refusal.staleIntent {}
        check(stale == 1 && inputs == 1, "Correction raised immediately before input still dispatched")

        do { try mutate(session(.showMe), intent: 3); check(false, "Show me mutated") } catch Refusal.readOnly {}
        check(inputs == 1, "Show me reached input")

        try mutate(session(.attended), intent: 4)
        check(inputs == 2, "A newer intent whose fence has not arrived yet was refused")
        do { try mutate(session(.attended), intent: 3); check(false, "Intent older than an admitted one dispatched") } catch Refusal.staleIntent {}
        barrier.yieldToUser()
        do { try mutate(session(.attended), intent: 3); check(false, "Dispatched during takeover") } catch Refusal.userTakeover {}
        barrier.resume()
        try mutate(session(.attended), intent: 4)
        check(inputs == 3, "Resume did not restore input")
        do {
            _ = try session(.attended).perform(intent: 4, check: {}) { admit in
                barrier.block()
                try admit()
                inputs += 1
            }
            check(false, "Input after the stop barrier")
        } catch Refusal.stopped {}
        barrier.resume()
        do { try mutate(session(.attended), intent: 3); check(false, "Resume lifted Stop control") } catch Refusal.stopped {}
        check(inputs == 3, "Input after Stop control: \(inputs)")

        let fresh = InputBarrier()
        var after = 0
        do {
            _ = try AttendedSession(target: target, mode: .attended, barrier: fresh, intents: intents).perform(intent: 4, check: {}) { admit in
                try admit()
                after += 1
                fresh.block()
                throw Refusal.unavailable
            }
            check(false, "Failure after dispatch was reported as success")
        } catch Refusal.uncertain {}
        check(after == 1, "Expected one dispatched input")

        var frontmostDispatches = 0
        try WindowHost.dispatchAX(target, verifyTarget: {}, controlSafe: { true }, frontPID: { 42 }, admit: {}, verify: {},
                                  background: false) {
            frontmostDispatches += 1
            return .success
        }
        do {
            try WindowHost.dispatchAX(target, verifyTarget: {}, controlSafe: { true }, frontPID: { 42 }, admit: {}, verify: {}) {
                frontmostDispatches += 1
                return .success
            }
            check(false, "Background dispatch acted on a frontmost target")
        } catch Refusal.userTakeover {}
        check(frontmostDispatches == 1, "Attended dispatch to the selected frontmost window: \(frontmostDispatches)")

        let ns: UInt64 = 1_000_000_000
        var chord = EscapeChord()
        check(!chord.press(at: 10 * ns), "One Escape stopped control")
        check(chord.press(at: 10 * ns + ns / 2), "Two Escapes within one second did not stop control")
        check(!chord.press(at: 11 * ns), "A consumed chord was reused")
        check(!chord.press(at: 12 * ns + ns / 10), "Escapes 1.1 s apart stopped control")
        check(chord.press(at: 13 * ns), "Escapes exactly one second apart did not stop control")

        let own: pid_t = 900
        let desktop: pid_t = 901
        var monitor = AttendedInputMonitor(target: 42, helper: own, mode: .attended, ycoding: [own, desktop])
        func sample(_ kind: InputSample.Kind, origin: InputSample.Origin = .physical, key: Int64 = 0, pointer: pid_t? = nil,
                    front: pid_t? = 42) -> InputSample {
            InputSample(kind: kind, keyCode: key, origin: origin, pointerOwnerPID: pointer, frontPID: front)
        }
        check(monitor.input(sample(.mouseMove, origin: .own, pointer: 42), at: ns) == .none, "Own event classified as takeover")
        check(monitor.input(sample(.mouseMove, pointer: 77), at: ns) == .none, "Moving the pointer elsewhere took over")
        check(monitor.input(sample(.mouseMove, pointer: 42), at: ns) == .takeover, "Physical mouse movement over the target ignored")
        check(monitor.input(sample(.mouseDown, pointer: desktop), at: ns) == .none, "Clicking YCoding's steering field took over")
        check(monitor.input(sample(.keyDown, key: 0, front: desktop), at: ns) == .none, "Typing a correction in YCoding took over")
        check(monitor.input(sample(.keyDown, key: 0, front: 42), at: ns) == .takeover, "Typing into the target ignored")
        check(monitor.input(sample(.scroll, pointer: 77), at: ns) == .takeover, "Physical scroll ignored")
        check(monitor.input(sample(.mouseDown, pointer: nil), at: ns) == .takeover, "Click on an unknown window ignored")
        check(monitor.input(sample(.keyDown, origin: .synthetic, key: 0, front: 42), at: ns) == .takeover, "Foreign synthetic input ignored")
        check(monitor.input(sample(.keyDown, origin: .synthetic, key: 53, front: desktop), at: ns) == .none
              && monitor.input(sample(.keyDown, origin: .synthetic, key: 53, front: desktop), at: ns + 1) == .none,
              "Synthetic Escapes stopped control")
        check(monitor.input(sample(.keyDown, key: 53, front: desktop), at: 2 * ns) == .none, "First Escape in YCoding acted")
        check(monitor.input(sample(.keyDown, key: 53, front: desktop), at: 2 * ns + ns / 3) == .stopControl, "Double Escape ignored")
        check(monitor.input(sample(.keyDown, key: 53, front: 42), at: 4 * ns) == .takeover, "Escape into the target is not physical input")
        check(monitor.input(sample(.keyDown, key: 53, front: 42), at: 4 * ns + ns / 2) == .stopControl, "Double Escape in the target ignored")
        check(monitor.activation(42, bundleID: "local.synthetic.BuildSettings") == .none, "Target activation took over")
        check(monitor.activation(desktop, bundleID: "app.ycoding.desktop") == .none, "YCoding activation took over")
        check(monitor.activation(77, bundleID: "com.example.Notes") == .takeover, "Unexpected focus change ignored")
        check(monitor.activation(78, bundleID: "com.apple.SecurityAgent") == .protected(.protected), "Authentication dialog not protected")
        check(monitor.activation(79, bundleID: "com.apple.UserNotificationCenter") == .protected(.protected), "Permission dialog not protected")
        monitor.suspended = true
        check(monitor.activation(78, bundleID: "com.apple.SecurityAgent") == .none, "YCoding's own consent prompt paused control")
        check(monitor.input(sample(.mouseDown, pointer: 78), at: 5 * ns) == .none, "Input during YCoding's own consent took over")
        monitor.suspended = false
        var showing = AttendedInputMonitor(target: 42, helper: own, mode: .showMe, ycoding: [own])
        check(showing.input(sample(.mouseDown, pointer: 42), at: ns) == .none, "Show me paused when the user acted")
        check(showing.activation(77, bundleID: "com.example.Notes") == .none, "Show me paused on a focus change")
        check(showing.input(sample(.keyDown, key: 53), at: ns) == .none, "Show me single Escape acted")
        check(showing.input(sample(.keyDown, key: 53), at: ns + 1) == .stopControl, "Show me double Escape ignored")

        let placement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 200, width: 400, height: 300), displayID: 1, scale: 2, space: 5)
        let shapes = [
            OverlayShape(kind: .spotlight, rect: CGRect(x: 10, y: 20, width: 120, height: 24), points: [], label: nil),
            OverlayShape(kind: .label, rect: CGRect(x: 10, y: 50, width: 120, height: 20), points: [], label: "Parallel jobs"),
            OverlayShape(kind: .freehand, rect: .zero, points: [CGPoint(x: 1, y: 2), CGPoint(x: 30, y: 40)], label: nil),
        ]
        let anchor = try OverlayAnchor(placement: placement, revision: "r1", shapes: shapes)
        check(anchor.project(onto: placement, revision: "r1")?.first?.rect == CGRect(x: 110, y: 220, width: 120, height: 24),
              "Overlay not projected onto the observed window")
        let moved = WindowPlacement(windowID: 7, bounds: CGRect(x: 300, y: 50, width: 400, height: 300), displayID: 1, scale: 2, space: 5)
        let projected = anchor.project(onto: moved, revision: "r1")
        check(projected?[0].rect == CGRect(x: 310, y: 70, width: 120, height: 24), "Overlay not reprojected after a window move")
        check(projected?[2].points == [CGPoint(x: 301, y: 52), CGPoint(x: 330, y: 90)], "Freehand not reprojected")
        for (name, changed) in [
            ("scale", WindowPlacement(windowID: 7, bounds: placement.bounds, displayID: 1, scale: 1, space: 5)),
            ("display", WindowPlacement(windowID: 7, bounds: placement.bounds, displayID: 2, scale: 2, space: 5)),
            ("Space", WindowPlacement(windowID: 7, bounds: placement.bounds, displayID: 1, scale: 2, space: 6)),
            ("resize", WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 200, width: 401, height: 300), displayID: 1, scale: 2, space: 5)),
            ("window", WindowPlacement(windowID: 8, bounds: placement.bounds, displayID: 1, scale: 2, space: 5)),
        ] {
            check(anchor.project(onto: changed, revision: "r1") == nil, "Overlay survived a \(name) change")
        }
        check(anchor.project(onto: nil, revision: "r1") == nil, "Overlay survived target loss")
        check(anchor.project(onto: placement, revision: "r2") == nil, "Overlay survived a new observation revision")
        for invalid in [
            OverlayShape(kind: .rectangle, rect: CGRect(x: 390, y: 10, width: 20, height: 10), points: [], label: nil),
            OverlayShape(kind: .arrow, rect: .zero, points: [CGPoint(x: 1, y: 1), CGPoint(x: -1, y: 5)], label: nil),
            OverlayShape(kind: .label, rect: CGRect(x: 0, y: 0, width: 10, height: 10), points: [], label: String(repeating: "x", count: 81)),
            OverlayShape(kind: .freehand, rect: .zero, points: Array(repeating: CGPoint(x: 1, y: 1), count: 257), label: nil),
        ] {
            do { _ = try OverlayAnchor(placement: placement, revision: "r1", shapes: [invalid]); check(false, "Accepted \(invalid.kind) outside bounds") }
            catch Refusal.invalidRequest {}
        }
        check(OverlayShape.sanitized("Paral\u{0}lel\u{202E} jobs") == "Parallel jobs", "Overlay label kept control characters")

        let size = CGSize(width: 400, height: 300)
        let slider = CGRect(x: 120, y: 10, width: 200, height: 20)
        for kind in ["pointer", "spotlight", "rectangle", "arrow", "freehand"] {
            let laid = try OverlayLayout.shapes(kind: kind, control: slider, label: nil, in: size)
            check((try? OverlayAnchor(placement: placement, revision: "r1", shapes: laid)) != nil, "\(kind) layout left the window")
        }
        let labelled = try OverlayLayout.shapes(kind: "label", control: slider, label: "Parallel\u{202E} jobs", in: size)
        check(labelled.count == 2 && labelled[1].label == "Parallel jobs" && labelled[1].rect.minY >= slider.maxY,
              "Label without room above must sit below the control: \(labelled)")
        let edge = try OverlayLayout.shapes(kind: "spotlight", control: CGRect(x: 390, y: 290, width: 30, height: 30), label: nil, in: size)
        check(edge[0].rect.maxX <= 399 && edge[0].rect.maxY <= 299, "Spotlight not clamped to the window")
        for (kind, control, label) in [("label", slider, nil), ("blink", slider, nil), ("pointer", CGRect(x: 500, y: 10, width: 10, height: 10), nil)]
            as [(String, CGRect, String?)] {
            do { _ = try OverlayLayout.shapes(kind: kind, control: control, label: label, in: size); check(false, "Accepted \(kind) overlay") }
            catch Refusal.invalidRequest {}
        }
        let read = Visual.lines([("Parallel jobs", CGRect(x: 0.25, y: 0.5, width: 0.5, height: 0.1)), ("Password: hunter2", CGRect(x: 0, y: 0, width: 1, height: 0.1)),
                                 ("  ", CGRect(x: 0, y: 0, width: 1, height: 0.1))], size: size)
        check(read == [RecognizedText(text: "Parallel jobs", frame: CGRect(x: 100, y: 120, width: 200, height: 30))],
              "OCR lines not mapped to window points or sensitive text kept: \(read)")

        let newest = NewestOnly()
        let first = newest.begin()
        let second = newest.begin()
        check(!newest.current(first) && newest.current(second), "A superseded frame survived")
        newest.cancel()
        check(!newest.current(second), "Cancelled capture still delivered")

        check(PresenceCopy.status(.connecting, mode: .attended) == "Getting ready", "Connecting copy")
        check(PresenceCopy.status(.working, mode: .attended) == "Working", "Working copy")
        check(PresenceCopy.status(.working, mode: .showMe) == "Showing you", "Show me copy")
        check(PresenceCopy.status(.paused(.foregroundRequired), mode: .background) == "Window needs attention", "Background window recovery copy")
        check(PresenceCopy.status(.paused(.userTakeover), mode: .attended) == "Paused. You have control", "Takeover copy")
        check(PresenceCopy.status(.paused(.protected), mode: .attended) == "Protected app needs you", "Protected copy")
        check(PresenceCopy.status(.stopped, mode: .background) == "Stopped", "Stopped copy")
        check(LivePill.steerText("  move it to 8\u{0}\u{202E} jobs \n") == "move it to 8 jobs", "Steer text not sanitized")
        check(LivePill.steerText(" \n ") == nil && LivePill.steerText(String(repeating: "a", count: 4097)) == nil, "Empty or long steer text accepted")
        check(PillStatus(phase: .reading, text: "Reading\u{202E} Build settings\n", level: nil).sanitized?.text == "Reading Build settings",
              "Status text not sanitized")
        check(PillStatus(phase: .speaking, text: String(repeating: "a", count: 161), level: nil).sanitized == nil
              && PillStatus(phase: .speaking, text: "a", level: .nan).sanitized == nil && PillStatus(phase: .speaking, text: "a", level: 1.5).sanitized == nil,
              "Unbounded status accepted")

        var model = PillModel()
        model.settle()
        check(!model.open && model.edge(reduceMotion: false) == .off && model.line.isEmpty, "Idle model is not the compact silhouette")
        model.draft = true
        model.settle()
        check(!model.open, "A draft expanded the idle pill")
        model.grant = .attended
        model.settle()
        check(model.open && model.edge(reduceMotion: false) == .running && model.line == "Getting ready", "A grant did not open: \(model)")
        model.status = PillStatus(phase: .reading, text: "Reading Build settings…", level: nil)
        check(model.line == "Reading Build settings…" && model.glyph == "text.viewfinder", "Reading phase look")
        model.phase = .paused(.userTakeover)
        check(model.edge(reduceMotion: false) == .frozen && model.glyph == "pause.fill" && model.placeholder == "Type a new instruction", "Pause look")
        check(model.line == "Paused. You have control" && model.status?.text == "Reading Build settings…", "Pause lost the step it interrupted: \(model.line)")
        model.phase = .working
        check(model.line == "Reading Build settings…" && model.glyph == "text.viewfinder" && model.edge(reduceMotion: false) == .running, "Resume did not return to the step it interrupted: \(model.line)")
        model.phase = .paused(.userTakeover)
        model.grant = nil
        model.status = nil
        model.settle()
        check(model.open, "A draft collapsed under the user")
        model.draft = false
        model.settle()
        check(!model.open && model.edge(reduceMotion: false) == .off, "Pill stayed open with nothing pending")
        model.status = PillStatus(phase: .waiting, text: "Approve 4 → 8", level: nil, decision: true)
        model.settle()
        check(model.open && model.line == "Approve 4 → 8" && model.edge(reduceMotion: true) == .still, "A decision was not kept visible")

        _ = NSApplication.shared.setActivationPolicy(.accessory)
        let frontBefore = NSWorkspace.shared.frontmostApplication?.processIdentifier
        var stopped = 0
        var steered: [String] = []
        let memory = Memory()
        let pill = await MainActor.run {
            LivePill(placements: memory.placements, actions: LivePill.Actions(
                stop: { stopped += 1 }, pause: {}, resume: {}, stopAction: {}, takeOver: {}, voice: { _ in }, submit: { steered.append($0) },
                draw: { _ in }, undo: {}, clearDrawing: {}, settings: {}))
        }
        _ = await pill.show()
        await MainActor.run {
            pill.bind(.attended)
            pill.acting(true)
            pill.pause(.userTakeover)
            pill.resume()
        }
        for panel in await MainActor.run(body: { pill.panels }) {
            let facts = await MainActor.run {
                (panel.styleMask.contains(.nonactivatingPanel), panel.canBecomeMain, panel.isKeyWindow, panel.ignoresMouseEvents,
                 panel.becomesKeyOnlyIfNeeded, panel.canBecomeKey, panel.title)
            }
            check(facts.0 && !facts.1 && !facts.2, "Panel \(facts.6) can activate or took key")
            check(facts.3 || facts.4 || !facts.5, "Panel \(facts.6) takes clicks without needing them")
        }
        let texts = await MainActor.run { pill.texts }
        check(!texts.contains { $0.contains("Window") }, "Pill shows a window ID or title: \(texts)")
        check(texts.contains("Working"), "Pill lacks the status: \(texts)")
        await MainActor.run { pill.close() }
        check(!NSApplication.shared.isActive, "The helper activated itself")
        check(NSWorkspace.shared.frontmostApplication?.processIdentifier != getpid() && frontBefore != getpid(),
              "The helper became the frontmost app")
        check(stopped == 0 && steered.isEmpty, "Showing the pill acted")

        if failures > 0 {
            print("\(failures) live control check(s) failed")
            exit(1)
        }
        print("live control checks passed")
    }
}
