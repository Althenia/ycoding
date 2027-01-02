import AppKit

final class Memory {
    var values: [String: Any] = [:]

    var placements: PillPlacements {
        PillPlacements(load: { [self] in values[$0] }, store: { [self] in values[$0] = $1 }, remove: { [self] in values[$0] = nil })
    }
}

@main
struct PenResetTests {
    @MainActor
    final class Rig {
        var placement: WindowPlacement? = Rig.home
        var lookups = 0
        var loses: (Int) -> Bool = { _ in false }
        var overlay: LiveOverlay!
        var pill: LivePill!
        var reports: [Bool] = []

        static let home = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: CGMainDisplayID(), scale: 2, space: nil)

        init(placements: PillPlacements) {
            let target = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.BuildSettings", windowID: 7)
            overlay = LiveOverlay(target: target, placement: { [unowned self] _ in
                lookups += 1
                return loses(lookups) ? nil : placement
            })
            overlay.penChanged = { [unowned self] enabled in
                reports.append(enabled)
                pill.penChanged(enabled)
            }
            pill = LivePill(placements: placements, reduceMotion: { true }, actions: LivePill.Actions(
                stop: {}, pause: {}, resume: {}, stopAction: {}, takeOver: {}, voice: { _ in }, submit: { _ in },
                draw: { [unowned self] enabled in setDrawing(enabled) },
                undo: { [unowned self] in overlay.undo() }, clearDrawing: { [unowned self] in clearDrawing() }, settings: {}))
            pill.canDraw = true
        }

        func setDrawing(_ enabled: Bool) {
            if enabled { overlay.beginPen() } else { overlay.endPen() }
        }

        func clearDrawing() {
            overlay.clear()
        }

        func click() {
            setDrawing(!pill.drawing)
        }

        func draw() {
            click()
            reports.removeAll()
        }

