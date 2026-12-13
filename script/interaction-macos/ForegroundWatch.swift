import AppKit

final class ForegroundWatch: @unchecked Sendable {
    private let target: InteractionTarget
    private let center: NotificationCenter
    private let read: (InteractionTarget, UInt64) throws -> DesktopScene
    private let lock = NSLock()
    private var epoch: UInt64 = 0
    private var scene: DesktopScene?
    private var inFlight = false
    private var interrupted = false
    private var takeover = false
    private var observers: [NSObjectProtocol] = []

    init(_ target: InteractionTarget, center: NotificationCenter = NSWorkspace.shared.notificationCenter,
         read: @escaping (InteractionTarget, UInt64) throws -> DesktopScene = ForegroundWatch.desktop) {
        self.target = target
        self.center = center
        self.read = read
        for name in [
            NSWorkspace.activeSpaceDidChangeNotification,
            NSWorkspace.didActivateApplicationNotification,
            NSWorkspace.didUnhideApplicationNotification,
        ] {
            observers.append(center.addObserver(forName: name, object: nil, queue: nil) { [weak self] notification in
                guard let self else { return }
                let app = notification.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
                self.lock.withLock {
                    self.epoch &+= 1
                    if app?.processIdentifier == self.target.pid { self.takeover = true }
                }
            })
        }
    }

    deinit {
        for observer in observers { center.removeObserver(observer) }
    }

    private func sample() throws -> DesktopScene {
        let start = try lock.withLock {
            guard !takeover else { throw Refusal.userTakeover }
            return epoch
        }
        return try read(target, start)
    }

    private static func desktop(_ target: InteractionTarget, epoch: UInt64) throws -> DesktopScene {
        guard let front = NSWorkspace.shared.frontmostApplication?.processIdentifier else { throw Refusal.foregroundRequired }
        try WindowSafety.requireBackground(target, frontPID: front)
        guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            throw Refusal.foregroundRequired
        }
        let windows = list.compactMap { info -> DesktopScene.Window? in
            guard let pid = info[kCGWindowOwnerPID as String] as? Int32, pid == front || pid == target.pid,
                  let layer = info[kCGWindowLayer as String] as? Int, layer >= 0, pid == target.pid || layer == 0,
                  let id = info[kCGWindowNumber as String] as? UInt32,
                  let bounds = info[kCGWindowBounds as String] as? [String: Any],
                  let frame = CGRect(dictionaryRepresentation: bounds as CFDictionary), !frame.isEmpty else { return nil }
            return DesktopScene.Window(id: id, pid: pid, frame: frame)
        }
        return DesktopScene(target: target, front: front, epoch: epoch, windows: windows)
    }

    private func begin() throws {
        let current = try sample()
        try lock.withLock {
            guard !inFlight else { throw Refusal.busy }
            guard current.epoch == epoch else { throw Refusal.foregroundRequired }
            if let scene, scene.epoch == current.epoch, scene.front == current.front, current.interrupted(since: scene) {
                throw Refusal.foregroundRequired
            }
            scene = current
            interrupted = false
            inFlight = true
        }
    }

    private func verify() throws {
        let current = try sample()
        try lock.withLock {
            guard inFlight, !interrupted, let scene, current.epoch == epoch, !current.interrupted(since: scene) else {
                throw Refusal.foregroundRequired
            }
        }
    }

    func perform<T>(admit: () throws -> Void, check: () throws -> Void,
                    input: @escaping (() throws -> Void, () throws -> Void) throws -> T) async throws -> T {
        try begin()
        defer { lock.withLock { inFlight = false } }
        var sent = false
        func verifyInput() throws {
            try check()
            try verify()
        }
        let result: T
        do {
            result = try input({
                guard !sent else { throw Refusal.uncertain }
                try verifyInput()
                try admit()
                sent = true
            }, verifyInput)
        } catch {
            guard sent else { throw error }
            if error as? Refusal == .foregroundRequired, (try? verifyInput()) != nil { throw Refusal.foregroundRequired }
            throw Refusal.uncertain
        }
        guard sent else { throw Refusal.unverified }
        do {
            try verifyInput()
            for _ in 0..<5 {
                try await Task.sleep(for: .milliseconds(50))
                try verifyInput()
            }
        } catch { throw Refusal.uncertain }
        return result
    }

    func reset() {
        lock.withLock { scene = nil; takeover = false }
    }

    func idlePause() -> PauseReason? {
        let current: DesktopScene
        do { current = try sample() } catch {
            return lock.withLock {
                if inFlight { interrupted = true; return nil }
                return error as? Refusal == .userTakeover ? .userTakeover : .foregroundRequired
            }
        }
        return lock.withLock {
            if inFlight {
                if let scene, current.interrupted(since: scene) { interrupted = true }
                return nil
            }
            defer { scene = current }
            guard let scene, scene.front == current.front, scene.epoch == current.epoch else { return nil }
            return current.interrupted(since: scene) ? .foregroundRequired : nil
        }
    }
}
