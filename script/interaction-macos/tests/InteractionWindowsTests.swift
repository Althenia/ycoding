import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

private final class FixtureDialog: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

private final class FixtureWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    func showRows(_ rows: [NSView]) {
        contentView?.subviews = rows
        setAccessibilityChildren(rows)
        displayIfNeeded()
    }
}

private final class Interruption: NSObject {
    private(set) var seen = false
    @objc func record(_ notification: Notification) { seen = true }
}

@main
struct InteractionWindowsTests {
    @MainActor
    static func main() throws {
        guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else {
            LocalMacTest.requireConsole()
            return try run()
        }
        try run()
    }

    @MainActor
    private static func run() throws {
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

        let target = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.BuildSettings", windowID: 7)
        for hidden in [true, false] {
            let options: CGWindowListOption = hidden ? [.optionAll, .excludeDesktopElements] : .optionIncludingWindow
            let relative = hidden ? kCGNullWindowID : target.windowID
            var exact = window(target.windowID, visible: !hidden)
            exact[kCGWindowOwnerPID as String] = NSNumber(value: target.pid)
            exact[kCGWindowName as String] = "Build settings"
            var sibling = window(8, visible: true)
            sibling[kCGWindowOwnerPID as String] = NSNumber(value: target.pid)
            var foreign = exact
            foreign[kCGWindowOwnerPID as String] = NSNumber(value: target.pid + 1)
            var elevated = exact
            elevated[kCGWindowLayer as String] = 1

            func lookup(_ name: String, _ rows: [[String: Any]]?, accepted: Bool = false) {
                let scenario = "\(hidden ? "hidden" : "visible") window: \(name)"
                var calls = 0
                do {
                    let result = try InteractionWindows.info(target, hidden: hidden, copy: { query, id in
                        calls += 1
                        check(query == options && id == relative, "\(scenario): unexpected CG query \(query.rawValue) relative to \(id)")
                        return rows.map { $0 as CFArray }
                    })
                    check(accepted && (result as NSDictionary).isEqual(to: exact), "\(scenario): returned the wrong window or accepted invalid rows")
                } catch {
                    check(!accepted && (error as? Refusal) == .targetChanged, "\(scenario): unexpected refusal \(error)")
                }
                check(calls == 1, "\(scenario): expected exactly one CG query, got \(calls)")
            }
            lookup("exact target", hidden ? [sibling, exact, other] : [exact], accepted: true)
            lookup("CG failure", nil)
            lookup("empty result", [])
            lookup("only sibling", [sibling])
            lookup("wrong owner", [foreign])
            lookup("duplicate window ID", [exact, exact])
            lookup("duplicate ID with conflicting owner", [exact, foreign])
            if !hidden { lookup("extra sibling in exact-window query", [exact, sibling]) }
            lookup("elevated layer", [elevated])
            for key in [kCGWindowNumber, kCGWindowOwnerPID, kCGWindowLayer] {
                var incomplete = exact
                incomplete.removeValue(forKey: key as String)
                lookup("missing \(key)", [incomplete])
            }
        }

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
        try resolve([8], offscreen: true, matches: [7], refreshed: [7], modal: 8, expected: .dialog)
        try resolve([8], offscreen: true, refreshed: [7], expected: .foregroundRequired, probes: 1)
        try resolve([8], offscreen: true, matches: [7], refreshed: [7, 17], expected: .unverified, probes: 1)
        let local = WindowRead(revision: String(repeating: "a", count: 64), controls: [
            WindowControl(id: "0.1", role: "AXTextField", label: "Subject", actions: ["replaceText"], value: "Draft"),
            WindowControl(id: "0.2", role: "AXTextArea", label: "Notes", actions: ["replaceText"], value: "Revised"),
            WindowControl(id: "0.3", role: "AXSlider", label: "Parallel jobs", actions: ["drag", "replaceText"], value: "4"),
        ])
        let visibleRows = try serialized(local, check)
        check(visibleRows.last?.value == "4", "The numeric slider value disappeared from the observation")
        if CommandLine.arguments.dropFirst().elementsEqual(["--covered-ax"]) {
            do { try coveredAX(check) }
            catch { check(false, "FAIL: unexpected covered AX result: \(error)") }
        } else if CommandLine.arguments.count != 1 && !LocalMacTest.requested {
            check(false, "Usage: InteractionWindowsTests [--local-mac | --covered-ax]")
        }
        if failures > 0 { exit(1) }
    }

