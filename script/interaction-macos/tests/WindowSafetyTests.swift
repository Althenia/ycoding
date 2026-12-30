import CoreGraphics
import Foundation

@main
struct WindowSafetyTests {
    static func main() async throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print(message) }
        }

        for front: pid_t? in [nil, 0, 42] {
            check((try? FocusBaseline(pid: 42, front: front, spaces: [1])) == nil, "Allowed foreground or unknown target")
        }
        let baseline = try FocusBaseline(pid: 42, front: 7, spaces: [1])
        check(baseline.matches(front: 7, spaces: [1]), "Rejected unchanged foreground")
        check(!baseline.matches(front: 42, spaces: [1]), "Target took focus")
        check(!baseline.matches(front: 8, spaces: [1]), "Unrelated foreground change")
        check(!baseline.matches(front: 7, spaces: [2]), "Space switched")
        for id in ["com.google.Chrome.beta", "org.chromium.Chromium", "com.apple.Safari", "com.apple.SafariTechnologyPreview",
                   "org.mozilla.firefox", "org.mozilla.firefoxdeveloperedition", "com.microsoft.edgemac.Dev", "com.brave.Browser",
                   "com.operasoftware.OperaGX", "com.vivaldi.Vivaldi", "company.thebrowser.Browser", "company.thebrowser.dia",
                   "com.duckduckgo.macos.browser", "org.torproject.torbrowser", "com.apple.Terminal", "app.ycoding.interaction"] {
            check(!WindowSafety.allowedApp(id), "Offered forbidden app: \(id)")
        }
        check(WindowSafety.allowedApp("local.synthetic.Editor"), "Rejected native editor")
        check(WindowSafety.allowedApp("com.apple.SafariNotes"), "Matched unrelated bundle prefix")
        func press(_ names: [String], subrole: String = "", actions: [String] = ["AXPress"]) -> Bool {
            WindowSafety.canPress(role: "AXButton", subrole: subrole, names: names, enabled: true, actions: actions)
        }
        for label in ["Enter Full Screen", "Bring All to Front", "Raise Window", "Minimize Window", "focusWindow", "New Window", "Activate", "Show in Finder", "Open in New Tab", "Switch Desktop", "Move to Space"] {
            check(!press(["Button", label]), "Offered \(label)")
        }
        for subrole in ["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"] {
            check(!press(["Button"], subrole: subrole), "Offered \(subrole)")
        }
        check(!press(["Button"], actions: ["AXPress", "AXRaise"]), "Offered raise-capable button")
        check(press(["Refresh"]), "Rejected ordinary press")

        for role in ["AXButton", "AXCheckBox", "AXRadioButton", "AXDisclosureTriangle", "AXSwitch", "AXToggleButton"] {
            func offered(_ names: [String], enabled: Bool = true, actions: [String] = ["AXPress"]) -> Bool {
                WindowSafety.canPress(role: role, subrole: "", names: names, enabled: enabled, actions: actions)
            }
            check(offered(["Show details"]), "Rejected named, enabled \(role) advertising AXPress")
            check(!offered(["Show details"], enabled: false), "Offered disabled \(role)")
            check(!offered(["Show details"], actions: []), "Inferred a press from \(role) alone")
            check(!offered(["Show details"], actions: ["AXShowMenu"]), "Treated a menu action as a press on \(role)")
            check(!offered(["Show details"], actions: ["AXPress", "AXRaise"]), "Offered a raise-capable \(role)")
            check(!offered([]) && !offered([" \t"]), "Offered an unnamed \(role)")
            for veto in ["New Window", "Show in Finder", "Password", "CAPTCHA"] {
                check(!offered(["Show details", veto]), "Ignored unsafe secondary label on \(role)")
            }
        }
        for role in ["AXStaticText", "AXGroup", "AXWindow", "AXRow", "AXUnknown", "AXLink", "AXWebArea",
                     "AXMenu", "AXMenuItem", "AXMenuButton", "AXMenuBarItem", "AXPopUpButton"] {
            check(!WindowSafety.canPress(role: role, subrole: "", names: ["Options"], enabled: true, actions: ["AXPress"]),
                  "AXPress alone authorized \(role)")
            check(!WindowSafety.canReplace(role: role, subrole: "", description: "Options", enabled: true, writable: true),
                  "Writable AXValue alone authorized \(role)")
        }

        for (role, label) in [("AXTextField", "Subject"), ("AXTextArea", "Document"), ("AXTextField", "Search")] {
            let subrole = label == "Search" ? "AXSearchField" : ""
            check(WindowSafety.canReplace(role: role, subrole: subrole, description: label, enabled: true, writable: true), "Rejected \(label)")
            check(!WindowSafety.canReplace(role: role, subrole: subrole, description: label, enabled: false, writable: true), "Allowed disabled \(label)")
            check(!WindowSafety.canReplace(role: role, subrole: subrole, description: label, enabled: true, writable: false), "Allowed read-only \(label)")
        }
        for subrole in ["AXSecureTextField", "AXUnknown"] {
            check(!WindowSafety.canReplace(role: "AXTextField", subrole: subrole, description: "Subject", enabled: true, writable: true), "Unsafe \(subrole)")
        }
        for (role, label) in [("AXTextField", " "), ("AXTextArea", "Password"), ("AXSecureTextField", "Subject"), ("AXUnknown", "Subject"),
                              ("AXTextField", "PIN"), ("AXTextField", "CVV"), ("AXTextArea", "Passphrase"), ("AXTextField", "accessToken")] {
            check(!WindowSafety.canReplace(role: role, subrole: "", description: label, enabled: true, writable: true), "Unsafe \(role): \(label)")
        }

        func replace(_ before: String, _ after: String?, role: String = "AXTextArea", label: String = "Document",
                     confirmed: Bool = false, observed: String? = nil, expected: Refusal? = nil, writes: Int = 1) throws {
            var sent: [String] = []
            do {
                try WindowSafety.replaceText(role: role, label: label, observed: observed ?? before, value: "new", confirmed: confirmed,
                    read: { sent.isEmpty ? before : after }, write: { sent.append($0) })
                check(expected == nil, "Reported success despite \(String(describing: expected))")
            } catch let error as Refusal {
                check(error == expected, "Unexpected replacement error: \(error)")
            }
            check(sent == Array(repeating: "new", count: writes), "Wrong write or retry: \(sent)")
        }
        try replace("", "new")
        try replace("old", "new", expected: .confirmationRequired, writes: 0)
        try replace("old", "new", role: "AXTextField", label: "Subject", expected: .confirmationRequired, writes: 0)
        try replace("old", "new", confirmed: true)
        try replace("changed", "new", confirmed: true, observed: "old", expected: .staleRevision, writes: 0)
        for label in [" Search ", "Filter", "Find"] { try replace("old", "new", role: "AXTextField", label: label) }
        try replace("", "", expected: .foregroundRequired)
        try replace("", "ne", expected: .uncertain)
        try replace("", nil, expected: .uncertain)

        let target = InteractionTarget(pid: 42, started: "100:21", bundleID: "local.synthetic.Editor", windowID: 7)
        let other = InteractionTarget(pid: 42, started: "100:21", bundleID: target.bundleID, windowID: 8)
        try WindowSafety.requireBackground(target, frontPID: 43)
        do { try WindowSafety.requireBackground(target, frontPID: nil); check(false, "Unknown foreground") } catch Refusal.unverified {}
        do { try WindowSafety.requireBackground(target, frontPID: 42); check(false, "Allowed foreground input") } catch Refusal.userTakeover {}
        check(PauseReason(.userTakeover)?.rawValue == "user_takeover", "Missing takeover pause")
        let work = DesktopScene.Window(id: 1, pid: 43, frame: CGRect(x: 0, y: 0, width: 600, height: 400))
        let covered = DesktopScene.Window(id: 7, pid: 42, frame: work.frame)
        let dialog = DesktopScene.Window(id: 8, pid: 42, frame: work.frame)
        let separate = DesktopScene.Window(id: 8, pid: 42, frame: work.frame.offsetBy(dx: 700, dy: 0))
        func scene(_ windows: [DesktopScene.Window], front: Int32 = 43, epoch: UInt64 = 1) -> DesktopScene {
            DesktopScene(target: target, front: front, epoch: epoch, windows: windows)
        }
        let initial = scene([work, covered])
        check(!initial.interrupted(since: initial), "Covered work was interrupted")
        check(scene([covered, work]).interrupted(since: initial), "Missed same-PID raise")
        let older = DesktopScene.Window(id: 2, pid: work.pid, frame: work.frame)
        check(scene([covered, work, older]).interrupted(since: scene([work, covered, older])),
              "Missed raise over current window when already above an older one")
        check(scene([dialog, work, covered]).interrupted(since: initial), "Missed delayed panel")
        check(scene([work, covered], epoch: 3).interrupted(since: initial), "Missed transient Space change")
        check(scene([work], front: 44).interrupted(since: initial), "Missed keyboard focus change")
        check(!scene([separate, work, covered]).interrupted(since: initial), "Disjoint windows do not cover the user")
        check(scene([work, covered]).interrupted(since: scene([work])), "Off-Space target surfaced")
        check(!scene([work]).interrupted(since: scene([work])), "Off-Space background work failed")
        let track = CGRect(x: -250, y: 200, width: 100, height: 20)
        for percent in [0, 50, 100] {
            let point = try WindowSafety.destination(in: track, positionPercent: percent)!
            check(track.contains(point) && point.y == track.midY, "Left approved slider")
        }
        for percent in [-1, 101] {
            do { _ = try WindowSafety.destination(in: track, positionPercent: percent); check(false, "Accepted invalid drag") }
            catch Refusal.invalidRequest {}
        }
        let fence = InteractionFence()
        let lease = try fence.begin(target)
        try fence.activate(lease, target: target, visible: true)
        try fence.observed(lease, target: target, revision: "first")
        for changed in [InteractionTarget(pid: 41, started: target.started, bundleID: target.bundleID, windowID: target.windowID),
                        InteractionTarget(pid: target.pid, started: "100:22", bundleID: target.bundleID, windowID: target.windowID),
                        InteractionTarget(pid: target.pid, started: target.started, bundleID: "local.synthetic.Other", windowID: target.windowID)] {
            do { try fence.observed(lease, target: changed, revision: "other"); check(false, "Accepted mismatched observation identity") }
            catch Refusal.targetChanged {}
            do { try fence.dispatch(lease, target: changed, revision: "first"); check(false, "Dispatched against replaced identity") }
            catch Refusal.targetChanged {}
            try fence.check(lease, target: target, revision: "first")
        }
        do { try fence.dispatch(lease, target: other, revision: "first"); check(false, "Changed windows") } catch Refusal.targetChanged {}
        try fence.pause(lease, target: target, reason: .foregroundRequired)
        do { try fence.check(lease, target: target); check(false, "Allowed paused read") } catch Refusal.paused {}
        try fence.resume(lease, target: target)
        do { try fence.dispatch(lease, target: target, revision: "first"); check(false, "Reused revision") } catch Refusal.staleRevision {}
        try fence.observed(lease, target: target, revision: "next")
        try fence.dispatch(lease, target: target, revision: "next")
        do { try fence.dispatch(lease, target: target, revision: "next"); check(false, "Replayed consumed revision") }
        catch Refusal.staleRevision {}
        let preview = try await fence.capture(lease, target: target) { verify in try verify() }
        let cursor = CGPoint(x: 0.4, y: 0.75)
        try fence.positionCursor(lease, target: target, at: cursor)
        do { try preview.verify(); check(false, "Delivered preview across input") } catch Refusal.staleRevision {}
        let location = try fence.cursor(lease, target: target)
        check(location == cursor, "Missing window-local cursor")
        try fence.pause(lease, target: target, reason: .userTakeover)
        try fence.resume(lease, target: target)
        let cleared = try fence.cursor(lease, target: target)
        check(cleared == nil, "Kept stale pointer after takeover")
        fence.stop(lease)
        do { try fence.check(lease, target: target); check(false, "Ignored Stop") } catch Refusal.stopped {}

        check(try WindowSafety.sliderValue(min: 0, max: 100, percent: 0) == 0.0, "Wrong 0% slider value")
        check(try WindowSafety.sliderValue(min: 0, max: 100, percent: 50) == 50.0, "Wrong 50% slider value")
        check(try WindowSafety.sliderValue(min: 0, max: 100, percent: 100) == 100.0, "Wrong 100% slider value")
        check(try WindowSafety.sliderValue(min: -50, max: 50, percent: 25) == -25.0, "Wrong signed slider value")
        check(try WindowSafety.sliderValue(min: 0, max: 1, percent: 33) == 0.33, "Wrong unit slider value")
        for (low, high) in [(10.0, 10.0), (20.0, 10.0), (.nan, 10.0), (0.0, .nan), (-.infinity, 10.0), (0.0, .infinity),
                            (-Double.greatestFiniteMagnitude, Double.greatestFiniteMagnitude)] {
            check(try WindowSafety.sliderValue(min: low, max: high, percent: 50) == nil, "Accepted invalid slider range (\(low), \(high))")
        }
        for percent in [-1, 101] {
            do { _ = try WindowSafety.sliderValue(min: 0, max: 100, percent: percent); check(false, "Accepted invalid slider percent \(percent)") }
            catch Refusal.invalidRequest {}
        }

        func testSlider(min: Double = 0, max: Double = 100, percent: Int = 75, observed: Double? = 20,
                        before: Double? = 20, after: Double?, expected: Refusal? = nil, writes: Int = 1) throws {
            var sent: [Double] = []
            var reads = 0
            do {
                try WindowHost.setSliderValue(min: min, max: max, percent: percent, observed: observed, read: {
                    reads += 1
                    return sent.isEmpty ? before : after
                }, write: { value in
                    sent.append(value)
                })
                check(expected == nil, "Reported slider success despite \(String(describing: expected))")
            } catch let error as Refusal {
                check(error == expected, "Unexpected slider error: \(error) (expected \(String(describing: expected)))")
            }
            check(sent.count == writes, "Wrong slider write count: \(sent.count) (expected \(writes))")
            if writes == 1, let targetValue = try WindowSafety.sliderValue(min: min, max: max, percent: percent) {
                check(abs(sent[0] - targetValue) <= 1e-12, "Wrong slider target written: \(sent[0]) vs \(targetValue)")
            }
        }
        try testSlider(after: 75.0)
        try testSlider(min: 0, max: 1, percent: 33, observed: 0.1, before: 0.1, after: Double(Float(0.33)))
        try testSlider(percent: 50, observed: 50, before: 50, after: 50)
        try testSlider(after: 20.0, expected: .foregroundRequired)
        try testSlider(after: 45.0, expected: .uncertain)
        try testSlider(after: nil, expected: .uncertain)
        try testSlider(after: .nan, expected: .uncertain)
        try testSlider(observed: 10, before: 20, after: 75, expected: .staleRevision, writes: 0)
        try testSlider(observed: 20, before: nil, after: 75, expected: .staleRevision, writes: 0)

        var jobs = 4.0
        var written: [Double] = []
        do {
            try WindowHost.setSliderValue(to: try WindowSafety.sliderTarget("6", min: 1, max: 16), min: 1, max: 16, observed: 4,
                read: { jobs }, write: { value in written.append(value); jobs = value.rounded() })
        } catch { check(false, "Refused an exact in-range slider value: \(error)") }
        check(jobs == 6 && written == [6], "Stepped 1–16 slider did not land exactly on 6: wrote \(written), reads \(jobs)")
        for exact in ["1", "16", "7.5"] {
            check((try? WindowSafety.sliderTarget(exact, min: 1, max: 16)) == Double(exact), "Did not keep exact slider value \(exact)")
        }
        for invalid in ["0", "17", "abc", "nan", "inf", "", " 6"] {
            do { _ = try WindowSafety.sliderTarget(invalid, min: 1, max: 16); check(false, "Accepted slider value \(invalid)") }
            catch Refusal.invalidRequest {}
        }

        check(WindowSafety.isWindowManagementControl(role: "AXButton", subrole: "", names: ["Refresh"], actions: ["AXPress", "AXRaise"]),
              "Allowed AXRaise control")
        check(WindowSafety.isWindowManagementControl(role: "AXSlider", subrole: "", names: ["Volume"], actions: ["AXRaise"]),
              "Allowed AXRaise slider")
        check(WindowSafety.isWindowManagementControl(role: "AXButton", subrole: "AXCloseButton", names: ["Close"], actions: ["AXPress"]),
              "Allowed window close button")
        check(WindowSafety.isWindowManagementControl(role: "AXButton", subrole: "", names: ["Bring All to Front"], actions: ["AXPress"]),
              "Allowed window-management label")
        check(!WindowSafety.isWindowManagementControl(role: "AXSlider", subrole: "", names: ["Volume"], actions: ["AXIncrement"]),
              "Rejected ordinary slider")
        check(!WindowSafety.isWindowManagementControl(role: "AXTextField", subrole: "", names: ["Focus"], actions: []),
              "Rejected ordinary text field")

        var dispatchTrace: [String] = []
        try WindowHost.dispatchAX(target, verifyTarget: { dispatchTrace.append("verifyTarget") }, controlSafe: {
            dispatchTrace.append("controlSafe"); return true
        }, frontPID: { 43 }, admit: { dispatchTrace.append("admit") }, verify: { dispatchTrace.append("verify") }, action: {
            dispatchTrace.append("action"); return .success
        })
        check(dispatchTrace == ["verifyTarget", "controlSafe", "verify", "admit", "action", "verify"],
              "Wrong dispatchAX order: \(dispatchTrace)")

        var unsafeAdmitted = false
        do {
            try WindowHost.dispatchAX(target, verifyTarget: {}, controlSafe: { false }, frontPID: { 43 },
                                      admit: { unsafeAdmitted = true }, verify: {}, action: { .success })
            check(false, "Dispatched unsafe control")
        } catch Refusal.unsupported {}
        check(!unsafeAdmitted, "Admitted unsafe control")

        var preVerifyAdmitted = false
        do {
            try WindowHost.dispatchAX(target, verifyTarget: {}, controlSafe: { true }, frontPID: { 43 },
                                      admit: { preVerifyAdmitted = true }, verify: { throw Refusal.foregroundRequired }, action: { .success })
            check(false, "Admitted despite failed pre-verify")
        } catch Refusal.foregroundRequired {}
        check(!preVerifyAdmitted, "Admitted after pre-verify failure")

        var postVerifyCalls = 0
        do {
            try WindowHost.dispatchAX(target, verifyTarget: {}, controlSafe: { true }, frontPID: { 43 }, admit: {}, verify: {
                postVerifyCalls += 1
                if postVerifyCalls == 2 { throw Refusal.userTakeover }
            }, action: { .success })
            check(false, "Accepted failed post-verify")
        } catch Refusal.uncertain {}
        check(postVerifyCalls == 2, "Expected verify before and after action")

        do {
            try WindowHost.dispatchAX(target, verifyTarget: {}, controlSafe: { true }, frontPID: { 43 }, admit: {}, verify: {},
                                      action: { .attributeUnsupported })
            check(false, "Accepted unsupported attribute")
        } catch Refusal.foregroundRequired {}

        if failures > 0 { exit(1) }
    }
}
