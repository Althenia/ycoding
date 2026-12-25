import type { InteractionControlMode, InteractionFrame, InteractionLive, InteractionPauseReason, InteractionTask, InteractionTaskOutcome, NativeInteractionStatus, SessionInteractionRequestInput } from "./presentation/contracts"

export type { InteractionPauseReason }
export type InteractionStatus = NativeInteractionStatus
export type InteractionPlatform = "chrome" | "macos"
export type InteractionTargetKind = "chrome-tab" | "chrome-owned" | "chrome-isolated" | "macos-window"
export type InteractionControlAction = "steer" | "pause" | "stop_action"
type Frame = Omit<InteractionFrame, "base64"> & { readonly bytes: Uint8Array<ArrayBuffer> }
type Request = SessionInteractionRequestInput["payload"]
type ReadStatus = InteractionStatus | "unsupported" | "error"
type Source = {
  status: (signal: AbortSignal) => Promise<ReadStatus>
  detail?: (signal: AbortSignal) => Promise<unknown>
  preview: (generation: string, signal: AbortSignal) => Promise<unknown>
  stop: (generation: string) => Promise<unknown>
  resume?: (generation: string) => Promise<unknown>
  control?: (generation: string, action: InteractionControlAction, text?: string, requestID?: string, signal?: AbortSignal) => Promise<unknown>
  request?: (proposal: Request) => Promise<unknown>
}

export type InteractionView = {
  readonly status: ReadStatus | "checking"
  readonly revealed: boolean
  readonly target?: InteractionTargetKind
  readonly frame?: Frame
  readonly readingFrame?: boolean
  readonly busy?: "stop" | "request" | "resume" | InteractionControlAction
  readonly notice?: string
  readonly held?: string
}

const idle: InteractionView = { status: "checking", revealed: false }
const frameLimit = 160 * 1024
export const steerLimit = 4096
const record = (value: unknown): Record<string, unknown> | undefined => value !== null && typeof value === "object" && !Array.isArray(value)
  ? Object.fromEntries(Object.entries(value)) : undefined
export const interactionGeneration = (value: unknown): value is string =>
  typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value)
const plainText = (value: unknown, limit: number): value is string =>
  typeof value === "string" && value.length > 0 && value.length <= limit && !/[\u0000-\u001f\u007f]/u.test(value)

const pauseReasonLabels: Record<InteractionPauseReason, string> = {
  foreground_required: "Waiting for window focus",
  file_chooser: "File picker needs you",
  dialog: "Dialog needs you",
  captcha: "CAPTCHA needs you",
  sensitive: "Private field needs you",
  user_takeover: "Stepped back",
  protected: "Protected app needs you",
  planner_offline: "Planner offline",
}
export const isInteractionPauseReason = (value: unknown): value is InteractionPauseReason =>
  typeof value === "string" && Object.hasOwn(pauseReasonLabels, value)
const controlLabels: Record<InteractionControlMode, string> = { background: "Work in background", attended: "Work with me", show_me: "Show me" }
const isControl = (value: unknown): value is InteractionControlMode => typeof value === "string" && Object.hasOwn(controlLabels, value)
const outcomeLabels: Record<InteractionTaskOutcome, string> = {
  offered: "Offered", dispatched: "Sent, not yet verified", verified: "Verified", unverified: "Expected result not observed",
  uncertain: "Not verified whether the last step took effect", failed: "Failed",
}
export const isInteractionOutcome = (value: unknown): value is InteractionTaskOutcome => typeof value === "string" && Object.hasOwn(outcomeLabels, value)
export const interactionOutcomeLabel = (outcome: InteractionTaskOutcome) => outcomeLabels[outcome]
const invalid = Symbol("invalid")

export class InteractionRejected extends Error {
  constructor() {
    super("Interaction control was rejected")
    this.name = "InteractionRejected"
  }
}

const digest = (text: string) => {
  let a = 0xdeadbeef, b = 0x41c6ce57
  for (let index = 0; index < text.length; index++) {
    const code = text.charCodeAt(index)
    a = Math.imul(a ^ code, 2654435761)
    b = Math.imul(b ^ code, 1597334677)
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909)
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909)
  return `${String(text.length)}:${String(4294967296 * (2097151 & b) + (a >>> 0))}`
}

