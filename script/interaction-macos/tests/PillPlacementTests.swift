import Foundation

final class Memory {
    var values: [String: Any] = [:]

    var placements: PillPlacements {
        PillPlacements(load: { [self] in values[$0] }, store: { [self] in values[$0] = $1 }, remove: { [self] in values[$0] = nil })
    }
}

@main
struct PillPlacementTests {
    static func main() {
        var failures = 0
        func check(_ condition: Bool, _ message: @autoclosure () -> String) {
            if !condition { failures += 1; print("FAIL: \(message())") }
        }
        func near(_ a: CGFloat, _ b: CGFloat) -> Bool { abs(a - b) < 0.0001 }

        check(PillGeometry.rim(open: 0) == 1 && near(PillGeometry.rim(open: 1), 1.85), "rim \(PillGeometry.rim(open: 0)) \(PillGeometry.rim(open: 1))")
        check(PillGeometry.rim(open: -3) == 1 && near(PillGeometry.rim(open: 7), 1.85), "the rim is not clamped to 1 to 1.85 pt")

        let screen = CGRect(x: -400, y: 100, width: 1000, height: 800)
        let pill = CGSize(width: 302, height: 46)
        func place(_ x: CGFloat, _ y: CGFloat) -> CGRect { PillGeometry.fit(CGRect(origin: CGPoint(x: x, y: y), size: pill), into: screen) }
        check(place(-9000, 300).minX == screen.minX + 12 && place(9000, 300).maxX == screen.maxX - 12, "side clamp \(place(-9000, 300)) \(place(9000, 300))")
        check(place(0, 9000).maxY == screen.maxY - 7, "top clamp \(place(0, 9000))")
        check(place(0, -9000).minY == screen.minY + 9, "bottom clamp \(place(0, -9000))")
        let inside = place(100, 300)
        check(inside == CGRect(x: 100, y: 300, width: 302, height: 46), "a spot inside the margins moved: \(inside)")
        check(PillGeometry.frame(anchor: nil, open: false, visible: screen).maxY == screen.maxY - 16, "a tall display lost the 16 pt top offset")
        let short = CGRect(x: 0, y: 0, width: 900, height: 300)
        check(near(PillGeometry.frame(anchor: nil, open: false, visible: short).maxY, 300 - 12), "a short display kept 16 pt instead of 4%: \(PillGeometry.frame(anchor: nil, open: false, visible: short))")
        let tight = CGRect(x: 0, y: 0, width: 400, height: 120)
        let squeezed = PillGeometry.fit(CGRect(x: 0, y: 5, width: 368, height: 110), into: tight)
        check(tight.contains(squeezed), "a pill larger than the margins left the display: \(squeezed)")

        let memory = Memory()
        let placements = memory.placements
        let a = PillAnchor(display: "A", x: 0.2, y: 0.3)
        let b = PillAnchor(display: "B", x: 0.7, y: 0.4)
        placements.save(a)
        placements.save(b)
        check(placements.anchor(among: ["A", "B"]) == b, "the last display lost its spot: \(String(describing: placements.anchor(among: ["A", "B"])))")
        check(placements.anchor(among: ["A"]) == a, "B disconnected but A forgot its spot: \(String(describing: placements.anchor(among: ["A"])))")
        check(placements.anchor(among: ["A", "B"]) == b && placements.anchor(among: ["B", "A"]) == b, "B reconnected but did not get its spot back")
        let moved = PillAnchor(display: "A", x: 0.5, y: 0.1)
        placements.save(moved)
        check(placements.anchor(among: ["A", "B"]) == moved, "a drag on A did not become the spot in use")
        check(placements.anchor(among: ["B"]) == b, "B lost its own spot after A moved")
        check(placements.anchor(among: ["C"]) == nil && placements.anchor(among: []) == nil, "an unknown display got a spot")
        placements.reset()
        check(placements.anchor(among: ["A", "B"]) == nil && placements.anchor() == nil && memory.values.isEmpty, "reset kept \(memory.values.keys.sorted())")

        let old = PillAnchor(display: "A", x: 0.25, y: 0.5)
        memory.values["livePill.anchor.v1"] = try? JSONEncoder().encode(old)
        check(placements.anchor() == old && placements.anchor(among: ["B", "A"]) == old && placements.anchor(among: ["B"]) == nil,
              "the spot saved before per-display storage changed: \(String(describing: placements.anchor(among: ["B", "A"])))")
        let second = PillAnchor(display: "B", x: 0.6, y: 0.2)
        placements.save(second)
        check(placements.anchor(among: ["A"]) == old && placements.anchor(among: ["A", "B"]) == second, "the old spot was overwritten by a second display")

        memory.values.removeAll()
        memory.values["livePill.anchors.v2"] = "not a dictionary"
        placements.save(old)
        check(placements.anchor(among: ["A"]) == old, "a corrupt per-display store broke saving")
        memory.values["livePill.anchors.v2"] = ["A": Data("garbage".utf8)]
        check(placements.anchor(among: ["A"]) == old, "a corrupt per-display spot hid the last saved spot")
        memory.values.removeAll()
        memory.values["livePill.anchors.v2"] = ["B": try? JSONEncoder().encode(a)]
        check(placements.anchor(among: ["B"]) == nil, "a spot filed under the wrong display was used")

        if failures > 0 { print("\(failures) pill placement checks failed"); exit(1) }
        print("pill placement tests passed")
    }
}