    private static func serialized(_ observation: WindowRead, _ check: (Bool, String) -> Void) throws -> [WindowControl] {
        let wire = try JSONEncoder().encode(observation)
        let text = String(decoding: wire, as: UTF8.self)
        check(!text.contains("Draft") && !text.contains("Revised"), "The helper serialized private editable text")
        let restored = try JSONDecoder().decode(WindowRead.self, from: wire)
        check(restored.revision == observation.revision && restored.controls.count == observation.controls.count,
              "The helper dropped controls or changed the revision to protect field contents")
        for (before, after) in zip(observation.controls, restored.controls) {
            check(before.id == after.id && before.role == after.role && before.label == after.label && before.actions == after.actions,
                  "Encoding a control changed its identity or actions")
            if before.role == "AXTextField" || before.role == "AXTextArea" {
                check(after.value == nil, "A field value was present after serialization")
            }
        }
        return restored.controls
    }

    @MainActor
    private static func query<T: Sendable>(_ operation: @escaping @Sendable () throws -> T) throws -> T {
        var reply: Result<T, Error>?
        Task { @MainActor in
            reply = await Task.detached { Result { try operation() } }.value
        }
        let limit = ContinuousClock.now.advanced(by: .seconds(8))
        while reply == nil && ContinuousClock.now < limit {
            autoreleasepool {
                if let event = NSApp.nextEvent(matching: .any, until: Date(timeIntervalSinceNow: 0.01), inMode: .default, dequeue: true) {
                    NSApp.sendEvent(event)
                }
            }
        }
        guard let reply else { print("FAIL: own-window AX query timed out"); exit(1) }
        return try reply.get()
    }

