import AppKit

func footprintKiB() -> Int {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let status = withUnsafeMutablePointer(to: &info) { $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) } }
    guard status == KERN_SUCCESS else {
        print("FAIL: task_info returned \(status), so the footprint was not measured")
        exit(1)
    }
    return Int(info.phys_footprint / 1024)
}

func descriptors() -> Int {
    (try? FileManager.default.contentsOfDirectory(atPath: "/dev/fd").count) ?? -1
}

@MainActor
func pump(_ seconds: TimeInterval, pooled: Bool) {
    func step() {
        if let event = NSApplication.shared.nextEvent(matching: .any, until: Date(timeIntervalSinceNow: 0.01), inMode: .default, dequeue: true) {
            NSApplication.shared.sendEvent(event)
        }
    }
    let until = Date(timeIntervalSinceNow: seconds)
    while Date() < until {
        if pooled { autoreleasepool(invoking: step) } else { step() }
    }
}

@main
struct PillMemoryTests {
    @MainActor
    static func main() {
        guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else {
            LocalMacTest.requireConsole()
            return run()
        }
        run()
    }

    @MainActor
    private static func run() {
        setvbuf(stdout, nil, _IOLBF, 0)
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        var failures = 0
        func check(_ condition: Bool, _ message: @autoclosure () -> String) {
            guard !condition else { return }
            failures += 1
            if failures <= 5 { print("  FAIL: \(message())") }
        }

        func measure(pooled: Bool) -> (footprint: [Int], base: Int, descriptors: (Int, Int)) {
            let target = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.BuildSettings", windowID: 7)
            let home = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: CGMainDisplayID(), scale: 2, space: nil)
            let overlay = LiveOverlay(target: target, placement: { _ in home })
            let anchors = NSMutableDictionary()
            let placements = PillPlacements(load: { anchors[$0] }, store: { anchors[$0] = $1 }, remove: { anchors.removeObject(forKey: $0) })
            var pill: LivePill!
            overlay.penChanged = { pill.penChanged($0) }
            pill = LivePill(placements: placements, reduceMotion: { false }, actions: LivePill.Actions(
                stop: {}, pause: {}, resume: {}, stopAction: {}, takeOver: {}, voice: { _ in }, submit: { _ in },
                draw: { enabled in if enabled { overlay.beginPen() } else { overlay.endPen() } },
                undo: { overlay.undo() }, clearDrawing: { overlay.clear() }, settings: {}))
            pill.canDraw = true
            pill.bind(.attended)
            func inPool(_ body: () -> Void) { if pooled { autoreleasepool(invoking: body) } else { body() } }
            func run(_ title: String) {
                guard let entry = pill.entries().first(where: { $0.0 == title }), entry.2 else {
                    check(false, "the pill offers no enabled \"\(title)\": \(pill.entries().map { "\($0.0)=\($0.2)" })")
                    return
                }
                inPool { entry.3() }
            }
            func drawing(_ expected: Bool, _ step: String) {
                check(pill.drawing == expected && overlay.penActive == expected && overlay.passesPointer == !expected,
                      "\(step): pill \(pill.drawing), pen \(overlay.penActive), pointer passes \(overlay.passesPointer), expected drawing \(expected)")
            }
            pump(0.5, pooled: pooled)
            let base = footprintKiB()
            let before = descriptors()
            var growth: [Int] = []
            for round in 1...3 {
                for cycle in 1...100 {
                    inPool {
                        let step = "round \(round) cycle \(cycle)"
                        run("Draw")
                        drawing(true, "\(step) Draw")
                        run("Clear drawing")
                        drawing(false, "\(step) Clear")
                        check(overlay.penStrokeCount == 0, "\(step) Clear: strokes survived")
                        run("Draw")
                        drawing(true, "\(step) Draw after Clear")
                        pill.pause(.userTakeover)
                        check(pill.entries().contains { $0.0 == "Resume" && $0.2 }, "\(step): no Resume while paused")
                        pill.resume()
                        check(pill.entries().contains { $0.0 == "Pause" && $0.2 }, "\(step): no Pause after Resume")
                        run("Stop drawing")
                        drawing(false, "\(step) Stop drawing")
                    }
                    pump(0.02, pooled: pooled)
                    if failures > 0 { break }
                }
                if failures > 0 { break }
                pump(1, pooled: pooled)
                growth.append(footprintKiB() - base)
            }
            overlay.close()
            pill.close()
            return (growth, base, (before, descriptors()))
        }

        let pooled = measure(pooled: true)
        let unpooled = measure(pooled: false)
        guard failures == 0 else {
            print("FAIL: \(failures) pen or pill checks failed, so memory was not judged")
            exit(1)
        }
        print("pooled footprint above \(pooled.base) KiB after 100, 200 and 300 cycles (KiB): \(pooled.footprint), descriptors \(pooled.descriptors.0) -> \(pooled.descriptors.1)")
        print("unpooled control footprint above \(unpooled.base) KiB after 100, 200 and 300 cycles (KiB): \(unpooled.footprint), descriptors \(unpooled.descriptors.0) -> \(unpooled.descriptors.1)")
        let pooledLater = pooled.footprint[2] - pooled.footprint[0]
        let unpooledLater = unpooled.footprint[2] - unpooled.footprint[0]
        print("growth between cycle 100 and cycle 300: pooled \(pooledLater) KiB, unpooled control \(unpooledLater) KiB")
        check(pooledLater < unpooledLater, "the pooled loop grew \(pooledLater) KiB, not less than the unpooled control's \(unpooledLater) KiB")
        check(pooled.descriptors.0 == pooled.descriptors.1, "pooled descriptors changed from \(pooled.descriptors.0) to \(pooled.descriptors.1)")
        guard failures == 0 else { exit(1) }
        print("PASS: every pen outcome held for 3 x 100 cycles in both loops and the pooled loop grew less than the unpooled control")
    }
}
