import Foundation

@main
struct VisualRouteTests {
    static func main() {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print("FAIL: \(message)") }
        }
        func refusal(_ body: () throws -> Void) -> Refusal? {
            do { try body(); return nil } catch { return error as? Refusal ?? .unavailable }
        }

        for wire in [nil, "off", "Off", "unknown", "remote", ""] as [String?] {
            let meter = VisualMeter()
            let route = VisualRoute(wire: wire)
            check(route == .off, "Visual \(wire ?? "missing") did not fail closed: \(route)")
            check(refusal { try meter.start(route, scope: "window") } == .notAuthorized, "Visual \(wire ?? "missing") started a capture")
            check(meter.counts == VisualCounts(captureStarts: 0, images: 0, imageBytes: 0, recognitions: 0),
                  "Visual \(wire ?? "missing") counted capture work: \(meter.counts)")
        }

        let frame = StreamFrame(sequence: 3, capturedAt: 10, capturedAtMs: 20, width: 640, height: 400, jpeg: Data(repeating: 7, count: 1_234))

        let local = VisualMeter()
        check(refusal { try local.start(.local, scope: "window") } == nil, "Local window analysis refused")
        let kept = local.deliver(frame, route: .local)
        check(kept?.jpeg == nil && kept?.sequence == 3 && kept?.capturedAt == 10 && kept?.width == 640,
              "Local analysis exported image bytes or lost freshness metadata: \(String(describing: kept))")
        local.recognized()
        check(local.counts == VisualCounts(captureStarts: 1, images: 0, imageBytes: 0, recognitions: 1), "Local counts \(local.counts)")
        let encoded = String(decoding: try! JSONEncoder().encode(kept!), as: UTF8.self)
        check(!encoded.contains("jpeg"), "Local frame metadata carries an image field: \(encoded)")

        let planner = VisualMeter()
        check(refusal { try planner.start(.planner, scope: "display") } == .notAuthorized, "Planner sharing accepted a whole display")
        check(planner.counts.captureStarts == 0, "A refused display share started capture")
        check(refusal { try planner.start(.planner, scope: "window") } == nil, "Planner window sharing refused")
        let shared = planner.deliver(frame, route: .planner)
        check(shared?.jpeg?.count == 1_234, "Planner frame lost its image")
        check(planner.deliver(nil, route: .planner) == nil, "An empty read produced a frame")
        check(planner.counts == VisualCounts(captureStarts: 1, images: 1, imageBytes: 1_234, recognitions: 0), "Planner counts \(planner.counts)")
        check(VisualRoute(wire: "local") == .local && VisualRoute(wire: "planner") == .planner, "Known visual routes rejected")

        if failures > 0 {
            print("\(failures) visual route check(s) failed")
            exit(1)
        }
        print("visual route checks passed")
    }
}
