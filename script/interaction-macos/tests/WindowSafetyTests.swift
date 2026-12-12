import Foundation

@main
struct WindowSafetyTests {
    static func main() throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print(message) }
        }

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
        for label in ["Enter Full Screen", "Bring All to Front", "Raise Window", "Minimize Window", "focusWindow", "New Window", "Activate"] {
            check(!press(["Button", label]), "Offered \(label)")
        }
        for subrole in ["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"] {
            check(!press(["Button"], subrole: subrole), "Offered \(subrole)")
        }
        check(!press(["Button"], actions: ["AXPress", "AXRaise"]), "Offered raise-capable button")
        check(press(["Refresh"]), "Rejected ordinary press")

        let target = InteractionTarget(pid: 42, started: "100:21", bundleID: "local.synthetic.Editor", windowID: 7)
        let other = InteractionTarget(pid: 42, started: "100:21", bundleID: target.bundleID, windowID: 8)
        try WindowSafety.requireBackground(target, frontPID: 43)
        do { try WindowSafety.requireBackground(target, frontPID: nil); check(false, "Unknown foreground") } catch Refusal.unverified {}
        do { try WindowSafety.requireBackground(target, frontPID: 42); check(false, "Allowed foreground input") } catch Refusal.userTakeover {}
        check(PauseReason(.userTakeover)?.rawValue == "user_takeover", "Missing takeover pause")
        let fence = InteractionFence()
        let lease = try fence.begin(target)
        try fence.activate(lease, target: target, visible: true)
        try fence.observed(lease, target: target, revision: "first")
        do { try fence.dispatch(lease, target: other, revision: "first"); check(false, "Changed windows") } catch Refusal.targetChanged {}
        try fence.pause(lease, target: target, reason: .foregroundRequired)
        do { try fence.check(lease, target: target); check(false, "Allowed paused read") } catch Refusal.paused {}
        try fence.resume(lease, target: target)
        do { try fence.dispatch(lease, target: target, revision: "first"); check(false, "Reused revision") } catch Refusal.staleRevision {}
        try fence.observed(lease, target: target, revision: "next")
        try fence.dispatch(lease, target: target, revision: "next")
        fence.stop(lease)
        do { try fence.check(lease, target: target); check(false, "Ignored Stop") } catch Refusal.stopped {}
        if failures > 0 { exit(1) }
    }
}
