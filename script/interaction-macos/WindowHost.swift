import AppKit
import ApplicationServices
import CryptoKit
import ScreenCaptureKit

struct TargetLabel: Codable, Sendable {
    let target: InteractionTarget
    let label: String
}

struct WindowControl: Codable, Sendable {
    let id: String
    let role: String
    let label: String
    let actions: [String]
    var value: String?
}

struct WindowRead: Codable, Sendable {
    let revision: String
    let controls: [WindowControl]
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

    private static func describe(_ info: [String: Any]) -> (TargetLabel, CGRect, String)? {
        guard info[kCGWindowLayer as String] as? Int == 0,
              let pid = info[kCGWindowOwnerPID as String] as? Int32,
              let windowID = info[kCGWindowNumber as String] as? UInt32, windowID > 0,
              let application = NSRunningApplication(processIdentifier: pid), !application.isTerminated, !application.isHidden,
              let bundleID = application.bundleIdentifier, WindowSafety.allowedApp(bundleID),
              let started = processIdentity(pid),
              let dictionary = info[kCGWindowBounds as String] as? [String: Any],
              let bounds = CGRect(dictionaryRepresentation: dictionary as CFDictionary),
              bounds.width.isFinite, bounds.height.isFinite, bounds.width >= 1, bounds.height >= 1 else { return nil }
        let target = InteractionTarget(pid: pid, started: started, bundleID: bundleID, windowID: windowID)
        let label = String((application.localizedName ?? bundleID).prefix(100))
        let title = String((info[kCGWindowName as String] as? String ?? "").prefix(160))
        return (TargetLabel(target: target, label: label), bounds, title)
    }

    static func inventory() throws -> [TargetLabel] {
        guard awake() else { throw Refusal.unavailable }
        let windows = try InteractionWindows.inventory()
        return windows.lazy.compactMap { describe($0)?.0 }.prefix(64).map { $0 }
    }

    private static func window(_ target: InteractionTarget) throws -> (TargetLabel, CGRect, String) {
        guard awake() else { throw Refusal.unavailable }
        guard WindowSafety.allowedApp(target.bundleID) else { throw Refusal.sensitive }
        guard let windows = CGWindowListCopyWindowInfo(.optionIncludingWindow, target.windowID) as? [[String: Any]],
              windows.count == 1, let details = describe(windows[0]), details.0.target == target else { throw Refusal.targetChanged }
        guard !WindowSafety.sensitive(role: "AXWindow", description: details.2) else { throw Refusal.sensitive }
        return details
    }

    static func consentDescription(_ target: InteractionTarget) throws -> (app: String, title: String) {
        let details = try window(target)
        return (details.0.label, details.2.isEmpty ? "Window \(target.windowID)" : details.2)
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
        let actions: [String: AXUIElement]
        let frames: [String: CGRect]
        let textValues: [String: String]
        let sliderValues: [String: Double]
        let scrollbars: [AXUIElement]
        let bounds: CGRect
    }

    private static func snapshot(_ target: InteractionTarget) throws -> Snapshot {
        let details = try window(target)
        guard AXIsProcessTrusted() else { throw Refusal.permissionMissing }
        let app = AXUIElementCreateApplication(target.pid)
        guard AXUIElementSetMessagingTimeout(app, 0.2) == .success,
              let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] else { throw Refusal.foregroundRequired }
        let root = try InteractionWindows.root(target, windows: windows)

