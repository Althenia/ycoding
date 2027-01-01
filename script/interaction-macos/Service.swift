import AppKit
import ApplicationServices
import LocalAuthentication
import Security

private let frameLimit = 1_048_576

enum Operation: String, Decodable, Sendable {
    case hello, inventory, launch, choose, attach, authorize, confirmIsolated, bindIsolated
    case observe, perform, preview, resume, detach
    case fence, block, inhibit, present, recognize, stream, frame, status, reveal, metrics

    static let live: Set<Operation> = [.fence, .block, .inhibit, .present, .recognize, .stream, .frame, .status, .reveal, .metrics]
}

struct Command: Decodable, Sendable {
    let id: UInt32
    let generation: UUID
    let operation: Operation
    let ownerPID: Int32?
    let bundleID: String?
    let version: Int?
    let maxVersion: Int?
    let control: String?
    let intent: UInt64?
    let stoppedAt: UInt64?
    let capturedAt: UInt64?
    let scope: String?
    let visual: String?
    let fps: Double?
    let enabled: Bool?
    let until: Int64?
    let status: PillStatus?
    let after: UInt64?
    let overlay: OverlayRequest?
    let target: InteractionTarget?
    let lease: UUID?
    let revision: String?
    let action: String?
    let controlID: String?
    let text: String?
    let deltaY: Int?
    let key: String?
    let positionPercent: Int?
    let destructive: Bool?
    let authorization: UUID?
    let isolated: IsolatedConsentRequest?
    let candidateID: UUID?
    let choices: WindowChoiceRequest?
}

private enum Consent: String, Encodable {
    case approved, denied
}

protocol OwnerAuthentication: AnyObject {
    @MainActor var runtime: Bool { get }
    @MainActor func confirm(_ reason: String) async throws
    @MainActor func cancel()
}

final class DeviceOwnerAuthentication: OwnerAuthentication {
    private var context: LAContext?

    @MainActor lazy var runtime: Bool = {
        var token = audit_token_t()
        var size = socklen_t(MemoryLayout.size(ofValue: token))
        guard getsockopt(STDIN_FILENO, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &size) == 0,
              size == MemoryLayout.size(ofValue: token) else { return false }
        let data = withUnsafeBytes(of: &token) { Data($0) }
        let attributes = [kSecGuestAttributeAudit as String: data] as CFDictionary
        let rule = #"identifier "app.ycoding.runtime" and certificate leaf = H"f1e7c84dcbf980e9bfd3aa046f56111796a7d363""# as CFString
        var code: SecCode?
        var requirement: SecRequirement?
        guard SecCodeCopyGuestWithAttributes(nil, attributes, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(rule, [], &requirement) == errSecSuccess, let requirement else { return false }
        return SecCodeCheckValidity(code, [], requirement) == errSecSuccess
    }()

    @MainActor func confirm(_ reason: String) async throws {
        let auth = LAContext()
        auth.touchIDAuthenticationAllowableReuseDuration = 0
        auth.localizedCancelTitle = "Cancel"
        context = auth
        defer {
            auth.invalidate()
            if context === auth { context = nil }
        }
        do {
            guard try await auth.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) else { throw Refusal.notAuthorized }
        } catch { throw Refusal.notAuthorized }
    }

    @MainActor func cancel() {
        context?.invalidate()
        context = nil
    }
}

final class LiveGate: @unchecked Sendable {
    private let lock = NSLock()
    private var protocolVersion = 3
    private var lease: UUID?
    private var intents = IntentGate()
    private var barrier = InputBarrier()
    private var inhibition: UInt64 = 0

    var version: Int {
        get { lock.withLock { protocolVersion } }
        set { lock.withLock { protocolVersion = newValue } }
    }

    func bind(_ lease: UUID) -> (IntentGate, InputBarrier) {
        lock.withLock {
            self.lease = lease
            intents = IntentGate()
            barrier = InputBarrier()
            return (intents, barrier)
        }
    }

    func supersede(_ lease: UUID) -> UInt64? {
        lock.withLock { lease == self.lease ? intents.supersede() : nil }
    }

    func fence(_ lease: UUID?, intent: UInt64?) {
        lock.withLock {
            guard let lease, lease == self.lease, let intent else { return }
            intents.raise(intent)
        }
    }

    func block(_ lease: UUID?) -> Bool {
        lock.withLock {
            guard let lease, lease == self.lease else { return false }
            barrier.block()
            inhibition &+= 1
            return true
        }
    }

    func inhibit(_ lease: UUID?, enabled: Bool, until: Int64?, now: Int64 = Int64(Date.now.timeIntervalSince1970 * 1000)) -> Bool {
        let scheduled = lock.withLock { () -> (InputBarrier, UInt64)? in
            guard let lease, lease == self.lease else { return nil }
            inhibition &+= 1
            barrier.inhibit(enabled && until.map { $0 > now } != false)
            return (barrier, inhibition)
        }
        guard let (barrier, token) = scheduled else { return false }
        if enabled, let until, until > now {
            DispatchQueue.global(qos: .userInteractive).asyncAfter(deadline: .now() + .milliseconds(Int(until - now))) { [weak self] in
                self?.lock.withLock {
                    guard self?.inhibition == token, self?.barrier === barrier else { return }
                    barrier.inhibit(false)
                }
            }
        }
        return true
    }
}

