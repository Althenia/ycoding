import ApplicationServices
import Foundation

enum InteractionWindows {
    static func inventory() throws -> [[String: Any]] {
        let spaces = SpaceMap()
        return try inventory(copy: CGWindowListCopyWindowInfo, placement: spaces.placement)
    }

    static func inventory(copy: (CGWindowListOption, CGWindowID) -> CFArray?,
                          placement: (CGWindowID) -> String) throws -> [[String: Any]] {
        guard let windows = copy([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            throw Refusal.unavailable
        }
        return windows.filter { info in
            guard info[kCGWindowLayer as String] as? Int == 0,
                  let id = info[kCGWindowNumber as String] as? CGWindowID, id != kCGNullWindowID else { return false }
            return info[kCGWindowIsOnscreen as String] as? Bool == true || placement(id) != "unplaced"
        }
    }

    private static func offscreen(_ target: InteractionTarget) throws -> Bool {
        try WindowHost.verifyTarget(target)
        guard let rows = CGWindowListCopyWindowInfo(.optionIncludingWindow, target.windowID) as? [[String: Any]],
              rows.count == 1, let info = rows.first,
              info[kCGWindowNumber as String] as? CGWindowID == target.windowID,
              info[kCGWindowOwnerPID as String] as? pid_t == target.pid,
              info[kCGWindowLayer as String] as? Int == 0 else { throw Refusal.targetChanged }
        return info[kCGWindowIsOnscreen as String] as? Bool != true && SpaceMap().placement(of: target.windowID) != "unplaced"
    }

    static func root(_ target: InteractionTarget, windows: [AXUIElement]) throws -> AXUIElement {
        let root = try resolve(target.windowID, windows: windows, identify: windowID,
            modal: { attribute($0, kAXModalAttribute) as? Bool == true }, offscreen: { try offscreen(target) }, probe: {
                let matches = offSpaceWindows(pid: target.pid, windowID: target.windowID)
                guard try offscreen(target) else { throw Refusal.foregroundRequired }
                let app = AXUIElementCreateApplication(target.pid)
                guard AXUIElementSetMessagingTimeout(app, 0.2) == .success,
                      let refreshed = attribute(app, kAXWindowsAttribute) as? [AXUIElement] else { throw Refusal.foregroundRequired }
                return (matches, refreshed)
            })
        var pid: pid_t = 0
        guard AXUIElementGetPid(root, &pid) == .success, pid == target.pid,
              windowID(root) == target.windowID else { throw Refusal.unverified }
        guard let role = attribute(root, kAXRoleAttribute) as? String else { throw Refusal.foregroundRequired }
        guard role != kAXSheetRole else { throw Refusal.dialog }
        guard role == kAXWindowRole else { throw Refusal.unverified }
        guard attribute(root, kAXMinimizedAttribute) as? Bool != true else { throw Refusal.foregroundRequired }
        return root
    }

    static func resolve<Window: Equatable>(_ id: CGWindowID, windows: [Window], identify: (Window) -> CGWindowID?,
                                           modal: (Window) -> Bool, offscreen: () throws -> Bool,
                                           probe: () throws -> (matches: [Window], refreshed: [Window])) throws -> Window {
        let listed = windows.filter { identify($0) == id }
        guard listed.count <= 1 else { throw Refusal.unverified }
        guard !windows.contains(where: { $0 != listed.first && modal($0) }) else { throw Refusal.dialog }
        if let root = listed.first { return root }
        guard try offscreen() else { throw Refusal.foregroundRequired }
        let result = try probe()
        let refreshed = result.refreshed.filter { identify($0) == id }
        guard result.matches.count <= 1, refreshed.count <= 1 else { throw Refusal.unverified }
        guard let root = result.matches.first else { throw Refusal.foregroundRequired }
        guard refreshed.isEmpty || refreshed == [root] else { throw Refusal.unverified }
        guard !result.refreshed.contains(where: { $0 != root && modal($0) }) else { throw Refusal.dialog }
        return root
    }
}
