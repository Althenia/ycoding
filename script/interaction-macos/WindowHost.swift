import AppKit
import ApplicationServices
import CryptoKit
import ScreenCaptureKit

struct TargetLabel: Codable, Sendable {
    let target: InteractionTarget
    let label: String
}

struct WindowControl: Codable, Sendable, Equatable {
    let id: String
    let role: String
    let label: String
    var actions: [String]
    var value: String?

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(id, forKey: .id)
        try container.encode(role, forKey: .role)
        try container.encode(label, forKey: .label)
        try container.encode(actions, forKey: .actions)
        if role != kAXTextFieldRole && role != kAXTextAreaRole {
            try container.encodeIfPresent(value, forKey: .value)
        }
    }
}

struct WindowRead: Codable, Sendable {
    let revision: String
    let controls: [WindowControl]
    var canRecognize: Bool? = nil
}

struct WindowImage: Codable, Sendable {
    let image: String
    let width: Int
    let height: Int
}

enum WindowHost {
    private static let revisionSalt = UUID().uuidString

    static func awake() -> Bool {
        guard let session = CGSessionCopyCurrentDictionary() as? [String: Any],
              session["kCGSSessionOnConsoleKey"] as? Bool == true else { return false }
        return session["CGSSessionScreenIsLocked"] as? Bool != true
    }

    private static func processIdentity(_ pid: Int32) -> String? {
        guard pid > 1 else { return nil }
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size, info.pbi_start_tvsec > 0 else { return nil }
        return "\(info.pbi_start_tvsec):\(info.pbi_start_tvusec)"
    }

    private static func describe(_ info: [String: Any], matching requested: String?) -> (TargetLabel, CGRect, String)? {
        guard info[kCGWindowLayer as String] as? Int == 0,
              let pid = info[kCGWindowOwnerPID as String] as? Int32,
              let windowID = info[kCGWindowNumber as String] as? UInt32, windowID > 0,
              let application = NSRunningApplication(processIdentifier: pid), !application.isTerminated,
              let bundleID = application.bundleIdentifier, WindowSafety.allowedApp(bundleID),
              requested == nil || requested == bundleID,
              !application.isHidden || requested == bundleID && !application.isActive
                  && NSWorkspace.shared.frontmostApplication.map({ $0.processIdentifier != pid }) == true,
              let started = processIdentity(pid),
              let dictionary = info[kCGWindowBounds as String] as? [String: Any],
              let bounds = CGRect(dictionaryRepresentation: dictionary as CFDictionary),
              bounds.minX.isFinite, bounds.minY.isFinite, bounds.maxX.isFinite, bounds.maxY.isFinite,
              bounds.size.width >= 1, bounds.size.height >= 1 else { return nil }
        let target = InteractionTarget(pid: pid, started: started, bundleID: bundleID, windowID: windowID)
        let label = String(WindowSafety.label(application.localizedName ?? bundleID).unicodeScalars.prefix(100))
        let title = info[kCGWindowName as String] as? String ?? ""
        return (TargetLabel(target: target, label: label), bounds, title)
    }

    static func inventory(bundleID: String? = nil) throws -> [TargetLabel] {
        guard awake() else { throw Refusal.unavailable }
        if let bundleID, !WindowSafety.allowedApp(bundleID) { return [] }
        let applications = bundleID.map { NSRunningApplication.runningApplications(withBundleIdentifier: $0) }
        let owners = applications.map { Set($0.map(\.processIdentifier)) }
        let hidden = Set((applications ?? []).filter { $0.isHidden && !$0.isActive }.map(\.processIdentifier))
        let windows = try InteractionWindows.inventory(owners: owners, hidden: hidden)
        return windows.lazy.compactMap { describe($0, matching: bundleID)?.0 }.prefix(64).map { $0 }
    }

