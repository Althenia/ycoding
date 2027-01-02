/**
 * Narrow readers and projection for the relay event stream.
 *
 * The relay forwards the local `packages/protocol` event payload verbatim, so
 * every field is read defensively and unknown events are counted rather than
 * guessed. Nothing here invents content the agent did not send.
 */

import type { SkippedFile } from "./presentation/revert-report"
import { inParts, publicTool, type MessagePart } from "./history-window"
import { applyScenarioEvent, type ScenarioIndex } from "./scenario-sync"
import { ToolInvocation } from "./presentation/tool-invocation"
import { mediaLabels } from "./presentation/media-results"
import type { FormAnswer, FormAssessment, FormField, FormFieldAssessment, FormInfo, FormOptionGrade, FormWhen } from "./presentation/contracts"
import { browserScriptPermission, escapeDisplayText, toolDisplayName } from "./presentation/tool-display"
import { emptyRecall, foldRecallEvents, recallVisible, type RecallEntry, type RecallState } from "./presentation/cue-recall"
import { emptyLifecycle, foldLifecycleEvents, lifecycleVisible, type LifecycleEntry, type LifecycleState } from "../../../shared/src/client/lifecycle"
import { isInternalTranscriptEnvelope } from "./presentation/transcript-visibility"
import { liveControlNotice, type LiveControlNotice } from "./live-control"
import { RemoteLimits, isSessionID, isWellFormedBase64, type RemoteCapturedChangesPage, type RemoteCompactionHistory } from "@ycoding-ai/remote"
import { autonomyCategories, autonomyLabels, readAutonomyMode, readExecutionMode, type AutonomyCategory, type AutonomyModes, type EffectiveAutonomyView, type ExecutionMode } from "./autonomy"
import { parseUnifiedPatch } from "./file-change-diff"
import { isConversationRoot } from "./session-collection"
import { readProjectEscalation, readProjectEscalationEvent, type ProjectEscalationView } from "./project-escalation"
import { guardrailClosedNotice } from "./guardrail-wait"
import { escalationText, readGuardrailProvenance, readGuardrailDecisions, mergeGuardrailDecisions, type DecisionProvenanceView, type GradeView, type GuardrailDecisionView } from "./decision-grades"

/** `packages/schema` `Model.Ref`: an object, never a plain string. */
export type ModelRefView = {
  readonly id: string
  readonly providerID: string
  readonly variant?: string
  readonly profile?: string
}

export function readModelRef(value: unknown): ModelRefView | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const record = value as Record<string, unknown>
  const id = stringField(record.id)
  const providerID = stringField(record.providerID)
  if (id === undefined || providerID === undefined) return undefined
  if ("profile" in record && (typeof record.profile !== "string" || record.profile.length === 0)) return undefined
  const variant = stringField(record.variant)
  const profile = typeof record.profile === "string" && record.profile.length > 0 ? record.profile : undefined
  return { id, providerID, ...(variant === undefined ? {} : { variant }), ...(profile === undefined ? {} : { profile }) }
}

export function grokDisplayName(id: string): string {
  if (id === "grok-build-0.1") return "Grok Build 0.1"
  if (!/^grok-\d+(?:\.\d+)*(?:-(?:fast|mini|latest|beta|non|reasoning|multi-agent|\d{2}|\d{4}|\d{8}))*$/.test(id)) return id
  return id.replace(/^grok-/, "Grok ").replaceAll("-multi-agent", " Multi-Agent").replace(/-([a-z0-9])/g, (_, first: string) => " " + first.toUpperCase())
}

/** Display form of a model reference: `provider/model` plus an optional `#variant`. */
export function modelLabel(model: ModelRefView | undefined): string | undefined {
  if (model === undefined) return undefined
  if (model.providerID === "grok") return grokDisplayName(model.id) + (model.variant ? " (" + model.variant + ")" : "") + (model.profile ? " · profile " + model.profile : "")
  return `${model.providerID}/${model.id}${model.variant === undefined ? "" : `#${model.variant}`}${model.profile === undefined ? "" : ` · profile ${model.profile}`}`
}

type GenerationSpeedSampleView = {
  readonly model: ModelRefView
  readonly tokens: number
  readonly durationNs: number
  readonly tokensPerSecond: number
  readonly estimated?: boolean
}

type GenerationSpeedHistoryView = {
  readonly model?: ModelRefView
  readonly unreportedReason?: string
  readonly latest?: GenerationSpeedSampleView
  readonly live?: { readonly requestID: string; readonly attempt: number; readonly sample?: GenerationSpeedSampleView; readonly final?: GenerationSpeedSampleView }
  readonly recent: readonly GenerationSpeedSampleView[]
}

export type ContextBreakdownView = {
  readonly system: number
  readonly tools: number
  readonly user: number
  readonly assistant: number
  readonly reasoning: number
  readonly toolCalls: number
  readonly other: number
}

export const contextBreakdownCategories = [
  ["system", "System"],
  ["tools", "Tools"],
  ["user", "User"],
  ["assistant", "Assistant"],
  ["reasoning", "Reasoning"],
  ["toolCalls", "Tool calls"],
  ["other", "Other"],
] as const

export type StepDiagnosticsView = { readonly uncachedInput: number; readonly output: number; readonly reasoning: number; readonly cacheRead?: number; readonly cacheWrite?: number; readonly hitRatio?: number }
type ContextWindowView = { readonly model: ModelRefView; readonly used: number; readonly limit: number; readonly estimated?: true; readonly breakdown?: ContextBreakdownView; readonly stepDiagnostics?: StepDiagnosticsView }
export type ContextPoint = { readonly at: number; readonly used?: number; readonly limit?: number; readonly model?: string; readonly unlimited?: true; readonly compaction?: true; readonly jobID?: string; readonly metrics?: RemoteCompactionHistory["data"][number]["metrics"] }

function compactionPoint(at: number, data: Readonly<Record<string, unknown>>): ContextPoint {
  const jobID = stringField(data.jobID)
  const metrics = readCompactionMetrics(data.metrics)
  return { at, compaction: true, ...(jobID ? { jobID } : {}), ...(metrics ? { metrics } : {}) }
}

export const contextHistoryLimit = 240
const modelKey = (model: ModelRefView | undefined) => model === undefined ? undefined : `${model.providerID}/${model.id}`

function contextPoint(at: number, model: ModelRefView | undefined, window: ContextWindowView | undefined, diagnostics: unknown): ContextPoint {
  if (window !== undefined) return { at, used: window.used, limit: window.limit, model: modelKey(window.model) }
  return { at, model: modelKey(model), ...(isRecord(diagnostics) && diagnostics.contextLimit === undefined ? { unlimited: true as const } : {}) }
}

export function boundContextHistory(points: readonly ContextPoint[]): readonly ContextPoint[] {
  const marker = (index: number) => points[index]!.compaction || points[index]!.used === undefined || points[index]!.model !== points[index - 1]?.model || points[index]!.limit !== points[index - 1]?.limit
  if (points.length <= contextHistoryLimit) return points
  const older = points.length - contextHistoryLimit / 2
  const merge = points.findIndex((_, index) => index > 0 && index + 1 < older && !marker(index) && !marker(index + 1))
  if (merge < 0) return boundContextHistory(points.slice(points.length - contextHistoryLimit))
  const kept = points[merge]!.used! >= points[merge + 1]!.used! ? points[merge]! : points[merge + 1]!
  return boundContextHistory([...points.slice(0, merge), kept, ...points.slice(merge + 2)])
}

const positiveInteger = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : undefined

function readGenerationSpeedSample(value: unknown): GenerationSpeedSampleView | undefined {
  if (!isRecord(value)) return undefined
  const model = readModelRef(value.model)
  const tokens = positiveInteger(value.tokens)
  const durationNs = positiveInteger(value.durationNs)
  const tokensPerSecond = numberField(value.tokensPerSecond)
  if (!model || tokens === undefined || durationNs === undefined || tokensPerSecond === undefined || tokensPerSecond <= 0) return undefined
  if (value.estimated !== undefined && typeof value.estimated !== "boolean") return undefined
  return { model, tokens, durationNs, tokensPerSecond, ...(value.estimated === true ? { estimated: true } : {}) }
}

function readGenerationSpeed(value: unknown): GenerationSpeedHistoryView | undefined {
  if (!isRecord(value) || !Array.isArray(value.recent) || value.recent.length > 8) return undefined
  const recent = value.recent.map(readGenerationSpeedSample)
  if (!recent.every((sample): sample is GenerationSpeedSampleView => sample !== undefined)) return undefined
  const latest = value.latest === undefined ? undefined : readGenerationSpeedSample(value.latest)
  if (value.latest !== undefined && latest === undefined) return undefined
  const rawLive = value.live
  if (rawLive !== undefined && (!isRecord(rawLive) || typeof rawLive.requestID !== "string" || !rawLive.requestID.startsWith("prq_") || positiveInteger(rawLive.attempt) === undefined)) return undefined
  const sample = isRecord(rawLive) && rawLive.sample !== undefined ? readGenerationSpeedSample(rawLive.sample) : undefined
  if (isRecord(rawLive) && rawLive.sample !== undefined && (!sample || sample.estimated !== true)) return undefined
  const final = isRecord(rawLive) && rawLive.final !== undefined ? readGenerationSpeedSample(rawLive.final) : undefined
  if (isRecord(rawLive) && rawLive.final !== undefined && (!final || final.estimated !== true)) return undefined
  const live = isRecord(rawLive) ? { requestID: rawLive.requestID as string, attempt: rawLive.attempt as number, ...(sample ? { sample } : {}), ...(final ? { final } : {}) } : undefined
  const model = readModelRef(value.model)
  const unreportedReason = stringField(value.unreportedReason)
  return { recent, ...(latest === undefined ? {} : { latest }), ...(live === undefined ? {} : { live }), ...(model ? { model } : {}),
    ...(unreportedReason ? { unreportedReason } : {}) }
}

export function readContextBreakdown(value: unknown): ContextBreakdownView | undefined {
  if (!isRecord(value)) return undefined
  const system = value.system
  const tools = value.tools
  const user = value.user
  const assistant = value.assistant
  const reasoning = value.reasoning
  const toolCalls = value.toolCalls
  const other = value.other
  if (!nonNegativeInteger(system) || !nonNegativeInteger(tools) || !nonNegativeInteger(user) || !nonNegativeInteger(assistant) || !nonNegativeInteger(reasoning) || !nonNegativeInteger(toolCalls) || !nonNegativeInteger(other)) return undefined
  return { system, tools, user, assistant, reasoning, toolCalls, other }
}

function readContextWindow(model: unknown, used: unknown, limit: unknown, breakdown?: unknown): ContextWindowView | undefined {
  const selected = readModelRef(model)
  const cap = positiveInteger(limit)
  if (!selected || !nonNegativeInteger(used) || cap === undefined) return undefined
  const parsed = readContextBreakdown(breakdown)
  return { model: selected, used, limit: cap, ...(parsed === undefined ? {} : { breakdown: parsed }) }
}

function readStepUsage(uncachedInput: unknown, output: unknown, reasoning: unknown, cacheRead: unknown, cacheWrite: unknown, flags: unknown) {
  const isCount = (count: unknown): count is number => typeof count === "number" && Number.isSafeInteger(count) && count >= 0
  if (!isCount(uncachedInput) || !isCount(output) || !isCount(reasoning) || !isCount(cacheRead) || !isCount(cacheWrite)) return undefined
  const read = isRecord(flags) && typeof flags.readReported === "boolean" ? flags.readReported : cacheRead > 0
  const write = isRecord(flags) && typeof flags.writeReported === "boolean" ? flags.writeReported : cacheWrite > 0
  const eligible = uncachedInput + cacheRead + cacheWrite
  const stepDiagnostics: StepDiagnosticsView = { uncachedInput, output, reasoning, ...(read ? { cacheRead } : {}), ...(write ? { cacheWrite } : {}),
    ...(read && eligible > 0 ? { hitRatio: cacheRead / eligible } : {}) }
  return { total: eligible + output + reasoning, stepDiagnostics }
}

function readAssistantContext(value: unknown): ContextWindowView | undefined {
  if (!isRecord(value) || !isRecord(value.tokens) || !isRecord(value.tokens.cache)) return undefined
  const diagnostics = isRecord(value.diagnostics) ? value.diagnostics : undefined
  const usage = readStepUsage(value.tokens.input, value.tokens.output, value.tokens.reasoning,
    value.tokens.cache.read, value.tokens.cache.write, diagnostics?.providerCache)
  if (!usage) return undefined
  const model = readModelRef(value.model)
  const estimated = claudeContextEstimate(model, diagnostics?.providerCache)
  const total = recordField(value.metadata)?.["ycoding.contextUsed"] ??
    (model?.providerID === "antigravity" || estimated ? undefined : positiveInteger(usage.total))
  const window = readContextWindow(value.model, total, diagnostics?.contextLimit, diagnostics?.contextBreakdown)
  if (!window) return undefined
  const cacheRead = usage.stepDiagnostics.cacheRead
  const stepDiagnostics = cacheRead !== undefined && (cacheRead > window.limit || cacheRead > window.used)
    ? {
        uncachedInput: usage.stepDiagnostics.uncachedInput,
        output: usage.stepDiagnostics.output,
        reasoning: usage.stepDiagnostics.reasoning,
        ...(usage.stepDiagnostics.cacheWrite !== undefined ? { cacheWrite: usage.stepDiagnostics.cacheWrite } : {}),
      }
    : usage.stepDiagnostics
  return { ...window, ...(estimated ? { estimated: true } : {}), stepDiagnostics }
}

const claudeContextEstimate = (model: ModelRefView | undefined, cache: unknown) =>
  model?.providerID === "anthropic" && recordField(cache)?.mechanism === "provider-reported"

const sameModel = (left: ModelRefView | undefined, right: ModelRefView | undefined) =>
  left !== undefined && right !== undefined && left.providerID === right.providerID && left.id === right.id &&
  left.variant === right.variant && left.profile === right.profile

export function generationSpeedDisplay(view: SessionView | undefined, selected: ModelRefView | undefined) {
  const history = view?.generationSpeed
  if (!history) return undefined
  const latest = history.live === undefined ? history.latest : (history.live.sample ?? history.live.final)
  const model = latest?.model ?? history.model
  if (!latest || !model || !selected || model.providerID !== selected.providerID || model.id !== selected.id) return undefined
  const rate = latest.tokensPerSecond
  const label = `${latest.estimated ? "≈ " : ""}${rate >= 1 ? Math.round(rate).toLocaleString("en-US") : rate.toPrecision(2)} tok/s`
  const recent = history.recent.filter((sample) => !sample.estimated && sample.model.providerID === model.providerID && sample.model.id === model.id)
  const peak = Math.max(...recent.map((sample) => sample.tokensPerSecond))
  const levels = "▁▂▃▄▅▆▇█"
  const trend = latest.estimated || recent.length < 2 ? undefined
    : recent.map((sample) => levels[Math.floor(sample.tokensPerSecond / peak * 7)]).join("")
  const description = history.live ? "Estimated live generation speed" : latest.estimated ? "Estimated generation speed across recent output samples" : "Generation speed across recent provider-counted output samples"
  return { label, description, ...(trend === undefined ? {} : { trend }) }
}

const compactTokens = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 })

export function contextWindowDisplay(view: SessionView | undefined, selected: ModelRefView | undefined) {
  const context = view?.contextWindow
  if (!context || (selected !== undefined && !sameModel(context.model, selected)) || context.used < 0 || context.limit <= 0) return undefined
  const usedPercent = Math.round(context.used / context.limit * 100)
  const usedTokens = `${context.estimated ? "~" : ""}${compactTokens.format(context.used)}`
  return {
    usedPercent,
    leftPercent: Math.max(0, 100 - usedPercent),
    fraction: context.used / context.limit,
    usedTokens,
    capacityTokens: compactTokens.format(context.limit),
    tokens: `${usedTokens} / ${compactTokens.format(context.limit)} tokens`,
    ...(context.model.providerID === "antigravity" ? { provenance: "Last reported by Antigravity" } : {}),
  }
}

export type ToolContentBlock =
  | { readonly kind: "text"; readonly text: string; readonly sourceTruncated?: boolean }
  | { readonly kind: "image"; readonly uri: string; readonly mime: string; readonly name?: string }
  | { readonly kind: "other"; readonly type: string; readonly summary: string }

export type MessageAttachment = { readonly name: string; readonly mime: string; readonly bytes: number; readonly digest: string }

const imageMimes = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"])

function readAttachments(value: unknown): readonly MessageAttachment[] {
  if (!Array.isArray(value)) return []
  return value.flatMap((item): readonly MessageAttachment[] => {
    if (!isRecord(item) || !isRecord(item.content) || item.content.type !== "managed") return []
    const digest = stringField(item.content.digest)
    const mime = stringField(item.mime)
    const bytes = item.content.bytes
    if (digest === undefined || !/^[0-9a-f]{64}$/.test(digest) || mime === undefined ||
      typeof bytes !== "number" || !Number.isSafeInteger(bytes) || bytes < 0) return []
    return [{ name: stringField(item.name) ?? "Attachment", mime, bytes, digest }]
  })
}

/**
 * `Shell.Output` page the client holds. `cursor` is the absolute byte offset after the
 * page and `size` the total bytes captured on the device, so `cursor < size` means the
 * remainder is still on the device. Keeping the page and its metadata makes the
 * collapsed view a display decision instead of a data-loss point.
 */
export type ShellOutputView = {
  readonly status?: string
  readonly text: string
  readonly cursor: number
  readonly size: number
  readonly truncated: boolean
}

/**
 * Client page-request state for one shell capture. It is not device data: the device's
 * own page stays in `ShellOutputView`, and this records only what the last explicit
 * request did, so a stalled or failed read is never rendered as output the device sent.
 */
export type ShellOutputFetch =
  /** No request is in flight and the last one settled cleanly. */
  | { readonly state: "idle" }
  | { readonly state: "loading" }
  | { readonly state: "error"; readonly message: string }
  /** A settled page added nothing while the device still holds bytes. */
  | { readonly state: "stalled" }

export type AssistantPart =
  | {
      readonly kind: "text"
      readonly ordinal: number
      readonly text: string
      readonly phase?: "commentary" | "final_answer"
      /** Still being written when the Session was read, so later deltas continue it. */
      readonly live?: true
    }
  | { readonly kind: "reasoning"; readonly ordinal: number; readonly text: string; readonly started?: number; readonly completed?: number; readonly live?: true }
  | {
      readonly kind: "tool"
      readonly callID: string
      readonly name: string
      readonly status: "streaming" | "running" | "completed" | "failed" | "unknown"
      readonly rawStatus?: string
      readonly providerExecuted?: boolean
      readonly inputText?: string
      readonly live?: true
      readonly input?: Readonly<Record<string, unknown>>
      readonly content: readonly ToolContentBlock[]
      /** `ToolState.*.structured` as sent: shell correlation and truncation flags. */
      readonly structured?: Readonly<Record<string, unknown>>
      /** Paged capture of the shell this tool ran, when the device reported one. */
      readonly shellOutput?: ShellOutputView
      /** Client request state for `shellOutput`, kept apart from the device's bytes. */
      readonly shellOutputFetch?: ShellOutputFetch
      readonly error?: string
      readonly started?: number
      readonly ran?: number
      readonly completed?: number
    }

