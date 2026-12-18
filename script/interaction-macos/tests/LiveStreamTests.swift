import AppKit
import CoreMedia

@main
struct LiveStreamTests {
    static func main() async throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print("FAIL: \(message)") }
        }

        var gate = FrameGate()
        check(gate.accept(valid: true, image: true, complete: true, presentation: 100), "A complete first frame was rejected")
        check(!gate.accept(valid: true, image: true, complete: false, presentation: 110), "An incomplete frame was accepted")
        check(!gate.accept(valid: false, image: true, complete: true, presentation: 120), "An invalid sample was accepted")
        check(!gate.accept(valid: true, image: false, complete: true, presentation: 130), "A sample without pixels was accepted")
        check(!gate.accept(valid: true, image: true, complete: true, presentation: 90), "An out-of-order frame was accepted")
        check(!gate.accept(valid: true, image: true, complete: true, presentation: 100), "A repeated timestamp was accepted")
        check(gate.accept(valid: true, image: true, complete: true, presentation: 140), "A newer complete frame was rejected")

        let configuration = FrameStream.configuration(fps: 10, size: CGSize(width: 400, height: 300))
        check(configuration.minimumFrameInterval == CMTime(seconds: 0.05, preferredTimescale: 1_000_000),
              "Capture must run at twice the cadence: \(configuration.minimumFrameInterval.seconds)")
        check(configuration.queueDepth == 8 && !configuration.capturesAudio && !configuration.showsCursor,
              "Stream configuration: depth \(configuration.queueDepth)")
        check(FrameStream.cadence(0.1) == 0.2 && FrameStream.cadence(240) == 60 && FrameStream.cadence(.nan) == nil,
              "Cadence must clamp to 0.2…60 fps")

        let encoded: () -> Data? = { Data([1]) }
        let old = FrameSlot()
        for index in 1...120 { old.publish(width: 10, height: 10, capturedAt: UInt64(index) * 1_000, encode: encoded) }
        let consumed = old.latest(after: nil)
        check(consumed?.sequence == 120, "The first stream did not reach sequence 120: \(String(describing: consumed?.sequence))")
        let restarted = FrameSlot()
        old.close()
        old.publish(width: 99, height: 99, capturedAt: 999_000, encode: encoded)
        check(old.latest(after: nil) == nil, "A closed stream still served a frame")
        check(restarted.latest(after: 120) == nil, "A stream with no frame served one")
        restarted.publish(width: 20, height: 20, capturedAt: 5_000, encode: encoded)
        let fresh = restarted.latest(after: 120)
        check(fresh?.sequence == 1 && fresh?.width == 20 && fresh?.capturedAt == 5_000,
              "Sequence 1 after a restart was hidden behind the old cursor 120: \(String(describing: fresh?.sequence))")
        check(restarted.latest(after: 1) == nil, "A consumed frame was served twice")
        restarted.publish(width: 20, height: 20, capturedAt: 6_000, encode: encoded)
        check(restarted.latest(after: 1)?.sequence == 2, "The next frame after the restart was not served")
        restarted.close()
        check(restarted.latest(after: nil) == nil && restarted.latest(after: 0) == nil, "Teardown left a frame readable")

        let interval: UInt64 = 100_000_000
        var cadence = VideoCadence(interval: interval, early: 5_000_000)
        check(cadence.offer(at: 1_000_000_000) == .deliver, "The first frame must go out at once")
        check(cadence.offer(at: 1_020_000_000) == .schedule(at: 1_095_000_000), "An early frame must arm one timer, never wait")
        check(cadence.offer(at: 1_040_000_000) == .replace, "A second early frame must only replace the pending one")
        check(cadence.fire(at: 1_095_000_000) == .deliver, "The timer must deliver the newest pending frame")
        check(cadence.fire(at: 1_096_000_000) == .idle, "A timer without a pending frame must deliver nothing")
        check(cadence.offer(at: 1_150_000_000) == .schedule(at: 1_195_000_000), "An early delivery must keep the cadence grid")
        check(cadence.fire(at: 1_195_000_000) == .deliver, "The grid timer must deliver")
        check(cadence.offer(at: 1_310_000_000) == .deliver, "A due frame must go out at once")
        let started = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        var heavy = VideoCadence(interval: 1_000_000_000, early: 0)
        _ = heavy.offer(at: started)
        _ = heavy.offer(at: started + 1)
        check(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - started < 50_000_000, "The cadence blocked the capture queue")

        let slot = FrameSlot()
        check(slot.latest(after: nil) == nil, "An empty slot returned a frame")
        slot.publish(width: 2, height: 1, capturedAt: 500) { Data([1]) }
        slot.publish(width: 2, height: 1, capturedAt: 600) { Data([2]) }
        let newest = slot.latest(after: nil)
        check(newest?.sequence == 2 && newest?.capturedAt == 600 && newest?.jpeg == Data([2]), "The slot must keep only the newest frame")
        check(slot.latest(after: 2) == nil && slot.latest(after: 1)?.sequence == 2, "after must return only newer frames")
        check(slot.dropped == 1, "Replacing an unread frame must count one drop: \(slot.dropped)")

        var idle: [InputGuard.Kind: TimeInterval] = [.pointer: 5, .keyboard: 5, .click: 5]
        var clock: UInt64 = 0
        let held = InputGuard(quiet: .standard, idle: { idle[$0] ?? 0 }, now: { clock })
        func admitted(_ capturedAt: UInt64?) -> Refusal? {
            do { try held.admit(capturedAt: capturedAt); return nil } catch { return error as? Refusal ?? .unavailable }
        }
        check(admitted(nil) == nil, "A quiet desktop without a picture rule was refused")
        idle[.pointer] = 0.1
        check(admitted(nil) == .staleInputContext, "Pointer activity inside the quiet period was admitted")
        idle[.pointer] = 5
        idle[.keyboard] = 0.2
        check(admitted(nil) == .staleInputContext, "Keyboard activity inside the quiet period was admitted")
        idle[.keyboard] = 5
        idle[.click] = 0.3
        check(admitted(nil) == .staleInputContext, "A click inside the quiet period was admitted")
        idle[.click] = 5
        held.requirePicture(after: 900)
        check(admitted(899) == .staleInputContext, "A proposal from an older picture was admitted")
        check(admitted(900) == nil, "A proposal from the required picture was refused")
        held.requirePicture(after: 800)
        check(admitted(850) == .staleInputContext, "pictureRequiredAfter moved backwards")
        held.streaming = true
        check(admitted(nil) == .staleInputContext, "A streamed lease accepted a proposal without a capture time")

        var released: [String] = []
        let button = held.hold { released.append("button") }
        let modifier = held.hold { released.append("command") }
        let finished = held.hold { released.append("key") }
        held.finish(finished)
        idle[.pointer] = 0
        check(admitted(2_000) == .staleInputContext, "Pointer activity did not refuse the proposal")
        check(released.sorted() == ["button", "command"], "A refused proposal must release every outstanding hold: \(released)")
        check(held.trip() == 0, "Holds survived the refusal")
        check(released.count == 2, "A hold was released twice")
        _ = (button, modifier)

        let target = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.BuildSettings", windowID: 7)
        let session = AttendedSession(target: target, mode: .attended, barrier: InputBarrier(), intents: IntentGate(), guard: held)
        var inputs = 0
        do {
            try session.perform(intent: 1, capturedAt: 1_000, check: {}) { admit in try admit(); inputs += 1 }
            check(false, "Attended input ran during pointer activity")
        } catch {
            check(error as? Refusal == .staleInputContext && inputs == 0, "Guard refusal: \(error), inputs \(inputs)")
        }
        idle[.pointer] = 5
        clock = 1_000
        try session.perform(intent: 1, capturedAt: 1_000, check: {}) { admit in try admit(); inputs += 1 }
        check(inputs == 1, "A quiet attended input did not run")
        do {
            try session.perform(intent: 2, capturedAt: 1_000, check: {}) { admit in try admit(); inputs += 1 }
            check(false, "A proposal from the picture before the last input was admitted")
        } catch {
            check(error as? Refusal == .staleInputContext && inputs == 1, "Picture rule after input: \(error)")
        }

        let plist = ShortcutAgent.launchAgent
        check(plist["Label"] as? String == "app.ycoding.interaction.agent" && plist["RunAtLoad"] as? Bool == true
              && plist["BundleProgram"] as? String == "Contents/MacOS/ycoding-interaction"
              && plist["ProgramArguments"] as? [String] == ["ycoding-interaction", "--shortcut-agent"]
              && plist["LimitLoadToSessionType"] as? String == "Aqua" && plist["KeepAlive"] == nil,
              "Login agent plist: \(plist)")
        check(ShortcutAgent.shortcut.keyCode == 49 && ShortcutAgent.shortcut.modifiers == ["control", "option", "command"],
              "Default shortcut: \(ShortcutAgent.shortcut)")

        if failures > 0 {
            print("\(failures) live stream check(s) failed")
            exit(1)
        }
        print("live stream checks passed")
    }
}
