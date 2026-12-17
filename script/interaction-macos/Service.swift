import AppKit
import ApplicationServices
import LocalAuthentication

private let frameLimit = 1_048_576

enum Operation: String, Decodable, Sendable {
    case hello, inventory, choose, attach, authorize, confirmIsolated, bindIsolated
    case observe, perform, preview, resume, detach
    case fence, block, present, recognize, stream, frame

    static let live: Set<Operation> = [.fence, .block, .present, .recognize, .stream, .frame]
}

struct Command: Decodable, Sendable {
    let id: UInt32
    let generation: UUID
    let operation: Operation
    let ownerPID: Int32?
    let version: Int?
    let maxVersion: Int?
    let control: String?
    let intent: UInt64?
    let stoppedAt: UInt64?
    let capturedAt: UInt64?
    let scope: String?
    let fps: Double?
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
    @MainActor func confirm(_ reason: String) async throws
    @MainActor func cancel()
}

final class DeviceOwnerAuthentication: OwnerAuthentication {
    private var context: LAContext?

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
            return true
        }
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
}

private final class Output: @unchecked Sendable {
    private let queue = DispatchQueue(label: "app.ycoding.interaction.output")

    func send(_ response: Response, afterDispatch: Bool = false, valid: @escaping () -> Bool = { true }) {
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
            try FileHandle.standardOutput.write(contentsOf: line)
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
            let observation = try WindowHost.observe(target, mode: attended?.mode ?? .background)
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
        let panel: ControlPanel
        let watch: ForegroundWatch
        let mode: ControlMode
        let barrier: InputBarrier
        let attended: AttendedSession?
        let overlay: LiveOverlay?
        let input: AttendedWatch?
        let prompt: PromptPill?
        let inputGuard: InputGuard
        var stream: FrameStream?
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
    private var isolatedPanel: ControlPanel?
    private var chooserUsed = false
    private var choosing = false
    private var attached = false
    private var connection: UUID?
    private var lastUserInput: UInt64 = 0

    fileprivate init(fence: InteractionFence, output: Output, gate: LiveGate, authentication: OwnerAuthentication, picking: WindowPicking,
                     ownerPID: pid_t) {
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
                    capabilities: HelperCapabilities.negotiate(version).flatMap { version >= 4 ? $0 : nil }
                        .map { $0.reply(accessibility: AXIsProcessTrusted(), screenRecording: CGPreflightScreenCaptureAccess()) }))
            case .inventory:
                guard !chooserUsed, !attached, binding == nil else { throw Refusal.invalidRequest }
                let labels = try await Task.detached { try WindowHost.inventory() }.value
                output.send(Response(id: command.id, generation: command.generation, state: "ok", targets: labels))
            case .choose:
                guard !chooserUsed, !attached, binding == nil else { throw Refusal.invalidRequest }
                chooserUsed = true
                choosing = true
                defer { choosing = false }
                let selected = await choose(command.choices)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", selected: selected))
            case .attach:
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
                guard active.panel.visible else { stop(lease); throw Refusal.stopped }
                if request.kind == "clear" {
                    overlay.clear()
                    active.panel.beam(toward: nil)
                    output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, shown: false))
                    return
                }
                guard let revision = command.revision, let controlID = request.controlID else { throw Refusal.invalidRequest }
                let frame = try await worker.frame(lease: lease, target: active.target, revision: revision, controlID: controlID, fence: fence)
                guard let placement = WindowHost.placement(active.target) else { throw Refusal.targetChanged }
                let shapes = try OverlayLayout.shapes(kind: request.kind, control: frame, label: request.label, in: placement.bounds.size)
                let anchor = try OverlayAnchor(placement: placement, revision: revision, shapes: shapes)
                try fence.check(lease, target: active.target, revision: revision)
                let shown = overlay.show(anchor)
                active.panel.beam(toward: overlay.focus)
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, shown: shown))
            case .recognize:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation,
                      let revision = command.revision else { throw Refusal.stopped }
                let lines = try await worker.recognize(lease: lease, target: active.target, revision: revision, fence: fence)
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
                let stream = try await FrameStream.start(active.target, scope: command.scope ?? "window", fps: command.fps ?? 10)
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
                let frame = await Task.detached(priority: .userInitiated) { stream.slot.latest(after: after) }.value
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
                      WindowHost.awake(), isolatedPanel?.visible == true,
                      isolated.bind(candidateID: candidateID, lease: lease, now: Int64(Date.now.timeIntervalSince1970 * 1000)) else {
                    throw Refusal.notAuthorized
                }
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, candidateID: candidateID))
            case .resume:
                guard let lease = command.lease, let active = binding, active.lease == lease, active.generation == command.generation,
                      active.panel.visible else { throw Refusal.stopped }
                try fence.resume(lease, target: active.target)
                active.watch.reset()
                active.barrier.resume()
                active.panel.resume()
                output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease))
            case .detach:
                guard let lease = command.lease else { throw Refusal.invalidRequest }
                stop(lease, report: false)
                output.send(Response(id: command.id, generation: command.generation, state: "ok"))
            case .authorize, .observe, .perform, .preview:
                guard let lease = command.lease, let target = command.target, let active = binding,
                      active.lease == lease, active.generation == command.generation else { throw Refusal.stopped }
                guard active.panel.visible else {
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
                    guard active.panel.visible else { stop(lease); throw Refusal.stopped }
                    output.send(Response(id: command.id, generation: command.generation, state: "ok", lease: lease, preview: preview.frame)) {
                        (try? preview.verify()) != nil
                    }
                    return
                }
                if command.operation == .perform, !["scroll", "replaceText"].contains(command.action) || command.destructive == true || command.authorization != nil {
                    guard confirmation?.matches(command) == true else { throw Refusal.confirmationRequired }
                    confirmation = nil
                }
                active.panel.acting(command.operation == .perform)
                defer { if binding?.lease == lease { active.panel.acting(false) } }
                let response = try await worker.run(command, lease: lease, target: target, fence: fence, watch: active.watch,
                                                    attended: active.attended)
                if command.operation == .perform { active.panel.applied() }
                if let overlay = active.overlay, command.operation == .perform || response.observation?.revision != overlay.revision {
                    overlay.clear()
                    active.panel.beam(toward: nil)
                }
                output.send(response, afterDispatch: command.operation == .perform) { [fence] in
                    (try? fence.check(lease, target: target)) != nil
                }
            }
        } catch {
            let code = error as? Refusal ?? .unavailable
            if let lease = command.lease, let reason = PauseReason(code), pause(lease, reason: reason, operation: command.operation) {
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
        active.panel.pause(reason)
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
        (binding?.panel ?? isolatedPanel)?.reveal()
        if let prompt = binding?.prompt {
            prompt.show()
        } else if let connection {
            output.send(Response(generation: connection, state: "shortcut"))
        }
    }

    private func resumeFromPanel(_ lease: UUID) {
        guard let active = binding, active.lease == lease, active.panel.visible,
              (try? fence.resume(lease, target: active.target)) != nil else { return }
        active.watch.reset()
        active.barrier.resume()
        active.panel.resume()
        output.send(Response(generation: active.generation, state: "resumed", lease: lease))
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
              URLComponents(string: request.url)?.host?.isEmpty == false,
              let panel = ControlPanel(stop: { [weak self] in self?.stopIsolated(generation) }) else {
            _ = isolated.stop()
            return .denied
        }
        isolatedPanel = panel
        let shown = await panel.show()
        guard isolated.finish(request, visible: shown && panel.visible && WindowHost.awake(), now: Int64(Date.now.timeIntervalSince1970 * 1000)) else {
            stopIsolated(generation)
            return .denied
        }
        let timer = Timer(timeInterval: 0.2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if self.isolatedPanel?.visible != true || !WindowHost.awake()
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
        isolatedPanel?.hide()
        isolatedPanel = nil
        if let id { output.send(Response(generation: generation, state: "stopped", lease: id)) }
    }

    private func attach(_ target: InteractionTarget, command: Command, mode: ControlMode) async throws {
        let description = try WindowHost.consentDescription(target)
        guard AXIsProcessTrusted() else { throw Refusal.permissionMissing }
        let lease = try fence.begin(target)
        let app = safeLabel(description.app)
        let title = safeLabel(description.title)
        let verb = switch mode {
        case .background: "observe and control"
        case .attended: "work with you in"
        case .showMe: "show you controls in"
        }
        do {
            try await authenticate("Allow YCoding to \(verb) \(app), window \(target.windowID): \(title)")
            try WindowHost.verifyTarget(target)
            guard let panel = ControlPanel(mode: mode, stop: { [weak self] in self?.stop(lease) },
                resume: { [weak self] in self?.resumeFromPanel(lease) }) else {
                throw Refusal.unavailable
            }
            guard await panel.show() else {
                panel.hide()
                throw Refusal.notAuthorized
            }
            do { try fence.activate(lease, target: target, visible: panel.visible) } catch {
                panel.hide()
                throw error
            }
            let (intents, barrier) = gate.bind(lease)
            await worker.gate(intents)
            let overlay = mode == .background ? nil : LiveOverlay(target: target)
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
            let generation = command.generation
            let prompt = mode == .background ? nil : PromptPill(submit: { [weak self] text in
                self?.output.send(Response(generation: generation, state: "steer", lease: lease, instruction: text))
            }, voice: { [weak self] enabled in
                self?.output.send(Response(generation: generation, state: "voice", lease: lease, enabled: enabled))
            })
            prompt?.show()
            binding = Binding(lease: lease, target: target, generation: command.generation, panel: panel, watch: ForegroundWatch(target),
                              mode: mode, barrier: barrier,
                              attended: mode == .background ? nil : AttendedSession(target: target, mode: mode, barrier: barrier,
                                                                                    intents: intents, guard: inputGuard),
                              overlay: overlay, input: input, prompt: prompt, inputGuard: inputGuard)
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
        let verb: String
        switch action {
        case "press", "click": verb = action
        case "replaceText": verb = "replace the value of"
        case "drag":
            guard let percent = command.positionPercent, (0...100).contains(percent) else { throw Refusal.invalidRequest }
            verb = "drag to \(percent)% on"
        case "key":
            guard let key = command.key, key == "left" || key == "right" else { throw Refusal.invalidRequest }
            verb = "move the caret \(key) in"
        default: throw Refusal.invalidRequest
        }
        try fence.check(lease, target: target, revision: revision)
        let mode = binding?.mode ?? .background
        let label = try await Task.detached { try WindowHost.confirm(target, revision: revision, controlID: controlID, action: action, mode: mode) }.value
        let app = try WindowHost.consentDescription(target).app
        try await authenticate("Allow YCoding to \(verb) \(safeLabel(label)) in \(safeLabel(app)), window \(target.windowID)")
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
        if !active.panel.visible || (try? fence.check(active.lease, target: active.target, whilePaused: true)) == nil
            || !present || !AXIsProcessTrusted() {
            stop(active.lease)
        } else if active.mode == .background, (try? fence.check(active.lease, target: active.target)) != nil,
                  let reason = active.watch.idlePause(), pause(active.lease, reason: reason, operation: .observe) {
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
        active.overlay?.close()
        active.prompt?.hide()
        if announce { active.panel.stopped() } else { active.panel.hide() }
        if report { output.send(Response(generation: active.generation, state: "stopped", lease: lease)) }
    }
}

enum HelperMain {
    @MainActor
    static func run(authentication: OwnerAuthentication, picking: WindowPicking) -> Never {
        let arguments = CommandLine.arguments.dropFirst()
        if arguments.first == "--computer-control" {
            Task { @MainActor in
                _exit(await runComputerControl(Array(arguments.dropFirst())))
            }
            dispatchMain()
        }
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
        _ = app.setActivationPolicy(.accessory)
        guard app.activationPolicy() == .accessory else { _exit(1) }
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
                receive(ownerPID: ownerPID, fence: fence, gate: gate, output: output) { command in
                    Task { @MainActor in await service.accept(command) }
                }
            }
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

    private static func receive(ownerPID: Int32, fence: InteractionFence, gate: LiveGate, output: Output, handle: (Command) -> Void) {
        var bytes = [UInt8](repeating: 0, count: 4096)
        var line = Data()
        var generation: UUID?
        var lastID: UInt32 = 0
        let decoder = JSONDecoder()
        while true {
            let count = bytes.withUnsafeMutableBytes { read(STDIN_FILENO, $0.baseAddress, $0.count) }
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
                          command.stoppedAt == nil || command.operation == .block,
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
                case .detach:
                    if let lease = command.lease { fence.stop(lease) }
                default: break
                }
                handle(command)
            }
        }
        fence.stop()
        _exit(0)
    }
}