        func close() {
            overlay.close()
            pill.close()
        }
    }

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
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        var failures = 0
        func check(_ condition: Bool, _ message: @autoclosure () -> String) {
            if !condition { failures += 1; print("  FAIL: \(message())") }
        }
        let memory = Memory()

        func scenario(_ name: String, _ body: (Rig) -> Void) {
            let before = failures
            let rig = Rig(placements: memory.placements)
            body(rig)
            rig.close()
            print("\(failures == before ? "PASS" : "FAIL"): \(name)")
        }
        func ended(_ rig: Rig, _ context: String) {
            check(!rig.overlay.penActive, "\(context): the overlay still holds the pen")
            check(rig.overlay.penStrokeCount == 0, "\(context): strokes survived")
            check(!rig.pill.drawing, "\(context): the pill still says drawing")
            check(rig.overlay.passesPointer, "\(context): the overlay still takes the pointer")
            check(rig.reports == [false], "\(context): the pill was told \(rig.reports), not exactly one end")
        }
        func again(_ rig: Rig, _ context: String) {
            rig.click()
            check(rig.overlay.penActive && rig.pill.drawing, "\(context): one click did not begin drawing (pen \(rig.overlay.penActive), pill \(rig.pill.drawing))")
            check(!rig.overlay.passesPointer, "\(context): drawing does not receive the pointer")
        }

        scenario("clear: Clear drawing ends the pen on both owners and the next single click draws again") { rig in
            rig.draw()
            check(rig.overlay.penActive && rig.pill.drawing && !rig.overlay.passesPointer, "drawing did not start")
            rig.clearDrawing()
            ended(rig, "clear")
            again(rig, "clear")
        }

        scenario("stop action and perform: clearing the overlay ends the pen") { rig in
            rig.draw()
            rig.overlay.clear()
            ended(rig, "stop action")
            again(rig, "stop action")
        }

        scenario("pause: ending the pen then clearing reports one end") { rig in
            rig.draw()
            rig.overlay.endPen()
            rig.overlay.clear()
            ended(rig, "pause")
            again(rig, "pause")
        }

        scenario("target change: a vanished window ends the pen") { rig in
            rig.draw()
            rig.placement = nil
            check(!rig.overlay.reproject(), "a vanished target was projected")
            ended(rig, "target change")
        }

        scenario("display change: a window moved to another display ends the pen") { rig in
            rig.draw()
            rig.placement = WindowPlacement(windowID: 7, bounds: Rig.home.bounds, displayID: Rig.home.displayID &+ 1, scale: 2, space: nil)
            check(!rig.overlay.reproject(), "a moved window kept its ink")
            ended(rig, "display change")
        }

        scenario("resize: a resized window ends the pen") { rig in
            rig.draw()
            rig.placement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 500, height: 300), displayID: Rig.home.displayID, scale: 2, space: nil)
            check(!rig.overlay.reproject(), "a resized window kept its ink")
            ended(rig, "resize")
        }

        scenario("teardown: closing the overlay ends the pen and releases the pointer") { rig in
            rig.draw()
            rig.overlay.close()
            ended(rig, "teardown")
        }

        scenario("stop drawing: the pill's own toggle ends the pen once and a second toggle draws") { rig in
            rig.draw()
            rig.click()
            check(!rig.overlay.penActive && !rig.pill.drawing && rig.overlay.passesPointer, "stop drawing left state")
            check(rig.reports == [false], "stop drawing reported \(rig.reports)")
            again(rig, "stop drawing")
        }

        scenario("undo keeps drawing and a reset with no pen reports nothing") { rig in
            rig.draw()
            rig.overlay.undo()
            check(rig.overlay.penActive && rig.pill.drawing && rig.reports.isEmpty, "undo changed the pen: \(rig.reports)")
            rig.overlay.endPen()
            rig.reports.removeAll()
            rig.overlay.clear()
            check(rig.reports.isEmpty, "a reset without a pen reported \(rig.reports)")
        }

        scenario("placement loss: a click with no window changes nothing and one click draws once the window returns") { rig in
            rig.draw()
            rig.placement = nil
            check(!rig.overlay.reproject(), "a vanished window kept its ink")
            ended(rig, "placement loss")
            rig.reports.removeAll()
            rig.click()
            check(!rig.overlay.penActive && !rig.pill.drawing && rig.overlay.passesPointer && rig.reports.isEmpty,
                  "a click with no window changed state (pen \(rig.overlay.penActive), pill \(rig.pill.drawing), reports \(rig.reports))")
            rig.click()
            check(!rig.overlay.penActive && !rig.pill.drawing && rig.reports.isEmpty, "a second click with no window changed state")
            rig.placement = Rig.home
            rig.reports.removeAll()
            again(rig, "placement return")
            check(rig.reports == [true], "the pill was told \(rig.reports) when drawing resumed")
        }

        scenario("placement lost between lookups: the failed begin leaves no pen and the next click draws") { rig in
            let second = rig.lookups + 2
            rig.loses = { $0 == second }
            rig.click()
            check(!rig.overlay.penActive && !rig.pill.drawing && rig.overlay.passesPointer, "a begin that lost its window kept the pen (pen \(rig.overlay.penActive), pill \(rig.pill.drawing))")
            check(rig.reports == [true, false], "the pill was told \(rig.reports) for a begin that lost its window")
            rig.reports.removeAll()
            again(rig, "retry after a lost begin")
            check(rig.reports == [true], "the pill was told \(rig.reports) for the retry")
        }

        scenario("repeated placement loss: 300 draw and clear cycles keep the pill, pen and pointer in step and every retry draws") { rig in
            @MainActor func inStep(_ context: String) {
                check(rig.pill.drawing == rig.overlay.penActive && rig.overlay.passesPointer == !rig.overlay.penActive,
                      "\(context): pill \(rig.pill.drawing), pen \(rig.overlay.penActive), pointer passes \(rig.overlay.passesPointer)")
            }
            var refused = 0
            var drew = 0
            for cycle in 1...300 {
                rig.loses = { ($0 + cycle) % 3 == 0 }
                rig.click()
                inStep("cycle \(cycle) first click")
                if rig.pill.drawing {
                    drew += 1
                } else {
                    refused += 1
                    rig.loses = { _ in false }
                    rig.click()
                    inStep("cycle \(cycle) retry")
                    check(rig.pill.drawing && rig.overlay.penActive, "cycle \(cycle): one retry click did not draw once the window returned")
                }
                rig.loses = { _ in false }
                rig.clearDrawing()
                inStep("cycle \(cycle) clear")
                check(!rig.pill.drawing && rig.overlay.penStrokeCount == 0, "cycle \(cycle): clear left the pen on")
                if failures > 0 { break }
            }
            check(refused > 0 && drew > 0, "the loss path was not exercised both ways: refused \(refused), drew \(drew)")
            check(rig.reports.count % 2 == 0, "pen reports are unpaired: \(rig.reports.count)")
        }

        if failures > 0 { print("\(failures) pen reset checks failed"); exit(1) }
        print("pen reset tests passed")
    }
}