export type OversizedMessage = {
  readonly kind: "oversized"
  readonly id: string
  readonly projected: boolean
  readonly state: "loading" | "pending" | "error" | "parts"
  /** The loaded part of a message that is too large to show at once. */
  readonly part?: MessagePart
  readonly failure?: string
  /** Where the part being read, or that failed, starts. */
  readonly wanted?: number
}

export type RemoteMessageView =
  | OversizedMessage
  | {
      readonly kind: "user"
      readonly editRevision?: number
      readonly id: string
      readonly text: string
      readonly attachments?: readonly MessageAttachment[]
      /** Absent when the projection does not carry a delivery mode. */
      readonly delivery?: "steer" | "queue"
      readonly dotsDelivery?: "steer" | "queue"
      readonly owned?: true
      readonly state: "pending" | "promoted" | "consumed"
      readonly created: number
    }
  | {
      readonly kind: "assistant"
      readonly id: string
      readonly shortened?: OversizedMessage
      readonly agent?: string
      readonly model?: ModelRefView
      readonly parts: readonly AssistantPart[]
      readonly created: number
      readonly completed?: number
      readonly error?: string
      readonly finish?: string
      readonly snapshotUnavailable?: string
      readonly snapshotFiles?: readonly string[]
      readonly retry?: { readonly attempt: number; readonly at: number; readonly code: string; readonly message?: string }
      readonly rating?: ReplyRating
    }
  | { readonly kind: "system"; readonly id: string; readonly text: string; readonly source?: string; readonly metadata?: Readonly<Record<string, unknown>>; readonly created: number; readonly guardrail?: DecisionProvenanceView }
  | {
      readonly kind: "synthetic"
      readonly id: string
      readonly text: string
      readonly description?: string
      readonly source?: string
      readonly metadata?: Readonly<Record<string, unknown>>
      readonly delivery?: "steer" | "queue"
      readonly pending?: boolean
      readonly created: number
    }
  | {
      readonly kind: "shell"
      readonly id: string
      readonly shellID: string
      readonly command: string
      readonly status: string
      readonly exit?: number
      readonly output?: ShellOutputView
      /** Client request state for `output`; a running shell has no page yet. */
      readonly outputFetch?: ShellOutputFetch
      readonly created: number
      readonly completed?: number
    }
  | {
      readonly kind: "compaction"
      readonly id: string
      readonly status: "pending" | "running" | "completed" | "failed"
      readonly boundaryMessageID?: string
      readonly jobID?: string
      readonly failureCode?: string
      readonly trigger?: string
      readonly metrics?: RemoteCompactionHistory["data"][number]["metrics"]
      readonly created?: number
      readonly summary?: string
      readonly error?: string
    }
  | { readonly kind: "recall"; readonly id: string; readonly entry: RecallEntry; readonly created: number }
  | { readonly kind: "lifecycle"; readonly id: string; readonly entry: LifecycleEntry; readonly created: number }
  | {
      readonly kind: "notice"
      readonly id: string
      readonly notice: "agent-switched" | "model-switched" | "skill" | "revert" | "guardrail-closed"
      readonly text: string
      readonly created: number
    }

export type FormFieldView = FormField
type FormWhenView = FormWhen
export type FormAnswerView = FormAnswer
export type FormView = Omit<FormInfo, "id" | "fields" | "metadata"> & { readonly metadata?: Readonly<Record<string, unknown>>; readonly id: string; readonly fields: readonly FormFieldView[] }

export type PendingRequestView =
  | {
      readonly kind: "permission"
      readonly id: string
      readonly sessionID?: string
      readonly created?: number
      readonly action: string
      readonly resources: readonly string[]
      readonly save?: readonly string[]
      readonly metadata?: Readonly<Record<string, unknown>>
      readonly escalation?: DecisionProvenanceView
      readonly projectEscalation?: ProjectEscalationView
      readonly askedAt: number
    }
  | {
      readonly kind: "guardrail"
      readonly id: string
      readonly sessionID: string
      readonly rootSessionID?: string
      readonly action: string
      readonly resources: readonly string[]
      readonly ruleIDs?: readonly string[]
      readonly reason: string
      readonly escalation?: DecisionProvenanceView
      readonly projectEscalation?: ProjectEscalationView
      readonly metadata?: Readonly<Record<string, unknown>>
      readonly created?: number
      readonly askedAt: number
    }
  | {
      readonly kind: "form"
      readonly id: string
      readonly form: FormView
      readonly created?: number
      readonly projectEscalation?: ProjectEscalationView
      readonly askedAt: number
    }

export type ReviewItemView = {
  readonly itemID: string
  readonly sessionID: string
  readonly rootSessionID: string
  readonly sessionTitle: string
  readonly created: number
  readonly reason: ReviewReason
  readonly choice?: string
  readonly confidence?: number
  readonly grades?: readonly GradeView[]
  readonly projectEscalation?: ProjectEscalationView
  readonly child?: { readonly agent: string; readonly description: string }
} & (
  | { readonly kind: "question"; readonly form: FormView; readonly answers: "form" | "questions" }
  | { readonly kind: "subagent_question"; readonly text: string }
  | { readonly kind: "guardrail"; readonly action: string; readonly resources: readonly string[]; readonly ruleIDs: readonly string[]; readonly detail: string }
  | { readonly kind: "permission"; readonly action: string; readonly resources: readonly string[]; readonly save?: readonly string[] }
  | { readonly kind: "recovery"; readonly tools: readonly RecoveryToolView[] }
)

export type RecoveryToolView = { readonly messageID: string; readonly callID: string; readonly name: string }

const reviewReasons = [
  "disabled", "free_text", "refused", "low_confidence", "escalated", "conflicting_grades", "error", "timeout", "defer_entry", "sleep_entry", "restart",
  "unavailable", "invalid-request", "provider-failed", "input-too-large", "invalid-output", "truncated-output", "unsupported-output",
] as const
export type ReviewReason = (typeof reviewReasons)[number]

export type { EffectiveAutonomyView, ExecutionMode } from "./autonomy"

export type SessionAutonomyView = AutonomyModes & {
  readonly effectivePending?: boolean
  readonly revision?: number
  readonly execution?: ExecutionMode
  readonly goalRequest?: {
    readonly generation: number
    readonly text: string
    readonly status: "accepted" | "generating" | "active" | "failed"
    readonly failure?: string
    readonly maxNoProgress: number
  }
  readonly mode: "normal"
  readonly goal?: {
    readonly text: string
    readonly status: "active" | "completed" | "stopped" | "exhausted"
    readonly iteration: number
    readonly noProgress: number
    readonly maxNoProgress: number
    readonly accepted?: number
    readonly phase?: "waiting" | "rework" | "stalled"
    readonly wait?: string
    readonly rework?: number
    readonly reworkOpen?: number
    readonly stalls?: number
    readonly failure?: { readonly class: string; readonly unit: string; readonly count: number }
  }
  readonly defer?: Readonly<Record<string, never>>
  readonly effective?: EffectiveAutonomyView
}

export function autonomyModeParts(autonomy: Pick<SessionAutonomyView, "permissions" | "guardrails" | "answers" | "goal" | "goalRequest" | "defer" | "effective">): readonly string[] {
  const deferred = autonomy.effective?.deferred ?? autonomy.defer !== undefined
  return [
    ...autonomyLabels(autonomy.effective ?? autonomy),
    ...(autonomy.goal?.status === "active" ? ["goal"] : []),
    ...(autonomy.goalRequest && autonomy.goalRequest.status !== "active" ? [`goal ${autonomy.goalRequest.status}${autonomy.goalRequest.failure ? ` · ${autonomy.goalRequest.failure}` : ""}`] : []),
    ...(deferred ? ["deferred"] : []),
  ]
}

export type StagedRevert = { readonly messageID: string; readonly files: readonly string[]; readonly skipped?: readonly SkippedFile[] }

export function readStagedRevert(value: unknown): StagedRevert | undefined {
  if (!isRecord(value) || typeof value.messageID !== "string" || !value.messageID.startsWith("msg_")) return undefined
  const skipped = Array.isArray(value.skipped)
    ? value.skipped.flatMap((entry: unknown) =>
        isRecord(entry) && typeof entry.file === "string" && typeof entry.reason === "string" ? [{ file: entry.file, reason: entry.reason }] : [])
    : []
  return {
    messageID: value.messageID,
    files: Array.isArray(value.files) ? value.files.flatMap((file: unknown) => isRecord(file) && typeof file.file === "string" ? [file.file] : []) : [],
    ...(skipped.length === 0 ? {} : { skipped }),
  }
}

export type SessionView = {
  /** A delta started past the end of what is shown, so the Session has to be read again. */
  readonly incomplete?: true
  readonly revert?: StagedRevert
  readonly scenarios?: ScenarioIndex
  readonly scope?: "bound" | "standalone"
  readonly prediction?: { readonly sessionID: string; readonly sourceMessageID: string; readonly text: string }
  readonly id: string
  readonly title?: string
  readonly agent?: string
  readonly model?: ModelRefView
  readonly autoModel?: boolean
  readonly generationSpeed?: GenerationSpeedHistoryView
  readonly contextWindow?: ContextWindowView
  readonly contextHistory?: readonly ContextPoint[]
  readonly status: "idle" | "running" | "interrupted" | "failed"
  readonly archived?: boolean
  readonly removed?: boolean
  readonly lastError?: { readonly code: string; readonly message: string }
  readonly autonomy?: SessionAutonomyView
  readonly executionStarted?: number
  readonly executionObserved?: "settled" | "restarted"
  readonly messages: readonly RemoteMessageView[]
  readonly compactionHistory?: RemoteCompactionHistory
  readonly compactionBrowse?: CompactionBrowseView
  readonly recall?: RecallState
  readonly lifecycle?: LifecycleState
  readonly skillRevision?: number
  readonly requests: readonly PendingRequestView[]
  readonly requestsStatus?: "ready" | "error"
  readonly requestReadiness?: Partial<Readonly<Record<PendingRequestView["kind"], boolean>>>
  readonly projectEscalations?: Readonly<Record<string, ProjectEscalationView>>
  readonly capturedChanges?: RemoteCapturedChangesPage["data"]
  readonly review?: { readonly status: "ready" | "unsupported" | "error"; readonly items: readonly ReviewItemView[] }
  readonly guardrailDecisions?: readonly GuardrailDecisionView[]
  readonly unhandledEvents: number
  readonly updatedAt?: number
  readonly activeAt?: number
  /** Highest durable sequence applied for this session; the snapshot watermark seeds it. */
  readonly watermark?: number
  /** Server process epoch the current projection came from. */
  readonly sourceEpoch?: string
}

export type TeamCue =
  | { readonly id: string; readonly kind: "delegated"; readonly childID: string }
  | { readonly id: string; readonly kind: "reported"; readonly childID: string; readonly outcome: "completed" | "failed" | "cancelled" | "lost" | "resumed" }

export function readTeamCue(payload: unknown): TeamCue | undefined {
  if (!isRecord(payload) || !isRecord(payload.durable) || !isRecord(payload.data)) return undefined
  const id = stringField(payload.id)
  const parentID = stringField(payload.data.sessionID)
  if (id === undefined || !id.startsWith("evt_") || parentID === undefined || payload.durable.aggregateID !== parentID ||
    typeof payload.durable.seq !== "number" || !Number.isInteger(payload.durable.seq) || payload.durable.seq < 0) return undefined
  if (payload.type === "session.tool.success") {
    const structured = recordField(payload.data.structured)
    const childID = structured && stringField(structured.sessionID)
    const callID = stringField(payload.data.callID)
    const messageID = stringField(payload.data.assistantMessageID)
    if (childID === undefined || callID === undefined || messageID === undefined || structured?.status !== "running") return undefined
    return { id: `${messageID}:${callID}:${childID}`, kind: "delegated", childID }
  }
  if (payload.type !== "session.synthetic") return undefined
  const metadata = recordField(payload.data.metadata)
  if (metadata?.source !== "subagent_notification") return undefined
  const childID = stringField(metadata.childID)
  const outcome = metadata.type
  const revision = metadata.revision
  if (childID === undefined || (outcome !== "completed" && outcome !== "failed" && outcome !== "cancelled" && outcome !== "lost" && outcome !== "resumed") ||
    typeof revision !== "number" || !Number.isInteger(revision) || revision < 0) return undefined
  return { id: `${id}:${revision}:${childID}`, kind: "reported", childID, outcome }
}

export function isGoalSteerAdmission(payload: unknown): boolean {
  if (!isRecord(payload) || payload.type !== "session.input.admitted" || !isRecord(payload.data) || !isRecord(payload.data.input)) return false
  const input = payload.data.input
  const autonomy = isRecord(input.data) ? recordField(recordField(input.data.metadata)?.autonomy) : undefined
  return input.type === "synthetic" && autonomy?.goal === true
}

export function changesReviewItems(payload: unknown): boolean {
  if (!isRecord(payload) || typeof payload.type !== "string") return false
  return payload.type.startsWith("session.review.") || payload.type === "coordination.request.escalated" || payload.type === "session.task.updated" || isSessionStateNotice(payload) ||
    ["form.deferred", "question.deferred", "guardrail.deferred", "permission.deferred"].includes(payload.type)
}

export function isSessionStateNotice(payload: unknown): boolean {
  return isRecord(payload) && payload.type === "session.context.observed" && isRecord(payload.data) && payload.data.source === "session-state"
}

/** Caps a derived summary (compaction, non-text tool content) so it cannot dominate the page. */
const messageTextLimit = 4_000

/**
 * Events the client receives but does not project: they carry no user-visible
 * transcript or request state here, so they are ignored without inflating the
 * unhandled counter.
 */
const ignoredEventTypes: readonly string[] = [
  "session.decision.audited",
  "session.decision.audited.1",
  "session.permission.assessed",
  "session.permission.assessed.1",
  "session.work.completed",
  "session.file-change.recorded",
  "guardrail.decided",
  "session.task.updated",
  "session.moved",
  "session.forked",
  "session.deleted",
  "session.usage.recorded",
  "session.usage.updated",
  "session.provider.request.recorded",
  "session.compaction.delta",
  "session.compaction.replaced",
  "todo.updated",
  "server.connected",
]

export function createSessionView(id: string): SessionView {
  return { id, status: "idle", messages: [], requests: [], unhandledEvents: 0 }
}

function formatElapsed(ms: number): string {
  const seconds = Math.max(0, ms) / 1_000
  if (seconds < 60) return `${seconds.toFixed(1)}s`
  const minutes = Math.floor(seconds / 60)
  return `${minutes}m${String(Math.floor(seconds % 60)).padStart(2, "0")}s`
}

/** A settled tool's run time, only when the device reported both its start and its end. */
export function toolElapsed(part: Extract<AssistantPart, { kind: "tool" }>): number | undefined {
  const start = part.ran ?? part.started
  return start === undefined || part.completed === undefined || part.completed < start ? undefined : part.completed - start
}

export function formatPartDuration(ms: number): string {
  if (ms < 1_000) return `${Math.max(0, Math.round(ms))}ms`
  if (ms < 60_000) return `${Math.floor(ms / 1_000)}s`
  return formatElapsed(ms)
}

export function sessionStatusLabel(view: SessionView, now: number, waiting = 0): string {
  const status = sessionExecutionLabel(view, now, waiting)
  return view.autonomy === undefined ? status : [...autonomyModeParts(view.autonomy), status].join(" · ")
}

export function sessionExecutionLabel(view: SessionView, now: number, waiting = 0): string {
  const assistant = view.messages.findLast((message) => message.kind === "assistant")
  const retry = view.status === "running" && assistant?.kind === "assistant" && assistant.completed === undefined ? assistant.retry : undefined
  const retryProgress = assistant?.kind === "assistant" && assistant.parts.some((part) => part.kind === "text" && part.text.length > 0 || part.kind === "reasoning" || part.kind === "tool")
  const activeTool = assistant?.kind === "assistant" ? assistant.parts.findLast((part) => part.kind === "tool" && (part.status === "running" || part.status === "streaming")) : undefined
  const activeReasoning = assistant?.kind === "assistant" ? assistant.parts.findLast((part) => part.kind === "reasoning" && part.completed === undefined) : undefined
  const elapsed = view.executionStarted === undefined ? "" : ` · ${formatElapsed(now - view.executionStarted)}`
  const status = view.status === "failed" ? "provider error"
    : retry && retry.at > now ? `${retry.attempt - 1} failed · retry ${retry.attempt} · in ${Math.ceil((retry.at - now) / 1_000)}s`
    : retry && !retryProgress ? `retrying · attempt ${retry.attempt}`
    : view.status === "running" && activeTool ? `tool running${elapsed}`
    : view.status === "running" && activeReasoning ? `thinking${elapsed}`
    : view.status === "running" && waiting ? `waiting · ${waiting} subagent${waiting === 1 ? "" : "s"}`
    : view.status === "running" ? `cooking${elapsed}`
    : reviewItemsInScope(view).length ? "waiting for your review"
    : waiting ? `waiting · ${waiting} subagent${waiting === 1 ? "" : "s"}` : "ready"
  return status
}

export function sessionStatusTimed(view: SessionView, waiting = 0): boolean {
  if (view.status !== "running") return false
  if (view.requests.length || waiting === 0) return true
  const assistant = view.messages.findLast((message) => message.kind === "assistant")
  if (assistant?.kind === "assistant" && assistant.completed === undefined && assistant.retry) return true
  return assistant?.kind === "assistant" && assistant.parts.some((part) => part.kind === "tool" && (part.status === "running" || part.status === "streaming") || part.kind === "reasoning" && part.completed === undefined)
}

export function toolSummary(part: Extract<AssistantPart, { kind: "tool" }>): string {
  const media = mediaLabels(part)
  if (media.length) return media.join(" · ")
  const input = part.input ?? {}
  const field = (key: string) => typeof input[key] === "string" ? input[key] : undefined
  const name = part.name.toLowerCase()
  if (name === "shell") {
    const command = field("command") ?? "Shell"
    return command.length > 72 ? `${command.slice(0, 35)}…${command.slice(-35)}` : command
  }
  if (name === "read" || name === "write" || name === "edit" || name === "patch") return `${name[0]!.toUpperCase()}${name.slice(1)} ${field("path") ?? "file"}`
  if (name === "grep" || name === "glob") return `${name === "grep" ? "Grep" : "Glob"} "${field("pattern") ?? ""}"${field("path") ? ` in ${field("path")}` : ""}`
  if (name === "subagent") return `${field("agent") ?? field("subagent_type") ?? "General"} Subagent — ${field("description") ?? "Subagent"}`
  if (name === "skill") return `Skill "${field("id") ?? "skill"}"`
  return toolDisplayName(part.name, part.structured)
}

export function shellFailure(part: Pick<Extract<AssistantPart, { kind: "tool" }>, "name" | "status" | "structured">) {
  if (part.status !== "completed" || !/^(shell|bash)$/i.test(part.name)) return undefined
  const output = part.structured
  if (output?.timeout === true) return "Timed out"
  if (output?.memoryLimit === true) return "Memory limit"
  const exit = output?.exit
  return typeof exit === "number" && Number.isSafeInteger(exit) && exit !== 0 ? `Failed · exit ${exit}` : undefined
}