private struct Response: Encodable {
    var id: UInt32?
    let generation: UUID
    let state: String
    var code: Refusal?
    var lease: UUID?
    var targets: [TargetLabel]?
    var observation: WindowRead?
    var preview: WindowImage?
    var authorization: UUID?
    var consent: Consent?
    var selected: UUID?
    var candidateID: UUID?
    var reason: PauseReason?
    var version: Int?
    var sessionGrants: Bool?
    var capabilities: HelperCapabilities.Reply?
    var shown: Bool?
    var text: [RecognizedText]?
    var revision: String?
    var instruction: String?
    var enabled: Bool?
    var stoppedAt: UInt64?
    var blockedAt: UInt64?
    var frame: StreamFrame?
    var dropped: UInt64?
    var pictureRequiredAfter: UInt64?
    var at: UInt64?
    var quietUntil: UInt64?
    var requestID: UUID?
    var intent: UInt64?
    var visual: VisualCounts?
}

final class Output: @unchecked Sendable {
    private let queue = DispatchQueue(label: "app.ycoding.interaction.output")
    private let handle: FileHandle

    init(handle: FileHandle = .standardOutput) {
        self.handle = handle
    }

    fileprivate func send(_ response: Response, afterDispatch: Bool = false, valid: @escaping () -> Bool = { true }) {
        queue.async {
            let encoder = JSONEncoder()
            guard let data = try? encoder.encode(response), data.count < frameLimit else { _exit(1) }
            guard valid() else {
                if let id = response.id {
                    self.write(Response(id: id, generation: response.generation,
                        state: afterDispatch ? "uncertain" : "refused", code: afterDispatch ? .uncertain : .stopped))
                }
                return
            }
            self.write(data)
        }
    }

    private func write(_ response: Response) {
        guard let data = try? JSONEncoder().encode(response), data.count < frameLimit else { _exit(1) }
        write(data)
    }

    private func write(_ data: Data) {
        do {
            var line = data
            line.append(10)
            try handle.write(contentsOf: line)
        } catch { _exit(1) }
    }
}

private actor Worker {
    private var intents: IntentGate?

    func gate(_ intents: IntentGate?) { self.intents = intents }

    func run(_ command: Command, lease: UUID, target: InteractionTarget, fence: InteractionFence, watch: ForegroundWatch,
             attended: AttendedSession?) async throws -> Response {
        try fence.check(lease, target: target, revision: command.operation == .observe ? nil : command.revision)
        switch command.operation {
        case .observe:
            let observation = try WindowHost.observe(target, mode: attended?.mode ?? .background) {
                try fence.check(lease, target: target)
            }
            try fence.observed(lease, target: target, revision: observation.revision)
            return Response(id: command.id, generation: command.generation, state: "ok", lease: lease, observation: observation)
        case .perform:
            guard let revision = command.revision, let action = command.action else { throw Refusal.invalidRequest }
            if let attended {
                let verify = {
                    try fence.check(lease, target: target)
                    try WindowHost.verifyTarget(target)
                }
                _ = try attended.perform(intent: command.intent, capturedAt: command.capturedAt, check: { try fence.dispatch(lease, target: target, revision: revision) }) { admit in
                    try WindowHost.perform(target, revision: revision, controlID: command.controlID, action: action,
                        text: command.text, deltaY: command.deltaY, positionPercent: command.positionPercent, key: command.key,
                        confirmed: command.authorization != nil, mode: attended.mode, admit: admit, verify: verify)
                }
                do { try verify() } catch { throw Refusal.uncertain }
                return Response(id: command.id, generation: command.generation, state: "ok", lease: lease)
            }
            if let intent = command.intent { try intents?.admit(intent) }
            let cursor = try await watch.perform(admit: {
                try fence.dispatch(lease, target: target, revision: revision)
            }, check: {
                try fence.check(lease, target: target)
                try WindowHost.verifyTarget(target)
            }) { admit, verify in
                try WindowHost.perform(target, revision: revision, controlID: command.controlID, action: action,
                    text: command.text, deltaY: command.deltaY, positionPercent: command.positionPercent, key: command.key,
                    confirmed: command.authorization != nil, admit: admit, verify: verify)
            }
            do {
                if let cursor { try fence.positionCursor(lease, target: target, at: cursor) }
                try fence.check(lease, target: target)
            } catch { throw Refusal.uncertain }
            return Response(id: command.id, generation: command.generation, state: "ok", lease: lease)
        default: throw Refusal.invalidRequest
        }
    }

    func preview(lease: UUID, target: InteractionTarget, fence: InteractionFence) async throws -> (frame: WindowImage, verify: PreviewFence) {
        try await fence.capture(lease, target: target) { verify in
            try await WindowHost.preview(target, cursor: fence.cursor(lease, target: target), verify: verify)
        }
    }

    func recognize(lease: UUID, target: InteractionTarget, revision: String, fence: InteractionFence) async throws -> [RecognizedText] {
        try fence.check(lease, target: target, revision: revision)
        return try await Visual.recognize(target) { try fence.check(lease, target: target, revision: revision) }
    }

    func frame(lease: UUID, target: InteractionTarget, revision: String, controlID: String, fence: InteractionFence) throws -> CGRect {
        try fence.check(lease, target: target, revision: revision)
        let frame = try WindowHost.controlFrame(target, revision: revision, controlID: controlID)
        try fence.check(lease, target: target, revision: revision)
        return frame
    }
}

