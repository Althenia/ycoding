import AppKit

final class Approval: OwnerAuthentication {
    let runtime = true
    @MainActor private(set) var prompts = 0
    @MainActor func confirm(_ reason: String) async throws { prompts += 1 }
    @MainActor func cancel() {}
}

struct NoChooser: WindowPicking {
    func pick(_ request: WindowChoiceRequest, options: [(UUID, String)]) async -> UUID? { nil }
}

final class Notices: @unchecked Sendable {
    private let lock = NSLock()
    private var pending = Data()
    private var parsed: [[String: Any]] = []
    private(set) var lines = 0

    func append(_ data: Data) {
        lock.withLock {
            pending.append(data)
            while let end = pending.firstIndex(of: 10) {
                let line = pending[pending.startIndex..<end]
                pending.removeSubrange(pending.startIndex...end)
                guard !line.isEmpty else { continue }
                lines += 1
                if let message = try? JSONSerialization.jsonObject(with: line) as? [String: Any] { parsed.append(message) }
            }
        }
    }

    var messages: [[String: Any]] { lock.withLock { parsed } }

    func states(_ state: String) -> [[String: Any]] {
        lock.withLock { parsed.filter { $0["state"] as? String == state } }
    }

    func reply(id: UInt32, generation: UUID) -> [String: Any]? {
        messages.first {
            $0["id"] as? UInt32 == id && ($0["generation"] as? String).flatMap(UUID.init(uuidString:)) == generation
        }
    }

    enum AttachReceipt: Equatable {
        case attached(UUID), refused(String), invalid, timedOut
    }

    func waitForAttach(id: UInt32, generation: UUID, timeout: Duration = .seconds(2), pump: () -> Void) -> AttachReceipt {
        let deadline = ContinuousClock.now.advanced(by: timeout)
        while true {
            if let response = reply(id: id, generation: generation) {
                if response["state"] as? String == "refused" { return .refused(response["code"] as? String ?? "no code") }
                guard response["state"] as? String == "ok", let raw = response["lease"] as? String,
                      let lease = UUID(uuidString: raw) else { return .invalid }
                return .attached(lease)
            }
            guard ContinuousClock.now < deadline else { return .timedOut }
            pump()
        }
    }
}

final class Launched: @unchecked Sendable {
    private let lock = NSLock()
    private var identity: (pid: pid_t, bundle: String)?
    var application: NSRunningApplication? {
        didSet { lock.withLock { identity = application.flatMap { app in app.bundleIdentifier.map { (app.processIdentifier, $0) } } } }
    }

    func terminate() -> pid_t? {
        guard let (pid, bundle) = lock.withLock({ identity }), NSRunningApplication(processIdentifier: pid)?.bundleIdentifier == bundle else { return nil }
        kill(pid, SIGKILL)
        return pid
    }
}

let launched = Launched()
let notices = Notices()

final class Lookups: @unchecked Sendable {
    private(set) var calls = 0
    private(set) var real: [String] = []
    private var losing: Int?
    private var window = 0

    func lookup(_ target: InteractionTarget) -> WindowPlacement? {
        calls += 1
        window += 1
        if window == losing { return nil }
        let found = WindowHost.placement(target)
        if found == nil { real.append("lookup \(calls) returned nil") }
        return found
    }

    func losing(call: Int, during body: () -> Void) {
        window = 0
        losing = call
        body()
        losing = nil
    }
}
let lookups = Lookups()

final class Activations: @unchecked Sendable {
    private let lock = NSLock()
    private var names: [String] = []

    func add(_ name: String) { lock.withLock { names.append(name) } }
    var all: [String] { lock.withLock { names } }
}
let activations = Activations()

@MainActor
func pump(_ seconds: TimeInterval) {
    let until = Date(timeIntervalSinceNow: seconds)
    while Date() < until {
        autoreleasepool {
            if let event = NSApplication.shared.nextEvent(matching: .any, until: Date(timeIntervalSinceNow: 0.01), inMode: .default, dequeue: true) {
                NSApplication.shared.sendEvent(event)
            }
        }
    }
}

func unavailable(_ reason: String) -> Never {
    print("UNAVAILABLE: \(reason)")
    _ = launched.terminate()
    exit(2)
}