export function toolTone(part: Extract<AssistantPart, { kind: "tool" }>): "success" | "error" | "attention" | "running" {
  if (shellFailure(part)) return "error"
  if (part.name.toLowerCase() === "subagent" && part.structured?.status === "running") return "running"
  if (part.status === "completed") return "success"
  if (part.status === "streaming" || part.status === "running") return "running"
  if (part.status === "unknown") return "attention"
  return /abort|cancel|interrupt|kill/i.test(part.error ?? "") ? "attention" : "error"
}

export function transcriptPartVisible(part: AssistantPart): boolean {
  if (part.kind === "text" || part.kind === "reasoning") return Boolean(part.text.trim())
  return publicTool(part)
}

export function transcriptMessageVisible(message: RemoteMessageView): boolean {
  if (isCompactionRecord(message)) return false
  if (isDotSteerSynthetic(message)) return dotSteerDisplay(message) !== undefined
  if ((message.kind === "system" || message.kind === "synthetic") && isInternalTranscriptEnvelope({ type: message.kind, text: message.text, metadata: { ...message.metadata, ...(message.source ? { contextSource: message.source } : {}) } })) return false
  if (message.kind === "synthetic" && message.metadata?.liveControl !== undefined) return liveControlNotice(message.metadata) !== undefined
  if (message.kind === "synthetic") return Boolean(message.description?.trim()) || classifySyntheticNotice(message) !== undefined
  if (message.kind === "recall") return recallVisible(message.entry)
  if (message.kind === "lifecycle") return lifecycleVisible(message.entry)
  if (message.kind === "assistant") return message.shortened !== undefined || message.parts.some(transcriptPartVisible) || message.completed !== undefined || message.error !== undefined || message.retry !== undefined
  return true
}

const steerTransportBlockPattern = /<(system-update|conversation-checkpoint|shared-context|hidden-metadata|transport-metadata|dots-metadata|internal-context)\b[^>]*>[\s\S]*?<\/\1>/gi
const steerHtmlCommentPattern = /<!--[\s\S]*?-->/g
const steerTransportTagPattern = /<\/?(?:transcript_evidence|steer|user_prompt)\b[^>]*>/gi
const steerControlCharPattern = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g