    private static func window(_ target: InteractionTarget) throws -> (TargetLabel, CGRect, String, onScreen: Bool) {
        guard awake() else { throw Refusal.unavailable }
        guard WindowSafety.allowedApp(target.bundleID) else { throw Refusal.sensitive }
        let hidden = NSRunningApplication(processIdentifier: target.pid)?.isHidden == true
        let info = try InteractionWindows.info(target, hidden: hidden)
        guard let details = describe(info, matching: target.bundleID),
              details.0.target == target else { throw Refusal.targetChanged }
        guard !WindowSafety.sensitive(role: "AXWindow", description: details.2) else { throw Refusal.sensitive }
        return (details.0, details.1, details.2, info[kCGWindowIsOnscreen as String] as? Bool == true)
    }

    static func onScreen(_ target: InteractionTarget) throws -> Bool {
        try window(target).onScreen
    }

    static func consentDescription(_ target: InteractionTarget) throws -> (app: String, title: String) {
        let details = try window(target)
        let title = String(WindowSafety.label(details.2).unicodeScalars.prefix(160))
        return (details.0.label, title.isEmpty ? "Window \(target.windowID)" : title)
    }

    static func verifyTarget(_ target: InteractionTarget) throws {
        _ = try window(target)
    }

    static func elevatedWindowVisible(_ id: CGWindowID, owner: pid_t) -> Bool {
        guard id != kCGNullWindowID, awake(),
              let windows = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]],
              windows.count == 1, let window = windows.first,
              window[kCGWindowNumber as String] as? CGWindowID == id,
              window[kCGWindowOwnerPID as String] as? pid_t == owner,
              let layer = window[kCGWindowLayer as String] as? Int, layer > 0 else { return false }
        return window[kCGWindowIsOnscreen as String] as? Bool == true
    }

    private struct Snapshot {
        let result: WindowRead
        let root: AXUIElement
        let actions: [String: (AXUIElement, Node)]
        let frames: [String: CGRect]
        let scrollbars: [(AXUIElement, Node)]
        let bounds: CGRect
        let hiddenApp: Bool
    }

    private struct Node: Encodable, Equatable {
        var control: WindowControl
        let subrole: String
        let names: [String]
        let enabled: Bool
        let frame: CGRect?
        var text: String?
        var selection: [Int]?
        var number: Double?
        var minimum: Double?
        var maximum: Double?
        var scroll = false
    }

    private static func attributes(_ element: AXUIElement, _ keys: [String]) throws -> [String: AnyObject] {
        var raw: CFArray?
        guard AXUIElementCopyMultipleAttributeValues(element, keys as CFArray, [], &raw) == .success,
              let values = raw as? [AnyObject], values.count == keys.count else { throw Refusal.unverified }
        var result = [String: AnyObject]()
        for (key, value) in zip(keys, values) {
            if CFGetTypeID(value) == CFNullGetTypeID() { continue }
            if CFGetTypeID(value) == AXValueGetTypeID() {
                let wrapped = unsafeBitCast(value, to: AXValue.self)
                let kind = AXValueGetType(wrapped)
                if kind.rawValue == kAXValueAXErrorType {
                    var error = AXError.success
                    guard AXValueGetValue(wrapped, kind, &error), error == .attributeUnsupported || error == .noValue else {
                        throw Refusal.unverified
                    }
                    continue
                }
            }
            result[key] = value
        }
        return result
    }

    private static let labels = [kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute, "AXPlaceholderValue", kAXIdentifierAttribute]
    private static let readableRoles: Set<String> = ["AXStaticText", "AXHeading", "AXGroup", "AXTextField", "AXTextArea", "AXSlider"]

    private static func node(_ element: AXUIElement, id: String, target: InteractionTarget, root: AXUIElement,
                             bounds: CGRect, hiddenApp: Bool) throws -> Node? {
        var pid: pid_t = 0
        guard AXUIElementGetPid(element, &pid) == .success, pid == target.pid,
              AXUIElementSetMessagingTimeout(element, 0.2) == .success else { throw Refusal.unverified }
        let identity = try attributes(element, [kAXRoleAttribute, kAXSubroleAttribute, kAXWindowAttribute, kAXHiddenAttribute, kAXModalAttribute])
        guard let role = identity[kAXRoleAttribute] as? String, !role.isEmpty else { throw Refusal.unverified }
        let subrole = identity[kAXSubroleAttribute] as? String ?? ""
        guard identity[kAXModalAttribute] as? Bool != true else { throw Refusal.dialog }
        try WindowSafety.screen(role: role, subrole: subrole, names: [])
        if id != "0" {
            guard role != kAXWindowRole && role != kAXApplicationRole else { throw Refusal.unverified }
            guard let window = identity[kAXWindowAttribute], CFGetTypeID(window) == AXUIElementGetTypeID(), CFEqual(window, root) else {
                throw Refusal.unverified
            }
            if identity[kAXHiddenAttribute] as? Bool == true { return nil }
        } else if role != kAXWindowRole { throw Refusal.unverified }
        let pressable = WindowSafety.pressRoles.contains(role)
        let isStatic = role == kAXStaticTextRole || role == "AXHeading"
        let editable = role == kAXTextFieldRole || role == kAXTextAreaRole
        var keys = labels + [kAXEnabledAttribute, kAXPositionAttribute, kAXSizeAttribute]
        if isStatic { keys.append(kAXValueAttribute) }
        if pressable { keys.append(kAXURLAttribute) }
        let fields = try attributes(element, keys)
        let displayKeys = isStatic ? [kAXValueAttribute] + labels : labels
        let names = displayKeys.compactMap { fields[$0] as? String }.filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        try WindowSafety.screen(role: role, subrole: subrole, names: names)
        let enabled = fields[kAXEnabledAttribute] as? Bool == true
        let slider = role == kAXSliderRole
        let scrollbar = role == kAXScrollBarRole
        let value = editable ? (attribute(element, kAXValueAttribute) as? String) : nil
        let name = displayKeys.lazy.filter { $0 != kAXIdentifierAttribute }.compactMap { fields[$0] as? String }
            .first { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && $0 != value }
        let label = WindowSafety.label(name ?? "")
        let candidate = pressable || editable || slider || scrollbar
        var advertised: [String] = []
        if candidate {
            var available: CFArray?
            let status = AXUIElementCopyActionNames(element, &available)
            guard status == .success || status == .noValue || status == .actionUnsupported else { throw Refusal.unverified }
            advertised = available as? [String] ?? []
        }
        let management = fields[kAXURLAttribute] != nil || id != "0"
            && WindowSafety.isWindowManagementControl(role: role, subrole: subrole, names: names, actions: advertised)
        var frame: CGRect?
        if let position = fields[kAXPositionAttribute], CFGetTypeID(position) == AXValueGetTypeID(),
           let size = fields[kAXSizeAttribute], CFGetTypeID(size) == AXValueGetTypeID() {
            var rect = CGRect.zero
            if AXValueGetValue(unsafeBitCast(position, to: AXValue.self), .cgPoint, &rect.origin),
               AXValueGetValue(unsafeBitCast(size, to: AXValue.self), .cgSize, &rect.size),
               rect.size.width > 0, rect.size.height > 0, bounds.contains(rect) { frame = rect }
        }
        let readable = !management && (pressable || readableRoles.contains(role) || id == "0")
        let control = WindowControl(id: id, role: role, label: readable ? label : "", actions: [])
        var node = Node(control: control, subrole: subrole, names: names, enabled: enabled, frame: frame)
        guard !management, candidate else { return node }
        var writable = DarwinBoolean(false)
        let settable = enabled && !pressable && AXUIElementIsAttributeSettable(element, kAXValueAttribute as CFString, &writable) == .success
            && writable.boolValue
        if pressable {
            if !label.isEmpty, WindowSafety.canPress(role: role, subrole: subrole, names: names, enabled: enabled, actions: advertised) {
                node.control.actions.append("press")
                if role == kAXButtonRole, frame != nil, !hiddenApp { node.control.actions.append("click") }
            }
            if role != kAXButtonRole || ["AXSwitch", "AXToggle"].contains(subrole) {
                let state = try attributes(element, [kAXValueAttribute, kAXExpandedAttribute, kAXSelectedAttribute])
                if let value = (state[kAXExpandedAttribute] ?? state[kAXValueAttribute] ?? state[kAXSelectedAttribute]) as? NSNumber,
                   value.doubleValue.isFinite {
                    node.number = value.doubleValue
                    node.control.value = value.stringValue
                }
            }
        }
        if editable, WindowSafety.canReplace(role: role, subrole: subrole, description: label, enabled: enabled, writable: settable),
           let value, value.utf8.count <= 16_384 {
            node.control.actions.append("replaceText")
            node.text = value
            node.control.value = WindowSafety.label(value)
            if !hiddenApp, frame != nil, attribute(element, kAXFocusedAttribute) as? Bool == true,
               let range = attribute(element, kAXSelectedTextRangeAttribute), CFGetTypeID(range) == AXValueGetTypeID() {
                var selection = CFRange()
                if AXValueGetValue(unsafeBitCast(range, to: AXValue.self), .cfRange, &selection),
                   (0...value.utf16.count).contains(selection.location), (0...(value.utf16.count - selection.location)).contains(selection.length) {
                    node.control.actions.append("key")
                    node.selection = [selection.location, selection.length]
                }
            }
        }
        if slider || scrollbar {
            let state = try attributes(element, [kAXOrientationAttribute, kAXValueAttribute, kAXMinValueAttribute, kAXMaxValueAttribute])
            if let value = state[kAXValueAttribute] as? NSNumber, value.doubleValue.isFinite {
                node.number = value.doubleValue
                if slider {
                    node.control.value = String(format: "%g", value.doubleValue)
                    if enabled, !label.isEmpty, frame != nil, state[kAXOrientationAttribute] as? String == kAXHorizontalOrientationValue {
                        if settable, let low = state[kAXMinValueAttribute] as? NSNumber, let high = state[kAXMaxValueAttribute] as? NSNumber,
                           try WindowSafety.sliderValue(min: low.doubleValue, max: high.doubleValue, percent: 0) != nil {
                            node.minimum = low.doubleValue
                            node.maximum = high.doubleValue
                            node.control.actions += ["drag", "replaceText"]
                        } else if !hiddenApp { node.control.actions.append("drag") }
                    }
                } else if settable, state[kAXOrientationAttribute] as? String == kAXVerticalOrientationValue,
                          (0...1).contains(value.doubleValue) { node.scroll = true }
            }
        }
        return node
    }

    private static func snapshot(_ target: InteractionTarget, observing: Bool = false,
                                 deadline: ContinuousClock.Instant = .now.advanced(by: .seconds(3)), verify: () throws -> Void = {}) throws -> Snapshot {
        let details = try window(target)
        guard AXIsProcessTrusted() else { throw Refusal.permissionMissing }
        let app = AXUIElementCreateApplication(target.pid)
        guard AXUIElementSetMessagingTimeout(app, 0.2) == .success,
              let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] else { throw Refusal.foregroundRequired }
        let root = try InteractionWindows.root(target, windows: windows)
        let hiddenApp = NSRunningApplication(processIdentifier: target.pid)?.isHidden == true
        var nodes = [(root, "0", 0, false)]
        var cursor = 0
        var controls: [WindowControl] = []
        var inert: [WindowControl] = []
        var actions: [String: (AXUIElement, Node)] = [:]
        var frames: [String: CGRect] = [:]
        var scrollbars: [(AXUIElement, Node)] = []
        let fingerprint = JSONEncoder()
        fingerprint.outputFormatting = [.sortedKeys]
        var hash = SHA256()
        hash.update(data: Data(revisionSalt.utf8))
        hash.update(data: try fingerprint.encode(target))
        hash.update(data: try fingerprint.encode(details.1))
        hash.update(data: try fingerprint.encode(details.2))
        hash.update(data: try fingerprint.encode(hiddenApp))
        var title = WindowSafety.label(details.2)
        var canRecognize = true
        func incomplete() throws -> Snapshot {
            guard observing else { throw Refusal.unverified }
            try verify()
            try verifyTarget(target)
            hash.update(data: Data("incomplete".utf8))
            let revision = hash.finalize().map { String(format: "%02x", $0) }.joined()
            let row = WindowControl(id: "0", role: kAXWindowRole, label: "Accessibility inspection reached its limit. Controls unavailable.", actions: [])
            return Snapshot(result: WindowRead(revision: revision, controls: [row]), root: root, actions: [:], frames: [:], scrollbars: [],
                            bounds: details.1, hiddenApp: hiddenApp)
        }
        while cursor < nodes.count {
            try verify()
            guard ContinuousClock.now < deadline else { return try incomplete() }
            let (element, id, depth, inField) = nodes[cursor]
            cursor += 1
            guard let entry = try node(element, id: id, target: target, root: root, bounds: details.1, hiddenApp: hiddenApp) else {
                canRecognize = false
                continue
            }
            hash.update(data: try fingerprint.encode(entry))
            let control = entry.control
            if inField {
                canRecognize = false
            } else if depth == 0 {
                if !control.label.isEmpty { title = control.label }
            } else if !control.actions.isEmpty {
                if controls.count < 200 {
                    controls.append(control)
                    actions[id] = (element, entry)
                }
            } else if !control.label.isEmpty {
                if inert.count < 200 { inert.append(control) }
            } else if !["AXGroup", "AXSplitGroup", "AXScrollArea", "AXLayoutArea"].contains(control.role)
                        && !["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"].contains(entry.subrole) {
                canRecognize = false
            }
            if !inField, let frame = entry.frame, !control.label.isEmpty { frames[id] = frame }
            if !inField, entry.scroll { scrollbars.append((element, entry)) }
            var raw: CFTypeRef?
            let status = AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &raw)
            if status == .success {
                guard let children = raw as? [AXUIElement] else { throw Refusal.unverified }
                guard children.isEmpty || depth < 16, nodes.count + children.count <= 4096 else { return try incomplete() }
                let privateChildren = inField || control.role == kAXTextFieldRole || control.role == kAXTextAreaRole
                nodes.append(contentsOf: children.enumerated().map { ($0.element, "\(id).\($0.offset)", depth + 1, privateChildren) })
            } else {
                guard status == .attributeUnsupported || status == .noValue else { throw Refusal.unverified }
                if depth == 0 { throw Refusal.unsupported }
            }
        }
        try verify()
        let current = try window(target)
        guard current.1 == details.1, current.2 == details.2, windowID(root) == target.windowID,
              NSRunningApplication(processIdentifier: target.pid)?.isHidden == hiddenApp else { throw Refusal.staleRevision }
        guard ContinuousClock.now < deadline else { return try incomplete() }
        controls.append(contentsOf: inert.prefix(200 - controls.count))
        let empty = controls.isEmpty && scrollbars.isEmpty && canRecognize
        if controls.isEmpty {
            let label = title.isEmpty ? "This window exposes no supported Accessibility controls." : title
            controls.append(WindowControl(id: "0", role: kAXWindowRole, label: label, actions: []))
        }
        let revision = hash.finalize().map { String(format: "%02x", $0) }.joined()
        let result = WindowRead(revision: revision, controls: controls, canRecognize: empty ? true : nil)
        var shownFrames: [String: CGRect] = [:]
        for row in controls { shownFrames[row.id] = frames[row.id] }
        return Snapshot(result: result, root: root, actions: actions, frames: shownFrames, scrollbars: scrollbars, bounds: details.1, hiddenApp: hiddenApp)
    }

    static func observe(_ target: InteractionTarget, mode: ControlMode = .background, verify: () throws -> Void = {}) throws -> WindowRead {
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        func check() throws {
            try verify()
            if mode == .background {
                try WindowSafety.requireBackground(target, frontPID: NSWorkspace.shared.frontmostApplication?.processIdentifier)
            }
        }
        try check()
        var result = try snapshot(target, observing: true, deadline: deadline, verify: verify).result
        try check()
        if mode == .background, result.canRecognize == true, ContinuousClock.now.advanced(by: .milliseconds(50)) < deadline {
            Thread.sleep(forTimeInterval: 0.05)
            try check()
            result = try snapshot(target, observing: true, deadline: deadline, verify: verify).result
            try check()
        }
        return result
    }

    static func confirm(_ target: InteractionTarget, revision: String, controlID: String, action: String,
                        mode: ControlMode = .background) throws -> String {
        let state = try snapshot(target)
        guard state.result.revision == revision else { throw Refusal.staleRevision }
        guard let control = state.result.controls.first(where: { $0.id == controlID }),
              control.actions.contains(action) else { throw Refusal.unverified }
        if mode == .background {
            try WindowSafety.requireBackground(target, frontPID: NSWorkspace.shared.frontmostApplication?.processIdentifier)
        }
        return control.label
    }

    static func controlFrame(_ target: InteractionTarget, revision: String, controlID: String) throws -> CGRect {
        let state = try snapshot(target)
        guard state.result.revision == revision else { throw Refusal.staleRevision }
        guard let frame = state.frames[controlID] else { throw Refusal.unverified }
        return frame.offsetBy(dx: -state.bounds.minX, dy: -state.bounds.minY)
    }

    static func placement(_ target: InteractionTarget) -> WindowPlacement? {
        guard let bounds = try? window(target).1 else { return nil }
        var display: CGDirectDisplayID = 0
        var count: UInt32 = 0
        guard CGGetDisplaysWithRect(bounds, 1, &display, &count) == .success, count == 1 else { return nil }
        let scale = NSScreen.screens.first {
            ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value == display
        }?.backingScaleFactor
        guard let scale else { return nil }
        let spaces = SpaceMap()
        let placed = spaces.spacesForWindows?(spaces.connection, 7, [target.windowID] as CFArray)?.takeRetainedValue() as? [UInt64]
        return WindowPlacement(windowID: target.windowID, bounds: bounds, displayID: display, scale: scale, space: placed?.sorted().first)
    }

    static func setSliderValue(min: Double, max: Double, percent: Int, observed: Double? = nil,
                               read: () -> Double?, write: (Double) throws -> Void) throws {
        guard let target = try WindowSafety.sliderValue(min: min, max: max, percent: percent) else {
            throw Refusal.foregroundRequired
        }
        try setSliderValue(to: target, min: min, max: max, observed: observed, read: read, write: write)
    }

    static func setSliderValue(to target: Double, min: Double, max: Double, observed: Double? = nil,
                               read: () -> Double?, write: (Double) throws -> Void) throws {
        let tolerance = Swift.max(1e-6, (max - min) * 1e-4)
        guard let before = read(), before.isFinite else { throw Refusal.staleRevision }
        if let observed, !observed.isFinite || abs(before - observed) > tolerance {
            throw Refusal.staleRevision
        }
        try write(target)
        guard let after = read(), after.isFinite else { throw Refusal.uncertain }
        if abs(after - target) <= tolerance { return }
        throw abs(after - before) <= tolerance ? Refusal.foregroundRequired : Refusal.uncertain
    }

    static func dispatchAX(_ target: InteractionTarget,
                           verifyTarget: () throws -> Void,
                           controlSafe: () -> Bool,
                           frontPID: () -> pid_t?,
                           admit: () throws -> Void,
                           verify: () throws -> Void,
                           background: Bool = true,
                           action: () -> AXError) throws {
        try verifyTarget()
        guard controlSafe() else { throw Refusal.unsupported }
        let front = frontPID()
        if background { try WindowSafety.requireBackground(target, frontPID: front) }
        try verify()
        try admit()
        let status = action()
        guard frontPID() == front else { throw Refusal.uncertain }
        do { try verify() } catch { throw Refusal.uncertain }
        guard ![.actionUnsupported, .attributeUnsupported, .notImplemented].contains(status) else { throw Refusal.foregroundRequired }
        guard status == .success else { throw Refusal.uncertain }
    }

    static func perform(_ target: InteractionTarget, revision: String, controlID: String?, action: String, text: String?, deltaY: Int?,
                        positionPercent: Int?, key: String?, confirmed: Bool, mode: ControlMode = .background,
                        admit: () throws -> Void, verify: () throws -> Void) throws -> CGPoint? {
        guard mode.allowsMutation else { throw Refusal.readOnly }
        let background = mode == .background
        let state = try snapshot(target)
        guard state.result.revision == revision else { throw Refusal.staleRevision }
        guard (action == "drag") == (positionPercent != nil), (action == "key") == (key != nil) else { throw Refusal.invalidRequest }
        func validate(_ element: AXUIElement, _ observed: Node) throws {
            let details = try window(target)
            guard details.1 == state.bounds, NSRunningApplication(processIdentifier: target.pid)?.isHidden == state.hiddenApp,
                  windowID(state.root) == target.windowID, attribute(state.root, kAXMinimizedAttribute) as? Bool != true,
                  attribute(state.root, kAXModalAttribute) as? Bool != true else { throw Refusal.staleRevision }
            guard let current = try node(element, id: observed.control.id, target: target, root: state.root,
                                         bounds: state.bounds, hiddenApp: state.hiddenApp),
                  current == observed, current.text?.utf8.elementsEqual((observed.text ?? "").utf8) != false else { throw Refusal.staleRevision }
        }
        func send(_ element: AXUIElement, _ observed: Node, action: () -> AXError) throws {
            try dispatchAX(target, verifyTarget: { try validate(element, observed) }, controlSafe: { observed.enabled },
                           frontPID: { NSWorkspace.shared.frontmostApplication?.processIdentifier },
                           admit: admit, verify: verify, background: background, action: action)
        }
        if action == "scroll" {
            guard controlID == nil, text == nil, let deltaY, deltaY != 0, (-10_000...10_000).contains(deltaY) else { throw Refusal.invalidRequest }
            guard state.scrollbars.count == 1, let (bar, observed) = state.scrollbars.first,
                  let current = observed.number else { throw Refusal.unsupported }
            let next = min(1, max(0, current + Double(deltaY) / 1_000))
            try send(bar, observed) {
                AXUIElementSetAttributeValue(bar, kAXValueAttribute as CFString, NSNumber(value: next))
            }
            return nil
        }
        guard deltaY == nil, let controlID, let (element, entry) = state.actions[controlID],
              entry.control.actions.contains(action) else { throw Refusal.unverified }
        let control = entry.control
        if action == "replaceText", control.role == kAXSliderRole {
            guard let text, let low = entry.minimum, let high = entry.maximum else { throw Refusal.invalidRequest }
            let value = try WindowSafety.sliderTarget(text, min: low, max: high)
            guard confirmed else { throw Refusal.confirmationRequired }
            try setSliderValue(to: value, min: low, max: high, observed: entry.number,
                               read: { (attribute(element, kAXValueAttribute) as? NSNumber)?.doubleValue }) { written in
                try send(element, entry) {
                    AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, NSNumber(value: written))
                }
            }
            return nil
        }
        if action == "replaceText" {
            guard let value = text, value.utf16.count <= 4096, value.utf8.count <= 16_384,
                  value.unicodeScalars.allSatisfy({ !CharacterSet.controlCharacters.contains($0) }) else { throw Refusal.invalidRequest }
            guard let observed = entry.text else { throw Refusal.unverified }
            try WindowSafety.replaceText(role: control.role, label: entry.names.first ?? "", observed: observed, value: value, confirmed: confirmed,
                read: { attribute(element, kAXValueAttribute) as? String }) { replacement in
                try send(element, entry) {
                    AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, replacement as CFString)
                }
            }
            return nil
        }
        guard text == nil, confirmed else { throw Refusal.confirmationRequired }
        if action == "press" {
            try send(element, entry) {
                AXUIElementPerformAction(element, kAXPressAction as CFString)
            }
            return nil
        }
        guard let frame = state.frames[controlID] else { throw Refusal.foregroundRequired }
        let destination = try WindowSafety.destination(in: frame, positionPercent: positionPercent)
        if action == "drag", control.role == kAXSliderRole, let percent = positionPercent,
           let low = entry.minimum, let high = entry.maximum {
            try setSliderValue(min: low, max: high, percent: percent, observed: entry.number,
                               read: { (attribute(element, kAXValueAttribute) as? NSNumber)?.doubleValue }) { value in
                try send(element, entry) {
                    AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, NSNumber(value: value))
                }
            }
            let cursor = destination ?? CGPoint(x: frame.midX, y: frame.midY)
            return CGPoint(x: (cursor.x - state.bounds.minX) / state.bounds.width, y: (cursor.y - state.bounds.minY) / state.bounds.height)
        }
        if !background {
            guard action == "click", control.role == kAXButtonRole else { throw Refusal.unsupported }
            try send(element, entry) {
                AXUIElementPerformAction(element, kAXPressAction as CFString)
            }
            return CGPoint(x: (frame.midX - state.bounds.minX) / state.bounds.width, y: (frame.midY - state.bounds.minY) / state.bounds.height)
        }
        try validate(element, entry)
        try BackgroundInput.perform(action, target: target, window: state.root, element: element, bounds: state.bounds,
                                    frame: frame, destination: destination, key: key, admit: admit, verify: verify)
        guard action != "key" else { return nil }
        let cursor = destination ?? CGPoint(x: frame.midX, y: frame.midY)
        return CGPoint(x: (cursor.x - state.bounds.minX) / state.bounds.width, y: (cursor.y - state.bounds.minY) / state.bounds.height)
    }

    static func previewSize(_ size: CGSize) -> CGSize? {
        guard size.width.isFinite, size.height.isFinite, size.width >= 1, size.height >= 1 else { return nil }
        let scale = min(1, 960 / size.width, 720 / size.height)
        return CGSize(width: max(1, Int(size.width * scale)), height: max(1, Int(size.height * scale)))
    }

    static func previewImage(_ image: CGImage, cursor: CGPoint?) throws -> CGImage {
        guard let cursor else { return image }
        guard let context = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { throw Refusal.unavailable }
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let ring = CGRect(x: cursor.x * CGFloat(image.width) - 6, y: (1 - cursor.y) * CGFloat(image.height) - 6, width: 12, height: 12)
        context.setStrokeColor(red: 27 / 255, green: 30 / 255, blue: 35 / 255, alpha: 1)
        context.setLineWidth(4)
        context.strokeEllipse(in: ring)
        context.setStrokeColor(red: 103 / 255, green: 215 / 255, blue: 164 / 255, alpha: 1)
        context.setLineWidth(2)
        context.strokeEllipse(in: ring)
        guard let result = context.makeImage() else { throw Refusal.unavailable }
        return result
    }

    static func preview(_ target: InteractionTarget, cursor: CGPoint?, verify: PreviewFence) async throws -> WindowImage {
        try verify()
        try verifyTarget(target)
        guard CGPreflightScreenCaptureAccess() else { throw Refusal.permissionMissing }
        let shareable = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
        try verify()
        let windows = shareable.windows.filter {
            $0.windowID == target.windowID && $0.owningApplication?.processID == target.pid
                && $0.owningApplication?.bundleIdentifier == target.bundleID
        }
        guard windows.count == 1, let window = windows.first else { throw Refusal.targetChanged }
        let before = try snapshot(target)
        guard window.frame.size == before.bounds.size else { throw Refusal.unavailable }
        guard let size = previewSize(before.bounds.size) else { throw Refusal.unavailable }
        let config = SCStreamConfiguration()
        config.width = Int(size.width)
        config.height = Int(size.height)
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        try verify()
        let image = try await SCScreenshotManager.captureImage(contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: config)
        try verify()
        guard image.width == config.width, image.height == config.height else { throw Refusal.unavailable }
        let bitmap = try NSBitmapImageRep(cgImage: previewImage(image, cursor: cursor))
        guard let jpeg = [0.5, 0.3, 0.2].lazy.compactMap({ bitmap.representation(using: .jpeg, properties: [.compressionFactor: $0]) })
            .first(where: { $0.count <= 160 * 1024 }) else { throw Refusal.unavailable }
        guard try snapshot(target).result.revision == before.result.revision else { throw Refusal.staleRevision }
        return WindowImage(image: jpeg.base64EncodedString(), width: image.width, height: image.height)
    }
}
