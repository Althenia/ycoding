import ApplicationServices
import Foundation

@main
struct BackgroundInputTests {
    static let target = InteractionTarget(pid: 42, started: "100:21", bundleID: "local.synthetic.Editor", windowID: 7)
    static let bounds = CGRect(x: -400, y: 120, width: 300, height: 200)
    static let frame = CGRect(x: -390, y: 135, width: 80, height: 20)
    static let end = CGPoint(x: -315, y: 145)

    final class Fixture {
        let app = AXUIElementCreateApplication(Int32.max)
        let window = AXUIElementCreateApplication(Int32.max - 1)
        let element = AXUIElementCreateApplication(Int32.max - 2)
        var front: pid_t? = 43
        var bound = true
        var role = kAXButtonRole
        var subrole = ""
        var name = "Subject"
        var focused = true
        var siblingWindow = false
        var siblingElement = false
        var detached = false
        var covered = false
        var writable = true
        var text = "a👨‍👩‍👧‍👦e\u{301}z"
        var range = NSRange(location: 1, length: 0)
        var apply = true
        var writes = 0
        var posts: [CGEvent] = []
        var points: [CGPoint] = []
        var failPreparation: CGEventType?
        var prepared: (() -> Void)?
        var sent: (() -> Void)?
        var verifying: (() -> Void)?
        var stopAt: Int?
        var stopReason = Refusal.stopped
        var rejectAdmission = false
        var checks = 0
        var admissions = 0
        var suppressEntered = 0
        var suppressExited = 0
        var suppressDepth = 0
        var postsInsideSuppress: [Bool] = []
        var trace: [String] = []

        func read(_ node: AXUIElement, _ name: String) -> CFTypeRef? {
            if CFEqual(node, app) {
                switch name {
                case kAXFocusedWindowAttribute: return siblingWindow ? app : window
                case kAXFocusedUIElementAttribute: return siblingElement ? app : element
                default: return nil
                }
            }
            guard CFEqual(node, element) else { return nil }
            switch name {
            case kAXWindowAttribute: return detached ? app : window
            case kAXEnabledAttribute: return kCFBooleanTrue
            case kAXRoleAttribute: return role as CFString
            case kAXSubroleAttribute: return subrole as CFString
            case kAXTitleAttribute: return self.name as CFString
            case kAXFocusedAttribute: return focused ? kCFBooleanTrue : kCFBooleanFalse
            case kAXOrientationAttribute: return kAXHorizontalOrientationValue as CFString
            case kAXValueAttribute: return text as CFString
            case kAXSelectedTextRangeAttribute:
                var value = CFRange(location: range.location, length: range.length)
                return AXValueCreate(.cfRange, &value)
            default: return nil
            }
        }

        func prepare(_ event: CGEvent, pid: pid_t, windowID: CGWindowID, local: CGPoint) -> (() -> Void)? {
            trace.append("prepare")
            guard event.type != failPreparation, pid == target.pid, windowID == target.windowID,
                  prepareBackgroundPost(event, pid: pid, windowID: windowID, windowLocation: local) != nil else { return nil }
            prepared?()
            return { [self] in
                trace.append("post")
                postsInsideSuppress.append(suppressDepth == 1)
                posts.append(event)
                points.append(local)
                sent?()
            }
        }

        func run(_ action: String = "click", destination: CGPoint? = nil, key: String? = nil,
                 frame: CGRect = frame) throws -> Refusal? {
            let focus = BackgroundInput.Focus(target: target, app: app, window: window, element: element, bounds: bounds, frame: frame,
                frontPID: { self.front }, bound: { self.bound }, read: read,
                hit: { _ in self.covered ? self.app : self.element }, writable: { self.writable },
                select: { value in
                    self.trace.append("select")
                    self.writes += 1
                    var result = CFRange()
                    guard AXValueGetValue(value, .cfRange, &result) else { return false }
                    if self.apply { self.range = NSRange(location: result.location, length: result.length) }
                    self.sent?()
                    return true
                }, prepare: prepare, suppressCursor: { body in
                    self.suppressEntered += 1
                    self.suppressDepth += 1
                    defer {
                        self.suppressDepth -= 1
                        self.suppressExited += 1
                    }
                    try body()
                })
            do {
                try focus.perform(action, destination: destination, key: key, admit: {
                    self.trace.append("admit")
                    self.admissions += 1
                    if self.rejectAdmission { throw Refusal.staleRevision }
                }, verify: {
                    self.trace.append("verify")
                    self.checks += 1
                    self.verifying?()
                    if self.checks == self.stopAt { throw self.stopReason }
                })
                return nil
            } catch let refusal as Refusal { return refusal }
        }
    }