export function stripSteerTransportMarkup(raw: string): string {
  const cleaned = raw
    .split(/(```[\s\S]*?```|`[^`\n]+`)/g)
    .map((segment, index) => index % 2 === 1
      ? segment.replace(steerControlCharPattern, "")
      : segment
          .replace(steerControlCharPattern, "")
          .replace(steerTransportBlockPattern, "")
          .replace(steerHtmlCommentPattern, "")
          .replace(steerTransportTagPattern, ""))
    .join("")
  return cleaned.replace(/\n{3,}/g, "\n\n").trim()
}

export function isDotSteerSynthetic(message: RemoteMessageView): boolean {
  if (message.kind !== "synthetic") return false
  if (message.source !== undefined) return false
  if (message.delivery === "queue") return false
  if (!message.description?.trim()) return false
  if (message.description === "Parent session history snapshot" || message.text.startsWith("Recent parent session history")) return false
  const metadata = message.metadata
  if (metadata !== undefined && (
    metadata.contextSource !== undefined ||
    metadata.source !== undefined ||
    metadata.dots !== undefined ||
    metadata.autonomy !== undefined ||
    metadata.goalDecision !== undefined ||
    metadata.review !== undefined ||
    metadata.instruction !== undefined ||
    metadata.compactionCheckpoint !== undefined ||
    metadata.decisionInputID !== undefined ||
    metadata.liveControl !== undefined
  )) return false
  if (classifySyntheticNotice(message) !== undefined) return false
  const stripped = stripSteerTransportMarkup(message.text)
  if (stripped !== "" && isInternalTranscriptEnvelope({ type: "synthetic", text: stripped, metadata })) return false
  return true
}

export function dotSteerDisplay(message: RemoteMessageView): { readonly text: string } | undefined {
  if (!isDotSteerSynthetic(message) || message.kind !== "synthetic") return undefined
  const text = stripSteerTransportMarkup(message.text)
  return text === "" ? undefined : { text }
}

export function visibleTranscriptMessages(messages: readonly RemoteMessageView[]): readonly RemoteMessageView[] {
  const visible = messages.filter(transcriptMessageVisible)
  const pendingInput = (message: RemoteMessageView) => message.kind === "user" && message.state === "pending" || message.kind === "synthetic" && message.pending === true
  return [...visible.filter((message) => !pendingInput(message)), ...visible.filter(pendingInput)]
}

function editRevisionOf(value: unknown): number | undefined {
  const revision = numberField(value)
  return revision !== undefined && Number.isSafeInteger(revision) && revision >= 0 ? revision : undefined
}

export function pendingEditRevision(payload: unknown): number | undefined {
  return isRecord(payload) && isRecord(payload.data) ? editRevisionOf(payload.data.editRevision) : undefined
}

export function readPendingInputs(payload: unknown, sessionID: string): readonly RemoteMessageView[] | undefined {
  if (!isRecord(payload) || !Array.isArray(payload.data)) return undefined
  const entries = payload.data.filter((item) => !(isRecord(item) && item.type === "compaction"))
  const rows = entries.flatMap((item): readonly RemoteMessageView[] => {
    if (!isRecord(item) || !isRecord(item.data) || item.sessionID !== sessionID) return []
    const id = stringField(item.id)
    const created = numberField(item.timeCreated)
    const delivery = deliveryField(item.delivery)
    if (id === undefined || created === undefined || delivery === undefined) return []
    if (item.type === "user") {
      const text = stringField(item.data.text)
      if (text === undefined) return []
      const attachments = readAttachments(item.data.files)
      const editRevision = editRevisionOf(item.editRevision)
      return [{ kind: "user", id, text, delivery, state: "pending", created,
        ...(recordField(item.data.metadata)?.inputOrigin === "direct" ? { owned: true } : {}),
        ...(editRevision === undefined ? {} : { editRevision }),
        ...(attachments.length === 0 ? {} : { attachments }), ...dotsInputOf(item.data.metadata) }]
    }
    if (item.type !== "synthetic") return []
    const text = stringField(item.data.text)
    if (text === undefined) return []
    const metadata = recordField(item.data.metadata)
    return [{ kind: "synthetic", id, text, delivery, pending: true, created,
      ...(stringField(item.data.description) === undefined ? {} : { description: stringField(item.data.description) }),
      ...(metadata === undefined ? {} : { metadata }),
      ...(metadata && stringField(metadata.contextSource) ? { source: stringField(metadata.contextSource) } : {}) }]
  })
  return rows.length === entries.length ? rows : undefined
}

export function reconcilePendingInputs(view: SessionView, pending: readonly RemoteMessageView[], retainIDs: ReadonlySet<string> = new Set()): SessionView {
  const known = new Map(view.messages.map((message) => [message.id, message]))
  const retained = view.messages.filter((message) =>
    !(message.kind === "user" && message.state === "pending" || message.kind === "synthetic" && message.pending) || retainIDs.has(message.id))
  const admitted = pending.flatMap((message) => {
    const existing = known.get(message.id)
    if (existing && !(existing.kind === "user" && existing.state === "pending" || existing.kind === "synthetic" && existing.pending)) return []
    return [{ ...message, ...(existing?.kind === "user" && message.kind === "user" && existing.attachments && !message.attachments ? { attachments: existing.attachments } : {}) }]
  })
  if (admitted.length === 0 && retained.length === view.messages.length) return view
  return { ...view, messages: [...retained.filter((message) => !admitted.some((item) => item.id === message.id)), ...admitted] }
}

const memberEventKinds = ["completed", "failed", "interrupted", "question", "permission", "review", "escalated"] as const
export type MemberEventKind = (typeof memberEventKinds)[number]

const goalInterventionLabels = new Map<string, string>([
  ["verify", "Goal · Verify"],
  ["challenge_assumption", "Goal · Challenge assumption"],
  ["change_strategy", "Goal · Change strategy"],
  ["realign", "Goal · Realign"],
  ["correct", "Goal · Correct"],
  ["reconcile", "Goal · Reconcile"],
  ["wait", "Goal · Waiting"],
  ["continue", "Goal · steer"],
])

export function classifySyntheticNotice(message: RemoteMessageView):
  | { readonly kind: "subagent"; readonly label: string; readonly status: "completed" | "failed" | "waiting" | "updated"; readonly excerpt?: string }
  | { readonly kind: "completion"; readonly label: string; readonly status: string; readonly description: string }
  | { readonly kind: "goal"; readonly label: string; readonly text: string }
  | { readonly kind: "member"; readonly label: string; readonly event: MemberEventKind; readonly memberSessionID: string; readonly requestID?: string; readonly excerpt?: string; readonly escalatedBy?: string }
  | LiveControlNotice
  | undefined {
  if (message.kind !== "synthetic") return undefined
  const metadata = message.metadata
  const live = liveControlNotice(metadata)
  if (live) return live
  if (metadata?.source === "project_notification") {
    const event = memberEventKinds.find((kind) => kind === metadata.event)
    if (event === undefined || typeof metadata.memberSessionID !== "string" || metadata.memberSessionID.length === 0) return undefined
    const label = typeof metadata.title === "string" && metadata.title.length > 0 ? metadata.title : metadata.memberSessionID
    return { kind: "member", label, event, memberSessionID: metadata.memberSessionID,
      ...(typeof metadata.requestID === "string" && metadata.requestID.length > 0 ? { requestID: metadata.requestID } : {}),
      ...(typeof metadata.excerpt === "string" && metadata.excerpt.trim() ? { excerpt: metadata.excerpt } : {}),
      ...(event === "escalated" && isRecord(metadata.escalatedBy) && typeof metadata.escalatedBy.sessionID === "string" && metadata.escalatedBy.sessionID.length > 0
        ? { escalatedBy: typeof metadata.escalatedBy.title === "string" && metadata.escalatedBy.title.length > 0 ? metadata.escalatedBy.title : metadata.escalatedBy.sessionID } : {}) }
  }
  if (metadata?.source === "subagent_notification") {
    const type = metadata.type
    const status = type === "completed" || type === "failed" || type === "waiting" ? type : type === "question" ? "waiting" : "updated"
    const label = typeof metadata.agent === "string" ? metadata.agent : typeof metadata.childID === "string" ? metadata.childID : "Subagent"
    return { kind: "subagent", label, status, ...(typeof metadata.excerpt === "string" && metadata.excerpt.trim() ? { excerpt: metadata.excerpt } : {}) }
  }
  if (metadata?.source === "subagent" || metadata?.source === "shell") {
    const label = metadata.source === "shell" ? "Shell" : typeof metadata.agent === "string" ? metadata.agent : "Subagent"
    const status = metadata.state === "completed" ? "finished" : metadata.state === "error" ? "failed" : metadata.state === "cancelled" ? "cancelled" : typeof metadata.state === "string" ? metadata.state : "finished"
    return { kind: "completion", label, status, description: message.description ?? "" }
  }
  const autonomy = isRecord(metadata?.autonomy) ? metadata.autonomy : undefined
  if (autonomy?.goal === true || message.id.startsWith("msg_goal_")) {
    const description = typeof message.description === "string" ? message.description.trim() : ""
    const intervention = typeof autonomy?.intervention === "string" ? goalInterventionLabels.get(autonomy.intervention) : undefined
    const label = autonomy?.restart === true || message.description === "Goal · restart" || (message.id.startsWith("msg_goal_") && autonomy === undefined && message.description === undefined)
      ? "Goal · restart"
      : autonomy?.recovery !== undefined || message.description === "Goal · recovery"
        ? "Goal · recovery"
        : description.startsWith("Goal · ") && description.length > "Goal · ".length
          ? description
          : intervention ?? "Goal · steer"
    return { kind: "goal", label, text: message.text }
  }
  return undefined
}

export function noticeSummary(source: string | undefined, text: string): string | undefined {
  const prefix = source === "session-state" ? "Authoritative current Session state (JSON):\n"
    : source === "team-view" ? "Internal orchestration context (JSON). Use it to coordinate work. Do not surface subagent status unless the user explicitly asks; report a failure only when it blocks the requested outcome:\n" : undefined
  if (!prefix || !text.startsWith(prefix)) return undefined
  const unavailable = source === "session-state" ? "Session state · unavailable" : "TeamView · unavailable"
  try {
    const value: unknown = JSON.parse(text.slice(prefix.length).split("\n")[0] ?? "")
    if (!isRecord(value)) return unavailable
    if (source === "session-state") {
      const count = Array.isArray(value.todos) ? value.todos.length : 0
      const autonomy = readAutonomyState({ data: value.autonomy })
      return ["Session state", ...(autonomy === undefined ? ["autonomy modes not received"] : autonomyModeParts(autonomy)), `${count} ${count === 1 ? "task" : "tasks"}`].join(" · ")
    }
    const children = Array.isArray(value.children) ? value.children : []
    const states = children.flatMap((child) => isRecord(child) && typeof child.state === "string" ? [child.state] : [])
    const omitted = typeof value.omitted === "number" && value.omitted > 0 ? value.omitted : 0
    if (!states.length) return omitted ? `TeamView · ${omitted} omitted` : "TeamView · no children"
    return `TeamView · ${[...new Set(states)].map((state) => `${states.filter((item) => item === state).length} ${state}`).concat(omitted ? [`${omitted} omitted`] : []).join(" · ")}`
  } catch {
    return unavailable
  }
}

export function boundedText(
  text: string,
  limit = messageTextLimit,
): { readonly text: string; readonly truncated: boolean } {
  if (text.length <= limit) return { text, truncated: false }
  return { text: text.slice(0, limit), truncated: true }
}

/** Collapsed-output budget: a few lines, also bounded by characters. */
const previewLineLimit = 12
const previewCharLimit = 2_000

/**
 * Collapsed preview of available text. `hasMore` is true only when the preview is
 * shorter than the text, so a control built on it always changes what is rendered.
 */
export function previewText(
  text: string,
  limit: { readonly lines: number; readonly chars: number } = { lines: previewLineLimit, chars: previewCharLimit },
): { readonly text: string; readonly hasMore: boolean } {
  const wholeLines = text.split("\n").slice(0, limit.lines).join("\n")
  const cut = wholeLines.length > limit.chars ? wholeLines.slice(0, limit.chars) : wholeLines
  return { text: cut, hasMore: cut.length < text.length }
}

/**
 * Source-side limit notice. It stays separate from the collapsed preview so a
 * "Show more" control never has to stand in for output the device did not send.
 */
export function shellOutputNotice(output: ShellOutputView): string | undefined {
  if (output.cursor < output.size) {
    return `Showing the first ${output.cursor} of ${output.size} bytes retained on the device; the rest stays on the device.`
  }
  if (output.truncated) return `The device reports this output as truncated at ${output.size} bytes.`
  return undefined
}

function readShellOutput(value: unknown): ShellOutputView | undefined {
  if (!isRecord(value)) return undefined
  const text = typeof value.output === "string" ? value.output : undefined
  const cursor = numberField(value.cursor)
  const size = numberField(value.size)
  if (text === undefined || cursor === undefined || size === undefined) return undefined
  return { text, cursor, size, truncated: value.truncated === true }
}

/** Reads a `session.shell.output` response envelope: `{ data: Shell.Output }`. */
export function readShellOutputPage(payload: unknown): (ShellOutputView & { readonly command?: string }) | undefined {
  if (!isRecord(payload)) return undefined
  const page = readShellOutput(payload.data)
  if (!page) return undefined
  return { ...page, ...(typeof payload.command === "string" ? { command: payload.command } : {}), ...(typeof payload.status === "string" ? { status: payload.status } : {}) }
}

/**
 * Applies a device page that starts at byte zero, from a `session.shell.*` event or a
 * snapshot message. A client that already fetched past it keeps its longer text: both
 * are decodings of the same capture prefix, so the device page adds nothing new.
 */
export function mergeShellOutputSnapshot(
  existing: ShellOutputView | undefined,
  page: ShellOutputView,
): ShellOutputView {
  if (existing === undefined || existing.cursor < page.cursor) return { ...page, text: shellOutputTail(page.text) }
  return {
    ...existing,
    text: shellOutputTail(existing.text),
    size: Math.max(existing.size, page.size),
    truncated: existing.truncated || page.truncated,
  }
}

/**
 * Appends one fetched continuation page. `from` is the byte cursor the page was asked
 * for, so bytes a durable update already delivered are dropped instead of repeated. A
 * device read clamps a cursor past its own capture to the captured size, so a reply can
 * name a smaller cursor than the client holds and must never rewind it.
 */
export const SHELL_OUTPUT_TAIL_LIMIT = 256 * 1024

function shellOutputTail(text: string): string {
  if (text.length <= SHELL_OUTPUT_TAIL_LIMIT) return text
  const tail = text.slice(-SHELL_OUTPUT_TAIL_LIMIT)
  const newline = tail.indexOf("\n")
  return newline > 0 && newline < SHELL_OUTPUT_TAIL_LIMIT / 2 ? tail.slice(newline + 1) : tail
}

export function appendShellOutputPage(
  existing: ShellOutputView | undefined,
  page: ShellOutputView,
  from: number,
): ShellOutputView {
  if (existing !== undefined && existing.cursor > from) {
    return {
      ...existing,
      text: shellOutputTail(existing.text),
      size: Math.max(existing.size, page.size),
      truncated: existing.truncated || page.truncated,
    }
  }
  return {
    text: shellOutputTail(`${existing?.text ?? ""}${page.text}`),
    ...(page.status === undefined && existing?.status === undefined ? {} : { status: page.status ?? existing?.status }),
    cursor: Math.max(existing?.cursor ?? 0, page.cursor),
    size: Math.max(existing?.size ?? 0, page.size),
    truncated: (existing?.truncated ?? false) || page.truncated,
  }
}

/**
 * The shell a tool call ran on the device, read from the `structured` record the device
 * sent. A tool call that carries no such record has no readable capture: the transcript
 * never carries a capture path, and remote input never selects one.
 */
export function toolShellID(part: Extract<AssistantPart, { kind: "tool" }>): string | undefined {
  const value = part.structured?.shellID
  return typeof value === "string" && /^sh_[A-Za-z0-9]+$/.test(value) ? value : undefined
}

/**
 * The paged capture the client holds for one shell, from its transcript message or from
 * the tool call that ran it. `undefined` means no page has been read for that shell yet.
 */
export function shellOutputFor(view: SessionView, shellID: string): ShellOutputView | undefined {
  const message = view.messages.find(
    (entry): entry is Extract<RemoteMessageView, { kind: "shell" }> =>
      entry.kind === "shell" && entry.shellID === shellID,
  )
  return message === undefined ? findToolShellPart(view, shellID)?.shellOutput : message.output
}

/** The client page-request state for one shell, wherever the client holds that shell. */
export function shellOutputFetchFor(view: SessionView, shellID: string): ShellOutputFetch | undefined {
  const message = view.messages.find(
    (entry): entry is Extract<RemoteMessageView, { kind: "shell" }> =>
      entry.kind === "shell" && entry.shellID === shellID,
  )
  return message === undefined ? findToolShellPart(view, shellID)?.shellOutputFetch : message.outputFetch
}

/** Records the client page-request state for one shell without touching device data. */
export function withShellOutputFetch(view: SessionView, shellID: string, fetch: ShellOutputFetch): SessionView {
  return updateShellOutput(
    view,
    shellID,
    (message) => ({ ...message, outputFetch: fetch }),
    (part) => ({ ...part, shellOutputFetch: fetch }),
  )
}

/**
 * Applies one fetched page to the shell it names, wherever the client holds that shell.
 * A shell the view no longer contains is left alone, so a late page cannot attach to a
 * different shell or session.
 */
export function withShellOutputPage(
  view: SessionView,
  shellID: string,
  page: ShellOutputView,
  from: number,
  fetch: ShellOutputFetch,
): SessionView {
  return updateShellOutput(
    view,
    shellID,
    (message) => ({ ...message, output: appendShellOutputPage(message.output, page, from), outputFetch: fetch }),
    (part) => ({ ...part, shellOutput: appendShellOutputPage(part.shellOutput, page, from), shellOutputFetch: fetch }),
  )
}

function findToolShellPart(
  view: SessionView,
  shellID: string,
): Extract<AssistantPart, { kind: "tool" }> | undefined {
  for (const message of view.messages) {
    if (message.kind !== "assistant" || message.shortened) continue
    for (const part of message.parts) {
      if (part.kind === "tool" && toolShellID(part) === shellID) return part
    }
  }
  return undefined
}

function updateShellOutput(
  view: SessionView,
  shellID: string,
  updateMessage: (
    message: Extract<RemoteMessageView, { kind: "shell" }>,
  ) => Extract<RemoteMessageView, { kind: "shell" }>,
  updatePart: (part: Extract<AssistantPart, { kind: "tool" }>) => Extract<AssistantPart, { kind: "tool" }>,
): SessionView {
  let changed = false
  const messages = view.messages.map((message) => {
    if (message.kind === "shell" && message.shellID === shellID) {
      changed = true
      return updateMessage(message)
    }
    if (message.kind !== "assistant" || message.shortened) return message
    if (!message.parts.some((part) => part.kind === "tool" && toolShellID(part) === shellID)) return message
    changed = true
    return {
      ...message,
      parts: message.parts.map((part) =>
        part.kind === "tool" && toolShellID(part) === shellID ? updatePart(part) : part,
      ),
    }
  })
  return changed ? { ...view, messages } : view
}

/** Reads a Protocol response envelope: the JSON body is `{ data: [...] }`. */
function readDataList(payload: unknown): readonly unknown[] {
  if (!isRecord(payload) || !Array.isArray(payload.data)) return []
  return payload.data
}

export function readSessionInfoList(payload: unknown): readonly unknown[] {
  return readDataList(payload).filter(isConversationRoot)
}

export function readMessageList(payload: unknown): readonly RemoteMessageView[] {
  return readDataList(payload).flatMap((item) => {
    const message = readProjectedMessage(item)
    return message ? [message] : []
  })
}

export function readAutonomyState(payload: unknown): SessionAutonomyView | undefined {
  const data = dataOf(payload)
  if (!isRecord(data) || (data.mode !== undefined && data.mode !== "normal")) return undefined
  const modes = readModes(data)
  if (modes === undefined) return undefined
  const execution = data.execution === undefined ? undefined : readExecutionMode(data.execution)
  if (data.execution !== undefined && execution === undefined) return undefined
  const request = data.goalRequest
  const goalRequest = isRecord(request) && typeof request.generation === "number" && Number.isSafeInteger(request.generation)
    && typeof request.text === "string" && typeof request.maxNoProgress === "number"
    && (request.status === "accepted" || request.status === "generating" || request.status === "active" || request.status === "failed")
    ? { generation: request.generation, text: request.text, maxNoProgress: request.maxNoProgress,
        status: request.status as NonNullable<SessionAutonomyView["goalRequest"]>["status"],
        failure: stringField(request.failure) } : undefined
  const goal = isRecord(data.goal) ? readGoal(data.goal) : undefined
  return {
    mode: "normal",
    ...modes,
    ...(execution === undefined ? {} : { execution }),
    ...(typeof data.revision === "number" && Number.isSafeInteger(data.revision) ? { revision: data.revision } : {}),
    ...(goalRequest ? { goalRequest } : {}),
    ...(goal === undefined ? {} : { goal }),
    ...(isRecord(data.defer) ? { defer: {} } : {}),
  }
}

export function readAutonomy(payload: unknown): SessionAutonomyView | undefined {
  const data = dataOf(payload)
  if (!isRecord(data)) return undefined
  const state = readAutonomyState(payload)
  const effective = readEffective(data.effective)
  if (state === undefined || effective === undefined) return undefined
  return { ...state, effective }
}

function readModes(value: Record<string, unknown>): AutonomyModes | undefined {
  const permissions = readAutonomyMode(value.permissions)
  const guardrails = readAutonomyMode(value.guardrails)
  const answers = readAutonomyMode(value.answers)
  return permissions === undefined || guardrails === undefined || answers === undefined ? undefined : { permissions, guardrails, answers }
}

function readEffective(value: unknown): EffectiveAutonomyView | undefined {
  if (!isRecord(value) || !isRecord(value.inherited) || typeof value.deferred !== "boolean" || typeof value.guardrailsEnabled !== "boolean") return undefined
  const modes = readModes(value)
  if (modes === undefined) return undefined
  const execution = value.execution === undefined ? "sandboxed" : readExecutionMode(value.execution)
  if (execution === undefined) return undefined
  const inherited: { -readonly [Category in AutonomyCategory]?: string } = {}
  for (const category of autonomyCategories) {
    const source = value.inherited[category]
    if (source === undefined) continue
    if (typeof source !== "string") return undefined
    inherited[category] = source
  }
  return { ...modes, inherited, deferred: value.deferred, guardrailsEnabled: value.guardrailsEnabled, execution }
}

export function applySessionEvent(view: SessionView, payload: unknown, now: number): SessionView {
  const event = readEvent(payload)
  if (!event) return bump(view)
  if (ignoredEventTypes.includes(event.type)) return view
  const data = event.data
  const activeAt = event.created === undefined ? view.activeAt : Math.max(view.activeAt ?? event.created, event.created)
  switch (event.type) {
    case "session.autonomy.updated": {
      if (data.sessionID !== view.id || !isRecord(data.state) || typeof data.revision !== "number") return view
      const state = readAutonomyState({ data: { ...data.state, revision: data.revision } })
      if (!state || data.revision <= (view.autonomy?.revision ?? -1)) return view
      const pending = view.autonomy?.effectivePending || data.effectiveChanged === true || (state.defer === undefined) !== (view.autonomy?.defer === undefined)
      return { ...view, autonomy: { ...state, effective: view.autonomy?.effective, ...(pending ? { effectivePending: true } : {}) } }
    }
    case "session.prediction.updated": {
      const sessionID = stringField(data.sessionID)
      const sourceMessageID = stringField(data.sourceMessageID)
      const text = typeof data.text === "string" ? data.text : undefined
      if (sessionID !== view.id || sourceMessageID === undefined || text === undefined) return view
      return { ...view, prediction: text === "" ? undefined : { sessionID, sourceMessageID, text } }
    }
    case "session.created": {
      const created = readModelRef(data.model)
      return {
        ...view,
        ...(data.scope === undefined ? { scope: "bound" as const } : data.scope === "bound" || data.scope === "standalone" ? { scope: data.scope } : {}),
        title: stringField(data.title) ?? view.title,
        agent: stringField(data.agent) ?? view.agent,
        model: created ?? view.model,
        updatedAt: now,
      }
    }
    case "session.renamed":
      return { ...view, title: stringField(data.title) ?? view.title, updatedAt: now }
    case "session.archived":
      return { ...view, archived: true, removed: view.removed === true || data.removed === true, updatedAt: now }
    case "session.unarchived":
      return { ...view, archived: false, removed: false, updatedAt: now }
    case "session.agent.selected":
      return { ...view, agent: stringField(data.agent) ?? view.agent, updatedAt: now }
    case "session.model.selected": {
      const auto = event.metadata?.["ycoding.automaticModel"] === true
      const selected = auto ? undefined : readModelRef(data.model)
      const measured = view.contextWindow?.model
      const stale = selected !== undefined && measured !== undefined && (selected.providerID !== measured.providerID || selected.id !== measured.id)
      return { ...view, model: auto ? undefined : selected ?? view.model, autoModel: auto, ...(stale ? { contextWindow: undefined } : {}), updatedAt: now }
    }
    case "session.diagnostics.updated": {
      if (stringField(data.sessionID) !== view.id || !isRecord(data.diagnostics)) return view
      const context = isRecord(data.diagnostics.context) ? data.diagnostics.context : undefined
      const window = readContextWindow(data.diagnostics.model, context?.total, context?.limit, data.diagnostics.contextBreakdown)
      const tokens = isRecord(data.diagnostics.tokens) ? data.diagnostics.tokens : undefined
      const stepDiagnostics = tokens && readStepUsage(tokens.uncachedInput, tokens.output, tokens.reasoning,
        tokens.cacheRead, tokens.cacheWrite, data.diagnostics.cache)?.stepDiagnostics
      const estimated = window && claudeContextEstimate(window.model, data.diagnostics.cache)
      return { ...view, generationSpeed: readGenerationSpeed(data.diagnostics.generationSpeed),
        contextWindow: window && { ...window, ...(estimated ? { estimated: true } : {}), ...(stepDiagnostics ? { stepDiagnostics } : {}) }, updatedAt: now }
    }
    case "session.execution.started":
      return { ...clearAssistantRetry(view), status: "running", executionObserved: view.executionObserved === "settled" ? "restarted" : undefined, executionStarted: now, updatedAt: now }
    case "session.execution.succeeded":
      return { ...clearAssistantRetry(view), status: "idle", executionObserved: "settled", executionStarted: undefined, updatedAt: now, activeAt }
    case "session.execution.failed":
      return { ...clearAssistantRetry(view), status: "failed", executionObserved: "settled", executionStarted: undefined, lastError: readError(data.error), updatedAt: now, activeAt }
    case "session.execution.interrupted":
      return { ...clearAssistantRetry(view), status: "interrupted", executionObserved: "settled", executionStarted: undefined, updatedAt: now, activeAt }
    case "session.status":
      return applyStatus(view, data, now)
    case "session.idle":
      return { ...clearAssistantRetry(view), status: "idle", executionObserved: "settled", executionStarted: undefined, updatedAt: now }
    case "session.retry.scheduled":
      return { ...withAssistant(view, data, now, (message) => ({ ...message, parts: message.parts.filter((part) => part.kind === "tool" && part.ran !== undefined && (part.status === "completed" || part.status === "failed")), retry: readAssistantRetry(data) ?? message.retry })), status: "running", updatedAt: now }
    case "session.input.admitted":
      return applyAdmitted(view, data, now)
    case "session.input.promoted": {
      const pending = view.messages.find(message => message.id === data.inputID)
      const promoted: RemoteMessageView | undefined = pending?.kind === "user" && pending.state === "pending"
        ? { ...pending, state: "promoted" }
        : pending?.kind === "synthetic" && pending.pending
          ? { ...pending, pending: false }
          : undefined
      if (!promoted) return view
      if (promoted.kind === "synthetic" && promoted.delivery !== "queue") return replaceMessage(view, promoted)
      return { ...view, messages: [...view.messages.filter(message => message !== pending), promoted] }
    }
    case "session.input.withdrawn": {
      const id = stringField(data.inputID)
      return { ...view, messages: view.messages.filter((message) => !(message.id === id && message.kind === "user" && message.state === "pending")) }
    }
    case "session.input.deleted":
      return { ...view, messages: view.messages.filter((message) => message.id !== data.inputID) }
    case "session.input.steered":
      return updateUserMessage(view, stringField(data.inputID), (message) => message.state === "pending" ? { ...message, delivery: "steer" } : message)
    case "session.input.consumed": {
      const ids = stringList(data.inputIDs)
      return ids.reduce(
        (current, id) => updateUserMessage(current, id, (message) => ({ ...message, state: "consumed" })),
        view,
      )
    }
    case "session.step.started":
      return withAssistant(view, data, now, (message) => {
        const stepModel = readModelRef(data.model)
        return {
          ...message,
          created: message.parts.length === 0 ? now : message.created,
          agent: stringField(data.agent) ?? message.agent,
          model: stepModel ?? message.model,
          retry: undefined,
        }
      })
    case "session.step.rerouted":
      return withAssistant(view, data, now, (message) => ({
        ...message,
        model: readModelRef(data.model) ?? message.model,
        parts: [],
        retry: undefined,
      }))
    case "session.step.ended":
    case "session.step.failed": {
      const next = withAssistant(view, data, now, (message) => ({
        ...message,
        completed: now,
        retry: undefined,
        ...(stringField(data.finish) === undefined ? {} : { finish: stringField(data.finish) }),
        ...(event.type === "session.step.failed" ? { error: readError(data.error)?.message ?? "The step failed" } : {}),
        ...(stringField(data.snapshotUnavailable) === undefined ? {} : { snapshotUnavailable: stringField(data.snapshotUnavailable) }),
        ...snapshotPaths(data.files),
      }))
      const id = stringField(data.assistantMessageID)
      const assistant = next.messages.find((item) => item.id === id && item.kind === "assistant")
      const model = (assistant?.kind === "assistant" ? assistant.model : undefined) ?? next.model
      const contextWindow = readAssistantContext({ model, tokens: data.tokens, metadata: event.metadata, diagnostics: {
        contextLimit: data.contextLimit, contextBreakdown: data.contextBreakdown, providerCache: data.providerCache } })
      const subscription = model?.providerID === "antigravity" || claudeContextEstimate(model, data.providerCache)
      const contextHistory = boundContextHistory([...next.contextHistory ?? [], contextPoint(event.created ?? now, model, contextWindow, data)])
      return { ...next, ...(contextWindow === undefined && !subscription ? {} : { contextWindow }), contextHistory, activeAt }
    }
    case "session.text.started":
      return withTextPart(view, data, now, (part) => part)
    case "session.text.delta":
      return applyDelta(event.metadata, data.delta, (append) => withTextPart(view, data, now, (part) => ({ ...part, text: append(part.text) })))
    case "session.text.ended":
      return withTextPart(view, data, now, (part) => ({
        ...part,
        text: stringField(data.text) ?? part.text,
        ...(phaseField(data.phase) === undefined ? {} : { phase: phaseField(data.phase) }),
      }))
    case "session.reasoning.started":
      return withReasoningPart(view, data, now, (part) => ({ ...part, started: part.started ?? now }))
    case "session.reasoning.delta":
      return applyDelta(event.metadata, data.delta, (append) => withReasoningPart(view, data, now, (part) => ({ ...part, text: append(part.text) })))
    case "session.reasoning.ended":
      return withReasoningPart(view, data, now, (part) => ({ ...part, text: stringField(data.text) ?? part.text, completed: now }))
    case "session.tool.input.started":
      return withToolPart(view, data, now, (part) => ({
        ...part,
        name: stringField(data.name) ?? part.name,
        status: "streaming",
        started: part.started ?? now,
      }))
    case "session.tool.input.delta":
      return applyDelta(event.metadata, data.delta, (append) => withToolPart(view, data, now, (part) => ({
        ...part,
        status: "streaming",
        inputText: append(part.inputText ?? ""),
      })))
    case "session.tool.input.ended":
      return withToolPart(view, data, now, (part) => ({
        ...part,
        status: "running",
        inputText: stringField(data.text) ?? part.inputText,
      }))
    case "session.tool.called":
      return withToolPart(view, data, now, (part) => ({
        ...part,
        status: "running",
        ran: part.ran ?? now,
        ...(typeof data.executed === "boolean" ? { providerExecuted: part.providerExecuted === true || data.executed } : {}),
        input: recordField(data.input) ?? part.input,
      }))
    case "session.tool.invocation-settled": {
      const message = view.messages.find((item) => item.id === data.assistantMessageID)
      const invocation = data.invocation
      if (message?.kind !== "assistant" || !message.parts.some((part) => part.kind === "tool" && part.callID === data.callID && part.name === "execute") || !ToolInvocation.isSettled(invocation)) return view
      return withToolPart(view, data, now, (part) => ({ ...part, structured: ToolInvocation.settle(part.structured, invocation) }))
    }
    case "session.tool.progress":
      return withToolPart(view, data, now, (part) => ({
        ...part,
        status: "running",
        content: readToolContent(data.content),
        structured: part.name === "execute" ? ToolInvocation.mergeStructured(part.structured, data.structured) : recordField(data.structured) ?? part.structured,
      }))
    case "session.tool.success":
      return withToolPart(view, data, now, (part) => ({
        ...part,
        status: "completed",
        completed: now,
        ...(typeof data.executed === "boolean" ? { providerExecuted: part.providerExecuted === true || data.executed } : {}),
        content: readToolContent(data.content),
        input: recordField(data.input) ?? part.input,
        structured: part.name === "execute" ? ToolInvocation.mergeStructured(part.structured, data.structured) : recordField(data.structured) ?? part.structured,
      }))
    case "session.tool.failed":
      return withToolPart(view, data, now, (part) => ({
        ...part,
        status: "failed",
        completed: now,
        ...(typeof data.executed === "boolean" ? { providerExecuted: part.providerExecuted === true || data.executed } : {}),
        error: readError(data.error)?.message ?? "The tool failed",
      }))
    case "session.shell.started":
    case "session.shell.ended":
      return applyShell(view, event, now)
    case "session.context.observed":
      return pushMessage(view, {
        kind: data.source === "team-view" ? "synthetic" : "system",
        id: event.id ?? `context_${view.messages.length}`,
        text: stringField(data.text) ?? "",
        ...(stringField(data.source) ? { source: stringField(data.source) } : {}),
        created: now,
      })
    case "session.instructions.updated": {
      const keys = Object.keys(recordField(data.delta) ?? {})
      if (keys.length === 0 || recordField(event.metadata?.instructions)?.initial === true) return view
      return pushMessage(view, {
        kind: "system",
        id: (event.id ?? `instructions_${view.messages.length}`).replace(/^evt_/, "msg_"),
        text: `Instructions updated: ${keys.join(", ")}`,
        created: event.created ?? now,
      })
    }
    case "session.compaction.admitted":
      return withCompaction(view, data, "pending", event.created ?? now)
    case "session.compaction.started":
      return withCompaction(view, data, "running", event.created ?? now)
    case "session.compaction.ended":
      return stringField(data.jobID) === undefined ? view : {
        ...withCompaction(view, data, "completed", event.created ?? now),
        contextWindow: undefined,
        contextHistory: boundContextHistory([...view.contextHistory ?? [], compactionPoint(event.created ?? now, data)]),
      }
    case "session.compaction.failed":
      return withCompaction(view, data, "failed", event.created ?? now, readError(data.error)?.message)
    case "session.guardrail.decided":
    case "session.guardrail.decided.1": {
      const decisions = readGuardrailDecisions({ data: { decisions: [{ ...data, sessionID: data.reviewSessionID, created: event.created ?? now }] } }, view.id) ?? []
      return { ...view, guardrailDecisions: mergeGuardrailDecisions(view.guardrailDecisions ?? [], decisions) }
    }
    case "session.guardrail.escalated":
    case "session.guardrail.escalated.1": {
      if (stringField(data.sessionID) !== view.id) return view
      const escalation = readGuardrailProvenance(data) ?? {}
      return replaceMessage(view, { kind: "system", id: (event.id ?? `escalation_${view.messages.length}`).replace(/^evt_/, "msg_"), text: escalationText(escalation), guardrail: escalation, created: event.created ?? now })
    }
    case "session.synthetic":
      return pushMessage(view, {
        kind: "synthetic",
        id: event.id ?? `synthetic_${view.messages.length}`,
        text: stringField(data.text) ?? "",
        ...(stringField(data.description) === undefined ? {} : { description: stringField(data.description) }),
        ...(recordField(data.metadata) === undefined ? {} : { metadata: recordField(data.metadata) }),
        ...(isRecord(data.metadata) && stringField(data.metadata.contextSource) ? { source: stringField(data.metadata.contextSource) } : {}),
        created: now,
      })
    case "session.skill.activated":
      return {
        ...pushMessage(view, {
          kind: "notice",
          id: event.id ?? `skill_${view.messages.length}`,
          notice: "skill",
          text: `Skill activated: ${stringField(data.name) ?? stringField(data.id) ?? "unknown"}`,
          created: now,
        }),
        skillRevision: (view.skillRevision ?? 0) + 1,
      }
    case "session.skill.deactivated":
      return { ...view, skillRevision: (view.skillRevision ?? 0) + 1 }
    case "session.cue.detected":
    case "session.recall.recorded":
      return applyRecallEvent(view, payload)
    case "session.lifecycle.recorded":
    case "session.harness.evaluated":
    case "session.harness.proposed":
    case "session.harness.probed":
    case "session.harness.composed":
    case "session.harness.adopted":
    case "session.harness.rolled-back":
    case "session.harness.reflected":
      return applyLifecycleEvent(view, payload)
    case "session.scenario.saved": {
      if (data.sessionID !== view.id) return view
      const scenarios = applyScenarioEvent(view.scenarios, data)
      return scenarios === view.scenarios ? view : { ...view, scenarios }
    }
    case "session.message.rated": {
      if (data.sessionID !== undefined && data.sessionID !== view.id) return view
      const reply = view.messages.find((message) => message.id === data.messageID)
      if (reply?.kind !== "assistant") return view
      return replaceMessage(view, { ...reply, rating: readRating(data.rating) })
    }
    case "session.revert.staged":
      return { ...pushNotice(view, "revert", "Revert staged", now), revert: readStagedRevert(data.revert) }
    case "session.revert.cleared":
      return { ...pushNotice(view, "revert", "Revert cleared", now), revert: undefined }
    case "session.revert.committed":
      return { ...pushNotice(view, "revert", `Revert committed to ${stringField(data.to) ?? "boundary"}`, now),
        revert: undefined, contextWindow: undefined }
    case "permission.asked":
      return pushRequest(view, {
        kind: "permission",
        id: stringField(data.id) ?? "permission",
        ...requestOrigin(data),
        action: stringField(data.action) ?? "unknown action",
        resources: stringList(data.resources),
        ...permissionSave(data.save),
        ...permissionMetadata(data.metadata),
        ...(readGuardrailProvenance(data.escalation) === undefined ? {} : { escalation: readGuardrailProvenance(data.escalation) }),
        ...projectEscalationOf(data),
        askedAt: now,
      })
    case "coordination.request.escalated":
      return attachProjectEscalation(view, data)
    case "permission.replied":
    case "permission.cancelled":
    case "permission.deferred":
    case "guardrail.deferred":
      return removeRequest(view, stringField(data.requestID))
    case "guardrail.asked": {
      const ruleIDs = stringList(data.ruleIDs)
      return pushRequest(view, {
        kind: "guardrail",
        id: stringField(data.id) ?? "guardrail",
        sessionID: stringField(data.sessionID) ?? view.id,
        ...(stringField(data.rootSessionID) === undefined ? {} : { rootSessionID: stringField(data.rootSessionID) }),
        action: stringField(data.action) ?? "unknown action",
        resources: stringList(data.resources),
        ...(ruleIDs.length === 0 ? {} : { ruleIDs }),
        reason: stringField(data.reason) ?? "Guardrail review required",
        ...(readGuardrailProvenance(data.escalation) === undefined ? {} : { escalation: readGuardrailProvenance(data.escalation) }),
        ...(isRecord(data.metadata) ? { metadata: data.metadata } : {}),
        ...(numberField(data.created) === undefined ? {} : { created: numberField(data.created) }),
        ...projectEscalationOf(data),
        askedAt: now,
      })
    }
    case "guardrail.cancelled": {
      const requestID = stringField(data.requestID)
      if (!view.requests.some((request) => request.kind === "guardrail" && request.id === requestID)) return removeRequest(view, requestID)
      return pushNotice(removeRequest(view, requestID), "guardrail-closed", guardrailClosedNotice(data.reason), now)
    }
    case "guardrail.replied": {
      const decisions = readGuardrailDecisions({ data: { decisions: [{ ...data, created: event.created ?? now }] } }, view.id) ?? []
      return {
        ...removeRequest(view, stringField(data.requestID)),
        ...(decisions.length > 0 ? { guardrailDecisions: mergeGuardrailDecisions(view.guardrailDecisions ?? [], decisions) } : {}),
      }
    }
    case "form.created": {
      const form = readForms([data.form])[0]
      if (form === undefined || form.sessionID !== view.id) return view
      return pushRequest(view, { kind: "form", id: form.id, form, ...(isRecord(data.form) ? { ...projectEscalationOf(data.form), ...requestCreated(data.form) } : {}), askedAt: now })
    }
    case "form.assessed": {
      const assessment = readFormAssessment(data.assessment)
      if (data.sessionID !== view.id || assessment === undefined) return view
      return { ...view, requests: view.requests.map((request) => request.kind === "form" && request.id === data.id
        ? { ...request, form: { ...request.form, assessment } } : request) }
    }
    case "form.replied":
    case "form.cancelled":
    case "form.timed_out":
    case "form.deferred":
      return data.sessionID === view.id ? removeRequest(view, stringField(data.id)) : view
    default:
      return bump(view)
  }
}

function applyDelta(metadata: unknown, delta: unknown, apply: (append: (current: string) => string) => SessionView): SessionView {
  const offset = numberField(recordField(metadata)?.["ycoding.offset"])
  const added = stringField(delta) ?? ""
  let incomplete = false
  const view = apply((current) => {
    if (offset === undefined) return current + added
    if (offset <= current.length) return current + added.slice(current.length - offset)
    incomplete = true
    return current
  })
  return incomplete ? { ...view, incomplete: true } : view
}

/** Adds what a running reply had produced when the Session was read, which its stored parts do not hold yet. */
function withLiveParts(parts: readonly AssistantPart[], value: unknown): readonly AssistantPart[] {
  const live = recordField(value)
  if (live === undefined) return parts
  return parts.map((part) => {
    if (part.kind !== "tool") {
      const text = stringField(recordField(live[part.kind])?.[String(part.ordinal)])
      return text === undefined || text.length <= part.text.length ? part : { ...part, text, live: true }
    }
    const tool = recordField(recordField(live.tool)?.[part.callID])
    if (tool === undefined) return part
    const input = stringField(tool.input)
    const structured = recordField(tool.structured)
    return {
      ...part,
      live: true,
      ...(input !== undefined && input.length > (part.inputText ?? "").length ? { inputText: input } : {}),
      ...(tool.content === undefined ? {} : { content: readToolContent(tool.content) }),
      ...(structured === undefined ? {} : { structured: part.name === "execute" ? ToolInvocation.mergeStructured(part.structured, structured) : structured }),
    }
  })
}

function excerpt(parts: readonly AssistantPart[]): readonly AssistantPart[] {
  return parts.flatMap((part): AssistantPart[] => {
    if (part.kind === "text") return [part]
    if (part.kind === "reasoning" || !publicTool(part)) return []
    const structured = part.structured
    const fields = part.name === "shell" || part.name === "bash" ? ["exit", "timeout", "memoryLimit", "shellID"]
      : part.name === "subagent" || part.name === "task" ? ["status"] : []
    const summary = Object.fromEntries(fields.flatMap(key => {
      const value = structured?.[key]
      if (key === "exit" && typeof value === "number" || (key === "timeout" || key === "memoryLimit") && typeof value === "boolean" ||
        key === "shellID" && typeof value === "string" && /^sh_[A-Za-z0-9]{1,125}$/.test(value) ||
        key === "status" && typeof value === "string" && ["running", "completed", "failed", "cancelled"].includes(value)) return [[key, value]]
      return []
    }))
    return [{ kind: "tool", name: part.name, callID: part.callID, status: part.status, content: [], structured: summary,
      started: part.started, ran: part.ran, completed: part.completed, providerExecuted: part.providerExecuted }]
  })
}

export function readSnapshotParts(content: unknown): readonly AssistantPart[] {
  if (!Array.isArray(content)) return []
  const parts: AssistantPart[] = []
  for (const item of content) {
    if (!isRecord(item)) continue
    if (item.type === "text") {
      parts.push({
        kind: "text",
        ordinal: parts.filter((part) => part.kind === "text").length,
        text: stringField(item.text) ?? "",
        ...(phaseField(item.phase) === undefined ? {} : { phase: phaseField(item.phase) }),
      })
      continue
    }
    if (item.type === "reasoning") {
      const time = recordField(item.time)
      parts.push({ kind: "reasoning", ordinal: parts.filter((part) => part.kind === "reasoning").length, text: stringField(item.text) ?? "", ...(time && numberField(time.created) !== undefined ? { started: numberField(time.created) } : {}), ...(time && numberField(time.completed) !== undefined ? { completed: numberField(time.completed) } : {}) })
      continue
    }
    if (item.type === "tool") {
      const state = isRecord(item.state) ? item.state : {}
      const rawStatus = stringField(state.status)
      const status = rawStatus === "error" || rawStatus === "failed"
        ? "failed"
        : rawStatus === "streaming" || rawStatus === "running" || rawStatus === "completed"
          ? rawStatus
          : "unknown"
      const time = recordField(item.time)
      parts.push({
        kind: "tool",
        callID: stringField(item.id) ?? `tool-${parts.length}`,
        name: stringField(item.name) ?? "tool",
        status,
        ...(status === "unknown" && rawStatus !== undefined ? { rawStatus } : {}),
        ...(typeof item.executed === "boolean" ? { providerExecuted: item.executed } : {}),
        ...(stringField(state.input) === undefined ? {} : { inputText: stringField(state.input) }),
        ...(recordField(state.input) === undefined ? {} : { input: recordField(state.input) }),
        content: readToolContent(state.content),
        ...(time && numberField(time.created) !== undefined ? { started: numberField(time.created) } : {}),
        ...(time && numberField(time.ran) !== undefined ? { ran: numberField(time.ran) } : {}),
        ...(time && numberField(time.completed) !== undefined ? { completed: numberField(time.completed) } : {}),
        ...(recordField(state.structured) === undefined ? {} : { structured: recordField(state.structured) }),
        ...(readError(state.error)?.message === undefined ? {} : { error: readError(state.error)?.message }),
      })
    }
  }
  return parts
}

export function readToolContent(content: unknown): readonly ToolContentBlock[] {
  if (!Array.isArray(content)) return []
  return content.flatMap((item): readonly ToolContentBlock[] => {
    if (!isRecord(item)) return []
    const type = stringField(item.type) ?? "unknown"
    if (type === "text") {
      const text = stringField(item.text)
      if (text === undefined) return []
      const visible = text.replace(
        /\.\.\. output truncated; full content saved to [^\r\n]*|\[output truncated; full output saved to: [^\r\n]*/g,
        "[full output retained on the device]",
      )
      return [{ kind: "text", text: visible, ...(visible === text ? {} : { sourceTruncated: true }) }]
    }
    if (type === "file") {
      const mime = stringField(item.mime)
      const uri = stringField(item.uri)
      if (mime !== undefined && imageMimes.has(mime) && uri !== undefined &&
        uri.startsWith(`data:${mime};base64,`) && isWellFormedBase64(uri.slice(`data:${mime};base64,`.length)))
        return [{ kind: "image", uri, mime, ...(stringField(item.name) === undefined ? {} : { name: stringField(item.name) }) }]
      return [{ kind: "other", type, summary: stringField(item.name) ?? "File" }]
    }
    const summary = Object.entries(item)
      .flatMap(([key, entry]) => (typeof entry === "string" ? [`${key}: ${boundedText(entry, 200).text}`] : []))
      .join(", ")
    return [{ kind: "other" as const, type, summary }]
  })
}

export function isRestartRecoveryPromptText(text: string | undefined): boolean {
  if (text === undefined) return false
  const normalized = text.trim()
  return normalized.startsWith("The service restarted while these tool calls were running:") ||
    normalized.includes("Await a Continue or Stop decision through the review box.")
}

export type ActiveSkill = { readonly id: string; readonly name: string; readonly content: string; readonly activationMessageID: string }
export type SkillPair = readonly [ActiveSkill, ActiveSkill]
export type SessionSkillsState = { readonly active: readonly ActiveSkill[]; readonly conflicts: readonly SkillPair[] }

export function readSessionSkills(payload: unknown): SessionSkillsState | undefined {
  const data = dataOf(payload)
  if (!Array.isArray(data)) return undefined
  const skills = new Map<string, { source: ActiveSkill; matches: Set<string> }>()
  for (const row of data) {
    if (!isRecord(row)) return undefined
    if (row.state === "inactive") continue
    if (row.state !== "active" || typeof row.id !== "string" || !row.id.trim() || skills.has(row.id) ||
      typeof row.name !== "string" || typeof row.content !== "string" || typeof row.activationMessageID !== "string" || !Array.isArray(row.conflicts)) return undefined
    const matches = new Set<string>()
    for (const conflict of row.conflicts) {
      if (!isRecord(conflict) || typeof conflict.id !== "string") return undefined
      if (conflict.type === "skill" && conflict.id !== row.id) matches.add(conflict.id)
    }
    skills.set(row.id, { source: { id: row.id, name: row.name, content: row.content, activationMessageID: row.activationMessageID }, matches })
  }
  const active = [...skills.values()].map((entry) => entry.source)
  const conflicts: SkillPair[] = []
  for (const entry of skills.values()) {
    for (const id of entry.matches) {
      const other = skills.get(id)
      if (!other?.matches.delete(entry.source.id)) continue
      conflicts.push([entry.source, other.source])
    }
  }
  return { active, conflicts }
}

export function skillConflicts(payload: unknown): readonly SkillPair[] | undefined {
  return readSessionSkills(payload)?.conflicts
}

export function readReviewItems(payload: unknown): readonly ReviewItemView[] | undefined {
  const data = dataOf(payload)
  if (!Array.isArray(data)) return undefined
  return data.flatMap((value): readonly ReviewItemView[] => {
    if (!isRecord(value) || !isRecord(value.payload)) return []
    const itemID = stringField(value.itemID)
    const sessionID = stringField(value.sessionID)
    const rootSessionID = stringField(value.rootSessionID)
    const sessionTitle = stringField(value.sessionTitle)
    const created = numberField(value.created)
    const reason = reviewReasons.find((entry) => entry === value.reason)
    const child = isRecord(value.child) && typeof value.child.agent === "string" && typeof value.child.description === "string"
      ? { agent: value.child.agent, description: value.child.description } : undefined
    if (itemID === undefined || !itemID.startsWith("rvw_") || sessionID === undefined || rootSessionID === undefined || sessionTitle === undefined || created === undefined || reason === undefined) return []
    const base = { itemID, sessionID, rootSessionID, sessionTitle, created, reason,
      ...(typeof value.choice === "string" ? { choice: value.choice } : {}),
      ...(typeof value.confidence === "number" && Number.isFinite(value.confidence) ? { confidence: value.confidence } : {}),
      ...(value.kind === "guardrail" ? readGuardrailProvenance(value) : {}),
      ...(value.payload.type === "question" ? {} : projectEscalationOf(value.payload)),
      ...(child === undefined ? {} : { child }) }
    const payload = value.payload
    const strings = (list: unknown) => Array.isArray(list) && list.every((item) => typeof item === "string") ? list as readonly string[] : undefined
    if (value.kind === "question" && payload.type === "form") {
      const form = readForms([{ id: itemID, sessionID, title: payload.title, fields: payload.fields, ...(payload.questionTool === true ? { metadata: { kind: "question" } } : {}) }])[0]
      return form === undefined ? [] : [{ ...base, kind: "question", form, answers: "form" }]
    }
    if (value.kind === "question" && payload.type === "question" && Array.isArray(payload.questions)) {
      const fields = payload.questions.flatMap((question, index): readonly FormFieldView[] => {
        if (!isRecord(question) || typeof question.question !== "string" || typeof question.header !== "string" || !Array.isArray(question.options)) return []
        const options = question.options.flatMap((option) => isRecord(option) && typeof option.label === "string"
          ? [{ value: option.label, label: option.label, ...(typeof option.description === "string" ? { description: option.description } : {}) }] : [])
        if (options.length !== question.options.length) return []
        const custom = question.custom !== false
        return [question.multiple === true
          ? { key: `q${index}`, type: "multiselect", title: question.header, description: question.question, options, custom }
          : { key: `q${index}`, type: "string", title: question.header, description: question.question, ...(options.length ? { options, custom } : {}) }]
      })
      if (fields.length === 0 || fields.length !== payload.questions.length) return []
      return [{ ...base, kind: "question", form: { id: itemID, sessionID, title: "Question", metadata: { kind: "question" }, fields }, answers: "questions" }]
    }
    if (value.kind === "subagent_question" && payload.type === "subagent_question" && typeof payload.text === "string") {
      if (reason === "restart" || isRestartRecoveryPromptText(payload.text)) return [{ ...base, kind: "recovery", tools: [] }]
      return [{ ...base, kind: "subagent_question", text: payload.text }]
    }
    if (value.kind === "recovery" && payload.type === "recovery" && Array.isArray(payload.tools) && payload.tools.length > 0) {
      const tools = payload.tools.flatMap((tool): readonly RecoveryToolView[] => isRecord(tool) && typeof tool.messageID === "string" && typeof tool.callID === "string" && typeof tool.name === "string"
        ? [{ messageID: tool.messageID, callID: tool.callID, name: tool.name }] : [])
      return tools.length === payload.tools.length ? [{ ...base, kind: "recovery", tools }] : []
    }
    const resources = strings(payload.resources)
    if (value.kind === "permission" && payload.type === "permission" && typeof payload.action === "string" && resources !== undefined)
      return [{ ...base, kind: "permission", action: payload.action, resources, ...permissionSave(payload.save) }]
    const ruleIDs = strings(payload.ruleIDs)
    if (value.kind === "guardrail" && payload.type === "guardrail" && typeof payload.action === "string" && resources !== undefined && ruleIDs !== undefined &&
      typeof payload.reason === "string")
      return [{ ...base, kind: "guardrail", action: payload.action, resources, ruleIDs, detail: payload.reason }]
    return []
  })
}

export function reviewItemsInScope(view: Pick<SessionView, "id" | "review">): readonly ReviewItemView[] {
  return view.review?.items.filter((item) => item.rootSessionID === view.id || item.sessionID === view.id) ?? []
}

/** Reads the browser-safe structural projection of `FormInfo` without importing runtime code. */
export function readForms(value: unknown): readonly FormView[] {
  if (!Array.isArray(value)) return []
  return value.flatMap((item): readonly FormView[] => {
    if (!isRecord(item)) return []
    const id = stringField(item.id)
    const sessionID = stringField(item.sessionID)
    const title = stringField(item.title)
    if (id === undefined || sessionID === undefined || title === undefined || !Array.isArray(item.fields)) return []
    const fields = item.fields.flatMap(readFormField)
    const assessment = readFormAssessment(item.assessment)
    return fields.length === 0 || fields.length !== item.fields.length ? [] : [{ id, sessionID, title, ...(recordField(item.metadata) === undefined ? {} : { metadata: recordField(item.metadata) }), fields, ...(assessment === undefined ? {} : { assessment }) }]
  })
}

export function readFormAssessment(value: unknown): FormAssessment | undefined {
  const record = recordField(value)
  if (!record || (record.mode !== "manual" && record.mode !== "approve_for_me" && record.mode !== "auto" && record.mode !== "yolo") ||
    typeof record.sourceSessionID !== "string" || !Array.isArray(record.fields)) return undefined
  const fields = record.fields.flatMap((value: unknown): FormFieldAssessment[] => {
    const field = recordField(value)
    if (!field || typeof field.key !== "string" ||
      (field.status !== "pending" && field.status !== "assessed" && field.status !== "unavailable" && field.status !== "not_assessed") ||
      typeof field.reason !== "string" || !field.reason.trim() || field.reason.length > 500) return []
    const grades = Array.isArray(field.grades) ? field.grades.flatMap((value: unknown): FormOptionGrade[] => {
      const grade = recordField(value)
      if (!grade || typeof grade.choice !== "string" || typeof grade.confidence !== "number" || !Number.isFinite(grade.confidence) ||
        grade.confidence < 0 || grade.confidence > 1 || typeof grade.evidence !== "string" || !grade.evidence.trim() || grade.evidence.length > 500) return []
      return [{ choice: grade.choice, confidence: grade.confidence, evidence: grade.evidence }]
    }) : undefined
    if (field.grades !== undefined && (!Array.isArray(field.grades) || grades?.length !== field.grades.length)) return []
    const recommendation = field.recommendation === undefined ? undefined : stringList(field.recommendation)
    if (field.recommendation !== undefined && (!Array.isArray(field.recommendation) || recommendation?.length !== field.recommendation.length)) return []
    if (field.confidence !== undefined && (typeof field.confidence !== "number" || !Number.isFinite(field.confidence) || field.confidence < 0 || field.confidence > 1)) return []
    return [{ key: field.key, status: field.status, reason: field.reason,
      ...(grades === undefined ? {} : { grades }),
      ...(recommendation === undefined ? {} : { recommendation }),
      ...(field.confidence === undefined ? {} : { confidence: field.confidence }),
    }]
  })
  return fields.length === record.fields.length ? { mode: record.mode, sourceSessionID: record.sourceSessionID, fields } : undefined
}

function readFormField(value: unknown): readonly FormFieldView[] {
  if (!isRecord(value)) return []
  const key = stringField(value.key)
  const type = stringField(value.type)
  if (key === undefined || type === undefined) return []
  const when = readFormWhen(value.when)
  if (value.when !== undefined && (!Array.isArray(value.when) || when.length !== value.when.length)) return []
  const common = { key, ...(stringField(value.title) === undefined ? {} : { title: stringField(value.title) }), ...(stringField(value.description) === undefined ? {} : { description: stringField(value.description) }), ...(typeof value.required === "boolean" ? { required: value.required } : {}), ...(value.when === undefined ? {} : { when }) }
  if (type === "external") {
    const url = stringField(value.url)
    return url === undefined ? [] : [{ key, type, url, ...(stringField(value.title) === undefined ? {} : { title: stringField(value.title) }), ...(stringField(value.description) === undefined ? {} : { description: stringField(value.description) }) }]
  }
  if (type === "string") {
    const options = readFormOptions(value.options)
    if (value.options !== undefined && (!Array.isArray(value.options) || options.length !== value.options.length)) return []
    return [{ ...common, type,
      ...(value.options === undefined ? {} : { options }),
      ...(typeof value.custom === "boolean" ? { custom: value.custom } : {}),
      ...(typeof value.default === "string" ? { default: value.default } : {}),
      ...(typeof value.placeholder === "string" ? { placeholder: value.placeholder } : {}),
      ...(typeof value.pattern === "string" ? { pattern: value.pattern } : {}),
      ...(typeof value.minLength === "number" ? { minLength: value.minLength } : {}),
      ...(typeof value.maxLength === "number" ? { maxLength: value.maxLength } : {}),
      ...(value.format === "email" || value.format === "uri" || value.format === "date" || value.format === "date-time" ? { format: value.format } : {}),
    }]
  }
  if (type === "multiselect") {
    const options = readFormOptions(value.options)
    if (!Array.isArray(value.options) || options.length !== value.options.length) return []
    return [{ ...common, type, options,
      ...(typeof value.custom === "boolean" ? { custom: value.custom } : {}),
      ...(Array.isArray(value.default) ? { default: stringList(value.default) } : {}),
      ...(typeof value.minItems === "number" ? { minItems: value.minItems } : {}),
      ...(typeof value.maxItems === "number" ? { maxItems: value.maxItems } : {}),
    }]
  }
  if (type === "number" || type === "integer") return [{ ...common, type, ...(typeof value.minimum === "number" ? { minimum: value.minimum } : {}), ...(typeof value.maximum === "number" ? { maximum: value.maximum } : {}), ...(typeof value.default === "number" ? { default: value.default } : {}) }]
  if (type === "boolean") return [{ ...common, type, ...(typeof value.default === "boolean" ? { default: value.default } : {}) }]
  return []
}

function readFormOptions(value: unknown) { return Array.isArray(value) ? value.flatMap((option) => isRecord(option) && stringField(option.value) !== undefined && stringField(option.label) !== undefined ? [{ value: stringField(option.value) ?? "", label: stringField(option.label) ?? "", ...(stringField(option.description) === undefined ? {} : { description: stringField(option.description) }) }] : []) : [] }
function readFormWhen(value: unknown): readonly FormWhenView[] { return Array.isArray(value) ? value.flatMap((when) => isRecord(when) && stringField(when.key) !== undefined && (when.op === "eq" || when.op === "neq") && (typeof when.value === "string" || typeof when.value === "number" || typeof when.value === "boolean") ? [{ key: stringField(when.key) ?? "", op: when.op, value: when.value }] : []) : [] }

function readError(
  value: unknown,
): { readonly code: string; readonly message: string } | undefined {
  if (!isRecord(value)) return undefined
  const code = stringField(value.code) ?? stringField(value.type)
  const message = stringField(value.message)
  if (code === undefined && message === undefined) return undefined
  return { code: code ?? "error", message: message ?? code ?? "unknown error" }
}

function readAssistantRetry(value: unknown): Extract<RemoteMessageView, { kind: "assistant" }>["retry"] {
  if (!isRecord(value)) return undefined
  const attempt = positiveInteger(value.attempt)
  const at = numberField(value.at)
  const error = readError(value.error)
  return attempt === undefined || at === undefined || at < 0 ? undefined : { attempt, at, code: error?.code ?? "unknown", ...(error ? { message: error.message } : {}) }
}

const waitingForSpace = "waiting_for_space"

function applyStatus(current: SessionView, data: Record<string, unknown>, now: number): SessionView {
  const status = isRecord(data.status) ? data.status : {}
  const messages = current.messages.filter((message) => message.id !== waitingForSpace)
  const view = messages.length === current.messages.length ? current : bump({ ...current, messages })
  if (status.type === "retry" && numberField(status.attempt) === 0)
    return pushMessage(view, { kind: "assistant", id: waitingForSpace, parts: [{ kind: "text", ordinal: 0, text: stringField(status.message) ?? "" }], created: now })
  if (status.type === "busy") return { ...view, status: "running", updatedAt: now }
  if (status.type === "idle") return { ...clearAssistantRetry(view), status: view.status === "failed" || view.status === "interrupted" ? view.status : "idle", executionStarted: undefined, updatedAt: now }
  if (status.type === "retry") {
    const assistant = view.messages.findLast((message) => message.kind === "assistant")
    return { ...(assistant?.kind !== "assistant" ? view : withAssistant(view, { assistantMessageID: assistant.id }, now, (message) => ({ ...message,
      retry: { attempt: numberField(status.attempt) ?? 1, at: numberField(status.next) ?? now, code: stringField(status.message) ?? "retrying" } }))),
      status: "running",
      updatedAt: now,
    }
  }
  return bump(view)
}

function bump(view: SessionView): SessionView {
  return { ...view, unhandledEvents: view.unhandledEvents + 1 }
}

function readEvent(
  payload: unknown,
): { readonly type: string; readonly id?: string; readonly created?: number; readonly metadata?: Record<string, unknown>; readonly data: Record<string, unknown> } | undefined {
  if (!isRecord(payload)) return undefined
  const type = stringField(payload.type)
  if (type === undefined) return undefined
  if (!isRecord(payload.data)) return undefined
  return { type, id: stringField(payload.id), created: numberField(payload.created), metadata: recordField(payload.metadata), data: payload.data }
}

function applyAdmitted(view: SessionView, data: Record<string, unknown>, now: number): SessionView {
  const id = stringField(data.inputID)
  if (id === undefined) return bump(view)
  const existing = view.messages.find((message) => message.id === id)
  // `session.input.admitted` carries `SessionPending.Message`: `{ type, data, delivery }`.
  const pending = isRecord(data.input) ? data.input : {}
  const payload = isRecord(pending.data) ? pending.data : pending
  if (pending.type === "synthetic") {
    const metadata = recordField(payload.metadata)
    const delivery = deliveryField(pending.delivery)
    const message: RemoteMessageView = {
      kind: "synthetic",
      id,
      text: stringField(payload.text) ?? "",
      ...(delivery === undefined ? {} : { delivery }),
      ...(stringField(payload.description) ? { description: stringField(payload.description) } : {}),
      ...(metadata === undefined ? {} : { metadata }),
      ...(metadata && stringField(metadata.contextSource) ? { source: stringField(metadata.contextSource) } : {}),
      pending: true,
      created: existing?.kind === "synthetic" ? existing.created : now,
    }
    return existing ? replaceMessage(view, message) : pushMessage(view, message)
  }
  const text = stringField(payload.text) ?? (existing?.kind === "user" ? existing.text : "")
  const attachments = readAttachments(payload.files)
  const editRevision = editRevisionOf(pending.editRevision)
  const message: RemoteMessageView = {
    kind: "user",
    ...(editRevision === undefined ? {} : { editRevision }),
    id,
    text,
    ...(attachments.length > 0 ? { attachments } : existing?.kind === "user" && existing.attachments ? { attachments: existing.attachments } : {}),
    delivery: deliveryField(pending.delivery),
    ...dotsInputOf(payload.metadata),
    ...(recordField(payload.metadata)?.inputOrigin === "direct" ? { owned: true } : {}),
    state: existing?.kind === "user" ? existing.state : "pending",
    created: existing?.kind === "user" ? existing.created : now,
  }
  return existing ? replaceMessage(view, message) : pushMessage(view, message)
}

function pushNotice(view: SessionView, notice: Extract<RemoteMessageView, { kind: "notice" }>["notice"], text: string, now: number): SessionView {
  return pushMessage(view, { kind: "notice", id: `notice_${notice}_${view.messages.length}`, notice, text, created: now })
}

function updateUserMessage(
  view: SessionView,
  id: string | undefined,
  update: (message: Extract<RemoteMessageView, { kind: "user" }>) => Extract<RemoteMessageView, { kind: "user" }>,
): SessionView {
  if (id === undefined) return bump(view)
  const existing = view.messages.find((message) => message.id === id)
  if (!existing || existing.kind !== "user") return view
  return replaceMessage(view, update(existing))
}

function withAssistant(
  view: SessionView,
  data: Record<string, unknown>,
  now: number,
  update: (
    message: Extract<RemoteMessageView, { kind: "assistant" }>,
  ) => Extract<RemoteMessageView, { kind: "assistant" }>,
): SessionView {
  const id = stringField(data.assistantMessageID)
  if (id === undefined) return bump(view)
  const existing = view.messages.find((message) => message.id === id)
  if (existing && existing.kind !== "assistant") return view
  const message =
    existing ?? { kind: "assistant" as const, id, parts: [] as readonly AssistantPart[], created: now }
  const updated = update(message)
  if (updated.shortened && updated.parts !== message.parts) return replaceMessage(view, { ...updated, parts: excerpt(updated.parts) })
  return existing ? replaceMessage(view, updated) : pushMessage(view, updated)
}

export function clearAssistantRetry(view: SessionView): SessionView {
  const assistant = view.messages.findLast((message) => message.kind === "assistant")
  return assistant?.kind === "assistant" && assistant.retry ? replaceMessage(view, { ...assistant, retry: undefined }) : view
}

function withTextPart(
  view: SessionView,
  data: Record<string, unknown>,
  now: number,
  update: (part: Extract<AssistantPart, { kind: "text" }>) => Extract<AssistantPart, { kind: "text" }>,
): SessionView {
  return withPart(view, data, now, "text", update, (ordinal) => ({ kind: "text", ordinal, text: "" }))
}

function withReasoningPart(
  view: SessionView,
  data: Record<string, unknown>,
  now: number,
  update: (part: Extract<AssistantPart, { kind: "reasoning" }>) => Extract<AssistantPart, { kind: "reasoning" }>,
): SessionView {
  return withPart(view, data, now, "reasoning", update, (ordinal) => ({ kind: "reasoning", ordinal, text: "" }))
}

function withPart<Kind extends "text" | "reasoning">(
  view: SessionView,
  data: Record<string, unknown>,
  now: number,
  kind: Kind,
  update: (part: Extract<AssistantPart, { kind: Kind }>) => Extract<AssistantPart, { kind: Kind }>,
  create: (ordinal: number) => Extract<AssistantPart, { kind: Kind }>,
): SessionView {
  const ordinal = numberField(data.ordinal)
  if (ordinal === undefined) return bump(view)
  return withAssistant(view, data, now, (message) => {
    const index = message.parts.findIndex((part) => part.kind === kind && part.ordinal === ordinal)
    if (index < 0) return { ...message, parts: [...message.parts, update(create(ordinal))] }
    return {
      ...message,
      parts: message.parts.map((part, position) =>
        position === index ? update(part as Extract<AssistantPart, { kind: Kind }>) : part,
      ),
    }
  })
}

function withToolPart(
  view: SessionView,
  data: Record<string, unknown>,
  now: number,
  update: (part: Extract<AssistantPart, { kind: "tool" }>) => Extract<AssistantPart, { kind: "tool" }>,
): SessionView {
  const callID = stringField(data.callID)
  if (callID === undefined) return bump(view)
  return withAssistant(view, data, now, (message) => {
    const index = message.parts.findIndex((part) => part.kind === "tool" && part.callID === callID)
    if (index < 0) {
      const created: Extract<AssistantPart, { kind: "tool" }> = {
        kind: "tool",
        callID,
        name: stringField(data.name) ?? "tool",
        status: "running",
        content: [],
      }
      return { ...message, parts: [...message.parts, update(created)] }
    }
    return {
      ...message,
      parts: message.parts.map((part, position) =>
        position === index && part.kind === "tool" ? update(part) : part,
      ),
    }
  })
}

function applyShell(view: SessionView, event: NonNullable<ReturnType<typeof readEvent>>, now: number): SessionView {
  const data = event.data
  if (data.sessionID !== undefined && data.sessionID !== view.id) return view
  const shell = isRecord(data.shell) ? data.shell : data
  const shellID = stringField(shell.id) ?? stringField(data.shellID)
  if (shellID === undefined) return bump(view)
  const ended = event.type === "session.shell.ended"
  const existing = view.messages.find(
    (entry): entry is Extract<RemoteMessageView, { kind: "shell" }> => entry.kind === "shell" && entry.shellID === shellID,
  )
  if (!ended && existing) return view
  const id = existing?.id ?? (!ended && event.id?.startsWith("evt_") ? event.id.replace(/^evt_/, "msg_") : shellID)
  if (!existing && view.messages.some((entry) => entry.id === id)) return bump(view)
  const recorded = event.created ?? now
  const output = readShellOutput(data.output)
  const exit = numberField(shell.exit) ?? existing?.exit
  const message: Extract<RemoteMessageView, { kind: "shell" }> = {
    ...existing,
    kind: "shell",
    id,
    shellID,
    command: stringField(shell.command) ?? existing?.command ?? "command",
    status: ended ? stringField(shell.status) ?? "exited" : "running",
    ...(exit === undefined ? {} : { exit }),
    ...(output === undefined ? {} : { output: mergeShellOutputSnapshot(existing?.output, output) }),
    created: existing?.created ?? recorded,
    ...(ended ? { completed: recorded } : {}),
  }
  const next = existing ? replaceMessage(view, message) : pushMessage(view, message)
  return { ...next, updatedAt: now }
}

function withCompaction(
  view: SessionView,
  data: Record<string, unknown>,
  status: "pending" | "running" | "completed" | "failed",
  created: number,
  error?: string,
): SessionView {
  const jobID = stringField(data.jobID)
  const existing = view.messages.find((message) => message.kind === "compaction" && (message.jobID === jobID && jobID !== undefined || message.id === jobID))
  const id = existing?.id ?? jobID ?? stringField(data.inputID) ?? `compaction_${view.messages.length}`
  const trigger = stringField(data.reason) ?? stringField(data.trigger)
  const messageTrigger = trigger ?? (existing?.kind === "compaction" ? existing.trigger : undefined)
  const boundary = isRecord(data.boundary) ? stringField(data.boundary.messageID) : undefined
  const metrics = readCompactionMetrics(data.metrics)
  const message: Extract<RemoteMessageView, { kind: "compaction" }> = {
    kind: "compaction",
    id,
    status,
    ...(jobID ? { jobID } : {}),
    ...(status === "failed" ? { failureCode: stringField(data.code) ?? readError(data.error)?.code } : {}),
    ...(status === "completed" && boundary !== undefined ? { boundaryMessageID: boundary } : {}),
    ...(messageTrigger === undefined ? {} : { trigger: messageTrigger }),
    ...(metrics ? { metrics } : {}),
    created: existing?.kind === "compaction" && existing.created !== undefined ? existing.created : created,
    ...(error === undefined ? {} : { error }),
  }
  const updated = existing ? replaceMessage(view, message) : pushMessage(view, message)
  return { ...updated, messages: withCurrentCompactions(updated.messages),
    ...(view.compactionHistory === undefined || jobID === undefined ? {} : { compactionHistory: updateCompactionHistory(view.compactionHistory, message) }) }
}

/** An older page in place of the newest one. `places` leads back, one entry for each page opened. */
export type CompactionBrowseView = {
  readonly places: readonly string[]
  readonly page?: RemoteCompactionHistory
  readonly read?: "loading" | "failed"
  readonly retry?: "older" | "newer"
}

function updateCompactionHistory(history: RemoteCompactionHistory, message: Extract<RemoteMessageView, { kind: "compaction" }>): RemoteCompactionHistory {
  if (message.jobID === undefined) return history
  const prior = history.data.find((entry) => entry.jobID === message.jobID)
  if (prior && (prior.status === "completed" || prior.status === "failed") && (message.status === "pending" || message.status === "running")) return history
  const entry = { jobID: message.jobID, trigger: message.trigger ?? prior?.trigger ?? "", status: message.status,
    created: message.created ?? prior?.created ?? 0,
    ...(message.status === "completed" && (message.metrics ?? prior?.metrics) ? { metrics: message.metrics ?? prior?.metrics } : {}),
    ...(message.status === "failed" && message.failureCode ? { code: message.failureCode } : {}) }
  const entries = prior === undefined ? [...history.data, entry] : history.data.map((item) => item.jobID === message.jobID ? entry : item)
  const saved = (item: typeof entry | typeof prior) => item?.status === "completed" && item.metrics ? item.metrics.inputTokens - item.metrics.retainedTokens : 0
  const omitted = entries.length > RemoteLimits.maxCompactionHistory ? entries[0] : undefined
  return { ...history, data: omitted === undefined ? entries : entries.slice(1),
    ...(omitted === undefined ? {} : { truncated: true, moved: true as const }),
    completedBefore: history.completedBefore + (omitted?.status === "completed" && omitted.metrics ? 1 : 0),
    completedCount: history.completedCount + Number(entry.status === "completed" && entry.metrics !== undefined) - Number(prior?.status === "completed" && prior.metrics !== undefined),
    totalSavedTokens: history.totalSavedTokens + saved(entry) - saved(prior) }
}

function readCompactionMetrics(value: unknown): NonNullable<RemoteCompactionHistory["data"][number]["metrics"]> | undefined {
  if (!isRecord(value)) return undefined
  if (!nonNegativeInteger(value.excludedMessages) || !nonNegativeInteger(value.excludedParts) || !nonNegativeInteger(value.inputTokens) || !nonNegativeInteger(value.retainedTokens)) return undefined
  return { excludedMessages: value.excludedMessages, excludedParts: value.excludedParts, inputTokens: value.inputTokens, retainedTokens: value.retainedTokens }
}

function nonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
}

function readOriginalHistory(value: unknown): RemoteCompactionHistory["original"] {
  if (!isRecord(value) || !nonNegativeInteger(value.messages) || !nonNegativeInteger(value.estimatedTokens) || typeof value.complete !== "boolean") return undefined
  const earliestMessageID = stringField(value.earliestMessageID)
  return { messages: value.messages, estimatedTokens: value.estimatedTokens, complete: value.complete,
    ...(earliestMessageID === undefined ? {} : { earliestMessageID }) }
}

export function readCompactionHistory(value: unknown, before?: string): RemoteCompactionHistory | undefined {
  if (!isRecord(value) || !Array.isArray(value.data) || value.data.length > RemoteLimits.maxCompactionHistory || typeof value.truncated !== "boolean" ||
    typeof value.completedBefore !== "number" || !Number.isSafeInteger(value.completedBefore) || value.completedBefore < 0 ||
    typeof value.completedCount !== "number" || !Number.isSafeInteger(value.completedCount) || value.completedCount < 0 ||
    typeof value.totalSavedTokens !== "number" || !Number.isSafeInteger(value.totalSavedTokens)) return undefined
  const data = value.data.map((item): RemoteCompactionHistory["data"][number] | undefined => {
    if (!isRecord(item) || typeof item.jobID !== "string" || !/^cmp_[A-Za-z0-9_-]+$/.test(item.jobID) ||
      typeof item.trigger !== "string" || item.trigger.length === 0 || item.trigger.length > 64 ||
      (item.status !== "pending" && item.status !== "running" && item.status !== "completed" && item.status !== "failed") ||
      typeof item.created !== "number" || !Number.isSafeInteger(item.created) || item.created < 0) return undefined
    const status = item.status
    const metrics = status === "completed" ? readCompactionMetrics(item.metrics) : undefined
    const code = status === "failed" ? stringField(item.code) : undefined
    if (status === "completed" && !metrics || status === "failed" && (code === undefined || code.length > 64)) return undefined
    return { jobID: item.jobID, trigger: item.trigger, status, created: item.created,
      ...(metrics ? { metrics } : {}), ...(code ? { code } : {}) }
  })
  if (data.some((item) => item === undefined)) return undefined
  const entries = data.filter((item): item is NonNullable<typeof item> => item !== undefined)
  const completed = entries.filter((item) => item.status === "completed")
  if (value.completedBefore + completed.length !== value.completedCount || before === undefined && !value.truncated && value.completedBefore > 0) return undefined
  const older = value.older
  if (older !== undefined && (typeof older !== "string" || older.length === 0 || older.length > 256 || older === before || !value.truncated)) return undefined
  const original = readOriginalHistory(value.original)
  return { data: entries, truncated: value.truncated, completedBefore: value.completedBefore, completedCount: value.completedCount, totalSavedTokens: value.totalSavedTokens,
    ...(original === undefined ? {} : { original }),
    ...(older === undefined ? {} : { older }) }
}

/** Diagnostics need the running, the latest and the latest completed compaction; none of them is part of the chat. */
export function withCurrentCompactions(messages: readonly RemoteMessageView[]): readonly RemoteMessageView[] {
  const latest = messages.findLast((message) => message.kind === "compaction")?.id
  const completed = messages.findLast((message) => message.kind === "compaction" && message.status === "completed")?.id
  return messages.filter((message) => message.kind !== "compaction" || message.status === "running" || message.id === latest || message.id === completed)
}

export function isCompactionRecord(message: RemoteMessageView): boolean {
  return message.kind === "compaction" || message.kind === "synthetic" && message.metadata?.compactionCheckpoint !== undefined
}

function pushMessage(view: SessionView, message: RemoteMessageView): SessionView {
  return { ...view, messages: [...view.messages, message] }
}

export function applyLogEvents(view: SessionView, payloads: readonly unknown[]): SessionView {
  const recallBefore = view.recall ?? emptyRecall
  const recall = foldRecallEvents(payloads, recallBefore)
  const lifecycleBefore = view.lifecycle ?? emptyLifecycle
  const lifecycle = foldLifecycleEvents(payloads, lifecycleBefore)
  if (recall === recallBefore && lifecycle === lifecycleBefore) return view
  const known = new Set<object>([...recallBefore.entries, ...lifecycleBefore.entries])
  const added = [
    ...recall.entries.filter((entry) => !known.has(entry)).map((entry) => ({ kind: "recall" as const, id: entry.id, entry, created: entry.created })),
    ...lifecycle.entries.filter((entry) => !known.has(entry)).map((entry) => ({ kind: "lifecycle" as const, id: entry.id, entry, created: entry.created })),
  ].sort((a, b) => a.created - b.created)
  const present = new Set([...recall.entries, ...lifecycle.entries].map((entry) => entry.id))
  const ids = new Set([...added.map((message) => message.id), ...[...recallBefore.entries, ...lifecycleBefore.entries].flatMap((entry) => (present.has(entry.id) ? [] : [entry.id]))])
  const keys = new Set(added.flatMap((message) => (message.kind === "recall" ? [message.entry.key] : [])))
  const messages: RemoteMessageView[] = []
  let next = 0
  for (const existing of view.messages) {
    if (ids.has(existing.id) || (existing.kind === "recall" && keys.has(existing.entry.key))) continue
    while (next < added.length && "created" in existing && existing.created !== undefined && existing.created > added[next]!.created) messages.push(added[next++]!)
    messages.push(existing)
  }
  for (const message of added.slice(next)) messages.push(message)
  return {
    ...view,
    ...(recall === recallBefore ? {} : { recall }),
    ...(lifecycle === lifecycleBefore ? {} : { lifecycle }),
    messages: added.length === 0 && messages.length === view.messages.length ? view.messages : messages,
  }
}

export function applyRecallEvent(view: SessionView, payload: unknown): SessionView {
  return applyLogEvents(view, [payload])
}

export function applyLifecycleEvent(view: SessionView, payload: unknown): SessionView {
  return applyLogEvents(view, [payload])
}

function replaceMessage(view: SessionView, message: RemoteMessageView): SessionView {
  const index = view.messages.findIndex((existing) => existing.id === message.id)
  if (index < 0) return { ...view, messages: [...view.messages, message] }
  return { ...view, messages: view.messages.map((existing, position) => (position === index ? message : existing)) }
}

function pushRequest(view: SessionView, request: PendingRequestView): SessionView {
  const projectEscalation = request.projectEscalation ?? view.projectEscalations?.[request.id]
  const next = projectEscalation === undefined ? request : { ...request, projectEscalation }
  return { ...view, requests: [...view.requests.filter((existing) => existing.id !== request.id), next] }
}

function removeRequest(view: SessionView, requestID: string | undefined): SessionView {
  if (requestID === undefined) return bump(view)
  const { [requestID]: _settled, ...escalations } = view.projectEscalations ?? {}
  return { ...view, requests: view.requests.filter((request) => request.id !== requestID), projectEscalations: escalations }
}

const escalatedRequestKind = { question: "form", permission: "permission", review: "guardrail" } as const

function attachProjectEscalation(view: SessionView, data: Record<string, unknown>): SessionView {
  const escalated = readProjectEscalationEvent(data)
  if (escalated === undefined) return view
  return {
    ...view,
    projectEscalations: { ...view.projectEscalations, [escalated.requestID]: escalated.projectEscalation },
    requests: view.requests.map((request) => request.id === escalated.requestID && request.kind === escalatedRequestKind[escalated.kind] ? { ...request, projectEscalation: escalated.projectEscalation } : request),
  }
}

const projectEscalationOf = (value: Record<string, unknown>) => {
  const projectEscalation = readProjectEscalation(value.coordinationEscalation)
  return projectEscalation === undefined ? {} : { projectEscalation }
}

export function readProjectedMessage(value: unknown): RemoteMessageView | undefined {
  if (!isRecord(value)) return undefined
  const id = stringField(value.id)
  const type = stringField(value.type)
  if (id === undefined || type === undefined) return undefined
  const time = isRecord(value.time) ? value.time : {}
  const created = numberField(time.created) ?? 0
  const completed = numberField(time.completed)

  if (type === "user") {
    // The projection carries no delivery mode and marks consumption by timestamp.
    const attachments = readAttachments(value.files)
    return {
      kind: "user",
      id,
      text: stringField(value.text) ?? "",
      ...(attachments.length === 0 ? {} : { attachments }),
      ...dotsInputOf(value.metadata),
      ...(recordField(value.metadata)?.inputOrigin === "direct" ? { owned: true } : {}),
      state: numberField(time.consumed) === undefined ? "promoted" : "consumed",
      created,
    }
  }
  if (type === "system") {
    const metadata = recordField(value.metadata)
    return { kind: "system", id, text: stringField(value.text) ?? "", ...(metadata ? { metadata } : {}), ...(metadata && stringField(metadata.contextSource) ? { source: stringField(metadata.contextSource) } : {}), created }
  }
  if (type === "synthetic") {
    const description = stringField(value.description)
    const metadata = recordField(value.metadata)
    return { kind: "synthetic", id, text: stringField(value.text) ?? "", ...(description === undefined ? {} : { description }), ...(metadata === undefined ? {} : { metadata }), ...(metadata && stringField(metadata.contextSource) ? { source: stringField(metadata.contextSource) } : {}), created }
  }
  if (type === "agent-switched") {
    return { kind: "notice", id, notice: "agent-switched", text: `Agent: ${stringField(value.agent) ?? "unknown"}`, created }
  }
  if (type === "model-switched") {
    return { kind: "notice", id, notice: "model-switched", text: `Model: ${value.model === undefined ? "Auto" : modelLabel(readModelRef(value.model)) ?? "unknown"}`, created }
  }
  if (type === "skill") {
    return { kind: "notice", id, notice: "skill", text: `Skill: ${stringField(value.name) ?? stringField(value.skill) ?? "unknown"}`, created }
  }
  if (type === "shell") {
    const output = readShellOutput(value.output)
    const exit = numberField(value.exit)
    return {
      kind: "shell",
      id,
      shellID: stringField(value.shellID) ?? id,
      command: stringField(value.command) ?? "command",
      status: stringField(value.status) ?? "exited",
      ...(exit === undefined ? {} : { exit }),
      ...(output === undefined ? {} : { output }),
      created,
      ...(completed === undefined ? {} : { completed }),
    }
  }
  if (type === "compaction") {
    const status = stringField(value.status)
    if (status !== "pending" && status !== "running" && status !== "failed" && status !== "completed") return undefined
    const summary = stringField(value.summary)
    const trigger = stringField(value.trigger) ?? stringField(value.reason)
    const boundary = isRecord(value.boundary) ? stringField(value.boundary.messageID) : undefined
    const metrics = readCompactionMetrics(value.metrics)
    return {
      kind: "compaction",
      id,
      status,
      ...(stringField(value.jobID) ? { jobID: stringField(value.jobID) } : {}),
      ...(status === "failed" ? { failureCode: stringField(value.code) ?? readError(value.error)?.code } : {}),
      ...(status === "completed" && boundary !== undefined ? { boundaryMessageID: boundary } : {}),
      ...(trigger === undefined ? {} : { trigger }),
      ...(metrics === undefined ? {} : { metrics }),
      ...(isRecord(value.time) && typeof value.time.created === "number" ? { created: value.time.created } : {}),
      ...(summary === undefined ? {} : { summary: boundedText(summary).text }),
    }
  }
  if (type === "assistant") {
    const error = readError(value.error)
    const assistantModel = readModelRef(value.model)
    const retry = readAssistantRetry(value.retry)
    const rating = readRating(value.rating)
    const snapshotUnavailable = isRecord(value.snapshot) ? stringField(value.snapshot.unavailable) : undefined
    const metadata = recordField(value.metadata)
    const shortened = metadata?.["ycoding.shortened"] === true
    const parts = withLiveParts(readSnapshotParts(value.content), metadata?.["ycoding.live"])
    return {
      kind: "assistant",
      id,
      ...(shortened ? { shortened: inParts({ id }) } : {}),
      ...(stringField(value.agent) === undefined ? {} : { agent: stringField(value.agent) }),
      ...(assistantModel === undefined ? {} : { model: assistantModel }),
      parts: shortened ? excerpt(parts) : parts,
      ...(stringField(value.finish) === undefined ? {} : { finish: stringField(value.finish) }),
      created,
      ...(completed === undefined ? {} : { completed }),
      ...(error === undefined ? {} : { error: error.message }),
      ...(snapshotUnavailable === undefined ? {} : { snapshotUnavailable }),
      ...snapshotPaths(isRecord(value.snapshot) ? value.snapshot.files : undefined),
      ...(retry === undefined ? {} : { retry }),
      ...(rating === undefined ? {} : { rating }),
    }
  }
  return undefined
}

function readGoal(value: Record<string, unknown>): NonNullable<SessionAutonomyView["goal"]> | undefined {
  const text = stringField(value.text)
  if (text === undefined) return undefined
  const status = stringField(value.status)
  const phase = stringField(value.phase)
  const wait = stringField(value.wait)
  const accepted = numberField(value.accepted)
  const rework = numberField(value.rework)
  const stalls = numberField(value.stalls)
  const failure = isRecord(value.failure) ? value.failure : undefined
  const failureClass = stringField(failure?.class)
  const failureUnit = stringField(failure?.unit)
  return {
    text,
    status: status === "completed" || status === "stopped" || status === "exhausted" ? status : "active",
    iteration: numberField(value.iteration) ?? 0,
    noProgress: numberField(value.noProgress) ?? 0,
    maxNoProgress: numberField(value.maxNoProgress) ?? 0,
    ...(accepted === undefined ? {} : { accepted }),
    ...(phase === "waiting" || phase === "rework" || phase === "stalled" ? { phase } : {}),
    ...(wait === undefined ? {} : { wait }),
    ...(rework ? { rework } : {}),
    ...(Array.isArray(value.reworkOpen) && value.reworkOpen.length > 0 ? { reworkOpen: value.reworkOpen.length } : {}),
    ...(stalls ? { stalls } : {}),
    ...(failureClass === undefined || failureUnit === undefined ? {} : { failure: { class: failureClass, unit: failureUnit, count: numberField(failure?.count) ?? 1 } }),
  }
}

export function goalAcceptedLabel(accepted: number | undefined, pending: boolean): string | undefined {
  if (pending) return "Pending acceptance"
  if (accepted === undefined) return undefined
  return `Accepted ${new Date(accepted).toLocaleTimeString(undefined, { timeStyle: "short" })}`
}

export function goalProgressLabel(goal: NonNullable<SessionAutonomyView["goal"]>) {
  return [
    `${goal.status} · iteration ${goal.iteration} · no progress ${goal.noProgress}/${goal.maxNoProgress}`,
    ...(goal.phase ? [goal.wait ? `${goal.phase} on ${goal.wait}` : goal.phase] : []),
    ...(goal.rework ? [`rework ${goal.rework}${goal.reworkOpen ? ` (${goal.reworkOpen} open)` : ""}`] : []),
    ...(goal.stalls ? [`${goal.stalls} stalled stopped`] : []),
    ...(goal.failure ? [`failure ${goal.failure.class} on ${goal.failure.unit}${goal.failure.count > 1 ? ` ×${goal.failure.count}` : ""}`] : []),
  ].join(" · ")
}

function dotsInputOf(metadata: unknown): { readonly dotsDelivery?: "steer" | "queue" } {
  const input = isRecord(metadata) ? recordField(metadata.dotsInput) : undefined
  if (input?.origin !== "dots-native" || (input.delivery !== "steer" && input.delivery !== "queue")) return {}
  return { dotsDelivery: input.delivery }
}

function deliveryField(value: unknown): "steer" | "queue" {
  return value === "queue" ? "queue" : "steer"
}

function phaseField(value: unknown): "commentary" | "final_answer" | undefined {
  return value === "commentary" || value === "final_answer" ? value : undefined
}

function dataOf(payload: unknown): unknown {
  if (isRecord(payload) && "data" in payload) return payload.data
  return payload
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function stringField(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined
}

function numberField(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined
}

function recordField(value: unknown): Readonly<Record<string, unknown>> | undefined {
  return isRecord(value) ? value : undefined
}

function snapshotPaths(value: unknown) {
  return Array.isArray(value) && value.every((path): path is string => typeof path === "string" && path.length > 0) ? { snapshotFiles: value } : {}
}

function stringList(value: unknown): readonly string[] {
  return Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : []
}

/* -------------------------------------------------------------------------- */
/* Snapshot and list reads                                                    */
/* -------------------------------------------------------------------------- */

export type ReplyRating = "up" | "down"

const readRating = (value: unknown): ReplyRating | undefined => (value === "up" || value === "down" ? value : undefined)

export type SessionSnapshot = {
  readonly sessionID?: string
  readonly watermarkSessionID?: string
  readonly scope?: "bound" | "standalone"
  readonly messages: readonly RemoteMessageView[]
  readonly generationSpeed?: GenerationSpeedHistoryView
  readonly contextWindow?: ContextWindowView
  readonly contextHistory?: readonly ContextPoint[]
  readonly before?: string
  readonly after?: string
  readonly headToken?: string
  readonly headUnchanged?: true
  readonly title?: string
  readonly parentID?: string
  readonly agent?: string
  readonly model?: ModelRefView
  readonly archived?: boolean
  readonly removed?: boolean
  readonly revert?: StagedRevert
  readonly prediction?: { readonly sessionID: string; readonly sourceMessageID: string; readonly text: string }
  /** Highest durable sequence covered by the snapshot; events at or below it are duplicates. */
  readonly watermark?: number
  readonly sourceEpoch?: string
}

/**
 * Reads `session.snapshot` (`{ sourceEpoch, session, messages, watermark }`).
 * A body that is not a session projection is rejected instead of being read as
 * an empty projection, so a wrong response cannot erase the transcript.
 */
export function readSnapshot(payload: unknown, verifiedRows?: WeakMap<object, RemoteMessageView>): SessionSnapshot | undefined {
  if (!isRecord(payload) || !Array.isArray(payload.messages)) return undefined
  if (payload.before !== undefined && (typeof payload.before !== "string" || payload.before.length === 0 || payload.before.length > 256)) return undefined
  if (payload.after !== undefined && (typeof payload.after !== "string" || payload.after.length === 0 || payload.after.length > 256)) return undefined
  if (payload.headUnchanged !== undefined && typeof payload.headUnchanged !== "boolean") return undefined
  const headUnchanged = payload.headUnchanged === true
  if (headUnchanged && (payload.messages.length !== 0 || payload.before !== undefined)) return undefined
  const headToken = stringField(payload.headToken)
  if (payload.headToken !== undefined && (headToken === undefined || headToken.length > 256)) return undefined
  const session = isRecord(payload.session) ? payload.session : {}
  if (session.id !== undefined && !isSessionID(session.id)) return undefined
  if (session.scope !== undefined && session.scope !== "bound" && session.scope !== "standalone") return undefined
  const tokens = isRecord(session.tokens) ? session.tokens : {}
  const cache = isRecord(tokens.cache) ? tokens.cache : {}
  const time = isRecord(session.time) ? session.time : {}
  const location = isRecord(session.location) ? session.location : {}
  const validSession = isSessionID(session.id) && typeof session.projectID === "string" && session.projectID.length > 0 &&
    typeof session.title === "string" && typeof location.directory === "string" && location.directory.length > 0 &&
    [session.cost, tokens.input, tokens.output, tokens.reasoning, cache.read, cache.write, time.created, time.updated].every((value) => typeof value === "number" && Number.isFinite(value)) &&
    (session.scope === undefined || session.scope === "bound" || session.scope === "standalone")
  const watermark = isRecord(payload.watermark) ? numberField(payload.watermark.seq) : undefined
  if (isRecord(payload.watermark) && payload.watermark.aggregateID !== undefined && !isSessionID(payload.watermark.aggregateID)) return undefined
  const watermarkSessionID = isRecord(payload.watermark) ? stringField(payload.watermark.aggregateID) : undefined
  const sourceEpoch = stringField(payload.sourceEpoch)
  if (headUnchanged && (!validSession || watermarkSessionID !== session.id || sourceEpoch === undefined || watermark === undefined)) return undefined
  const removed = isRecord(session.time) && numberField(session.time.removed) !== undefined
  const archived = (isRecord(session.time) && numberField(session.time.archived) !== undefined) || removed
  const model = readModelRef(session.model)
  const oversized = new Set(stringList(payload.oversized))
  const allMessages = payload.messages.flatMap((item) => {
    if (!isRecord(item)) return []
    const cached = verifiedRows?.get(item)
    const message = cached ?? readProjectedMessage(item)
    if (!message) return []
    if (!cached) verifiedRows?.set(item, message)
    if (oversized.has(message.id) && !(message.kind === "assistant" && message.shortened)) return [inParts(message)]
    return [message]
  })
  const messages = withCurrentCompactions(allMessages)
  const compactionIndex = payload.messages.findLastIndex((item) => isRecord(item) && item.type === "compaction" && item.status === "completed")
  const assistant = payload.messages.findLast((item, index) => index > compactionIndex && isRecord(item) &&
    item.type === "assistant" && (isRecord(item.tokens) || isRecord(item.time) && numberField(item.time.completed) !== undefined))
  const contextWindow = readAssistantContext(assistant)
  const contextHistory = boundContextHistory(payload.messages.flatMap((item): ContextPoint[] => {
    if (!isRecord(item) || !isRecord(item.time)) return []
    if (item.type === "compaction") {
      const created = numberField(item.time.created)
      return item.status === "completed" && created !== undefined ? [compactionPoint(created, item)] : []
    }
    const completed = numberField(item.time.completed)
    return item.type === "assistant" && completed !== undefined ? [contextPoint(completed, readModelRef(item.model), readAssistantContext(item), item.diagnostics)] : []
  }))
  const generationSpeed = readGenerationSpeed(payload.generationSpeed)
  const rawPrediction = isRecord(payload.prediction) ? payload.prediction : undefined
  const predictionSource = rawPrediction === undefined ? undefined : stringField(rawPrediction.sourceMessageID)
  const predictionText = rawPrediction === undefined ? undefined : stringField(rawPrediction.text)
  const prediction = isSessionID(session.id) && predictionSource !== undefined && predictionText !== undefined && predictionText !== ""
    ? { sessionID: session.id, sourceMessageID: predictionSource, text: predictionText }
    : undefined
  return {
    messages,
    ...(isSessionID(session.id) ? { sessionID: session.id } : {}),
    ...(validSession ? { scope: session.scope === "standalone" ? "standalone" as const : "bound" as const, revert: readStagedRevert(session.revert) } : {}),
    ...(watermarkSessionID === undefined ? {} : { watermarkSessionID }),
    ...(payload.before === undefined ? {} : { before: payload.before }),
    ...(payload.after === undefined ? {} : { after: payload.after }),
    ...(headToken !== undefined && !oversized.size && allMessages.length === payload.messages.length &&
      !allMessages.some(message => message.kind === "assistant" && message.shortened) ? { headToken } : {}),
    ...(headUnchanged ? { headUnchanged: true } : {}),
    ...(typeof session.title === "string" ? { title: session.title } : {}),
    ...(stringField(session.parentID) === undefined ? {} : { parentID: stringField(session.parentID) }),
    ...(stringField(session.agent) === undefined ? {} : { agent: stringField(session.agent) }),
    ...(model === undefined ? {} : { model }),
    ...(contextWindow === undefined ? {} : { contextWindow }),
    ...(contextHistory.length === 0 ? {} : { contextHistory }),
    ...(generationSpeed === undefined ? {} : { generationSpeed }),
    ...(prediction === undefined ? {} : { prediction }),
    ...(archived || validSession ? { archived } : {}),
    ...(removed || validSession ? { removed } : {}),
    ...(watermark === undefined ? {} : { watermark }),
    ...(sourceEpoch === undefined ? {} : { sourceEpoch }),
  }
}

function openPartKey(message: Extract<RemoteMessageView, { kind: "assistant" }>, part: AssistantPart): string | undefined {
  if (message.completed !== undefined) return undefined
  if (part.kind === "text") return part.live || part.text === "" ? partKey(message.id, "text", String(part.ordinal)) : undefined
  if (part.kind === "reasoning") return part.live || part.text === "" && part.completed === undefined ? partKey(message.id, "reasoning", String(part.ordinal)) : undefined
  return part.live || part.status === "streaming" && (part.inputText ?? "") === "" ? partKey(message.id, "tool", part.callID) : undefined
}

/** Part keys a snapshot already covers; matching ephemeral fragments are stale. */
export function sealedPartKeys(messages: readonly RemoteMessageView[]): readonly string[] {
  return messages.flatMap((message) => {
    if (message.kind !== "assistant") return []
    return message.parts.flatMap((part) => {
      if (openPartKey(message, part) !== undefined) return []
      if (part.kind === "text" || part.kind === "reasoning") return [partKey(message.id, part.kind, String(part.ordinal))]
      if (part.kind === "tool") return [partKey(message.id, "tool", part.callID)]
      return []
    })
  })
}

export function streamedPartText(messages: readonly RemoteMessageView[]): ReadonlyMap<string, string> {
  return new Map(messages.flatMap((message) => {
    if (message.kind !== "assistant") return []
    return message.parts.flatMap((part): readonly (readonly [string, string])[] => {
      const key = part.kind === "tool" ? partKey(message.id, "tool", part.callID) : partKey(message.id, part.kind, String(part.ordinal))
      const text = part.kind === "tool" ? part.inputText : part.text
      return text === undefined || text === "" ? [] : [[key, text]]
    })
  }))
}

export function carryStreamedText(messages: readonly RemoteMessageView[], streamed: ReadonlyMap<string, string>): readonly RemoteMessageView[] {
  if (streamed.size === 0) return messages
  const updated = messages.map((message) => {
    if (message.kind !== "assistant" || message.shortened) return message
    let changed = false
    const parts = message.parts.map((part) => {
      const key = openPartKey(message, part)
      const text = key === undefined ? undefined : streamed.get(key)
      if (text === undefined || text.length <= (part.kind === "tool" ? part.inputText ?? "" : part.text).length) return part
      changed = true
      return part.kind === "tool" ? { ...part, inputText: text } : { ...part, text }
    })
    return changed ? { ...message, parts } : message
  })
  return updated.every((message, index) => message === messages[index]) ? messages : updated
}

/** Part key for an ephemeral fragment, when it names one. */
export function ephemeralPartKey(payload: unknown): string | undefined {
  if (!isRecord(payload) || typeof payload.type !== "string") return undefined
  if (!payload.type.startsWith("session.text.") && !payload.type.startsWith("session.reasoning.") && !payload.type.startsWith("session.tool.")) {
    return undefined
  }
  if (!isRecord(payload.data)) return undefined
  const assistantMessageID = stringField(payload.data.assistantMessageID)
  if (assistantMessageID === undefined) return undefined
  if (payload.type.startsWith("session.tool.")) {
    const callID = stringField(payload.data.callID)
    return callID === undefined ? undefined : partKey(assistantMessageID, "tool", callID)
  }
  const ordinal = numberField(payload.data.ordinal)
  if (ordinal === undefined) return undefined
  return partKey(assistantMessageID, payload.type.startsWith("session.reasoning.") ? "reasoning" : "text", String(ordinal))
}

export function ephemeralAssistantID(payload: unknown): string | undefined {
  if (ephemeralPartKey(payload) === undefined || !isRecord(payload) || !isRecord(payload.data)) return undefined
  return stringField(payload.data.assistantMessageID)
}

/** Durable aggregate a payload belongs to, when it declares one. */
export function readAggregateID(payload: unknown): string | undefined {
  if (!isRecord(payload) || !isRecord(payload.durable)) return undefined
  return stringField(payload.durable.aggregateID)
}

function partKey(messageID: string, kind: string, part: string): string {
  return `${messageID}:${kind}:${part}`
}

export function readPermissionRequests(payload: unknown, now: number): readonly PendingRequestView[] {
  return readDataList(payload).flatMap((item) => {
    if (!isRecord(item)) return []
    const id = stringField(item.id)
    if (id === undefined) return []
    return [
      {
        kind: "permission" as const,
        id,
        ...requestOrigin(item),
        action: stringField(item.action) ?? "unknown action",
        resources: stringList(item.resources),
        ...permissionSave(item.save),
        ...permissionMetadata(item.metadata),
        ...(readGuardrailProvenance(item.escalation) === undefined ? {} : { escalation: readGuardrailProvenance(item.escalation) }),
        ...projectEscalationOf(item),
        askedAt: now,
      },
    ]
  })
}

function requestCreated(value: Record<string, unknown>): { readonly created?: number } {
  return typeof value.created === "number" && Number.isFinite(value.created) ? { created: value.created } : {}
}

function requestOrigin(value: Record<string, unknown>): { readonly sessionID?: string; readonly created?: number } {
  const sessionID = stringField(value.sessionID)
  return { ...(sessionID === undefined ? {} : { sessionID }), ...requestCreated(value) }
}

function permissionSave(value: unknown): { readonly save?: readonly string[] } {
  return Array.isArray(value) && value.length > 0 && value.every((item): item is string => typeof item === "string")
    ? { save: value } : {}
}

function permissionMetadata(value: unknown): { readonly metadata?: Readonly<Record<string, unknown>> } {
  if (!isRecord(value)) return {}
  const metadata = Object.fromEntries(Object.entries(value).filter(([key, entry]) =>
    ["connector", "connectorLabel", "tool", "sourcePreview"].includes(key) ? typeof entry === "string"
      : key === "mode" ? entry === "script" || entry === "code"
      : key === "sourceDigest" ? typeof entry === "string" && /^[0-9a-f]{64}$/.test(entry)
      : key === "requireHuman" && typeof entry === "boolean"))
  return Object.keys(metadata).length ? { metadata } : {}
}

export function permissionDisplay(request: {
  readonly action: string
  readonly resources: readonly string[]
  readonly save?: readonly string[]
  readonly metadata?: Readonly<Record<string, unknown>>
}) {
  const action = toolDisplayName(request.action, { connector: request.resources[0], ...request.metadata })
  const save = request.metadata?.requireHuman === true ? [] : [...new Set(request.save ?? [])]
  const details = request.action === "browser_script" ? browserScriptPermission(request.metadata).lines : []
  return {
    action,
    resources: [...new Set(request.resources)].map(escapeDisplayText),
    ...(details.length ? { details } : {}),
    always: save.length === 0 ? undefined : save.length === 1 && save[0] === "*"
      ? "All resources"
      : save.map(escapeDisplayText).join(", "),
  }
}

export function readGuardrailRequests(payload: unknown, now: number): readonly PendingRequestView[] {
  return readDataList(payload).flatMap((item) => {
    if (!isRecord(item)) return []
    const id = stringField(item.id)
    const sessionID = stringField(item.sessionID)
    if (id === undefined || sessionID === undefined) return []
    const ruleIDs = stringList(item.ruleIDs)
    return [
      {
        kind: "guardrail" as const,
        id,
        sessionID,
        ...(stringField(item.rootSessionID) === undefined ? {} : { rootSessionID: stringField(item.rootSessionID) }),
        action: stringField(item.action) ?? "unknown action",
        resources: stringList(item.resources),
        ...(ruleIDs.length === 0 ? {} : { ruleIDs }),
        reason: stringField(item.reason) ?? "Guardrail review required",
        ...(readGuardrailProvenance(item.escalation) === undefined ? {} : { escalation: readGuardrailProvenance(item.escalation) }),
        ...(isRecord(item.metadata) ? { metadata: item.metadata } : {}),
        ...(numberField(item.created) === undefined ? {} : { created: numberField(item.created) }),
        ...projectEscalationOf(item),
        askedAt: now,
      },
    ]
  })
}

export function readFormRequests(payload: unknown, now: number): readonly Extract<PendingRequestView, { kind: "form" }>[] {
  const raw = Array.isArray(payload) ? payload : readDataList(payload)
  return readForms(raw).map((form) => {
    const source = raw.find((item) => isRecord(item) && item.id === form.id)
    return { kind: "form", id: form.id, form, ...(isRecord(source) ? { ...projectEscalationOf(source), ...requestCreated(source) } : {}), askedAt: now }
  })
}

export function readCapturedChangesPage(value: unknown): RemoteCapturedChangesPage | undefined {
  if (!isRecord(value) || !Array.isArray(value.data) ||
    (value.cursor !== undefined && (!isRecord(value.cursor) || value.cursor.next !== undefined && (typeof value.cursor.next !== "string" || value.cursor.next.length === 0 || value.cursor.next.length > 256)))) return undefined
  const files = value.data.map((entry: unknown) => {
    if (!isRecord(entry) || typeof entry.placementMessageID !== "string" || entry.placementMessageID === "" || typeof entry.path !== "string" || !Number.isSafeInteger(entry.additions) || !Number.isSafeInteger(entry.deletions) ||
      (entry.additions as number) < 0 || (entry.deletions as number) < 0 || !["created", "deleted", "modified"].includes(String(entry.status)) || !Array.isArray(entry.files)) return undefined
    const patches = entry.files.map((patch: unknown) => {
      if (!isRecord(patch) || typeof patch.diff !== "string" || patch.path !== entry.path || !Number.isSafeInteger(patch.additions) || !Number.isSafeInteger(patch.deletions) ||
        (patch.additions as number) < 0 || (patch.deletions as number) < 0 || !["created", "deleted", "modified"].includes(String(patch.status)) ||
        (patch.unavailable !== undefined && patch.unavailable !== true)) return undefined
      const parsed = patch.unavailable === true ? undefined : parseUnifiedPatch(patch.diff)
      if (patch.unavailable === true ? patch.diff !== "" || patch.additions !== 0 || patch.deletions !== 0
        : !parsed || parsed.unified.filter((line) => line.kind === "added").length !== patch.additions ||
          parsed.unified.filter((line) => line.kind === "removed").length !== patch.deletions) return undefined
      return { path: entry.path as string, diff: patch.diff, additions: patch.additions as number, deletions: patch.deletions as number,
        status: patch.status as "created" | "deleted" | "modified", ...(patch.unavailable === true ? { unavailable: true } : {}) }
    })
    if (patches.some((patch) => patch === undefined) || patches.length === 0 ||
      patches.reduce((total, patch) => total + (patch?.additions ?? 0), 0) !== entry.additions ||
      patches.reduce((total, patch) => total + (patch?.deletions ?? 0), 0) !== entry.deletions) return undefined
    return { placementMessageID: entry.placementMessageID, path: entry.path, additions: entry.additions as number, deletions: entry.deletions as number,
      status: entry.status as "created" | "deleted" | "modified", files: patches.filter((patch): patch is NonNullable<typeof patch> => patch !== undefined) }
  })
  if (files.some((file) => file === undefined)) return undefined
  return {
    data: files.filter((file): file is NonNullable<typeof file> => file !== undefined),
    ...(isRecord(value.cursor) && typeof value.cursor.next === "string" ? { cursor: { next: value.cursor.next } } : {}) }
}

/** Durable sequence and epoch carried by one event payload. */
export function readEventSequence(payload: unknown): { readonly seq?: number; readonly sourceEpoch?: string } {
  if (!isRecord(payload)) return {}
  const durable = isRecord(payload.durable) ? payload.durable : {}
  return {
    ...(numberField(durable.seq) === undefined ? {} : { seq: numberField(durable.seq) }),
    ...(stringField(payload.sourceEpoch) === undefined ? {} : { sourceEpoch: stringField(payload.sourceEpoch) }),
  }
}

export function canReplyToRequest(request: PendingRequestView, activeSessionID: string | undefined): boolean {
  if (request.kind !== "guardrail") return true
  return activeSessionID !== undefined
}

export function guardrailContextAvailable(request: PendingRequestView): boolean {
  return request.kind !== "guardrail" || request.resources.some((resource) => resource.trim() !== "") ||
    typeof request.metadata?.command === "string" && request.metadata.command.trim() !== ""
}

/** Replaces the request queue with an authoritative list read. */
export function replaceRequests(view: SessionView, requests: readonly PendingRequestView[]): SessionView {
  const firstSeen = new Map(view.requests.map((request) => [request.id, request.askedAt]))
  return { ...view, requests: requests.map((request) => ({ ...request, askedAt: firstSeen.get(request.id) ?? request.askedAt })) }
}
