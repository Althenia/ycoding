import CoreGraphics
import Foundation

struct InteractionTarget: Codable, Hashable, Sendable {
    let pid: Int32
    let started: String
    let bundleID: String
    let windowID: UInt32
}

struct WindowChoice: Decodable, Sendable {
    let id: UUID
    let target: InteractionTarget
}

struct WindowChoiceRequest: Decodable, Sendable {
    let candidateID: UUID
    let sessionID: String
    let expiresAt: Int64
    let windows: [WindowChoice]

    func valid(now: Int64) -> Bool {
        expiresAt > now && expiresAt - now <= 60_000 && validSessionID(sessionID) && !windows.isEmpty && windows.count <= 64
            && Set(windows.map(\.id)).count == windows.count && Set(windows.map(\.target)).count == windows.count
    }

    func selection(_ id: UUID, now: Int64) -> InteractionTarget? {
        guard valid(now: now) else { return nil }
        return windows.first { $0.id == id }?.target
    }
}

private func validSessionID(_ value: String) -> Bool {
    value.hasPrefix("ses") && value.utf8.count <= 128
        && value.utf8.allSatisfy { (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 || $0 == 95 }
}

struct IsolatedConsentRequest: Decodable, Equatable, Sendable {
    let candidateID: UUID
    let sessionID: String
    let url: String
    let expiresAt: Int64

    func valid(now: Int64) -> Bool {
        guard expiresAt > now, expiresAt - now <= 60_000,
              validSessionID(sessionID),
              url.utf8.count <= 2048, url.utf8.allSatisfy({ (33...126).contains($0) && $0 != 92 }),
              let parts = URLComponents(string: url), parts.scheme == "https" || parts.scheme == "http",
              let host = parts.host, !host.isEmpty, parts.user == nil, parts.password == nil, parts.url != nil else { return false }
        return true
    }
}

struct IsolatedConsentFence {
    private enum State {
        case fresh, pending(IsolatedConsentRequest), armed(candidateID: UUID, expiresAt: Int64), bound(UUID), stopped
    }

    private var state = State.fresh

    mutating func begin(_ request: IsolatedConsentRequest, now: Int64) -> Bool {
        guard case .fresh = state else {
            if case .pending = state { state = .stopped }
            return false
        }
        guard request.valid(now: now) else { return false }
        state = .pending(request)
        return true
    }

    mutating func finish(_ request: IsolatedConsentRequest, visible: Bool, now: Int64) -> Bool {
        guard case .pending(let pending) = state else { return false }
        guard visible, pending == request, pending.valid(now: now) else { state = .stopped; return false }
        state = .armed(candidateID: request.candidateID, expiresAt: request.expiresAt)
        return true
    }

    mutating func bind(candidateID: UUID, lease: UUID, now: Int64) -> Bool {
        guard case .armed(let candidate, let expiresAt) = state, candidateID == candidate, now < expiresAt else { return false }
        state = .bound(lease)
        return true
    }

    func live(now: Int64) -> Bool {
        switch state {
        case .armed(_, let expiresAt): now < expiresAt
        case .bound: true
        default: false
        }
    }

    mutating func stop() -> UUID? {
        defer { state = .stopped }
        switch state {
        case .pending(let request): return request.candidateID
        case .armed(let candidate, _): return candidate
        case .bound(let lease): return lease
        default: return nil
        }
    }
}

enum Refusal: String, Error, Codable {
    case invalidRequest, notAuthorized, targetChanged, staleRevision, stopped, unsupported, permissionMissing
    case sensitive, captcha, unverified, busy, unavailable, uncertain, confirmationRequired
    case foregroundRequired, userTakeover, dialog, paused, staleIntent, readOnly, staleInputContext
}

enum PauseReason: String, Codable, Sendable {
    case foregroundRequired = "foreground_required", userTakeover = "user_takeover", dialog, captcha, sensitive, protected

    init?(_ refusal: Refusal) {
        switch refusal {
        case .foregroundRequired: self = .foregroundRequired
        case .userTakeover: self = .userTakeover
        case .dialog: self = .dialog
        case .captcha: self = .captcha
        case .sensitive: self = .sensitive
        default: return nil
        }
    }
}

typealias PreviewFence = @Sendable () throws -> Void

final class InteractionFence: @unchecked Sendable {
    private struct Grant {
        let id: UUID
        let target: InteractionTarget
        var expiry: ContinuousClock.Instant
        var active = false
        var revision: String?
        var captureGeneration = UUID()
        var cursor: CGPoint?
        var paused: PauseReason?
    }

    private let lock = NSLock()
    private var grant: Grant?

    func begin(_ target: InteractionTarget) throws -> UUID {
        try lock.withLock {
            guard grant == nil else { throw Refusal.busy }
            let id = UUID()
            grant = Grant(id: id, target: target, expiry: .now.advanced(by: .seconds(60)))
            return id
        }
    }

    func activate(_ id: UUID, target: InteractionTarget, visible: Bool) throws {
        try lock.withLock {
            guard var candidate = grant, candidate.id == id, candidate.expiry > .now else { throw Refusal.stopped }
            guard candidate.target == target else { throw Refusal.targetChanged }
            guard visible, !candidate.active else { throw Refusal.notAuthorized }
            candidate.active = true
            candidate.expiry = .now.advanced(by: .seconds(900))
            grant = candidate
        }
    }

    private func verified(_ id: UUID, target: InteractionTarget, revision: String?, whilePaused: Bool = false) throws -> Grant {
        guard let candidate = grant, candidate.id == id, candidate.expiry > .now else { throw Refusal.stopped }
        guard candidate.target == target else { throw Refusal.targetChanged }
        guard candidate.active else { throw Refusal.notAuthorized }
        guard whilePaused || candidate.paused == nil else { throw Refusal.paused }
        if let revision, candidate.revision != revision { throw Refusal.staleRevision }
        return candidate
    }

    func check(_ id: UUID, target: InteractionTarget, revision: String? = nil, whilePaused: Bool = false) throws {
        try lock.withLock { _ = try verified(id, target: target, revision: revision, whilePaused: whilePaused) }
    }

    func pause(_ id: UUID, target: InteractionTarget, reason: PauseReason) throws {
        try lock.withLock {
            var candidate = try verified(id, target: target, revision: nil, whilePaused: true)
            candidate.paused = reason
            candidate.cursor = nil
            candidate.revision = nil
            candidate.captureGeneration = UUID()
            grant = candidate
        }
    }

    func resume(_ id: UUID, target: InteractionTarget) throws {
        try lock.withLock {
            var candidate = try verified(id, target: target, revision: nil, whilePaused: true)
            candidate.paused = nil
            grant = candidate
        }
    }

    func observed(_ id: UUID, target: InteractionTarget, revision: String) throws {
        try lock.withLock {
            var candidate = try verified(id, target: target, revision: nil)
            candidate.revision = revision
            grant = candidate
        }
    }

    func dispatch(_ id: UUID, target: InteractionTarget, revision: String) throws {
        try lock.withLock {
            var candidate = try verified(id, target: target, revision: revision)
            candidate.revision = nil
            candidate.cursor = nil
            candidate.captureGeneration = UUID()
            grant = candidate
        }
    }

    func positionCursor(_ id: UUID, target: InteractionTarget, at point: CGPoint) throws {
        try lock.withLock {
            var candidate = try verified(id, target: target, revision: nil)
            candidate.cursor = point
            candidate.captureGeneration = UUID()
            grant = candidate
        }
    }

    func cursor(_ id: UUID, target: InteractionTarget) throws -> CGPoint? {
        try lock.withLock { try verified(id, target: target, revision: nil).cursor }
    }

    func capture<Frame: Sendable>(_ id: UUID, target: InteractionTarget, read: (PreviewFence) async throws -> Frame) async throws
        -> (frame: Frame, verify: PreviewFence) {
        let generation = try lock.withLock { try verified(id, target: target, revision: nil).captureGeneration }
        let verify: PreviewFence = { [self] in
            try lock.withLock {
                guard try verified(id, target: target, revision: nil).captureGeneration == generation else { throw Refusal.staleRevision }
            }
        }
        let frame = try await read(verify)
        try verify()
        return (frame, verify)
    }

    @discardableResult
    func stop(_ id: UUID? = nil) -> Bool {
        lock.withLock {
            guard let active = grant, id == nil || id == active.id else { return false }
            grant = nil
            return true
        }
    }
}

struct DesktopScene: Sendable {
    struct Window {
        let id: UInt32
        let pid: Int32
        let frame: CGRect
    }

    private struct Obstruction: Hashable {
        let covering: UInt32
        let covered: UInt32
    }

    let front: Int32
    let epoch: UInt64
    private let visible: Bool
    private let obstructions: Set<Obstruction>

    init(target: InteractionTarget, front: Int32, epoch: UInt64, windows: [Window]) {
        self.front = front
        self.epoch = epoch
        visible = windows.contains { $0.id == target.windowID && $0.pid == target.pid }
        var owned: [Window] = []
        var above: Set<Obstruction> = []
        for window in windows {
            if window.pid == target.pid { owned.append(window) }
            if window.pid == front {
                for candidate in owned where candidate.frame.intersects(window.frame) {
                    above.insert(Obstruction(covering: candidate.id, covered: window.id))
                }
            }
        }
        obstructions = above
    }

    func interrupted(since original: Self) -> Bool {
        front != original.front || epoch != original.epoch || visible && !original.visible
            || !obstructions.isSubset(of: original.obstructions)
    }
}

enum WindowSafety {
    static func destination(in frame: CGRect, positionPercent: Int?) throws -> CGPoint? {
        guard let positionPercent else { return nil }
        guard (0...100).contains(positionPercent), frame.width > 1 else { throw Refusal.invalidRequest }
        return CGPoint(x: frame.minX + 0.5 + (frame.width - 1) * CGFloat(positionPercent) / 100, y: frame.midY)
    }

    static func sliderValue(min: Double, max: Double, percent: Int) throws -> Double? {
        guard (0...100).contains(percent) else { throw Refusal.invalidRequest }
        guard min.isFinite, max.isFinite, max > min else { return nil }
        let span = max - min
        guard span.isFinite else { return nil }
        if percent == 0 { return min }
        if percent == 100 { return max }
        let value = min + span * Double(percent) / 100.0
        return value.isFinite ? value : nil
    }

    static func sliderTarget(_ text: String, min: Double, max: Double) throws -> Double {
        guard min.isFinite, max.isFinite, max > min, let value = Double(text), value.isFinite, (min...max).contains(value) else {
            throw Refusal.invalidRequest
        }
        return value
    }

    static func requireBackground(_ target: InteractionTarget, frontPID: Int32?) throws {
        guard let frontPID, frontPID > 0 else { throw Refusal.unverified }
        guard frontPID != target.pid else { throw Refusal.userTakeover }
    }

    static func allowedApp(_ bundleID: String) -> Bool {
        let id = bundleID.lowercased()
        let denied = ["com.apple.systempreferences", "com.apple.keychainaccess", "com.apple.securityagent", "com.apple.loginwindow",
                      "com.1password", "com.bitwarden", "com.dashlane", "app.ycoding", "com.google.chrome", "org.chromium",
                      "com.apple.safari", "com.apple.safaritechnologypreview", "com.apple.safariviewservice",
                      "org.mozilla.firefox", "org.mozilla.firefoxdeveloperedition", "org.mozilla.nightly", "com.microsoft.edgemac",
                      "com.brave.browser", "com.operasoftware.opera", "com.operasoftware.operagx", "com.vivaldi.vivaldi",
                      "company.thebrowser.browser", "company.thebrowser.dia", "com.duckduckgo.macos.browser", "org.torproject.torbrowser",
                      "com.kagi.kagimacos", "app.zen-browser", "org.mozilla.zen", "io.gitlab.librewolf-community", "com.openai.atlas", "ai.perplexity.comet",
                      "com.apple.terminal", "com.googlecode.iterm2", "dev.warp", "com.mitchellh.ghostty", "net.kovidgoyal.kitty",
                      "org.alacritty", "com.github.wez.wezterm"]
        return !id.isEmpty && !denied.contains { id == $0 || id.hasPrefix($0 + ".") }
    }

    static func label(_ text: String) -> String {
        let clean = OverlayShape.sanitized(text.split(whereSeparator: \.isWhitespace).joined(separator: " "))
        return String(clean.unicodeScalars.prefix(256)).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static func compact(_ text: String) -> String {
        text.lowercased().filter { $0.isLetter || $0.isNumber }
    }

    static func screen(role: String, subrole: String, names: [String]) throws {
        if [role, subrole].contains(where: { ["AXSheet", "AXDialog", "AXSystemDialog", "AXPopover"].contains($0) }) {
            throw Refusal.dialog
        }
        if names.contains(where: { compact($0).contains("captcha") }) { throw Refusal.captcha }
        guard !sensitive(role: role, description: ""), !sensitive(role: subrole, description: ""),
              !names.contains(where: { sensitive(role: role, description: $0) }) else { throw Refusal.sensitive }
        if role == "AXWebArea" || subrole == "AXWebArea" { throw Refusal.unsupported }
    }

    static func sensitive(role: String, description: String) -> Bool {
        let role = role.lowercased()
        let text = description.lowercased()
        let compact = Self.compact(text)
        if role == "axtextfield" || role == "axtextarea" {
            if text.split(whereSeparator: { !$0.isLetter }).contains("pin") || compact.hasPrefix("pin")
                || ["cvv", "cvc", "passphrase", "secret", "token"].contains(where: { compact.contains($0) }) { return true }
        }
        if text.split(whereSeparator: { !$0.isLetter }).contains(where: { ["cvv", "cvc", "secret", "token"].contains($0) }) { return true }
        if text.contains(where: \.isNumber), text.split(whereSeparator: { !$0.isLetter }).contains("pin") { return true }
        return role.contains("secure") || ["password", "passcode", "passkey", "credential", "captcha", "securitycode",
                                          "verificationcode", "onetime", "twofactor", "otp", "creditcard", "cardnumber",
                                          "apikey", "secretkey", "recoverycode", "bankaccount", "payment", "passphrase",
                                          "accesstoken", "refreshtoken", "privatekey", "bearer"].contains { compact.contains($0) }
    }

    static func canReplace(role: String, subrole: String, description: String, enabled: Bool, writable: Bool) -> Bool {
        (role == "AXTextField" || role == "AXTextArea") && enabled && writable
            && (subrole.isEmpty || subrole == "AXSearchField")
            && !description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !sensitive(role: role, description: description)
    }

    static func replaceText(role: String, label: String, observed: String, value: String, confirmed: Bool,
                            read: () -> String?, write: (String) throws -> Void) throws {
        let search = role == "AXTextField" && ["search", "filter", "find"].contains(label.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
        guard observed.isEmpty || search || confirmed else { throw Refusal.confirmationRequired }
        guard let before = read(), before.utf8.elementsEqual(observed.utf8) else { throw Refusal.staleRevision }
        try write(value)
        guard let after = read() else { throw Refusal.uncertain }
        if after.utf8.elementsEqual(value.utf8) { return }
        throw after.utf8.elementsEqual(before.utf8) ? Refusal.foregroundRequired : Refusal.uncertain
    }

    static func isWindowManagementControl(role: String, subrole: String, names: [String], actions: [String]) -> Bool {
        if actions.contains("AXRaise") || actions.contains("AXActivate") { return true }
        if ["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"].contains(subrole) { return true }
        if role == "AXTextField" || role == "AXTextArea" { return false }
        let windowActions = ["bringtofront", "bringalltofront", "bringwindowtofront", "raisewindow", "activatewindow", "focuswindow",
                             "showwindow", "newwindow", "openwindow", "zoomwindow", "minimizewindow", "closewindow", "fullscreen",
                             "showinfinder", "revealinfinder", "openin", "switchdesktop", "movetospace", "movetodesktop",
                             "openbrowser", "openlink", "newtab", "opentab", "switchspace", "quitapp", "hideapp", "activateapp"]
        return names.contains { name in
            let label = compact(name)
            return ["activate", "raise", "focus", "minimize", "quit", "unhide"].contains(label) || windowActions.contains { label.contains($0) }
        }
    }

    static let pressRoles: Set<String> = ["AXButton", "AXCheckBox", "AXRadioButton", "AXDisclosureTriangle", "AXSwitch", "AXToggleButton"]

    static func canPress(role: String, subrole: String, names: [String], enabled: Bool, actions: [String]) -> Bool {
        guard enabled, actions.contains("AXPress"), pressRoles.contains(role), !names.isEmpty,
              !["AXMenu", "AXMenuButton", "AXLink", "AXWebArea"].contains(subrole),
              (try? screen(role: role, subrole: subrole, names: names)) != nil,
              !isWindowManagementControl(role: role, subrole: subrole, names: names, actions: actions) else { return false }
        return names.allSatisfy { !label($0).trimmingCharacters(in: CharacterSet(charactersIn: "-_ ")).isEmpty }
    }
}