    static func main() throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print(message) }
        }

        let switched = Fixture()
        switched.prepared = { [unowned switched] in switched.front = 44 }
        check(try switched.run() == .foregroundRequired && switched.admissions == 0 && switched.posts.isEmpty,
              "Accepted a foreground change during input preparation (43 -> 44)")

        let click = Fixture()
        check(try click.run() == nil, "Rejected covered-app button")
        check(click.posts.map(\.type) == [.leftMouseDown, .leftMouseUp] && click.admissions == 1, "Unbalanced click")
        check(click.trace.prefix(6) == ["prepare", "prepare", "verify", "admit", "post", "verify"], "Wrong dispatch order: \(click.trace)")
        check(click.points == Array(repeating: CGPoint(x: 50, y: 25), count: 2), "Wrong window-local center")
        check(click.posts.allSatisfy { $0.location == CGPoint(x: -350, y: 145) }, "Wrong global center")
        check(click.suppressEntered == 1 && click.suppressExited == 1 && click.suppressDepth == 0 && click.postsInsideSuppress == [true, true],
              "Cursor suppression did not wrap click dispatch")

        let secondClick = Fixture()
        check(try secondClick.run() == nil, "Rejected second covered-app button")
        let clickEventNumbers = Set(click.posts.map { $0.getIntegerValueField(.mouseEventNumber) })
        let secondClickEventNumbers = Set(secondClick.posts.map { $0.getIntegerValueField(.mouseEventNumber) })
        check(clickEventNumbers.count == 1 && secondClickEventNumbers.count == 1, "Inconsistent mouseEventNumber within a click")
        if let firstNumber = clickEventNumbers.first, let secondNumber = secondClickEventNumbers.first {
            check(firstNumber > 0 && secondNumber > firstNumber,
                  "Expected strictly increasing mouseEventNumber across clicks (\(firstNumber) -> \(secondNumber))")
        }

        let drag = Fixture()
        drag.role = kAXSliderRole
        check(try drag.run("drag", destination: end) == nil, "Rejected slider drag")
        check(drag.posts.map(\.type) == [.leftMouseDown, .leftMouseDragged, .leftMouseUp] && drag.admissions == 1 && drag.checks >= 3,
              "Missing drag, verification, or release")
        check(drag.points == [CGPoint(x: 50, y: 25), CGPoint(x: 85, y: 25), CGPoint(x: 85, y: 25)] && drag.posts.last?.location == end,
              "Drag left its window-local trajectory")
        check(drag.suppressEntered == 1 && drag.suppressExited == 1 && drag.suppressDepth == 0 && drag.postsInsideSuppress == [true, true, true],
              "Cursor suppression did not wrap drag dispatch")
        let dragEventNumbers = Set(drag.posts.map { $0.getIntegerValueField(.mouseEventNumber) })
        check(dragEventNumbers.count == 1, "Inconsistent mouseEventNumber within drag")
        if let secondNumber = secondClickEventNumbers.first, let dragNumber = dragEventNumbers.first {
            check(dragNumber > secondNumber, "Expected strictly increasing mouseEventNumber for drag (\(secondNumber) -> \(dragNumber))")
        }
        let clickSources = Set(click.posts.map { $0.getIntegerValueField(.eventSourceStateID) })
        let dragSources = Set(drag.posts.map { $0.getIntegerValueField(.eventSourceStateID) })
        let globalSources = [CGEventSourceStateID.hidSystemState, .combinedSessionState].map { Int64($0.rawValue) }
        check(clickSources.count == 1 && dragSources.count == 1 && clickSources.isDisjoint(with: dragSources)
              && clickSources.union(dragSources).isDisjoint(with: globalSources), "Expected one private event source per gesture")
        for event in click.posts + drag.posts {
            check(event.flags.isEmpty, "Inherited modifiers")
            check(event.getIntegerValueField(.eventTargetUnixProcessID) == 42
                  && event.getIntegerValueField(.mouseEventWindowUnderMousePointer) == 7
                  && event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent) == 7, "Unbound event")
        }

        for point in [CGPoint(x: -310, y: 145), CGPoint(x: -330, y: 130), CGPoint(x: CGFloat.nan, y: 145)] {
            let outside = Fixture()
            outside.role = kAXSliderRole
            check(try outside.run("drag", destination: point) == .foregroundRequired && outside.trace.isEmpty, "Unsafe drag destination")
        }
        for frame in [CGRect.zero, CGRect(x: -410, y: 120, width: 40, height: 40), CGRect(x: 0, y: 0, width: CGFloat.infinity, height: 1)] {
            let invalid = Fixture()
            check(try invalid.run(frame: frame) == .foregroundRequired && invalid.trace.isEmpty, "Invalid element bounds")
        }
        for set in [ { (s: Fixture) in s.front = nil }, { $0.front = 42 }, { $0.bound = false }, { $0.detached = true },
                     { $0.covered = true }, { $0.role = kAXCheckBoxRole }, { $0.failPreparation = .leftMouseUp } ] {
            let denied = Fixture()
            set(denied)
            check(try denied.run() == .foregroundRequired && denied.posts.isEmpty && denied.admissions == 0, "Unsafe click")
        }
        let button = Fixture()
        check(try button.run("drag", destination: end) == .foregroundRequired && button.trace.isEmpty, "Dragged a non-slider")
        let denied = Fixture()
        denied.rejectAdmission = true
        check(try denied.run() == .staleRevision && denied.posts.isEmpty && denied.admissions == 1, "Posted after failed admission")
        check(denied.suppressEntered == 0 && denied.suppressExited == 0, "Suppressed cursor on rejected admission")
        for step in 1...3 {
            let stop = Fixture()
            stop.role = kAXSliderRole
            stop.stopAt = step
            let result = try stop.run("drag", destination: end)
            if step == 1 {
                check(result == .stopped && stop.admissions == 0 && stop.posts.isEmpty, "Posted after preflight Stop")
                check(stop.suppressEntered == 0 && stop.suppressExited == 0, "Suppressed cursor on preflight Stop")
            } else {
                let types: [CGEventType] = step == 2 ? [.leftMouseDown, .leftMouseUp] : [.leftMouseDown, .leftMouseDragged, .leftMouseUp]
                check(result == .uncertain && stop.posts.map(\.type) == types && stop.posts.last?.location == stop.posts.dropLast().last?.location,
                      "Unbalanced release after Stop at \(step)")
                check(stop.suppressEntered == 1 && stop.suppressExited == 1 && stop.suppressDepth == 0 && stop.postsInsideSuppress.allSatisfy { $0 },
                      "Cursor suppression failed to unwind after Stop at \(step)")
            }
        }
        let takeover = Fixture()
        takeover.sent = { [unowned takeover] in takeover.front = 42 }
        check(try takeover.run() == .uncertain && takeover.posts.count == 1, "Posted to foreground target during cleanup")
        check(takeover.suppressEntered == 1 && takeover.suppressExited == 1 && takeover.suppressDepth == 0,
              "Cursor suppression failed to unwind on takeover")
        let changed = Fixture()
        changed.sent = { [unowned changed] in changed.detached = true }
        check(try changed.run() == .uncertain && changed.posts.count == 1, "Released on a detached control")
        check(changed.suppressEntered == 1 && changed.suppressExited == 1 && changed.suppressDepth == 0,
              "Cursor suppression failed to unwind on detached control")
        let lost = Fixture()
        lost.sent = { [unowned lost] in lost.bound = false }
        lost.stopAt = 2
        check(try lost.run() == .uncertain && lost.posts.count == 1, "Released on an unverified window after Stop")
        check(lost.suppressEntered == 1 && lost.suppressExited == 1 && lost.suppressDepth == 0,
              "Cursor suppression failed to unwind on unverified window")
        let reused = Fixture()
        reused.stopAt = 2
        reused.stopReason = .targetChanged
        check(try reused.run() == .uncertain && reused.posts.count == 1, "Released after target identity was revoked")
        check(reused.suppressEntered == 1 && reused.suppressExited == 1 && reused.suppressDepth == 0,
              "Cursor suppression failed to unwind after target change")

        for (key, start, length, expected) in [("right", 1, 0, 12), ("left", 14, 0, 12), ("left", 1, 13, 1), ("right", 1, 13, 14)] {
            let text = Fixture()
            text.role = kAXTextAreaRole
            text.range = NSRange(location: start, length: length)
            check(try text.run("key", key: key) == nil && text.range == NSRange(location: expected, length: 0), "Split a grapheme or selection")
            check(text.trace == ["verify", "admit", "select"] && text.writes == 1, "Unexpected key route: \(text.trace)")
            check(text.suppressEntered == 0 && text.suppressExited == 0, "Suppressed cursor on key action")
        }
        for set in [ { (s: Fixture) in s.focused = false }, { $0.siblingElement = true }, { $0.siblingWindow = true }, { $0.detached = true },
                     { $0.writable = false }, { $0.subrole = kAXSecureTextFieldSubrole }, { $0.name = "Password" },
                     { $0.range = NSRange(location: 13, length: 0) }, { $0.range = NSRange(location: 1, length: Int.max) } ] {
            let text = Fixture()
            text.role = kAXTextFieldRole
            set(text)
            check(try text.run("key", key: "right") == .foregroundRequired && text.trace.isEmpty, "Unsafe text navigation")
        }
        for key in ["up", "shift+left", "Return", "x", "ArrowRight"] {
            let text = Fixture()
            text.role = kAXTextFieldRole
            check(try text.run("key", key: key) == .foregroundRequired && text.trace.isEmpty, "Accepted \(key)")
        }
        let moved = Fixture()
        moved.role = kAXTextFieldRole
        moved.verifying = { [unowned moved] in moved.siblingElement = true }
        check(try moved.run("key", key: "right") == .foregroundRequired && moved.admissions == 0 && moved.writes == 0,
              "Selected text after the app's focused element changed")
        for set in [ { (s: Fixture) in s.apply = false }, { $0.sent = { [unowned s = $0] in s.siblingWindow = true } },
                     { $0.sent = { [unowned s = $0] in s.text += "!" } } ] {
            let text = Fixture()
            text.role = kAXTextFieldRole
            set(text)
            check(try text.run("key", key: "right") == .uncertain && text.writes == 1, "Unverified navigation accepted or retried")
        }
        if failures > 0 { exit(1) }
    }
}