export function createSteerField(options: {
  readonly current: () => { readonly generation: string; readonly scope: string } | undefined
  readonly send: (generation: string, text: string) => Promise<boolean>
  readonly show: (text: string) => void
}) {
  const draft = createSteerDraft()
  return {
    text: draft.text,
    input: (text: string) => {
      draft.edit(text)
      options.show(text)
    },
    submit: async () => {
      const target = options.current()
      if (!target) return false
      const ticket = draft.begin(target.scope)
      const confirmed = await options.send(target.generation, draft.text())
      const now = options.current()
      const cleared = draft.settle(ticket, now?.scope ?? "", confirmed)
      if (cleared) options.show("")
      return cleared
    },
  }
}

export function createSteerDraft() {
  let revision = 0
  let text = ""
  return {
    text: () => text,
    edit: (next: string) => {
      text = next
      revision++
    },
    begin: (scope: string) => ({ revision, scope }),
    settle: (ticket: { readonly revision: number; readonly scope: string }, scope: string, confirmed: boolean) => {
      if (!confirmed || ticket.revision !== revision || ticket.scope !== scope) return false
      text = ""
      revision++
      return true
    },
  }
}

function readTask(value: unknown): InteractionTask | typeof invalid {
  const task = record(value)
  if (!task || typeof task.intent !== "number" || !Number.isInteger(task.intent) || task.intent < 1 ||
    typeof task.pendingDecisions !== "number" || !Number.isInteger(task.pendingDecisions) || task.pendingDecisions < 0 ||
    (task.step !== undefined && !plainText(task.step, 128)) || (task.summary !== undefined && !plainText(task.summary, 256)) ||
    (task.outcome !== undefined && !isInteractionOutcome(task.outcome))) return invalid
  const anchor = record(task.anchor)
  if (task.anchor !== undefined && (!anchor || !plainText(anchor.messageID, 256) || (anchor.agent !== undefined && !plainText(anchor.agent, 128)))) return invalid
  return {
    intent: task.intent, pendingDecisions: task.pendingDecisions,
    ...(plainText(task.step, 128) ? { step: task.step } : {}),
    ...(isInteractionOutcome(task.outcome) ? { outcome: task.outcome } : {}),
    ...(plainText(task.summary, 256) ? { summary: task.summary } : {}),
    ...(anchor && plainText(anchor.messageID, 256) ? { anchor: { messageID: anchor.messageID, ...(plainText(anchor.agent, 128) ? { agent: anchor.agent } : {}) } } : {}),
  }
}

function readLive(status: Record<string, unknown>, withMachine: boolean): InteractionLive | typeof invalid {
  if ((status.control !== undefined && !isControl(status.control)) || (withMachine && status.machine !== undefined && !plainText(status.machine, 128))) return invalid
  const task = status.task === undefined ? undefined : readTask(status.task)
  if (task === invalid) return invalid
  return {
    ...(isControl(status.control) ? { control: status.control } : {}),
    ...(withMachine && plainText(status.machine, 128) ? { machine: status.machine } : {}),
    ...(task ? { task } : {}),
  }
}

export function readInteractionStatus(value: unknown): InteractionStatus | undefined {
  const status = record(value)
  if (status?.state === "unavailable") return { state: "unavailable" }
  if (!status || !interactionGeneration(status.generation) || (status.platform !== "chrome" && status.platform !== "macos")) return undefined
  const selection: { generation: string; platform: InteractionPlatform } = { generation: status.generation, platform: status.platform }
  if (status.state === "pending") {
    if (status.control !== undefined && !isControl(status.control)) return undefined
    return { state: "pending", ...selection, ...(isControl(status.control) ? { control: status.control } : {}) }
  }
  const live = readLive(status, status.state !== "stopped")
  if (live === invalid) return undefined
  const label = plainText(status.label, 256) || status.label === "" ? status.label : undefined
  if (status.state === "active" && label !== undefined) return { state: "active", ...selection, label, ...live }
  if (status.state === "paused" && label !== undefined && isInteractionPauseReason(status.reason))
    return { state: "paused", ...selection, label, reason: status.reason, ...live }
  if (status.state !== "stopped" || (status.cleanup !== "pending" && status.cleanup !== "complete" && status.cleanup !== "failed")) return undefined
  const reason = status.reason
  if (reason === "stopped" || reason === "rejected" || reason === "expired" || reason === "disconnected" || reason === "target_lost" || reason === "uncertain" || reason === "permission" || reason === "shutdown")
    return { state: "stopped", ...selection, reason, cleanup: status.cleanup, ...live }
  return undefined
}