@MainActor
final class Service {
    private struct Binding {
        let lease: UUID
        let target: InteractionTarget
        let generation: UUID
        let watch: ForegroundWatch
        let mode: ControlMode
        let barrier: InputBarrier
        let attended: AttendedSession?
        let overlay: LiveOverlay?
        let input: AttendedWatch?
        let inputGuard: InputGuard
        var stream: FrameStream?
        var visual = VisualRoute.off
    }

    private struct Confirmation {
        let id: UUID
        let lease: UUID
        let target: InteractionTarget
        let revision: String
        let action: String
        let controlID: String
        let text: String?
        let key: String?
        let positionPercent: Int?
        let destructive: Bool?
        let expiry: ContinuousClock.Instant

        func matches(_ command: Command) -> Bool {
            id == command.authorization && lease == command.lease && target == command.target && revision == command.revision
                && action == command.action && controlID == command.controlID && text == command.text
                && key == command.key && positionPercent == command.positionPercent && destructive == command.destructive && expiry > .now
        }
    }

    private let fence: InteractionFence
    private let output: Output
    private let gate: LiveGate
    private let authentication: OwnerAuthentication
    private let picking: WindowPicking
    private let ownerPID: pid_t
    private let worker = Worker()
    private var binding: Binding?
    private var authenticating = false
    private var monitoring: Timer?
    private var confirmation: Confirmation?
    private var isolated = IsolatedConsentFence()
    private var isolatedChannel = false
    private var isolatedPill = false
    private var launchRequested = false
    private(set) var pill: LivePill?
    private let meter = VisualMeter()
    private var chooserUsed = false
    private var choosing = false
    private var attached = false
    private var connection: UUID?
    private var lastUserInput: UInt64 = 0
    private let placement: (InteractionTarget) -> WindowPlacement?

    init(fence: InteractionFence, output: Output, gate: LiveGate, authentication: OwnerAuthentication, picking: WindowPicking,
         ownerPID: pid_t, placement: @escaping (InteractionTarget) -> WindowPlacement? = WindowHost.placement) {
        self.placement = placement
        self.fence = fence
        self.output = output
        self.gate = gate
        self.authentication = authentication
        self.picking = picking
        self.ownerPID = ownerPID
    }