    @MainActor
    private static func coveredAX(_ check: (Bool, String) -> Void) throws {
        func unavailable(_ reason: String) -> Never { print("UNAVAILABLE: \(reason)"); exit(2) }
        guard AXIsProcessTrusted(), WindowHost.awake() else { unavailable("existing Accessibility trust and an unlocked console required") }
        guard let bundle = Bundle.main.bundleIdentifier, bundle.hasPrefix("local.synthetic."),
              Bundle.main.object(forInfoDictionaryKey: "LSUIElement") as? Bool == true else { unavailable("use a synthetic agent bundle") }
        let app = NSApplication.shared
        app.finishLaunching()
        let pid = getpid()
        var process = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard NSRunningApplication.current.bundleIdentifier == bundle,
              proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &process, size) == size, process.pbi_start_tvsec > 0,
              let front = NSWorkspace.shared.frontmostApplication?.processIdentifier, front != pid,
              let screen = NSScreen.screens.first else { unavailable("synthetic app identity or background console missing") }
        let pointer = NSEvent.mouseLocation
        let interruption = Interruption()
        let workspace = NSWorkspace.shared.notificationCenter
        for name in [NSWorkspace.didActivateApplicationNotification, NSWorkspace.activeSpaceDidChangeNotification] {
            workspace.addObserver(interruption, selector: #selector(Interruption.record(_:)), name: name, object: nil)
        }
        for name in [NSApplication.didBecomeActiveNotification, NSWindow.didBecomeKeyNotification, NSWindow.didBecomeMainNotification] {
            NotificationCenter.default.addObserver(interruption, selector: #selector(Interruption.record(_:)), name: name, object: nil)
        }
        defer { workspace.removeObserver(interruption); NotificationCenter.default.removeObserver(interruption) }

        let frame = NSRect(x: screen.visibleFrame.minX + 20, y: screen.visibleFrame.minY + 20, width: 440, height: 320)
        func configure(_ window: NSWindow, _ title: String) {
            window.title = title
            window.isReleasedWhenClosed = false
            window.hidesOnDeactivate = false
            window.ignoresMouseEvents = true
            window.animationBehavior = .none
            window.level = .normal
            window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .canJoinAllApplications, .ignoresCycle]
        }
        func reportWindow(_ title: String) -> FixtureWindow {
            let window = FixtureWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
            configure(window, title)
            window.setAccessibilitySubrole(NSAccessibility.Subrole(rawValue: "AXStandardWindow"))
            return window
        }
        func button(_ label: String, _ y: CGFloat) -> NSButton {
            let button = NSButton(title: label, target: nil, action: nil)
            button.frame = NSRect(x: 10, y: y, width: 180, height: 28)
            return button
        }
        let cover = reportWindow("Sibling only")
        let window = reportWindow("Build report")
        defer { window.close(); cover.close() }
        cover.showRows([button("Sibling command", 10)])
        cover.orderBack(nil)
        window.orderBack(nil)
        func covered() -> Bool {
            guard let ids = NSWindow.windowNumbers(options: [])?.map(\.intValue),
                  let above = ids.firstIndex(of: cover.windowNumber), let below = ids.firstIndex(of: window.windowNumber) else { return false }
            return above < below && cover.frame.contains(window.frame)
        }
        guard window.windowNumber > 0, covered() else { unavailable("synthetic window is not covered") }
        let target = InteractionTarget(pid: pid, started: "\(process.pbi_start_tvsec):\(process.pbi_start_tvusec)",
                                       bundleID: bundle, windowID: CGWindowID(window.windowNumber))
        func intact() -> Bool {
            !interruption.seen && !app.isActive && app.keyWindow == nil && covered() && NSEvent.mouseLocation == pointer
                && NSWorkspace.shared.frontmostApplication?.processIdentifier == front
        }
        func read(_ stage: String) throws -> WindowRead {
            let result = try query { try WindowHost.observe(target) }
            let rows = result.controls
            check(intact(), "\(stage): changed focus, active Space, window order or pointer")
            check(!rows.isEmpty && rows.count <= 200 && Set(rows.map(\.id)).count == rows.count, "\(stage): empty, oversized or duplicate rows")
            check(result.revision.utf8.count == 64 && result.revision.allSatisfy(\.isHexDigit), "\(stage): invalid revision")
            check(rows.allSatisfy { row in
                let path = row.id.split(separator: ".", omittingEmptySubsequences: false)
                return path.first == "0" && path.count <= 17 && path.allSatisfy { !$0.isEmpty && $0.utf8.allSatisfy { (48...57).contains($0) } }
            }, "\(stage): invalid native path")
            check(rows.flatMap { [$0.role, $0.label, $0.value ?? ""] }.allSatisfy { text in
                text.unicodeScalars.count <= 256 && !text.contains("Sibling") && !text.contains("Hidden command")
                    && !text.contains("Bring All to Front") && !text.contains("\u{200b}") && !text.contains("\u{202e}")
                    && text.rangeOfCharacter(from: .controlCharacters) == nil
            }, "\(stage): unsafe, hidden, sibling or unbounded content")
            check(rows.drop(while: { !$0.actions.isEmpty }).allSatisfy { $0.actions.isEmpty }, "\(stage): inert row before an action")
            return result
        }
        func refused(_ expected: Refusal, _ operation: () throws -> Void) throws {
            do { try operation(); check(false, "Expected \(expected), operation succeeded") }
            catch let actual as Refusal { check(actual == expected, "Expected \(expected), got \(actual)") }
            check(intact(), "\(expected): disturbed the desktop")
        }
        func checkSubrole(_ target: InteractionTarget, _ expected: String) throws {
            let actual: String? = try query {
                let windows = attribute(AXUIElementCreateApplication(target.pid), kAXWindowsAttribute) as? [AXUIElement]
                guard let root = windows?.first(where: { windowID($0) == target.windowID }) else { return nil }
                return attribute(root, kAXSubroleAttribute) as? String
            }
            check(actual == expected, "Expected fixture subrole \(expected), got \(actual ?? "none")")
        }
        try checkSubrole(target, "AXStandardWindow")
        let stale = InteractionTarget(pid: pid, started: "0:0", bundleID: bundle, windowID: target.windowID)
        try refused(.targetChanged) { _ = try query { try WindowHost.observe(stale) } }
        let dialog = FixtureDialog(contentRect: frame, styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
        configure(dialog, "Protected dialog")
        defer { dialog.close() }
        dialog.contentView?.addSubview(button("Refresh", 10))
        dialog.orderBack(nil)
        guard dialog.windowNumber > 0 else { unavailable("synthetic dialog has no window ID") }
        let dialogTarget = InteractionTarget(pid: pid, started: target.started, bundleID: bundle, windowID: CGWindowID(dialog.windowNumber))
        for subrole in ["AXSystemDialog", "AXDialog"] {
            dialog.setAccessibilitySubrole(NSAccessibility.Subrole(rawValue: subrole))
            try checkSubrole(dialogTarget, subrole)
            try refused(.dialog) { _ = try query { try WindowHost.observe(dialogTarget) } }
        }
        dialog.orderOut(nil)
        let summary = NSTextField(labelWithString: "Build complete")
        summary.frame = NSRect(x: 10, y: 280, width: 300, height: 20)
        summary.setAccessibilityLabel("Build complete")
        let group = NSView(frame: NSRect(x: 10, y: 250, width: 300, height: 20))
        group.setAccessibilityElement(true)
        group.setAccessibilityRole(.group)
        group.setAccessibilityLabel("Results")
        let disabled = button("Publish", 210)
        disabled.isEnabled = false
        let inert: [NSView] = [summary, group, disabled]
        window.showRows(inert)
        let report = try read("read-only report")
        check(report.controls.allSatisfy { $0.actions.isEmpty }, "Read-only report offered an action")
        let refresh = button("Refresh", 170)
        let field = NSTextField(string: "Draft")
        field.frame = NSRect(x: 10, y: 130, width: 180, height: 25)
        field.setAccessibilityLabel("Subject")
        let hidden = button("Hidden command", 90)
        hidden.isHidden = true
        hidden.setAccessibilityHidden(true)
        let detail = NSTextField(labelWithString: "Detail\n\u{200b}\u{202e}" + String(repeating: "x", count: 300))
        detail.frame = NSRect(x: 10, y: 50, width: 300, height: 20)
        detail.setAccessibilityLabel(detail.stringValue)
        window.showRows(inert + [refresh, field, hidden, detail, button("Bring All to Front", 10)])
        let mixed = try read("mixed report")
        for observation in [report, mixed] {
            for (role, label) in [("AXStaticText", "Build complete"), ("AXGroup", "Results"), ("AXButton", "Publish")] {
                check(observation.controls.contains { $0.role == role && $0.label == label && $0.actions.isEmpty },
                      "Missing inert \(role) \(label)")
            }
        }
        check(mixed.controls.contains { $0.role == "AXStaticText" && $0.label.hasPrefix("Detail") && $0.actions.isEmpty },
              "Lost the readable prefix of a long static label")
        check(mixed.controls.contains { $0.role == "AXTextField" && $0.value == "Draft" && $0.actions.contains("replaceText") },
              "Missing editable native field")
        let action = mixed.controls.first { $0.role == "AXButton" && $0.label == "Refresh" && $0.actions.contains("press") }
        check(action != nil, "Missing native Refresh press")
        if let action {
            let label = try query { try WindowHost.confirm(target, revision: mixed.revision, controlID: action.id, action: "press") }
            check(label == "Refresh" && intact(), "Failed to confirm the exact action without disturbing the desktop")
        }
        if let row = mixed.controls.first(where: { $0.label == "Publish" }) {
            try refused(.unverified) {
                _ = try query { try WindowHost.confirm(target, revision: mixed.revision, controlID: row.id, action: "press") }
            }
        }
        field.stringValue = "Revised"
        let changed = try read("updated report")
        check(changed.revision != mixed.revision && changed.controls.contains { $0.role == "AXTextField" && $0.value == "Revised" },
              "Field change did not invalidate and refresh the observation")
        for observation in [mixed, changed] {
            let wire = try serialized(observation, check)
            check(wire.contains { $0.role == "AXTextField" && $0.label == "Subject" && $0.actions.contains("replaceText") },
                  "The serialized observation lost the editable field label or action")
        }
        if let action {
            try refused(.staleRevision) {
                _ = try query { try WindowHost.confirm(target, revision: mixed.revision, controlID: action.id, action: "press") }
            }
        }

        let labels: [NSView] = (0..<201).map { index in
            let row = NSTextField(labelWithString: "R\(index)")
            row.setAccessibilityLabel(row.stringValue)
            row.frame = NSRect(x: CGFloat(index % 11) * 40, y: 32 + CGFloat(index / 11) * 15, width: 40, height: 15)
            return row
        }
        window.showRows(labels + [button("Last command", 2)])
        let crowded = try read("crowded report")
        check(crowded.controls.first?.label == "Last command" && crowded.controls.first?.actions.contains("press") == true
              && crowded.controls.contains { $0.role == "AXStaticText" && $0.actions.isEmpty }, "Late action displaced by 201 static rows")
        window.showRows(labels + [button("CAPTCHA", 2)])
        try refused(.captcha) { _ = try query { try WindowHost.observe(target) } }
        let secure = NSSecureTextField(frame: field.frame)
        secure.setAccessibilityLabel("Subject")
        window.showRows([summary, secure])
        try refused(.sensitive) { _ = try query { try WindowHost.observe(target) } }
        for (role, reason) in [("AXSheet", Refusal.dialog), ("AXWebArea", .unsupported)] {
            let boundary = NSView(frame: group.frame)
            boundary.setAccessibilityElement(true)
            boundary.setAccessibilityRole(NSAccessibility.Role(rawValue: role))
            window.showRows([summary, boundary])
            try refused(reason) { _ = try query { try WindowHost.observe(target) } }
        }
        window.showRows([])
        let empty = try read("empty report")
        check(empty.controls.count == 1 && empty.controls.first?.role == "AXWindow" && empty.controls.first?.label == window.title
              && empty.controls.first?.actions.isEmpty == true, "Expected only the inert verified window title for an empty tree")
    }
}