export function interactionEventGeneration(value: unknown, sessionID: string) {
  const event = record(value)
  if (event?.type !== "session.interaction.changed") return undefined
  const data = record(event.data)
  return data?.sessionID === sessionID && interactionGeneration(data.generation) ? data.generation : undefined
}

function readyFrame(value: unknown, generation: string): Frame | undefined {
  const preview = record(value)
  if (preview?.state !== "ready" || preview.generation !== generation) return undefined
  const frame = record(preview.frame)
  if (!frame) return undefined
  const { base64, width, height, mimeType } = frame
  if ((mimeType !== "image/png" && mimeType !== "image/jpeg") || typeof base64 !== "string" || base64.length > Math.ceil(frameLimit / 3) * 4 ||
    base64.length < 8 || base64.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(base64) ||
    typeof width !== "number" || !Number.isInteger(width) || width < 1 || width > 960 ||
    typeof height !== "number" || !Number.isInteger(height) || height < 1 || height > 720) return undefined
  const bytes = atob(base64)
  if (bytes.length > frameLimit) return undefined
  const read = (offset: number, count: number) => {
    let value = 0
    for (let index = offset; index < offset + count; index++) value = value * 256 + bytes.charCodeAt(index)
    return value
  }
  const decoded = (): Frame => ({ width, height, mimeType, bytes: Uint8Array.from(bytes, (byte) => byte.charCodeAt(0)) })
  if (mimeType === "image/png") return bytes.startsWith("\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR") && read(16, 4) === width && read(20, 4) === height
    ? decoded() : undefined
  if (!bytes.startsWith("\xff\xd8")) return undefined
  for (let index = 2; index + 4 < bytes.length;) {
    if (read(index++, 1) !== 0xff) return undefined
    while (read(index, 1) === 0xff) index++
    const marker = read(index++, 1)
    const size = read(index, 2)
    if (marker === 0xda || !Number.isInteger(size) || size < 2 || index + size > bytes.length) return undefined
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc)
      return size >= 8 && read(index + 3, 2) === height && read(index + 5, 2) === width ? decoded() : undefined
    index += size
  }
  return undefined
}

const active = (status: InteractionView["status"]) => typeof status !== "string" && status.state === "active" ? status : undefined
export const stoppableGeneration = (status: InteractionView["status"]) =>
  typeof status !== "string" && (status.state === "pending" || status.state === "active" || status.state === "paused") ? status.generation : undefined
export const stopNotSent = "Stop was not sent: this browser is disconnected. Control may still be running."
export const heldStopGeneration = (view: InteractionView) => stoppableGeneration(view.status) ?? view.held
export const resumableGeneration = (status: InteractionView["status"]) =>
  typeof status !== "string" && status.state === "paused" ? status.generation : undefined
export function interactionControlVisible(view: InteractionView | undefined) {
  if (!view) return false
  if (view.busy === "request" || view.notice || view.held) return true
  if (typeof view.status === "string") return false
  return view.status.state !== "unavailable"
}

export function interactionPauseReasonLabel(reason: InteractionPauseReason) {
  return pauseReasonLabels[reason]
}