    func accept(_ command: Command) async {
        do {
            if choosing
                || isolatedChannel && command.operation != .confirmIsolated && command.operation != .bindIsolated {
                throw Refusal.invalidRequest
            }
            switch command.operation {
            case .hello:
                connection = command.generation
                let version = gate.version
                output.send(Response(id: command.id, generation: command.generation, state: "ok", version: version,
                    sessionGrants: authentication.runtime,
                    capabilities: HelperCapabilities.negotiate(version).flatMap { version >= 4 ? $0 : nil }
                        .map { $0.reply(accessibility: AXIsProcessTrusted(), screenRecording: CGPreflightScreenCaptureAccess()) }))
            case .inventory, .launch:
                guard !chooserUsed, !attached, binding == nil else { throw Refusal.invalidRequest }
                let labels: [TargetLabel]
                if command.operation == .launch {
                    guard authentication.runtime, gate.version >= 4, !launchRequested, let bundle = command.bundleID,
                          command.target == nil, command.lease == nil else { throw Refusal.notAuthorized }
                    launchRequested = true
                    labels = try await launch(bundle)
                } else {
                    labels = try await Task.detached { try WindowHost.inventory(bundleID: command.bundleID) }.value
                }
                output.send(Response(id: command.id, generation: command.generation, state: "ok", targets: labels))
            case .choose:
                guard authentication.runtime else { throw Refusal.notAuthorized }
                guard !chooserUsed, !attached, binding == nil else { throw Refusal.invalidRequest }
                chooserUsed = true
                choosing = true
                defer { choosing = false }
                let selected = await choose(command.choices)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", selected: selected))
            case .attach:
                guard authentication.runtime else { throw Refusal.notAuthorized }
                guard !attached, binding == nil, let target = command.target, let mode = ControlMode(wire: command.control) else {
                    throw Refusal.invalidRequest
                }
                attached = true
                try await attach(target, command: command, mode: mode)
            case .fence:
                return
            case .block:
                if let lease = command.lease { stop(lease, report: false, announce: true) }
            case .present:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation,
                      let overlay = active.overlay, let request = command.overlay else { throw Refusal.stopped }
                guard pillVisible else { stop(lease); throw Refusal.stopped }
                if request.kind == "clear" {
                    if let id = request.id { overlay.clear(id: id) } else { overlay.clear() }
                    output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, shown: false))
                    return
                }
                guard let revision = command.revision, request.controlID != nil || request.points?.isEmpty == false else { throw Refusal.invalidRequest }
                var frame: CGRect?
                if let controlID = request.controlID {
                    frame = try await worker.frame(lease: lease, target: active.target, revision: revision, controlID: controlID, fence: fence)
                }
                try fence.check(lease, target: active.target, revision: revision)
                guard let placement = placement(active.target) else { throw Refusal.targetChanged }
                let shapes = try OverlayLayout.shapes(kind: request.kind, control: frame, label: request.label, points: request.points,
                                                      in: placement.bounds.size)
                let anchor = try OverlayAnchor(placement: placement, revision: revision, shapes: shapes)
                try fence.check(lease, target: active.target, revision: revision)
                let shown = overlay.show(anchor, id: request.id, expiresMs: request.expiresMs)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, shown: shown))
            case .recognize:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation,
                      let revision = command.revision else { throw Refusal.stopped }
                guard (command.visual.map { VisualRoute(wire: $0) } ?? active.visual) != .off else { throw Refusal.notAuthorized }
                let lines = try await worker.recognize(lease: lease, target: active.target, revision: revision, fence: fence)
                meter.recognized()
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, text: lines, revision: revision)) {
                    [fence] in (try? fence.check(lease, target: active.target, revision: revision)) != nil
                }
            case .stream:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation
                else { throw Refusal.stopped }
                guard active.mode != .background else { throw Refusal.unsupported }
                try fence.check(lease, target: active.target)
                active.stream?.stop()
                binding?.stream = nil
                let route = VisualRoute(wire: command.visual)
                let scope = command.scope ?? "window"
                binding?.visual = route
                try meter.start(route, scope: scope)
                let stream = try await FrameStream.start(active.target, scope: scope, fps: command.fps ?? 10)
                guard binding?.lease == lease, (try? fence.check(lease, target: active.target)) != nil else {
                    stream.stop()
                    throw Refusal.stopped
                }
                binding?.stream = stream
                active.inputGuard.streaming = true
                active.inputGuard.requirePicture(after: stream.startedAt)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease))
            case .frame:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation,
                      let stream = active.stream else { throw Refusal.stopped }
                try fence.check(lease, target: active.target, whilePaused: true)
                let after = command.after
                let route = active.visual
                let image = await Task.detached(priority: .userInitiated) { stream.slot.latest(after: after) }.value
                guard binding?.lease == lease, binding?.stream === stream else { throw Refusal.stopped }
                let frame = meter.deliver(image, route: route)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, frame: frame,
                                     dropped: stream.slot.dropped, pictureRequiredAfter: active.inputGuard.pictureRequiredAfter)) { [fence] in
                    (try? fence.check(lease, target: active.target, whilePaused: true)) != nil
                }
            case .confirmIsolated:
                guard !chooserUsed, !attached, binding == nil else { throw Refusal.invalidRequest }
                let consent = await confirmIsolated(command.isolated, generation: command.generation)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", consent: consent, candidateID: command.isolated?.candidateID))
            case .bindIsolated:
                guard isolatedChannel, let candidateID = command.candidateID, let lease = command.lease,
                      WindowHost.awake(), isolatedPill, pillVisible,
                      isolated.bind(candidateID: candidateID, lease: lease, now: Int64(Date.now.timeIntervalSince1970 * 1000)) else {
                    throw Refusal.notAuthorized
                }
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, candidateID: candidateID))
            case .resume:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation,
                      pillVisible else { throw Refusal.stopped }
                try fence.resume(lease, target: active.target)
                active.watch.reset()
                active.barrier.resume()
                pill?.resume()
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease))
            case .detach:
                guard let lease = command.lease else { throw Refusal.invalidRequest }
                stop(lease, report: false)
                output.send(Response(id: command.id, generation: command.generation, state: "ok"))
            case .inhibit:
                return
            case .status:
                guard let status = command.status, status.sanitized != nil else { throw Refusal.invalidRequest }
                if let lease = command.lease {
                    guard let active = binding, active.lease == lease, active.generation == command.generation else { throw Refusal.stopped }
                }
                let shown = try ensurePill()
                shown.apply(status)
                if status.phase != .idle { shown.reveal() }
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: command.lease))
            case .reveal:
                try ensurePill().reveal()
                output.send(Response(id: command.id, generation: command.generation, state: "ok"))
            case .metrics:
                output.send(Response(id: command.id, generation: command.generation, state: "ok", visual: meter.counts))
            case .authorize, .observe, .perform, .preview:
                guard let lease = command.lease, let target = command.target, let active = binding,
                      active.lease == lease, active.generation == command.generation else { throw Refusal.stopped }
                guard pillVisible else {
                    stop(lease)
                    throw Refusal.stopped
                }
                if active.mode == .showMe, command.operation == .authorize || command.operation == .perform { throw Refusal.readOnly }
                if command.operation == .authorize {
                    try await authorize(command, lease: lease, target: target)
                    return
                }
                if command.operation == .preview {
                    let preview = try await worker.preview(lease: lease, target: target, fence: fence)
                    guard pillVisible else { stop(lease); throw Refusal.stopped }
                    output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, preview: preview.frame)) {
                        (try? preview.verify()) != nil
                    }
                    return
                }
                if command.operation == .perform, !["scroll", "replaceText"].contains(command.action) || command.destructive == true || command.authorization != nil {
                    guard confirmation?.matches(command) == true else { throw Refusal.confirmationRequired }
                    confirmation = nil
                }
                pill?.acting(command.operation == .perform)
                let response = try await worker.run(command, lease: lease, target: target, fence: fence, watch: active.watch,
                                                    attended: active.attended)
                if let overlay = active.overlay, command.operation == .perform || response.observation?.revision != overlay.revision {
                    overlay.clear()
                }
                output.send(response, afterDispatch: command.operation == .perform) { [fence] in
                    (try? fence.check(lease, target: target)) != nil
                }
            }
        } catch {
            let code = error as? Refusal ?? .unavailable
            let cause: Refusal = binding?.mode == .background && code == .userTakeover ? .foregroundRequired : code
            if let lease = command.lease, let reason = PauseReason(cause), pause(lease, reason: reason, operation: command.operation) {
                output.send(Response(id: command.id, generation: command.generation, state: "paused", lease: lease, reason: reason))
                return
            }
            if let lease = command.lease, code == .targetChanged || code == .permissionMissing {
                stop(lease)
            }
            output.send(Response(id: command.id, generation: command.generation, state: code == .uncertain ? "uncertain" : "refused", code: code))
            if let lease = command.lease, code == .uncertain { stop(lease) }
        }
    }

    private func pause(_ lease: UUID, reason: PauseReason, operation: Operation) -> Bool {
        guard [.authorize, .observe, .perform].contains(operation), let active = binding, active.lease == lease,
              (try? fence.pause(lease, target: active.target, reason: reason)) != nil else { return false }
        confirmation = nil
        active.overlay?.clear()
        active.stream?.stop()
        binding?.stream = nil
        pill?.pause(reason)
        return true
    }

    private func inputEffect(_ lease: UUID, _ effect: InputEffect) {
        guard let active = binding, active.lease == lease else { return }
        switch effect {
        case .none: return
        case .stopControl: stop(lease)
        case .takeover, .protected:
            let reason: PauseReason = if case .protected(let reason) = effect { reason } else { .userTakeover }
            active.barrier.yieldToUser()
            guard (try? fence.check(lease, target: active.target)) != nil, pause(lease, reason: reason, operation: .perform) else { return }
            output.send(Response(generation: active.generation, state: "paused", lease: lease, reason: reason))
        }
    }

    private func physicalInput(_ lease: UUID, _ kind: InputGuard.Kind) {
        guard let active = binding, active.lease == lease else { return }
        active.inputGuard.trip()
        let at = UInt64(Date.now.timeIntervalSince1970 * 1000)
        guard at >= lastUserInput + 100 else { return }
        lastUserInput = at
        output.send(Response(generation: active.generation, state: "userInput", lease: lease, at: at,
                             quietUntil: at + UInt64(active.inputGuard.quiet.period(kind) * 1000)))
    }

    func shortcut() {
        guard let panel = try? ensurePill() else { return }
        panel.reveal()
        if binding == nil, let connection {
            output.send(Response(generation: connection, state: "shortcut"))
        }
    }

    private var pillVisible: Bool { pill?.visible == true }

    private func ensurePill() throws -> LivePill {
        if let pill { return pill }
        try HelperMain.preparePanels()
        let created = LivePill(actions: LivePill.Actions(
            stop: { [weak self] in self?.stopFromPill() },
            pause: { [weak self] in self?.pauseFromPill() },
            resume: { [weak self] in self?.resumeFromPill() },
            stopAction: { [weak self] in self?.stopActionFromPill() },
            takeOver: { [weak self] in self?.pauseFromPill() },
            voice: { [weak self] enabled in self?.notice("voice", enabled: enabled) },
            submit: { [weak self] text in self?.submit(text) },
            draw: { [weak self] enabled in self?.draw(enabled) },
            undo: { [weak self] in self?.binding?.overlay?.undo() },
            clearDrawing: { [weak self] in self?.clearDrawing() },
            settings: { [weak self] in self?.notice("settings") }))
        pill = created
        return created
    }

    private func notice(_ state: String, enabled: Bool? = nil, instruction: String? = nil, requestID: UUID? = nil, intent: UInt64? = nil) {
        guard let generation = binding?.generation ?? connection else { return }
        output.send(Response(generation: generation, state: state, lease: binding?.lease, instruction: instruction, enabled: enabled,
                             requestID: requestID, intent: intent))
    }

    private func submit(_ text: String) {
        notice(binding == nil ? "request" : "steer", instruction: text, requestID: UUID())
    }

    private func stopFromPill() {
        if let lease = binding?.lease { stop(lease, announce: true) } else if isolatedPill, let generation = connection { stopIsolated(generation) }
    }

    private func stopActionFromPill() {
        guard let active = binding, active.attended != nil, let intent = gate.supersede(active.lease) else { return }
        active.overlay?.clear()
        notice("stopAction", intent: intent)
    }

    private func pauseFromPill() {
        guard let active = binding else { return }
        active.barrier.yieldToUser()
        active.inputGuard.trip()
        guard pause(active.lease, reason: .userTakeover, operation: .perform) else { return }
        output.send(Response(generation: active.generation, state: "paused", lease: active.lease, reason: .userTakeover))
    }

    private func resumeFromPill() {
        guard let active = binding, pillVisible, (try? fence.resume(active.lease, target: active.target)) != nil else { return }
        active.watch.reset()
        active.barrier.resume()
        pill?.resume()
        output.send(Response(generation: active.generation, state: "resumed", lease: active.lease))
    }

    private func draw(_ enabled: Bool) {
        guard let active = binding, let overlay = active.overlay else { return }
        if enabled {
            guard overlay.beginPen() else { return }
        } else {
            overlay.endPen()
        }
    }

    private func clearDrawing() {
        guard let active = binding, let overlay = active.overlay else { return }
        overlay.clear()
        notice("drawingCleared")
    }

    private func choose(_ request: WindowChoiceRequest?) async -> UUID? {
        guard let request, binding == nil, !authenticating, WindowHost.awake(),
              request.valid(now: Int64(Date.now.timeIntervalSince1970 * 1000)) else { return nil }
        let options = request.windows.compactMap { window -> (UUID, String)? in
            guard let identity = try? WindowHost.consentDescription(window.target) else { return nil }
            return (window.id, "\(safeLabel(identity.app)) · Window \(window.target.windowID) — \(safeLabel(identity.title))")
        }
        guard let selected = await picking.pick(request, options: options),
              let target = request.selection(selected, now: Int64(Date.now.timeIntervalSince1970 * 1000)),
              (try? WindowHost.verifyTarget(target)) != nil else { return nil }
        return selected
    }

    private func confirmIsolated(_ request: IsolatedConsentRequest?, generation: UUID) async -> Consent {
        guard WindowHost.awake(), binding == nil, !authenticating || isolatedChannel, let request else { return .denied }
        isolatedChannel = true
        guard isolated.begin(request, now: Int64(Date.now.timeIntervalSince1970 * 1000)) else {
            stopIsolated(generation)
            return .denied
        }
        guard (try? await authenticate("Allow YCoding to open isolated Chrome at \(request.url)")) != nil,
              WindowHost.awake(), request.valid(now: Int64(Date.now.timeIntervalSince1970 * 1000)),
              URLComponents(string: request.url)?.host?.isEmpty == false else {
            _ = isolated.stop()
            return .denied
        }
        guard let panel = try? ensurePill() else {
            _ = isolated.stop()
            return .denied
        }
        isolatedPill = true
        panel.bind(.background)
        let shown = await panel.show()
        guard isolated.finish(request, visible: shown && panel.visible && WindowHost.awake(), now: Int64(Date.now.timeIntervalSince1970 * 1000)) else {
            stopIsolated(generation)
            return .denied
        }
        let timer = Timer(timeInterval: 0.2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if !self.pillVisible || !WindowHost.awake()
                    || !self.isolated.live(now: Int64(Date.now.timeIntervalSince1970 * 1000)) {
                    self.stopIsolated(generation)
                }
            }
        }
        monitoring = timer
        RunLoop.main.add(timer, forMode: .common)
        return .approved
    }

    private func stopIsolated(_ generation: UUID) {
        let id = isolated.stop()
        authentication.cancel()
        monitoring?.invalidate()
        monitoring = nil
        if isolatedPill { pill?.unbind(announce: id != nil) }
        isolatedPill = false
        if let id { output.send(Response(generation: generation, state: "stopped", lease: id)) }
    }

    private func launch(_ bundle: String) async throws -> [TargetLabel] {
        guard bundle.utf8.count <= 256, bundle.range(of: #"^[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+$"#, options: .regularExpression) != nil,
              WindowSafety.allowedApp(bundle), WindowHost.awake() else { throw Refusal.invalidRequest }
        guard AXIsProcessTrusted() else { throw Refusal.permissionMissing }
        if NSRunningApplication.runningApplications(withBundleIdentifier: bundle).contains(where: { !$0.isTerminated }) {
            return try await Task.detached { try WindowHost.inventory(bundleID: bundle) }.value
        }
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundle),
              url.isFileURL, url.pathExtension == "app", Bundle(url: url)?.bundleIdentifier == bundle,
              let focus = try? FocusBaseline(pid: nil) else { throw Refusal.unavailable }
        let configuration = FocusBaseline.hiddenLaunch()
        configuration.allowsRunningApplicationSubstitution = false
        guard focus.intact, WindowHost.awake(), !Task.isCancelled else { throw Refusal.stopped }
        let application: NSRunningApplication
        do { application = try await NSWorkspace.shared.openApplication(at: url, configuration: configuration) }
        catch { throw Refusal.uncertain }
        let until = ContinuousClock.now.advanced(by: .seconds(3))
        let settled = ContinuousClock.now.advanced(by: .milliseconds(250))
        do {
            while true {
                guard application.bundleIdentifier == bundle, application.bundleURL?.standardizedFileURL == url.standardizedFileURL,
                      !application.isTerminated, !application.isActive, focus.intact, WindowHost.awake(), AXIsProcessTrusted(),
                      !Task.isCancelled else { throw Refusal.uncertain }
                if application.isFinishedLaunching && application.isHidden && ContinuousClock.now >= settled {
                    let labels = try await Task.detached { try WindowHost.inventory(bundleID: bundle) }.value
                        .filter { $0.target.pid == application.processIdentifier }
                    guard focus.intact, !application.isActive, application.isHidden, !application.isTerminated,
                          !Task.isCancelled, WindowHost.awake(), AXIsProcessTrusted() else { throw Refusal.uncertain }
                    if !labels.isEmpty || ContinuousClock.now >= until { return labels }
                }
                guard ContinuousClock.now < until else { throw Refusal.uncertain }
                try await Task.sleep(for: .milliseconds(60))
            }
        } catch { throw Refusal.uncertain }
    }

    private func attach(_ target: InteractionTarget, command: Command, mode: ControlMode) async throws {
        try WindowHost.verifyTarget(target)
        guard AXIsProcessTrusted() else { throw Refusal.permissionMissing }
        let focus = mode == .background ? try FocusBaseline(pid: nil) : nil
        let watch = ForegroundWatch(target)
        let lease = try fence.begin(target)
        do {
            let panel = try ensurePill()
            panel.bind(mode)
            guard await panel.show() else {
                panel.unbind(announce: false)
                throw Refusal.notAuthorized
            }
            do {
                guard focus?.intact != false else { throw Refusal.foregroundRequired }
                try WindowHost.verifyTarget(target)
                try fence.activate(lease, target: target, visible: panel.visible)
            } catch {
                panel.unbind(announce: false)
                throw error
            }
            let (intents, barrier) = gate.bind(lease)
            await worker.gate(intents)
            let overlay = mode == .background ? nil : LiveOverlay(target: target, placement: placement)
            overlay?.penChanged = { [weak self] enabled in
                self?.pill?.penChanged(enabled)
                self?.notice("pen", enabled: enabled)
            }
            let ycoding = Set(NSWorkspace.shared.runningApplications.filter { $0.bundleIdentifier?.hasPrefix("app.ycoding.") == true }
                .map(\.processIdentifier)).union([getpid(), ownerPID])
            let inputGuard = InputGuard()
            let input = overlay.map { overlay in
                AttendedWatch(target: target, mode: mode, ycoding: ycoding, overlay: overlay, physical: { [weak self] kind in
                    self?.physicalInput(lease, kind)
                }) { [weak self] effect in
                    self?.inputEffect(lease, effect)
                }
            }
            binding = Binding(lease: lease, target: target, generation: command.generation, watch: watch,
                              mode: mode, barrier: barrier,
                              attended: mode == .background ? nil : AttendedSession(target: target, mode: mode, barrier: barrier,
                                                                                    intents: intents, guard: inputGuard),
                              overlay: overlay, input: input, inputGuard: inputGuard)
            let timer = Timer(timeInterval: 0.25, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated { self?.checkBinding() }
            }
            RunLoop.main.add(timer, forMode: .common)
            monitoring = timer
            output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease)) { [fence] in
                (try? fence.check(lease, target: target)) != nil
            }
        } catch {
            fence.stop(lease)
            throw error
        }
    }

    private func authorize(_ command: Command, lease: UUID, target: InteractionTarget) async throws {
        guard let revision = command.revision, let controlID = command.controlID, let action = command.action else { throw Refusal.invalidRequest }
        switch action {
        case "press", "click", "replaceText": break
        case "drag":
            guard let percent = command.positionPercent, (0...100).contains(percent) else { throw Refusal.invalidRequest }
        case "key":
            guard let key = command.key, key == "left" || key == "right" else { throw Refusal.invalidRequest }
        default: throw Refusal.invalidRequest
        }
        try fence.check(lease, target: target, revision: revision)
        let mode = binding?.mode ?? .background
        _ = try await Task.detached { try WindowHost.confirm(target, revision: revision, controlID: controlID, action: action, mode: mode) }.value
        try WindowHost.verifyTarget(target)
        try fence.check(lease, target: target, revision: revision)
        let value = Confirmation(id: UUID(), lease: lease, target: target, revision: revision, action: action,
            controlID: controlID, text: command.text, key: command.key, positionPercent: command.positionPercent,
            destructive: command.destructive, expiry: .now.advanced(by: .seconds(60)))
        confirmation = value
        output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, authorization: value.id)) { [fence] in
            (try? fence.check(lease, target: target, revision: revision)) != nil
        }
    }

    private func authenticate(_ reason: String) async throws {
        guard !authenticating else { throw Refusal.busy }
        authenticating = true
        binding?.input?.suspended = true
        defer {
            authenticating = false
            binding?.input?.suspended = false
        }
        try await authentication.confirm(reason)
    }

    private func safeLabel(_ label: String) -> String {
        String(label.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) && $0.properties.generalCategory != .format })
    }

    private func checkBinding() {
        guard let active = binding else { return }
        let present: Bool
        do {
            try WindowHost.verifyTarget(active.target)
            present = true
        } catch { present = error as? Refusal == .sensitive }
        if !pillVisible || (try? fence.check(active.lease, target: active.target, whilePaused: true)) == nil
            || !present || !AXIsProcessTrusted() {
            stop(active.lease)
        } else if active.mode == .background, (try? fence.check(active.lease, target: active.target)) != nil,
                  let change = active.watch.idlePause() {
            let reason: PauseReason = change == .userTakeover ? .foregroundRequired : change
            guard pause(active.lease, reason: reason, operation: .observe) else { return }
            output.send(Response(generation: active.generation, state: "paused", lease: active.lease, reason: reason))
        }
    }

    private func stop(_ lease: UUID, report: Bool = true, announce: Bool = false) {
        _ = gate.block(lease)
        fence.stop(lease)
        guard let active = binding, active.lease == lease else { return }
        binding = nil
        confirmation = nil
        monitoring?.invalidate()
        monitoring = nil
        authentication.cancel()
        active.input?.stop()
        active.stream?.stop()
        active.inputGuard.trip()
        active.overlay?.penChanged = nil
        active.overlay?.close()
        pill?.unbind(announce: announce || report)
        if report { output.send(Response(generation: active.generation, state: "stopped", lease: lease)) }
    }
}

