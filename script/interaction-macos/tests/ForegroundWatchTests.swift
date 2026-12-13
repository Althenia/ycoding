import AppKit

@main
struct ForegroundWatchTests {
    private final class SyntheticApplication: NSRunningApplication, @unchecked Sendable {
        private let syntheticPID: pid_t

        init(_ pid: pid_t) {
            self.syntheticPID = pid
            super.init()
        }

        override var processIdentifier: pid_t { syntheticPID }
    }

    static func main() async throws {
        let target = InteractionTarget(pid: 42, started: "100:21", bundleID: "local.synthetic.Editor", windowID: 7)
        let center = NotificationCenter()
        let frame = CGRect(x: 0, y: 0, width: 600, height: 400)
        let work = DesktopScene.Window(id: 1, pid: 43, frame: frame)
        let background = DesktopScene.Window(id: 7, pid: 42, frame: frame)
        var front: Int32 = 43
        var windows = [work, background]
        var reads = 0
        var admissions = 0
        var raiseAt: Int?
        let watch = ForegroundWatch(target, center: center) { target, epoch in
            reads += 1
            try WindowSafety.requireBackground(target, frontPID: front)
            if reads == raiseAt { windows = [background, work] }
            return DesktopScene(target: target, front: front, epoch: epoch, windows: windows)
        }
        func perform(_ input: @escaping (() throws -> Void) throws -> Void) async throws {
            try await watch.perform(admit: { admissions += 1 }, check: {}) { admit, _ in try input(admit) }
        }
        try await perform { try $0() }
        precondition(admissions == 1)
        front = 44
        precondition(watch.idlePause() == nil)
        front = 42
        precondition(watch.idlePause() == .userTakeover)
        do { try await perform { try $0() }; fatalError("Acted during takeover") } catch Refusal.userTakeover {}
        watch.reset()
        front = 43
        do {
            try await perform { admit in
                center.post(name: NSWorkspace.activeSpaceDidChangeNotification, object: nil)
                try admit()
            }
            fatalError("Admitted after a Space change")
        } catch Refusal.foregroundRequired {}
        precondition(admissions == 1)
        do {
            try await perform { admit in
                try admit()
                center.post(name: NSWorkspace.didActivateApplicationNotification, object: nil)
            }
            fatalError("Missed transient app activation")
        } catch Refusal.uncertain {}
        raiseAt = reads + 5
        do { try await perform { try $0() }; fatalError("Missed delayed raise") } catch Refusal.uncertain {}
        precondition(admissions == 3)
        precondition(watch.idlePause() == .foregroundRequired)
        watch.reset()
        windows = [work, background]
        try await perform { try $0() }
        windows = [DesktopScene.Window(id: 8, pid: 42, frame: frame), work, background]
        precondition(watch.idlePause() == .foregroundRequired)
        precondition(admissions == 4)

        let bitmap = CGContext(data: nil, width: 100, height: 100, bitsPerComponent: 8, bytesPerRow: 0,
                               space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        let image = bitmap.makeImage()!
        let plain = try WindowHost.previewImage(image, cursor: nil)
        precondition(plain === image)
        let marked = try WindowHost.previewImage(image, cursor: CGPoint(x: 0.25, y: 0.75))
        let pixels = NSBitmapImageRep(cgImage: marked)
        precondition(pixels.colorAt(x: 31, y: 75)!.alphaComponent > 0.9)
        precondition(pixels.colorAt(x: 31, y: 25)!.alphaComponent == 0)
        precondition(pixels.colorAt(x: 25, y: 75)!.alphaComponent == 0)

        do {
            try await perform { admit in
                center.post(name: NSWorkspace.didUnhideApplicationNotification, object: nil,
                            userInfo: [NSWorkspace.applicationUserInfoKey: SyntheticApplication(99)])
                try admit()
            }
            fatalError("Admitted after another app unhid")
        } catch Refusal.foregroundRequired {}
        precondition(admissions == 4)

        let unhideTarget = InteractionTarget(pid: 77, started: "200:1", bundleID: "local.synthetic.Hidden", windowID: 19)
        let unhideCenter = NotificationCenter()
        let unhideFront: Int32 = 78
        let unhideWork = DesktopScene.Window(id: 21, pid: unhideFront, frame: frame)
        let unhideBg = DesktopScene.Window(id: 19, pid: unhideTarget.pid, frame: frame)
        var unhideAdmissions = 0
        let unhideWatch = ForegroundWatch(unhideTarget, center: unhideCenter) { target, epoch in
            try WindowSafety.requireBackground(target, frontPID: unhideFront)
            return DesktopScene(target: target, front: unhideFront, epoch: epoch, windows: [unhideWork, unhideBg])
        }
        func performUnhide(_ input: @escaping (() throws -> Void) throws -> Void) async throws {
            try await unhideWatch.perform(admit: { unhideAdmissions += 1 }, check: {}) { admit, _ in try input(admit) }
        }
        try await performUnhide { try $0() }
        precondition(unhideAdmissions == 1)

        let targetApp = SyntheticApplication(unhideTarget.pid)
        unhideCenter.post(name: NSWorkspace.didUnhideApplicationNotification, object: nil,
                          userInfo: [NSWorkspace.applicationUserInfoKey: targetApp])
        precondition(unhideWatch.idlePause() == .userTakeover)
        do { try await performUnhide { try $0() }; fatalError("Acted after target app unhid while idle") } catch Refusal.userTakeover {}
        precondition(unhideAdmissions == 1)

        unhideWatch.reset()
        try await performUnhide { try $0() }
        precondition(unhideAdmissions == 2)

        do {
            try await performUnhide { admit in
                unhideCenter.post(name: NSWorkspace.didUnhideApplicationNotification, object: nil,
                                  userInfo: [NSWorkspace.applicationUserInfoKey: targetApp])
                try admit()
            }
            fatalError("Admitted after target app unhid mid-action")
        } catch Refusal.userTakeover {}
        precondition(unhideAdmissions == 2)
        precondition(unhideWatch.idlePause() == .userTakeover)

        unhideWatch.reset()
        do {
            try await performUnhide { admit in
                try admit()
                unhideCenter.post(name: NSWorkspace.didUnhideApplicationNotification, object: nil,
                                  userInfo: [NSWorkspace.applicationUserInfoKey: targetApp])
            }
            fatalError("Missed target app unhiding after admission")
        } catch Refusal.uncertain {}
        precondition(unhideAdmissions == 3)
        precondition(unhideWatch.idlePause() == .userTakeover)
        do { try await performUnhide { try $0() }; fatalError("Continued after post-admit target unhide") } catch Refusal.userTakeover {}
    }
}
