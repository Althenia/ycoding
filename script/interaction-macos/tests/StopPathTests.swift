import Foundation

@main
struct StopPathTests {
    static func main() throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print("FAIL: \(message)") }
        }

        let ownerPID: Int32 = 4242
        let generation = UUID()
        let lease = UUID()
        let other = UUID()
        let target = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.BuildSettings", windowID: 7)
        let gate = LiveGate()
        let fence = InteractionFence()
        let (intents, barrier) = gate.bind(lease)
        let attended = AttendedSession(target: target, mode: .attended, barrier: barrier, intents: intents)
        intents.raise(1)

        let input = Pipe()
        let replies = Pipe()
        let output = Output(handle: replies.fileHandleForWriting)
        final class Backlog: @unchecked Sendable {
            let lock = NSLock()
            var commands: [Command] = []
        }
        let backlog = Backlog()
        let reader = Thread {
            HelperMain.receive(from: input.fileHandleForReading.fileDescriptor, ownerPID: ownerPID, fence: fence, gate: gate, output: output) { command in
                backlog.lock.withLock { backlog.commands.append(command) }
            }
        }
        reader.start()

        func line(_ fields: String, id: UInt32) -> Data {
            Data("{\"id\":\(id),\"generation\":\"\(generation.uuidString)\",\(fields)}\n".utf8)
        }
        var id: UInt32 = 0
        func send(_ fields: String) {
            id += 1
            input.fileHandleForWriting.write(line(fields, id: id))
        }
        final class Received: @unchecked Sendable {
            let lock = NSLock()
            var text = ""
        }
        let received = Received()
        replies.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            received.lock.withLock { received.text += String(decoding: data, as: UTF8.self) }
        }
        var notices: String { received.lock.withLock { received.text } }
        func waitFor(_ fragment: String) -> Bool {
            let deadline = Date(timeIntervalSinceNow: 3)
            while Date() < deadline {
                if notices.contains(fragment) { return true }
                Thread.sleep(forTimeInterval: 0.01)
            }
            return false
        }
        func dispatches() -> (sent: Int, refusals: [Refusal]) {
            let pending = backlog.lock.withLock { () -> [Command] in
                defer { backlog.commands.removeAll() }
                return backlog.commands
            }
            var sent = 0
            var refusals: [Refusal] = []
            for command in pending where command.operation == .perform {
                do {
                    _ = try attended.perform(intent: command.intent, check: {}) { admit in
                        try admit()
                        sent += 1
                    }
                } catch { refusals.append(error as? Refusal ?? .unavailable) }
            }
            return (sent, refusals)
        }

        send("\"operation\":\"hello\",\"ownerPID\":\(ownerPID),\"version\":3,\"maxVersion\":4")
        let perform = "\"operation\":\"perform\",\"lease\":\"\(lease.uuidString)\",\"revision\":\"r1\",\"action\":\"press\",\"controlID\":\"stepper\",\"intent\":1"

        send("\"operation\":\"inhibit\",\"lease\":\"\(other.uuidString)\",\"enabled\":true,\"stoppedAt\":1")
        send(perform)
        Thread.sleep(forTimeInterval: 0.2)
        let foreign = dispatches()
        check(foreign.sent == 1 && foreign.refusals.isEmpty, "Speech onset for another lease inhibited this grant: \(foreign)")
        check(!notices.contains("\"inhibited\""), "A foreign inhibit was acknowledged: \(notices)")

        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":true,\"stoppedAt\":\(clock_gettime_nsec_np(CLOCK_UPTIME_RAW))")
        check(waitFor("\"state\":\"inhibited\""), "Speech onset inhibition was not acknowledged: \(notices)")
        send(perform)
        Thread.sleep(forTimeInterval: 0.2)
        let held = dispatches()
        check(held.sent == 0 && held.refusals == [.paused], "Input dispatched during speech onset: \(held)")
        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":false")
        send(perform)
        Thread.sleep(forTimeInterval: 0.2)
        let released = dispatches()
        check(released.sent == 1, "Input stayed inhibited after speech ended: \(released)")

        func wall(_ offset: Int64) -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) + offset }
        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":true,\"until\":\(wall(150))")
        send(perform)
        Thread.sleep(forTimeInterval: 0.05)
        let bounded = dispatches()
        Thread.sleep(forTimeInterval: 0.35)
        send(perform)
        Thread.sleep(forTimeInterval: 0.1)
        let expired = dispatches()
        check(bounded.sent == 0 && bounded.refusals == [.paused] && expired.sent == 1, "A bounded inhibition did not hold then lapse: \(bounded) \(expired)")
        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":true,\"until\":\(wall(150))")
        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":true")
        Thread.sleep(forTimeInterval: 0.35)
        send(perform)
        Thread.sleep(forTimeInterval: 0.1)
        let renewed = dispatches()
        check(renewed.sent == 0 && renewed.refusals == [.paused], "An older deadline released a newer inhibition: \(renewed)")
        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":false")

        for _ in 0..<64 { send(perform) }
        send("\"operation\":\"block\",\"lease\":\"\(other.uuidString)\",\"stoppedAt\":1")
        let stoppedAt = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        send("\"operation\":\"block\",\"lease\":\"\(lease.uuidString)\",\"stoppedAt\":\(stoppedAt)")
        check(waitFor("\"state\":\"blocked\""), "Stop behind a full stalled queue was not acknowledged: \(notices)")
        check(barrier.isBlocked, "The barrier was not latched while the consumer stalled")
        check(notices.components(separatedBy: "\"state\":\"blocked\"").count == 2, "A foreign Stop was acknowledged: \(notices)")
        let waiting = backlog.lock.withLock { backlog.commands.count }
        check(waiting == 66, "The stalled consumer drained before Stop was latched: \(waiting)")
        let drained = dispatches()
        check(drained.sent == 0 && drained.refusals.count == 64 && drained.refusals.allSatisfy { $0 == .stopped },
              "A queued action dispatched after Stop: \(drained.sent) sent, \(Set(drained.refusals.map(\.rawValue)))")

        send(perform)
        send("\"operation\":\"inhibit\",\"lease\":\"\(lease.uuidString)\",\"enabled\":false")
        send(perform)
        Thread.sleep(forTimeInterval: 0.2)
        let after = dispatches()
        check(after.sent == 0, "Releasing speech inhibition reopened a stopped grant")
        let (freshIntents, freshBarrier) = gate.bind(UUID())
        check(!freshBarrier.isBlocked && barrier.isBlocked, "A replacement grant inherited or cleared the old Stop")
        _ = freshIntents

        check(!notices.split(separator: "\n").contains { ($0.contains("\"inhibited\"") || $0.contains("\"blocked\"")) && $0.contains("\"id\":") },
              "An inhibit or block notice carried a reply id: \(notices)")
        input.fileHandleForWriting.closeFile()
        if failures > 0 {
            print("\(failures) stop path check(s) failed")
            exit(1)
        }
        print("stop path checks passed")
    }
}