func ended(_ pid: pid_t) -> Bool {
    for _ in 0..<100 where kill(pid, 0) == 0 || errno != ESRCH { usleep(20_000) }
    return kill(pid, 0) != 0 && errno == ESRCH
}

@main
struct ServiceWiringTests {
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
        Thread.detachNewThread {
            Thread.sleep(forTimeInterval: 120)
            print("FAIL: service wiring did not finish within 120 s")
            _ = launched.terminate()
            exit(1)
        }
        let interruptions = [SIGTERM, SIGINT, SIGHUP].map { number -> DispatchSourceSignal in
            signal(number, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: number, queue: .global())
            source.setEventHandler {
                let pid = launched.terminate()
                print("INTERRUPTED by signal \(number): fixture \(pid.map { "pid \($0) \(ended($0) ? "ended" : "STILL RUNNING")" } ?? "not running")")
                exit(128 + number)
            }
            source.resume()
            return source
        }
        _ = interruptions
        _ = NSApplication.shared.setActivationPolicy(.accessory)
        NSApplication.shared.finishLaunching()
        var failures = 0
        var observed: (() -> String)?
        func check(_ condition: Bool, _ message: @autoclosure () -> String) {
            if !condition {
                failures += 1
                print("  FAIL: \(message())")
                if failures == 1, let observed { print("  STATE: \(observed())") }
            }
        }
        func delayedAttachReceipt() {
            let sample = Notices()
            let generation = UUID()
            let lease = UUID()
            let ok = "\"state\":\"ok\",\"lease\":\"\(lease.uuidString)\""
            func reply(_ id: Int, _ owner: UUID, _ fields: String) -> Data {
                Data("{\"id\":\(id),\"generation\":\"\(owner.uuidString)\",\(fields)}\n".utf8)
            }
            sample.append(reply(1, generation, "\"state\":\"ok\""))
            check(sample.waitForAttach(id: 2, generation: generation, timeout: .zero) {} == .timedOut,
                  "hello alone satisfied the attach wait")
            sample.append(reply(3, generation, ok))
            sample.append(reply(2, UUID(), ok))
            check(sample.waitForAttach(id: 2, generation: generation, timeout: .zero) {} == .timedOut,
                  "an unrelated reply satisfied the attach wait")
            let delayed = reply(2, generation, ok)
            var reads = 0
            let received = sample.waitForAttach(id: 2, generation: generation) {
                reads += 1
                if reads == 1 { sample.append(delayed.dropLast()) }
                if reads == 2 { sample.append(Data([10])) }
            }
            check(received == .attached(lease) && reads == 2, "did not wait for the complete delayed attach receipt")
            sample.append(reply(4, generation, "\"state\":\"ok\""))
            check(sample.waitForAttach(id: 4, generation: generation, timeout: .zero) {} == .invalid,
                  "an ok reply borrowed a lease from another message")
            sample.append(reply(5, generation, "\"state\":\"refused\",\"code\":\"notAuthorized\""))
            check(sample.waitForAttach(id: 5, generation: generation, timeout: .zero) {} == .refused("notAuthorized"),
                  "a matching attach refusal did not settle immediately")
        }
        delayedAttachReceipt()
        if failures > 0 { exit(1) }
        guard AXIsProcessTrusted() else {
            unavailable("this process has no Accessibility trust, which the real Service requires before it attaches")
        }
        guard let directory = ProcessInfo.processInfo.environment["YCODING_LIVE_TESTAPPS"], !directory.isEmpty else {
            unavailable("set YCODING_LIVE_TESTAPPS to the directory script/live-control-testapp/build.sh produced")
        }
        let configuration = NSWorkspace.OpenConfiguration()
        if LocalMacTest.requested {
            let expected = URL(fileURLWithPath: CommandLine.arguments[0]).deletingLastPathComponent().appendingPathComponent("fixtures")
            guard URL(fileURLWithPath: directory).standardizedFileURL.path == expected.standardizedFileURL.path else {
                unavailable("local mode requires the fixtures directory beside ServiceWiringTests")
            }
            configuration.arguments = ["--local-mac"]
        }
        configuration.activates = false
        configuration.createsNewApplicationInstance = true
        func drive(_ operation: @escaping @MainActor () async -> Void) {
            var done = false
            Task { @MainActor in
                await operation()
                done = true
            }
            let deadline = Date(timeIntervalSinceNow: 30)
            while !done && Date() < deadline { pump(0.02) }
            if !done { print("FAIL: an operation did not finish within 30 s"); _ = launched.terminate(); exit(1) }
        }
        var started: NSRunningApplication?
        var failure: Error?
        drive {
            do {
                started = try await NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: "\(directory)/BuildSettings.app"), configuration: configuration)
            } catch { failure = error }
        }
        guard let application = started else {
            unavailable("the synthetic BuildSettings app did not launch: \(String(describing: failure))")
        }
        launched.application = application
        let fixture = application.processIdentifier
        print("FIXTURE pid=\(fixture) \(application.bundleIdentifier ?? "?")")
        func finish(_ message: String? = nil) -> Never {
            _ = launched.terminate()
            let cleaned = ended(fixture)
            print("\(cleaned ? "PASS" : "FAIL"): the BuildSettings fixture (pid \(fixture)) \(cleaned ? "ended" : "is still running")")
            if !cleaned { exit(1) }
            if failures > 0, notices.states("userInput").count > 0 {
                print("UNAVAILABLE: physical user input reached the controlled window during the run (\(notices.states("userInput").count) userInput notices), so the grant yielded; rerun without touching the machine")
                exit(2)
            }
            if let message { print("FAIL: \(message)"); exit(1) }
            if failures > 0 { print("\(failures) service wiring checks failed"); exit(1) }
            print("service wiring tests passed")
            exit(0)
        }
        var label: TargetLabel?
        for _ in 0..<100 where label == nil {
            label = (try? WindowHost.inventory())?.first { $0.target.pid == application.processIdentifier && $0.target.bundleID == "local.synthetic.BuildSettings" }
            if label == nil { pump(0.1) }
        }
        guard let target = label?.target else {
            unavailable("the synthetic BuildSettings window never appeared in the inventory")
        }

        let activationObserver = NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main) { note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            activations.add("\(app?.bundleIdentifier ?? "?")@\(app?.processIdentifier ?? 0)")
        }
        _ = activationObserver
        let replies = Pipe()
        replies.fileHandleForReading.readabilityHandler = { notices.append($0.availableData) }
        let gate = LiveGate()
        gate.version = 4
        let approval = Approval()
        let service = Service(fence: InteractionFence(), output: Output(handle: replies.fileHandleForWriting), gate: gate,
                              authentication: approval, picking: NoChooser(), ownerPID: getpid(),
                              placement: { lookups.lookup($0) })
        let generation = UUID()
        func command(_ id: Int, _ fields: String) throws -> Command {
            try JSONDecoder().decode(Command.self, from: Data("{\"id\":\(id),\"generation\":\"\(generation.uuidString)\",\(fields)}".utf8))
        }
        let receipt: Notices.AttachReceipt
        do {
            let hello = try command(1, "\"operation\":\"hello\",\"ownerPID\":\(getpid()),\"version\":3,\"maxVersion\":4")
            let attach = try command(2, "\"operation\":\"attach\",\"control\":\"attended\",\"target\":{\"pid\":\(target.pid),\"started\":\"\(target.started)\",\"bundleID\":\"\(target.bundleID)\",\"windowID\":\(target.windowID)}")
            drive { await service.accept(hello) }
            drive { await service.accept(attach) }
            receipt = notices.waitForAttach(id: attach.id, generation: attach.generation) { pump(0.001) }
        } catch {
            finish("commands did not decode: \(error)")
        }
        if approval.prompts != 0 { finish("attaching to the exact window prompted for approval") }
        if case .refused(let code) = receipt {
            unavailable("the real Service refused to attach (\(code)): console session awake \(WindowHost.awake()), pill visible \(service.pill?.visible as Any) panels \(service.pill?.panels.map { "\($0.title) shown=\($0.isVisible) occlusion=\($0.occlusionState.rawValue) frame=\($0.frame)" } ?? []), Accessibility trusted \(AXIsProcessTrusted())")
        }
        guard case .attached = receipt, notices.states("refused").isEmpty,
              notices.reply(id: 1, generation: generation)?["state"] as? String == "ok",
              let pill = service.pill, notices.states("ok").count >= 2, notices.messages.contains(where: { $0["lease"] != nil }) else {
            finish("the real Service did not attach the synthetic target (\(receipt)): \(notices.messages)")
        }

        for _ in 0..<50 where WindowHost.placement(target) == nil { pump(0.1) }
        pump(0.5)
        func run(_ title: String) {
            guard let entry = pill.entries().first(where: { $0.0 == title }), entry.2 else {
                check(false, "the pill offers no enabled \"\(title)\": \(pill.entries().map { "\($0.0)=\($0.2)" })")
                return
            }
            autoreleasepool { entry.3() }
        }
        func wait(_ condition: () -> Bool) -> Bool {
            let deadline = Date(timeIntervalSinceNow: 2)
            while !condition() && Date() < deadline { pump(0.001) }
            return condition()
        }
        observed = { "awake \(WindowHost.awake()) pillVisible \(pill.visible) trusted \(AXIsProcessTrusted()) entries \(pill.entries().map { "\($0.0)=\($0.2)" }) application activations \(activations.all) placement lookups \(lookups.calls), real misses \(lookups.real) notices \(notices.messages.map { "\($0["state"] ?? "?")/\($0["code"] ?? $0["reason"] ?? "")" })" }
        func pens() -> [Bool] { notices.states("pen").compactMap { $0["enabled"] as? Bool } }
        func scenario(_ name: String, _ reset: String) {
            let before = failures
            run("Draw")
            check(pill.drawing, "\(name): drawing did not start")
            run(reset)
            check(!pill.drawing, "\(name): the pill still says drawing after \"\(reset)\"")
            check(pill.entries().contains { $0.0 == "Draw" }, "\(name): the menu still offers Stop drawing")
            run("Draw")
            check(pill.drawing, "\(name): one click after \"\(reset)\" did not begin drawing")
            run("Stop drawing")
            check(!pill.drawing, "\(name): stop drawing did not end the pen")
            print("\(failures == before ? "PASS" : "FAIL"): \(name)")
        }

        func lostPlacement(_ name: String, call: Int, told: [Bool]) {
            let before = failures
            let known = pens().count
            lookups.losing(call: call) { run("Draw") }
            _ = wait { pens().count >= known + told.count }
            check(!pill.drawing, "\(name): the pill says drawing after the window was lost")
            check(Array(pens().dropFirst(known)) == told, "\(name): the owner was told \(Array(pens().dropFirst(known))), expected \(told)")
            check(pill.entries().contains { $0.0 == "Draw" && $0.2 }, "\(name): the menu does not offer Draw again")
            run("Draw")
            check(pill.drawing, "\(name): one click after the window returned did not begin drawing")
            run("Stop drawing")
            check(!pill.drawing, "\(name): stop drawing did not end the pen")
            print("\(failures == before ? "PASS" : "FAIL"): \(name)")
        }
        lostPlacement("window lost on the first lookup through the real Service", call: 1, told: [])
        lostPlacement("window lost on the second lookup through the real Service", call: 2, told: [true, false])
        scenario("Clear drawing through the real Service", "Clear drawing")
        scenario("Stop action through the real Service", "Stop action")
        let expectedPens = Array(repeating: [true, false], count: 7).flatMap { $0 }
        _ = wait { pens().count >= expectedPens.count }
        let toldPens = pens()
        check(toldPens == expectedPens, "the owner was told \(toldPens) for the pen toggles")

        func footprint() -> (kiB: Int, resident: Int, descriptors: Int) {
            var info = task_vm_info_data_t()
            var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
            let status = withUnsafeMutablePointer(to: &info) { $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) } }
            guard status == KERN_SUCCESS else {
                print("FAIL: task_info returned \(status), so the footprint was not measured")
                _ = launched.terminate()
                exit(1)
            }
            return (Int(info.phys_footprint / 1024), Int(info.resident_size / 1024), (try? FileManager.default.contentsOfDirectory(atPath: "/dev/fd").count) ?? -1)
        }
        let beforeCycles = footprint()
        var pauseLatencies: [Double] = []
        let cycles = 100
        var rounds: [Int] = []
        var residentRounds: [Int] = []
        let cyclePens = [true, false, true, false]
        for round in 1...3 {
            for cycle in 1...cycles {
                autoreleasepool {
                    let known = pens().count
                    run("Draw")
                    run("Clear drawing")
                    run("Draw")
                    guard pill.drawing else { check(false, "cycle \(cycle): drawing did not restart after Clear"); return }
                    let paused = notices.states("paused").count
                    let began = ContinuousClock.now
                    run("Pause")
                    let arrived = wait { notices.states("paused").count > paused }
                    pauseLatencies.append(Double((ContinuousClock.now - began).components.attoseconds) / 1e15)
                    check(arrived, "cycle \(cycle): no paused notice reached the owner")
                    check(!pill.drawing && pill.entries().contains { $0.0 == "Resume" && $0.2 }, "cycle \(cycle): pausing left drawing on or no Resume")
                    let resumed = notices.states("resumed").count
                    run("Resume")
                    check(wait { notices.states("resumed").count > resumed }, "cycle \(cycle): no resumed notice reached the owner")
                    check(pill.entries().contains { $0.0 == "Pause" && $0.2 }, "cycle \(cycle): the pill did not return to Pause")
                    check(!pill.drawing && !pill.entries().contains { $0.0 == "Stop drawing" }, "cycle \(cycle): the pill still offers Stop drawing after the pause ended the pen")
                    _ = wait { pens().count >= known + cyclePens.count }
                    check(Array(pens().dropFirst(known)) == cyclePens, "cycle \(cycle): the owner was told \(Array(pens().dropFirst(known))) for the pen, expected \(cyclePens)")
                }
                if failures > 0 { break }
            }
            if failures > 0 { break }
            pump(1.5)
            let measured = footprint()
            rounds.append(measured.kiB - beforeCycles.kiB)
            residentRounds.append(measured.resident - beforeCycles.resident)
        }
        print("real placement lookup misses: \(lookups.real.count) of \(lookups.calls) lookups\(lookups.real.isEmpty ? "" : " \(lookups.real)")")
        print("physical footprint (phys_footprint) growth above \(beforeCycles.kiB) KiB after each 100-cycle round (KiB): \(rounds)")
        print("resident size (resident_size) growth above \(beforeCycles.resident) KiB after each 100-cycle round (KiB): \(residentRounds)")
        print("notice lines parsed once each: \(notices.lines) lines, \(notices.messages.count) messages")
        let ordered = pauseLatencies.sorted()
        func quantile(_ q: Double) -> Double { ordered.isEmpty ? 0 : ordered[min(ordered.count - 1, Int(Double(ordered.count) * q))] }
        print(String(format: "cycles=%d pause->owner notice ms: p50 %.2f p95 %.2f p99 %.2f max %.2f", pauseLatencies.count, quantile(0.5), quantile(0.95), quantile(0.99), ordered.last ?? 0))
        let afterCycles = footprint()
        print("resources before/after cycles: physical KiB \(beforeCycles.kiB)/\(afterCycles.kiB), resident KiB \(beforeCycles.resident)/\(afterCycles.resident), descriptors \(beforeCycles.descriptors)/\(afterCycles.descriptors)")
        if failures == 0 {
            check(notices.lines == notices.messages.count, "a notice line did not parse: \(notices.lines) lines, \(notices.messages.count) messages")
            check(afterCycles.descriptors == beforeCycles.descriptors, "descriptors changed from \(beforeCycles.descriptors) to \(afterCycles.descriptors)")
        }
        print("\(failures == 0 ? "PASS" : "FAIL"): 3 x \(cycles) draw, clear, draw, pause, resume cycles through the real Service")

        run("Draw")
        check(pill.drawing, "Stop control: drawing did not start")
        let stopBegan = ContinuousClock.now
        run("Stop control")
        let stopArrived = wait { notices.states("stopped").count >= 1 }
        print(String(format: "Stop control -> owner notice ms: %.2f", Double((ContinuousClock.now - stopBegan).components.attoseconds) / 1e15))
        check(stopArrived, "Stop control: no stopped notice reached the owner")
        check(!pill.drawing, "Stop control: the pill still says drawing after the grant ended")
        check(notices.states("stopped").count == 1, "Stop control did not report exactly one stop: \(notices.states("stopped").count)")
        print("\(failures == 0 ? "PASS" : "FAIL"): Stop control through the real Service")
        finish()
    }
}