enum HelperMain {
    @MainActor
    static func startInBackground(_ app: NSApplication) -> Bool {
        if app.activationPolicy() != .prohibited { _ = app.setActivationPolicy(.prohibited) }
        return app.activationPolicy() == .prohibited && !app.isActive
    }

    @MainActor
    static func preparePanels() throws {
        let app = NSApplication.shared
        if app.activationPolicy() == .prohibited {
            _ = app.setActivationPolicy(.accessory)
            guard app.activationPolicy() == .accessory else { throw Refusal.unavailable }
            if app.isHidden { app.unhideWithoutActivation() }
        }
        guard app.activationPolicy() == .accessory else { throw Refusal.unavailable }
        guard !app.isActive else { throw Refusal.foregroundRequired }
    }

    @MainActor
    static func run(authentication: OwnerAuthentication, picking: WindowPicking) -> Never {
        let arguments = CommandLine.arguments.dropFirst()
        if arguments.first == "--computer-control" {
            Task { @MainActor in
                _exit(await runComputerControl(Array(arguments.dropFirst())))
            }
            dispatchMain()
        }
        UserDefaults.standard.set(true, forKey: "ScreenHighlightsSupported")
        if arguments.first == "--shortcut-agent" {
            guard arguments.count == 1 else { _exit(64) }
            ShortcutAgent.run()
        }
        if arguments.first == "--login-agent" {
            guard arguments.count == 2, let action = arguments.last else { _exit(64) }
            _exit(ShortcutAgent.manage(action))
        }
        guard arguments.count == 3, arguments.first == "--interaction",
              let ownerPID = arguments.last.flatMap(Int32.init), ownerPID > 1,
              let path = arguments.dropFirst().first, path.hasPrefix("/"), path.utf8.count < 104 else { _exit(64) }
        connectOwner(path, ownerPID: ownerPID)
        signal(SIGPIPE, SIG_IGN)
        let app = NSApplication.shared
        guard startInBackground(app) else { _exit(1) }
        let fence = InteractionFence()
        let output = Output()
        let gate = LiveGate()
        let service = Service(fence: fence, output: output, gate: gate, authentication: authentication, picking: picking,
            ownerPID: ownerPID)
        let summon = DistributedNotificationCenter.default().addObserver(forName: ShortcutAgent.notification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { service.shortcut() }
        }
        DispatchQueue.global(qos: .userInitiated).async {
            let owner = DispatchSource.makeProcessSource(identifier: ownerPID, eventMask: .exit)
            owner.setEventHandler { fence.stop(); _exit(0) }
            owner.resume()
            withExtendedLifetime(owner) {
                receive(from: STDIN_FILENO, ownerPID: ownerPID, fence: fence, gate: gate, output: output) { command in
                    Task { @MainActor in await service.accept(command) }
                }
            }
            fence.stop()
            _exit(0)
        }
        withExtendedLifetime(summon) { app.run() }
        _exit(0)
    }