        var nodes = [(root, "0", 0)]
        var cursor = 0
        var controls: [WindowControl] = []
        var actions: [String: AXUIElement] = [:]
        var frames: [String: CGRect] = [:]
        var textValues: [String: String] = [:]
        var sliderValues: [String: Double] = [:]
        var scrollbars: [AXUIElement] = []
        let fingerprint = JSONEncoder()
        fingerprint.outputFormatting = [.sortedKeys]
        var hash = SHA256()
        hash.update(data: Data(revisionSalt.utf8))
        hash.update(data: try fingerprint.encode(target))
        hash.update(data: Data(String(describing: details.1).utf8))
        hash.update(data: Data(details.2.utf8))
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while cursor < nodes.count {
            guard nodes.count <= 320, ContinuousClock.now < deadline else { throw Refusal.unverified }
            let (element, id, depth) = nodes[cursor]
            cursor += 1
            guard let role = attribute(element, kAXRoleAttribute) as? String else { throw Refusal.unverified }
            guard role != "AXSheet" else { throw Refusal.dialog }
            let subrole = attribute(element, kAXSubroleAttribute) as? String ?? ""
            let names = [kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute, kAXIdentifierAttribute, "AXPlaceholderValue"]
                .compactMap { attribute(element, $0) as? String }
                .filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
            guard !names.contains(where: { $0.localizedCaseInsensitiveContains("captcha") }) else { throw Refusal.captcha }
            guard !names.contains(where: { WindowSafety.sensitive(role: role, description: $0) }),
                  !WindowSafety.sensitive(role: role, description: ""),
                  !WindowSafety.sensitive(role: subrole, description: "") else { throw Refusal.sensitive }
            guard role != "AXWebArea" else { throw Refusal.unsupported }
            let name = String((names.first ?? "").prefix(120))
            let enabled = (attribute(element, kAXEnabledAttribute) as? Bool) == true
            var available: CFArray?
            var writable = DarwinBoolean(false)
            let advertised = AXUIElementCopyActionNames(element, &available) == .success ? available as? [String] ?? [] : []
            let settable = AXUIElementIsAttributeSettable(element, kAXValueAttribute as CFString, &writable) == .success && writable.boolValue
            var allowed: [String] = []
            if WindowSafety.canPress(role: role, subrole: subrole, names: names, enabled: enabled, actions: advertised) { allowed.append("press") }
            if WindowSafety.canReplace(role: role, subrole: subrole, description: name, enabled: enabled, writable: settable),
               let value = attribute(element, kAXValueAttribute) as? String, value.utf8.count <= 16_384 {
                allowed.append("replaceText")
                textValues[id] = value
                hash.update(data: try fingerprint.encode(value))
            }
            let slider = role == kAXSliderRole && enabled && !name.isEmpty
                && !WindowSafety.isWindowManagementControl(role: role, subrole: subrole, names: names, actions: advertised)
                && attribute(element, kAXOrientationAttribute) as? String == kAXHorizontalOrientationValue
            if (!allowed.isEmpty || slider), let frame = try? axFrame(element), details.1.contains(frame) {
                frames[id] = frame
                hash.update(data: try fingerprint.encode(frame))
                if role == kAXButtonRole && allowed.contains("press") { allowed.append("click") }
                if allowed.contains("replaceText"), attribute(element, kAXFocusedAttribute) as? Bool == true,
                   let range = attribute(element, kAXSelectedTextRangeAttribute), CFGetTypeID(range) == AXValueGetTypeID() {
                    var selected = CFRange()
                    if AXValueGetValue(unsafeBitCast(range, to: AXValue.self), .cfRange, &selected) {
                        allowed.append("key")
                        hash.update(data: try fingerprint.encode([selected.location, selected.length]))
                    }
                }
                if slider, let value = attribute(element, kAXValueAttribute) as? NSNumber, value.doubleValue.isFinite {
                    allowed.append("drag")
                    sliderValues[id] = value.doubleValue
                    hash.update(data: try fingerprint.encode(value.doubleValue))
                    if settable, attribute(element, kAXMinValueAttribute) is NSNumber, attribute(element, kAXMaxValueAttribute) is NSNumber {
                        allowed.append("replaceText")
                    }
                }
            }
            let value = allowed.contains("drag") ? sliderValues[id].map { String(format: "%g", $0) }
                : allowed.contains("replaceText") ? textValues[id].map { String($0.prefix(256)) } : nil
            let control = WindowControl(id: id, role: role, label: name, actions: allowed, value: value)
            hash.update(data: try fingerprint.encode(control))
            if !allowed.isEmpty, controls.count < 200 {
                controls.append(control)
                actions[id] = element
            }
            if role == "AXScrollBar", enabled, settable,
               attribute(element, kAXOrientationAttribute) as? String == "AXVerticalOrientation",
               let current = attribute(element, kAXValueAttribute) as? NSNumber,
               current.doubleValue.isFinite, (0...1).contains(current.doubleValue) {
                hash.update(data: try fingerprint.encode(current.doubleValue))
                scrollbars.append(element)
            }
            var children: CFTypeRef?
            let status = AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &children)
            if status == .success {
                guard let children = children as? [AXUIElement], children.isEmpty || depth < 16,
                      nodes.count + children.count <= 320 else { throw Refusal.unverified }
                nodes.append(contentsOf: children.enumerated().map { ($0.element, "\(id).\($0.offset)", depth + 1) })
            } else if status != .attributeUnsupported && status != .noValue {
                throw Refusal.unverified
            }
        }
        try verifyTarget(target)
        let revision = hash.finalize().map { String(format: "%02x", $0) }.joined()
        return Snapshot(result: WindowRead(revision: revision, controls: controls), root: root, actions: actions, frames: frames, textValues: textValues,
                        sliderValues: sliderValues, scrollbars: scrollbars, bounds: details.1)
    }

    static func observe(_ target: InteractionTarget, mode: ControlMode = .background) throws -> WindowRead {
        if mode == .background {
            try WindowSafety.requireBackground(target, frontPID: NSWorkspace.shared.frontmostApplication?.processIdentifier)
        }
        return try snapshot(target).result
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

    private static func controlIsSafe(_ element: AXUIElement) -> Bool {
        let role = attribute(element, kAXRoleAttribute) as? String ?? ""
        let subrole = attribute(element, kAXSubroleAttribute) as? String ?? ""
        let names = [kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute, kAXIdentifierAttribute, "AXPlaceholderValue"]
            .compactMap { attribute(element, $0) as? String }
            .filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        var available: CFArray?
        let actions = AXUIElementCopyActionNames(element, &available) == .success ? available as? [String] ?? [] : []
        return !WindowSafety.isWindowManagementControl(role: role, subrole: subrole, names: names, actions: actions)
    }

    static func perform(_ target: InteractionTarget, revision: String, controlID: String?, action: String, text: String?, deltaY: Int?,
                        positionPercent: Int?, key: String?, confirmed: Bool, mode: ControlMode = .background,
                        admit: () throws -> Void, verify: () throws -> Void) throws -> CGPoint? {
        guard mode.allowsMutation else { throw Refusal.readOnly }
        let background = mode == .background
        let state = try snapshot(target)
        guard state.result.revision == revision else { throw Refusal.staleRevision }
        guard (action == "drag") == (positionPercent != nil), (action == "key") == (key != nil) else { throw Refusal.invalidRequest }
        if action == "scroll" {
            guard controlID == nil, text == nil, let deltaY, deltaY != 0, (-10_000...10_000).contains(deltaY) else { throw Refusal.invalidRequest }
            guard state.scrollbars.count == 1, let bar = state.scrollbars.first,
                  let current = attribute(bar, kAXValueAttribute) as? NSNumber,
                  current.doubleValue.isFinite, (0...1).contains(current.doubleValue) else { throw Refusal.unsupported }
            let next = min(1, max(0, current.doubleValue + Double(deltaY) / 1_000))
            try send(target, element: bar, background: background, admit: admit, verify: verify) {
                AXUIElementSetAttributeValue(bar, kAXValueAttribute as CFString, NSNumber(value: next))
            }
            return nil
        }
        guard deltaY == nil, let controlID, let control = state.result.controls.first(where: { $0.id == controlID }),
              let element = state.actions[controlID], control.actions.contains(action) else { throw Refusal.unverified }
        if action == "replaceText", control.role == kAXSliderRole {
            guard let text, let minNumber = attribute(element, kAXMinValueAttribute) as? NSNumber,
                  let maxNumber = attribute(element, kAXMaxValueAttribute) as? NSNumber else { throw Refusal.invalidRequest }
            let value = try WindowSafety.sliderTarget(text, min: minNumber.doubleValue, max: maxNumber.doubleValue)
            guard confirmed else { throw Refusal.confirmationRequired }
            try setSliderValue(to: value, min: minNumber.doubleValue, max: maxNumber.doubleValue, observed: state.sliderValues[controlID],
                               read: { (attribute(element, kAXValueAttribute) as? NSNumber)?.doubleValue }) { written in
                try send(target, element: element, background: background, admit: admit, verify: verify) {
                    AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, NSNumber(value: written))
                }
            }
            return nil
        }
        if action == "replaceText" {
            guard let value = text, value.utf16.count <= 4096, value.utf8.count <= 16_384,
                  value.unicodeScalars.allSatisfy({ !CharacterSet.controlCharacters.contains($0) }) else { throw Refusal.invalidRequest }
            guard let observed = state.textValues[controlID] else { throw Refusal.unverified }
            try WindowSafety.replaceText(role: control.role, label: control.label, observed: observed, value: value, confirmed: confirmed,
                read: { attribute(element, kAXValueAttribute) as? String }) { replacement in
                try send(target, element: element, background: background, admit: admit, verify: verify) {
                    AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, replacement as CFString)
                }
            }
            return nil
        }
        guard text == nil, confirmed else { throw Refusal.confirmationRequired }
        if action == "press" {
            try send(target, element: element, background: background, admit: admit, verify: verify) {
                AXUIElementPerformAction(element, kAXPressAction as CFString)
            }
            return nil
        }
        guard let frame = state.frames[controlID] else { throw Refusal.foregroundRequired }
        let destination = try WindowSafety.destination(in: frame, positionPercent: positionPercent)
        if action == "drag", control.role == kAXSliderRole, let percent = positionPercent {
            var writable = DarwinBoolean(false)
            let settable = AXUIElementIsAttributeSettable(element, kAXValueAttribute as CFString, &writable) == .success && writable.boolValue
            if settable,
               let minNumber = attribute(element, kAXMinValueAttribute) as? NSNumber,
               let maxNumber = attribute(element, kAXMaxValueAttribute) as? NSNumber,
               try WindowSafety.sliderValue(min: minNumber.doubleValue, max: maxNumber.doubleValue, percent: percent) != nil {
                try setSliderValue(min: minNumber.doubleValue, max: maxNumber.doubleValue, percent: percent,
                                   observed: state.sliderValues[controlID],
                                   read: { (attribute(element, kAXValueAttribute) as? NSNumber)?.doubleValue }) { value in
                    try send(target, element: element, background: background, admit: admit, verify: verify) {
                        AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, NSNumber(value: value))
                    }
                }
                let cursor = destination ?? CGPoint(x: frame.midX, y: frame.midY)
                return CGPoint(x: (cursor.x - state.bounds.minX) / state.bounds.width, y: (cursor.y - state.bounds.minY) / state.bounds.height)
            }
        }
        guard controlIsSafe(element) else { throw Refusal.unsupported }
        if !background {
            guard action == "click", control.role == kAXButtonRole else { throw Refusal.unsupported }
            try send(target, element: element, background: false, admit: admit, verify: verify) {
                AXUIElementPerformAction(element, kAXPressAction as CFString)
            }
            return CGPoint(x: (frame.midX - state.bounds.minX) / state.bounds.width, y: (frame.midY - state.bounds.minY) / state.bounds.height)
        }
        try BackgroundInput.perform(action, target: target, window: state.root, element: element, bounds: state.bounds,
                                    frame: frame, destination: destination, key: key, admit: admit, verify: verify)
        guard action != "key" else { return nil }
        let cursor = destination ?? CGPoint(x: frame.midX, y: frame.midY)
        return CGPoint(x: (cursor.x - state.bounds.minX) / state.bounds.width, y: (cursor.y - state.bounds.minY) / state.bounds.height)
    }

    private static func send(_ target: InteractionTarget, element: AXUIElement, background: Bool, admit: () throws -> Void,
                             verify: () throws -> Void, action: () -> AXError) throws {
        try dispatchAX(target,
                       verifyTarget: { try verifyTarget(target) },
                       controlSafe: { controlIsSafe(element) },
                       frontPID: { NSWorkspace.shared.frontmostApplication?.processIdentifier },
                       admit: admit,
                       verify: verify,
                       background: background,
                       action: action)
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