const capabilityMeta: Record<string, { readonly label: string; readonly detail: string; readonly settingsUrl: string }> = {
  accessibility: { label: "Accessibility", detail: "Control the pointer and keyboard", settingsUrl: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility" },
  screenRecording: { label: "Screen Recording", detail: "Read the selected screen", settingsUrl: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture" },
  microphone: { label: "Microphone", detail: "Optional voice input", settingsUrl: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone" },
  helperAttended: { label: "Mac helper", detail: "Run actions on this Mac", settingsUrl: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility" },
  extensionAttended: { label: "Chrome extension", detail: "Connect to the selected Chrome tab", settingsUrl: "x-apple.systempreferences:com.apple.preference.security" },
}

export type MacCapabilityFeatures = {
  readonly macControl?: boolean
  readonly voice?: boolean
  readonly chrome?: boolean
}

export type MacCapabilityStatus = "granted" | "missing" | "unsupported" | "unknown"

export type MacCapabilityRow = {
  readonly key: string
  readonly label: string
  readonly detail: string
  readonly status: MacCapabilityStatus
  readonly statusLabel: string
  readonly settingsUrl: string
}

export function requiredMacCapabilities(features: MacCapabilityFeatures): readonly string[] {
  const keys: string[] = []
  if (features.macControl) keys.push("accessibility", "screenRecording")
  if (features.voice) keys.push("microphone")
  if (features.chrome) keys.push("extensionAttended")
  return keys
}

export function macCapabilityRows(capabilities: Readonly<Record<string, unknown>>, features: MacCapabilityFeatures): readonly MacCapabilityRow[] {
  return requiredMacCapabilities(features).map((key) => {
    const meta = capabilityMeta[key]!
    const raw = capabilities[key]
    const status: MacCapabilityStatus = raw === "granted" || raw === "missing" || raw === "unsupported" ? raw : "unknown"
    const statusLabel = status === "granted" ? "Available" : status === "missing" ? "Off" : status === "unsupported" ? "Unsupported" : "Checking…"
    return { key, label: meta.label, detail: meta.detail, status, statusLabel, settingsUrl: meta.settingsUrl }
  })
}

export function macAccessBlock(missing: readonly string[] | undefined) {
  const unique = [...new Set((missing ?? []).map((key) => key.trim()).filter((key) => key.length > 0 && key !== "microphone" && key !== "extensionAttended"))]
  if (unique.length === 0) return undefined
  const entries = unique.map((key) => capabilityMeta[key] ?? { label: key, settingsUrl: "x-apple.systempreferences:com.apple.preference.security" })
  const labels = entries.map((entry) => entry.label)
  return {
    blocked: true as const,
    missing: unique,
    labels,
    label: `Mac access is off: ${labels.join(", ")}`,
    settingsUrl: entries[0]!.settingsUrl,
  }
}

export function macAccessRecovery(status: InteractionView["status"], missing: readonly string[] | undefined) {
  if (typeof status === "string" || (status.state !== "stopped" && status.state !== "paused" && status.state !== "active") || status.platform !== "macos") return undefined
  return macAccessBlock(missing)
}

export function interactionViewLabel(status: InteractionView["status"]) {
  if (status === "checking") return "Checking interaction…"
  if (status === "unsupported") return "Interaction not supported"
  if (status === "error") return "Interaction status unavailable"
  if (status.state === "unavailable") return "Interaction unavailable"
  const platform = status.platform === "chrome" ? "Chrome" : "macOS"
  if (status.state === "pending") return status.platform === "chrome" ? "Chrome control · Awaiting local approval" : "Awaiting approval in macOS"
  const mode = status.control ? ` · ${controlLabels[status.control]}` : ""
  if (status.state === "active") return `${platform} control active${status.label ? ` · ${status.label}` : ""}${mode}`
  if (status.state === "paused") return `${platform} control paused${status.label ? ` · ${status.label}` : ""}${mode} · ${interactionPauseReasonLabel(status.reason)}`
  const reason = {
    stopped: "", rejected: " · Approval declined", expired: " · Grant expired", disconnected: " · Platform disconnected",
    target_lost: " · Target lost", uncertain: " · Last action unconfirmed", permission: " · Permission lost", shutdown: " · Backend stopped",
  }[status.reason]
  return `${platform} control stopped · Cleanup ${status.cleanup}${reason}`
}

export function interactionMachineLabel(status: InteractionView["status"], fallback: string | undefined) {
  if (typeof status === "string" || status.state === "unavailable") return undefined
  const machine = "machine" in status ? status.machine ?? fallback : fallback
  return machine ? `Controlling ${machine}` : undefined
}

export function interactionTaskLabel(status: InteractionView["status"]) {
  if (typeof status === "string" || status.state === "unavailable" || status.state === "pending" || !status.task) return undefined
  const task = status.task
  const decisions = task.pendingDecisions === 1 ? "1 decision" : `${String(task.pendingDecisions)} decisions`
  const parts = [
    task.step ? `Step ${task.step}` : undefined,
    task.outcome ? outcomeLabels[task.outcome] : undefined,
    task.summary,
    task.pendingDecisions > 0 ? `${decisions} pending on the ${status.platform === "macos" ? "Mac" : "browser"}` : undefined,
  ].filter((part): part is string => part !== undefined)
  return parts.length > 0 ? parts.join(" · ") : undefined
}

export function createInteractionControl(publish: (view: InteractionView | undefined) => void) {
  let owner: { readonly source: Source; readonly signal: AbortController } | undefined
  let view = idle
  let statusFlight: typeof owner
  let detailKey: string | undefined
  let previewFlight: AbortController | undefined
  let statusAgain = false
  let previewAgain = false
  let mutationRevision = 0
  let steerFlight: { readonly generation: string; readonly key: string; readonly abort: AbortController; readonly result: Promise<boolean> } | undefined
  let steerPending: { readonly generation: string; readonly key: string; readonly requestID: string } | undefined
  let lastStoppable: string | undefined
  const retired = new Set<string>()
  const point = (next: string | undefined) => {
    if (lastStoppable !== undefined && lastStoppable !== next) retired.add(lastStoppable)
    lastStoppable = next
  }

  const update = (patch: Partial<InteractionView>) => {
    const next = { ...view, ...patch }
    view = { ...next, held: next.status === "checking" || next.status === "error" ? lastStoppable : undefined }
    publish(view)
  }

  const clearPreview = () => {
    previewFlight?.abort()
    previewAgain = false
    update({ frame: undefined, readingFrame: false })
  }

  const loadPreview = async () => {
    const scope = owner
    const grant = active(view.status)
    if (!scope || !grant || !view.revealed || view.busy || statusFlight) return
    if (previewFlight) {
      previewAgain ||= previewFlight.signal.aborted
      return
    }
    const flight = new AbortController()
    previewFlight = flight
    update({ readingFrame: true })
    try {
      const value = await scope.source.preview(grant.generation, AbortSignal.any([scope.signal.signal, flight.signal])).catch(() => undefined)
      if (scope !== owner || flight.signal.aborted) return
      update({ frame: readyFrame(value, grant.generation), readingFrame: false })
    } finally {
      if (previewFlight === flight) {
        previewFlight = undefined
        const again = previewAgain
        previewAgain = false
        if (again) void loadPreview()
      }
    }
  }

  const loadDetail = async (scope: NonNullable<typeof owner>, key: string, generation: string) => {
    const reply = record(await scope.source.detail?.(scope.signal.signal).catch(() => undefined))
    if (scope !== owner || key !== detailKey) return
    if (!reply) {
      detailKey = undefined
      return
    }
    const target = reply.target
    if (reply.generation === generation && (target === "chrome-tab" || target === "chrome-owned" || target === "chrome-isolated" || target === "macos-window"))
      update({ target })
  }

  const refresh = async () => {
    const scope = owner
    if (!scope) return
    if (statusFlight) {
      statusAgain = true
      return
    }
    statusFlight = scope
    const status = await scope.source.status(scope.signal.signal).catch(() => "error" as const)
    if (statusFlight !== scope) return
    statusFlight = undefined
    if (statusAgain) {
      statusAgain = false
      void refresh()
      return
    }
    const next = active(status)
    if (typeof status !== "string" && status.state === "stopped") retired.add(status.generation)
    if (status !== "error") point(stoppableGeneration(status))
    if (!next || next.generation !== active(view.status)?.generation) clearPreview()
    if (steerPending && typeof status !== "string" && !((status.state === "active" || status.state === "paused") && status.generation === steerPending.generation)) steerPending = undefined
    const generation = typeof status !== "string" && status.state !== "unavailable" ? status.generation : undefined
    const key = generation && typeof status !== "string" ? `${generation}:${status.state}` : undefined
    const changed = key !== detailKey
    const kept = generation !== undefined && view.status !== "checking" && typeof view.status !== "string" && "generation" in view.status && view.status.generation === generation
    detailKey = key
    update({ status, revealed: !!next && view.revealed, ...(generation === undefined || (changed && !kept) ? { target: undefined } : {}) })
    if (changed && key && generation) void loadDetail(scope, key, generation)
    void loadPreview()
  }

  const setSource = (source?: Source, options?: { readonly preserve?: boolean }) => {
    owner?.signal.abort()
    previewFlight?.abort()
    statusFlight = undefined
    previewFlight = undefined
    detailKey = undefined
    statusAgain = false
    previewAgain = false
    owner = source ? { source, signal: new AbortController() } : undefined
    steerFlight?.abort.abort()
    steerFlight = undefined
    if (!options?.preserve) lastStoppable = undefined
    if (!options?.preserve) steerPending = undefined
    if (options?.preserve) {
      if (view.readingFrame || view.busy !== undefined || view.revealed || view.frame) update({ readingFrame: false, busy: undefined, revealed: false, frame: undefined })
      if (owner && view.notice === stopNotSent) update({ notice: undefined })
      if (owner) void refresh()
      return
    }
    view = idle
    publish(owner ? view : undefined)
    if (owner) void refresh()
  }

  const change = (generation: string) => {
    if (!owner) return
    if (retired.has(generation)) {
      void refresh()
      return
    }
    point(generation)
    clearPreview()
    const status = view.status
    if (typeof status !== "string" && (!("generation" in status) || status.generation !== generation)) update({ status: "checking" })
    void refresh()
  }

  const reveal = (revealed: boolean) => {
    if (!owner || revealed === view.revealed || (revealed && (!active(view.status) || view.busy))) return
    update({ revealed })
    if (revealed) void loadPreview()
    if (!revealed) clearPreview()
  }

  const unconfirmed: Record<NonNullable<InteractionView["busy"]>, string> = {
    stop: "Stop control was not confirmed. Check the reported status.",
    resume: "Resume was not confirmed. Check the reported status.",
    request: "The request was not confirmed. Check the reported status.",
    steer: "The correction was not confirmed. Sending it again reuses the same request.",
    pause: "Pause was not confirmed. Check the reported status.",
    stop_action: "Stop action was not confirmed. Check the reported status.",
  }

  const interrupted = "Correction interrupted. Whether it arrived is unknown and it will not be resent automatically."

  const mutate = async (kind: NonNullable<InteractionView["busy"]>, send: () => Promise<unknown>) => {
    const scope = owner
    const steering = view.busy === "steer"
    const priority = kind === "pause" || kind === "stop_action"
    if (!scope || view.busy === "stop" || view.busy === kind || (kind !== "stop" && !priority && view.busy && !(steering && kind !== "steer"))) return false
    if (kind === "stop") statusFlight = undefined
    const supersedes = steering && steerFlight !== undefined
    if (supersedes) steerFlight?.abort.abort()
    const revision = ++mutationRevision
    const current = () => owner === scope && revision === mutationRevision
    clearPreview()
    const remembered = stoppableGeneration(view.status)
    if (remembered !== undefined) point(remembered)
    update({ busy: kind, revealed: false, notice: supersedes ? interrupted : undefined })
    const confirmed = await send().then(() => true, () => false)
    if (!confirmed && current()) update({ notice: unconfirmed[kind] })
    if (!current() && kind === "steer") return confirmed
    if (!current()) return confirmed
    update({ busy: undefined, status: "checking" })
    void refresh()
    return confirmed
  }

  const live = (generation: string, states: ReadonlyArray<string>) => {
    const status = view.status
    return typeof status !== "string" && states.includes(status.state) && "generation" in status && status.generation === generation
  }

  return {
    setSource, change, reveal, refresh,
    stop: (generation: string) => {
      const scope = owner
      if (heldStopGeneration(view) !== generation) return
      if (!scope) return update({ notice: stopNotSent })
      void mutate("stop", () => scope.source.stop(generation))
    },
    steer: (generation: string, text: string) => {
      const control = owner?.source.control
      const instruction = text.trim()
      if (!control || instruction === "" || instruction.length > steerLimit || !live(generation, ["active", "paused"])) return Promise.resolve(false)
      const key = digest(instruction)
      if (steerFlight) return steerFlight.generation === generation && steerFlight.key === key ? steerFlight.result : Promise.resolve(false)
      if (view.busy) return Promise.resolve(false)
      const requestID = steerPending?.generation === generation && steerPending.key === key ? steerPending.requestID : crypto.randomUUID()
      steerPending = { generation, key, requestID }
      const abort = new AbortController()
      const flight = {
        generation, key, abort,
        result: mutate("steer", () => control(generation, "steer", instruction, requestID, abort.signal).then(
          () => { if (steerPending?.requestID === requestID) steerPending = undefined },
          (error: unknown) => {
            if (error instanceof InteractionRejected && steerPending?.requestID === requestID) steerPending = undefined
            throw error
          },
        )).finally(() => { if (steerFlight === flight) steerFlight = undefined }),
      }
      steerFlight = flight
      return flight.result
    },
    pause: (generation: string) => {
      const control = owner?.source.control
      if (control && live(generation, ["active"])) void mutate("pause", () => control(generation, "pause"))
    },
    stopAction: (generation: string) => {
      const control = owner?.source.control
      if (control && live(generation, ["active", "paused"])) void mutate("stop_action", () => control(generation, "stop_action"))
    },
    resume: (generation: string) => {
      const resume = owner?.source.resume
      if (resume && resumableGeneration(view.status) === generation) void mutate("resume", () => resume(generation))
    },
    request: (proposal: Request) => {
      const request = owner?.source.request
      const status = view.status
      if (request && typeof status !== "string" && (status.state === "unavailable" || status.state === "stopped"))
        void mutate("request", () => request(proposal))
    },
  }
}