    private static func connectOwner(_ path: String, ownerPID: Int32) {
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd > STDERR_FILENO else { _exit(1) }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        _ = withUnsafeMutableBytes(of: &address.sun_path) { bytes in
            path.withCString { strlcpy(bytes.baseAddress!.assumingMemoryBound(to: CChar.self), $0, bytes.count) }
        }
        let status = withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        var peer = pid_t(0)
        var length = socklen_t(MemoryLayout<pid_t>.size)
        guard status == 0, getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &peer, &length) == 0,
              length == MemoryLayout<pid_t>.size, peer == ownerPID,
              dup2(fd, STDIN_FILENO) == STDIN_FILENO, dup2(fd, STDOUT_FILENO) == STDOUT_FILENO else { _exit(1) }
        Darwin.close(fd)
    }

    static func receive(from input: Int32, ownerPID: Int32, fence: InteractionFence, gate: LiveGate, output: Output, handle: (Command) -> Void) {
        var bytes = [UInt8](repeating: 0, count: 4096)
        var line = Data()
        var generation: UUID?
        var lastID: UInt32 = 0
        let decoder = JSONDecoder()
        while true {
            let count = bytes.withUnsafeMutableBytes { read(input, $0.baseAddress, $0.count) }
            if count < 0 && errno == EINTR { continue }
            guard count > 0 else { break }
            for byte in bytes.prefix(count) {
                if byte != 10 {
                    guard line.count < frameLimit else { fence.stop(); _exit(1) }
                    line.append(byte)
                    continue
                }
                guard let command = try? decoder.decode(Command.self, from: line), command.id > lastID else { fence.stop(); _exit(1) }
                line.removeAll(keepingCapacity: true)
                lastID = command.id
                if let generation {
                    guard generation == command.generation, command.operation != .hello,
                          command.version == nil, command.maxVersion == nil, command.ownerPID == nil,
                          command.stoppedAt == nil || command.operation == .block || command.operation == .inhibit,
                          gate.version >= 4 || !Operation.live.contains(command.operation) && command.control == nil
                              && command.intent == nil && command.overlay == nil else { fence.stop(); _exit(1) }
                } else {
                    guard command.operation == .hello, command.ownerPID == ownerPID, command.version == 3,
                          (command.maxVersion ?? 3) >= 3 else { fence.stop(); _exit(1) }
                    gate.version = (command.maxVersion ?? 3) >= 4 ? 4 : 3
                    generation = command.generation
                }
                switch command.operation {
                case .fence:
                    gate.fence(command.lease, intent: command.intent)
                    continue
                case .block:
                    if gate.block(command.lease), let lease = command.lease {
                        fence.stop(lease)
                        if let stoppedAt = command.stoppedAt {
                            output.send(Response(generation: command.generation, state: "blocked", lease: lease,
                                stoppedAt: stoppedAt, blockedAt: clock_gettime_nsec_np(CLOCK_UPTIME_RAW)))
                        }
                    }
                case .inhibit:
                    let enabled = command.enabled == true
                    if gate.inhibit(command.lease, enabled: enabled, until: command.until), let lease = command.lease {
                        output.send(Response(generation: command.generation, state: "inhibited", lease: lease, enabled: enabled,
                            stoppedAt: command.stoppedAt, blockedAt: clock_gettime_nsec_np(CLOCK_UPTIME_RAW)))
                    }
                    continue
                case .detach:
                    if let lease = command.lease { fence.stop(lease) }
                default: break
                }
                handle(command)
            }
        }
    }
}
