import AppKit
import ApplicationServices

enum BackgroundInput {
    private final class EventSequence: @unchecked Sendable {
        static let shared = EventSequence()
        private let lock = NSLock()
        private var counter: Int64 = 0

        func next() -> Int64 {
            lock.withLock {
                counter = counter == Int64.max ? 1 : counter + 1
                return counter
            }
        }
    }

    private enum CursorSuppression {
        typealias MainConnection = @convention(c) () -> Int32
        typealias SetCursorUpdates = @convention(c) (Int32, Bool) -> Int32

        static let library = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_LAZY)
        static let mainConnection: MainConnection? = library.flatMap { dlsym($0, "CGSMainConnectionID") }.map { unsafeBitCast($0, to: MainConnection.self) }
        static let setCursorUpdates: SetCursorUpdates? = library.flatMap { dlsym($0, "CGSSetCursorUpdatesFromBackground") }.map { unsafeBitCast($0, to: SetCursorUpdates.self) }

        static func suppress(for target: InteractionTarget, _ body: () throws -> Void) throws {
            if NSWorkspace.shared.frontmostApplication?.processIdentifier == target.pid {
                try body()
                return
            }
            let connection = mainConnection?() ?? 0
            let applied = connection != 0 && setCursorUpdates != nil
            if applied { _ = setCursorUpdates?(connection, false) }
            defer {
                if applied { _ = setCursorUpdates?(connection, true) }
            }
            try body()
        }
    }

    static func perform(_ action: String, target: InteractionTarget, window: AXUIElement, element: AXUIElement,
                        bounds: CGRect, frame: CGRect, destination: CGPoint?, key: String?,
                        admit: () throws -> Void, verify: () throws -> Void) throws {
        var pid: pid_t = 0
        guard target.pid > 1, target.windowID != kCGNullWindowID, WindowSafety.allowedApp(target.bundleID),
              AXIsProcessTrusted(), action == "key" || CGPreflightPostEventAccess(),
              let running = NSRunningApplication(processIdentifier: target.pid), running.bundleIdentifier == target.bundleID,
              AXUIElementGetPid(window, &pid) == .success, pid == target.pid,
              AXUIElementGetPid(element, &pid) == .success, pid == target.pid else {
            throw Refusal.foregroundRequired
        }
        let app = AXUIElementCreateApplication(target.pid)
        guard AXUIElementSetMessagingTimeout(app, 0.2) == .success else { throw Refusal.foregroundRequired }
        let focus = Focus(target: target, app: app, window: window, element: element, bounds: bounds, frame: frame,
            frontPID: { NSWorkspace.shared.frontmostApplication?.processIdentifier },
            bound: {
                !running.isTerminated && !running.isActive && !running.isHidden
                    && NSWorkspace.shared.frontmostApplication?.processIdentifier != target.pid
                    && windowID(window) == target.windowID
                    && (try? axFrame(window)) == bounds && (try? axFrame(element)) == frame
            }, read: attribute, hit: { point in
                var found: AXUIElement?
                guard AXUIElementCopyElementAtPosition(app, Float(point.x), Float(point.y), &found) == .success else { return nil }
                return found
            }, writable: {
                var flag = DarwinBoolean(false)
                return AXUIElementIsAttributeSettable(element, kAXSelectedTextRangeAttribute as CFString, &flag) == .success && flag.boolValue
            }, select: { range in
                AXUIElementSetAttributeValue(element, kAXSelectedTextRangeAttribute as CFString, range) == .success
            }, prepare: prepareBackgroundPost, suppressCursor: { body in
                try CursorSuppression.suppress(for: target, body)
            })
        try focus.perform(action, destination: destination, key: key, admit: admit, verify: verify)
    }

    struct Focus {
        let target: InteractionTarget
        let app: AXUIElement
        let window: AXUIElement
        let element: AXUIElement
        let bounds: CGRect
        let frame: CGRect
        let frontPID: () -> pid_t?
        let bound: () -> Bool
        let read: (AXUIElement, String) -> CFTypeRef?
        let hit: (CGPoint) -> AXUIElement?
        let writable: () -> Bool
        let select: (AXValue) -> Bool
        let prepare: (CGEvent, pid_t, CGWindowID, CGPoint) -> (() -> Void)?
        let suppressCursor: (() throws -> Void) throws -> Void

        private func matches(_ node: AXUIElement, _ name: String, _ expected: AXUIElement) -> Bool {
            guard let value = read(node, name), CFGetTypeID(value) == AXUIElementGetTypeID() else { return false }
            return CFEqual(value, expected)
        }

        func perform(_ action: String, destination: CGPoint?, key: String?,
                     admit: () throws -> Void, verify: () throws -> Void) throws {
            guard let front = frontPID(), front > 0, front != target.pid, bound(),
                  [bounds, frame].allSatisfy({ $0.minX.isFinite && $0.minY.isFinite && $0.maxX.isFinite && $0.maxY.isFinite
                      && $0.size.width > 0 && $0.size.height > 0 }), bounds.contains(frame),
                  matches(element, kAXWindowAttribute, window), read(element, kAXEnabledAttribute) as? Bool == true,
                  let role = read(element, kAXRoleAttribute) as? String else { throw Refusal.foregroundRequired }

            func intact() -> Bool {
                bound() && matches(element, kAXWindowAttribute, window) && read(element, kAXRoleAttribute) as? String == role
                    && frontPID() == front
            }
            func check() throws {
                try verify()
                guard intact() else { throw Refusal.foregroundRequired }
            }

            if action == "key" {
                guard destination == nil, let key, key == "left" || key == "right",
                      let before = selection(role), let offset = Self.caret(key, in: before.text, selection: before.range) else {
                    throw Refusal.foregroundRequired
                }
                var range = CFRange(location: offset, length: 0)
                guard let value = AXValueCreate(.cfRange, &range) else { throw Refusal.foregroundRequired }
                try check()
                guard let current = selection(role), current.range == before.range, current.text.utf8.elementsEqual(before.text.utf8),
                      frontPID() == front else { throw Refusal.foregroundRequired }
                try admit()
                guard select(value), intact(), let after = selection(role), after.text.utf8.elementsEqual(before.text.utf8),
                      after.range == NSRange(location: offset, length: 0), intact() else { throw Refusal.uncertain }
                return
            }

            let start = CGPoint(x: frame.midX, y: frame.midY)
            guard key == nil, frame.contains(start) else { throw Refusal.foregroundRequired }
            switch action {
            case "click":
                guard role == kAXButtonRole, destination == nil else { throw Refusal.foregroundRequired }
            case "drag":
                guard role == kAXSliderRole, let destination, frame.contains(destination), destination.y == start.y,
                      read(element, kAXOrientationAttribute) as? String == kAXHorizontalOrientationValue else { throw Refusal.foregroundRequired }
            default: throw Refusal.foregroundRequired
            }
            guard let source = CGEventSource(stateID: .privateState) else { throw Refusal.foregroundRequired }
            let eventNumber = EventSequence.shared.next()
            func pointer(_ type: CGEventType, at point: CGPoint) throws -> () -> Void {
                let local = CGPoint(x: point.x - bounds.minX, y: point.y - bounds.minY)
                guard let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) else {
                    throw Refusal.foregroundRequired
                }
                event.flags = []
                event.setIntegerValueField(.mouseEventNumber, value: eventNumber)
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                event.setIntegerValueField(.mouseEventSubtype, value: 3)
                guard let post = prepare(event, target.pid, target.windowID, local) else { throw Refusal.foregroundRequired }
                return post
            }
            let down = try pointer(.leftMouseDown, at: start)
            var release = try pointer(.leftMouseUp, at: start)
            let drag = try destination.map { (move: try pointer(.leftMouseDragged, at: $0), up: try pointer(.leftMouseUp, at: $0)) }
            try check()
            for point in [start, destination].compactMap({ $0 }) {
                guard let found = hit(point), CFEqual(found, element) else { throw Refusal.foregroundRequired }
            }
            guard frontPID() == front else { throw Refusal.foregroundRequired }
            try admit()
            try suppressCursor {
                down()
                do {
                    if let drag {
                        try check()
                        drag.move()
                        release = drag.up
                    }
                    try check()
                } catch {
                    if error as? Refusal == .stopped, intact() { release() }
                    throw Refusal.uncertain
                }
                release()
            }
            guard intact() else { throw Refusal.uncertain }
        }

        private func selection(_ role: String) -> (text: String, range: NSRange)? {
            let subrole = read(element, kAXSubroleAttribute) as? String ?? ""
            let names = [kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute, kAXIdentifierAttribute, "AXPlaceholderValue"]
                .compactMap { read(element, $0) as? String }.filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
            guard let label = names.first, !names.contains(where: { WindowSafety.sensitive(role: role, description: $0) }),
                  WindowSafety.canReplace(role: role, subrole: subrole, description: label,
                                          enabled: read(element, kAXEnabledAttribute) as? Bool == true, writable: writable()),
                  matches(element, kAXWindowAttribute, window), matches(app, kAXFocusedWindowAttribute, window),
                  matches(app, kAXFocusedUIElementAttribute, element), read(element, kAXFocusedAttribute) as? Bool == true,
                  let text = read(element, kAXValueAttribute) as? String, text.utf8.count <= 16_384,
                  let raw = read(element, kAXSelectedTextRangeAttribute), CFGetTypeID(raw) == AXValueGetTypeID() else { return nil }
            var range = CFRange()
            guard AXValueGetValue(unsafeBitCast(raw, to: AXValue.self), .cfRange, &range) else { return nil }
            return (text, NSRange(location: range.location, length: range.length))
        }

        private static func caret(_ key: String, in text: String, selection: NSRange) -> Int? {
            let count = text.utf16.count
            guard (0...count).contains(selection.location), (0...(count - selection.location)).contains(selection.length),
                  let range = Range(selection, in: text),
                  range.lowerBound == text.endIndex || text.indices.contains(range.lowerBound),
                  range.upperBound == text.endIndex || text.indices.contains(range.upperBound) else { return nil }
            if !range.isEmpty { return key == "left" ? selection.location : selection.upperBound }
            if key == "left" {
                guard range.lowerBound != text.startIndex else { return nil }
                return text.index(before: range.lowerBound).utf16Offset(in: text)
            }
            guard range.upperBound != text.endIndex else { return nil }
            return text.index(after: range.upperBound).utf16Offset(in: text)
        }
    }
}
