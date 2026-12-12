import CoreGraphics
import Foundation

@main
struct InteractionWindowsTests {
    static func main() throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print(message) }
        }

        func window(_ id: CGWindowID, visible: Bool = false) -> [String: Any] {
            var row: [String: Any] = [kCGWindowNumber as String: NSNumber(value: id), kCGWindowLayer as String: 0]
            if visible { row[kCGWindowIsOnscreen as String] = true }
            return row
        }
        let visible = window(1, visible: true)
        let other = window(2)
        let inventory = try InteractionWindows.inventory(copy: { options, relative in
            check(options.contains(.excludeDesktopElements) && relative == kCGNullWindowID, "Unexpected desktop query")
            return (options.contains(.optionOnScreenOnly) ? [visible] : [visible, other]) as CFArray
        }, placement: { id in
            check(id == 2, "Queried Space placement for a visible window")
            return "other_space"
        })
        let ids = inventory.compactMap { $0[kCGWindowNumber as String] as? CGWindowID }
        check(ids == [1, 2], "Expected visible and off-Space windows [1, 2], got \(ids)")

        let placed = try InteractionWindows.inventory(copy: { options, relative in
            check(options == [.optionAll, .excludeDesktopElements] && relative == kCGNullWindowID, "Not an all-Space query")
            return [window(3), window(4), window(5)] as CFArray
        }, placement: { [3: "unplaced", 4: "full_screen", 5: "unknown"][$0]! })
        check(placed.compactMap { $0[kCGWindowNumber as String] as? CGWindowID } == [4, 5], "Wrong off-screen placement filter")
        do {
            _ = try InteractionWindows.inventory(copy: { _, _ in nil }, placement: { _ in "other_space" })
            check(false, "Reported an empty inventory on CG failure")
        } catch Refusal.unavailable {}

        func resolve(_ listed: [Int], offscreen: Bool = false, matches: [Int] = [], refreshed: [Int] = [],
                     modal: Int? = nil, expected: Refusal? = nil, probes: Int = 0) throws {
            var calls = 0
            do {
                let root = try InteractionWindows.resolve(7, windows: listed, identify: { $0 == 17 ? 7 : CGWindowID($0) },
                    modal: { $0 == modal }, offscreen: { offscreen }, probe: {
                        calls += 1
                        return (matches, refreshed)
                    })
                check(expected == nil && root == 7, "Unexpected root \(root) for \(listed), \(matches)")
            } catch let refusal as Refusal {
                check(refusal == expected, "Unexpected \(refusal) for \(listed), \(matches)")
            }
            check(calls == probes, "Unexpected probe count \(calls) for \(listed)")
        }
        try resolve([8, 7], offscreen: true, modal: 7)
        try resolve([7, 17], offscreen: true, expected: .unverified)
        try resolve([8, 7], modal: 8, expected: .dialog)
        try resolve([8], expected: .foregroundRequired)
        try resolve([8], offscreen: true, matches: [7], refreshed: [8], probes: 1)
        try resolve([8], offscreen: true, matches: [7], refreshed: [7, 8], probes: 1)
        try resolve([], offscreen: true, expected: .foregroundRequired, probes: 1)
        try resolve([], offscreen: true, refreshed: [7, 17], expected: .unverified, probes: 1)
        try resolve([], offscreen: true, matches: [7, 17], expected: .unverified, probes: 1)
        try resolve([], offscreen: true, matches: [7], refreshed: [17], expected: .unverified, probes: 1)
        try resolve([], offscreen: true, matches: [7], refreshed: [8], modal: 8, expected: .dialog, probes: 1)
        if failures > 0 { exit(1) }
    }
}
