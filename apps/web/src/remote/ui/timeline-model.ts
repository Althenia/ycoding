import { formatPartDuration, toolElapsed, toolTone, type AssistantPart, type RemoteMessageView } from "../projection"
import { toolDisplayName } from "../presentation/tool-display"
import type { BoardChanges, BoardGate, BoardTask } from "./board-model"
import { isProcessPart, type PromptUnit } from "./prompt-units"

export type RiverState = "done" | "running" | "waiting" | "failed" | "interrupted"

export type RiverSegment = {
  readonly index: number
  readonly unitID: string
  readonly label: string
  readonly state: RiverState
  /** Flex share: the unit's duration when every unit reports one, otherwise equal shares. */
  readonly weight: number
  /** The open unit's share was held to {@link OPEN_SHARE} times the median finished unit. */
  readonly capped: boolean
  readonly steps: number
  readonly duration?: number
}

/** A running or waiting unit's share never exceeds this multiple of the median finished unit. */
export const OPEN_SHARE = 1.5

const unitDuration = (unit: PromptUnit, now: number) => {
  if (unit.started === undefined) return undefined
  const end = unit.status === "running" ? now : unit.ended
  return end === undefined || end <= unit.started ? undefined : end - unit.started
}

const median = (values: readonly number[]) => {
  const sorted = values.toSorted((a, b) => a - b)
  const middle = Math.floor(sorted.length / 2)
  return sorted.length % 2 === 1 ? sorted[middle]! : (sorted[middle - 1]! + sorted[middle]!) / 2
}

/**
 * One river segment per resident unit; the newest unit waits on the user while a decision is
 * pending. A running or waiting unit's time keeps growing, so its share is held to
 * {@link OPEN_SHARE} times the median finished unit and drawn with a fading tail.
 */
export function riverSegments(units: readonly PromptUnit[], waiting: boolean, now: number): readonly RiverSegment[] {
  const durations = units.map((unit) => unitDuration(unit, now))
  const proportional = durations.every((duration) => duration !== undefined)
  const states = units.map((unit, index): RiverState => waiting && index === units.length - 1 ? "waiting" : unit.status)
  const open = (state: RiverState) => state === "running" || state === "waiting"
  const finished = durations.flatMap((duration, index) => duration !== undefined && !open(states[index]!) ? [duration] : [])
  const limit = finished.length === 0 ? undefined : median(finished) * OPEN_SHARE
  return units.map((unit, index): RiverSegment => {
    const duration = durations[index]
    const state = states[index]!
    const share = proportional && duration !== undefined ? duration : 1
    const capped = proportional && open(state) && limit !== undefined && share > limit
    return {
      index,
      unitID: unit.id,
      label: unit.prompt ?? "Continued work",
      state,
      weight: capped ? limit : share,
      capped,
      steps: unit.steps,
      ...(duration === undefined ? {} : { duration }),
    }
  })
}

export type LaneState = "running" | "done" | "failed" | "waiting"

export type TimelineNode = {
  readonly id: string
  readonly kind: "tool" | "artifact" | "gate" | "reply" | "fork" | "merge"
  /** Lane column: 0 is the root agent, each subagent takes the lowest free column while it runs. */
  readonly column: number
  readonly label: string
  readonly summary?: string
  readonly state: LaneState
  /** Milliseconds since the unit started, when both times are reported. */
  readonly at?: number
  readonly messageID?: string
  readonly gateKey?: string
  readonly sessionID?: string
}

export type TimelineLane = {
  readonly id: string
  readonly column: number
  readonly label: string
  readonly state: LaneState
  /** Row of the fork node; the root lane starts at row 0. */
  readonly from: number
  /** Row of the merge node, or the last row while the lane is still open. */
  readonly to: number
  readonly merged: boolean
}

export type Swimlanes = { readonly nodes: readonly TimelineNode[]; readonly lanes: readonly TimelineLane[]; readonly running: boolean }

export type SwimlaneInput = {
  readonly unit: PromptUnit
  readonly messages: readonly RemoteMessageView[]
  readonly tasks: readonly BoardTask[]
  readonly changes: readonly BoardChanges[]
  readonly gates: readonly BoardGate[]
}

type ToolPart = Extract<AssistantPart, { kind: "tool" }>
type Raw = Omit<TimelineNode, "column" | "at"> & { readonly time?: number; readonly child?: string }

const toneState = (tone: ReturnType<typeof toolTone>): LaneState => tone === "success" ? "done" : tone === "running" ? "running" : "failed"
const taskState = (state: string | undefined, fallback: LaneState): LaneState =>
  state === "running" || state === "queued" || state === "starting" ? "running" : state === "waiting" ? "waiting" : state === "completed" ? "done" : state === "failed" || state === "lost" || state === "cancelled" ? "failed" : fallback
const childOf = (part: ToolPart) => part.name.toLowerCase() === "subagent" && typeof part.structured?.sessionID === "string" ? part.structured.sessionID : undefined
const field = (part: ToolPart, key: string) => {
  const value = part.input?.[key]
  return typeof value === "string" ? value : undefined
}
const firstLine = (text: string) => {
  const line = text.trim().split("\n").find((entry) => entry.trim() !== "")?.trim() ?? ""
  return line.length > 110 ? `${line.slice(0, 107)}…` : line
}

function shellAction(command: string) {
  const start = command.trimStart()
  if (/^(?:(?:cargo|go|bun|npm|yarn|pnpm)\s+(?:run\s+)?test|pytest|vitest|jest)(?:\s|$)/.test(start)) return "Run tests"
  if (/^(?:cargo|go|bun|npm|yarn|pnpm)\s+(?:run\s+)?build(?:\s|$)/.test(start)) return "Build project"
  if (/^git\s+status(?:\s|$)/.test(start)) return "Check working tree"
  if (/^git\s+diff(?:\s|$)/.test(start)) return "Compare changes"
  if (/^(?:cat|head|tail|sed|less)(?:\s|$)/.test(start)) return "Inspect files"
  if (/^(?:rg|grep|find|ls)(?:\s|$)/.test(start)) return "Search files"
  return "Run command"
}

function toolAction(part: ToolPart) {
  switch (part.name.toLowerCase()) {
    case "bash":
    case "shell": return shellAction(field(part, "command") ?? "")
    case "edit": return "Edit file"
    case "write": return "Write file"
    case "patch":
    case "apply_patch": return "Apply patch"
    default: return toolDisplayName(part.name, part.structured).trim() || "Tool"
  }
}

function shellOutcome(duration: string | undefined, exit: unknown, timeout = false, memoryLimit = false) {
  const code = typeof exit === "number" && Number.isSafeInteger(exit) ? exit : undefined
  const summary = ["Shell", duration, timeout && "timed out", memoryLimit && "memory limit", code === undefined ? undefined : `exit ${code}`].filter(Boolean).join(" · ")
  return { summary, failed: timeout || memoryLimit || code !== undefined && code !== 0 }
}

function rawEvents(input: SwimlaneInput): readonly Raw[] {
  const byID = new Map(input.messages.map((message) => [message.id, message] as const))
  const messages = input.unit.messageIDs.flatMap((id) => byID.get(id) ?? [])
  return messages.flatMap((message): readonly Raw[] => {
    const artifacts = input.changes.filter((change) => change.placementMessageID === message.id).map((change, index): Raw => {
      const additions = change.files.reduce((sum, file) => sum + file.additions, 0)
      const deletions = change.files.reduce((sum, file) => sum + file.deletions, 0)
      return { id: `artifact:${message.id}:${index}`, kind: "artifact", label: `${change.files.length} ${change.files.length === 1 ? "file" : "files"} changed`, summary: `+${additions} −${deletions}`, state: "done", messageID: message.id, ...(message.kind === "assistant" && message.completed !== undefined ? { time: message.completed } : {}) }
    })
    if (message.kind === "shell") {
      const duration = message.completed !== undefined && message.completed >= message.created ? formatPartDuration(message.completed - message.created) : undefined
      const outcome = shellOutcome(duration, message.exit)
      const failed = message.status === "failed" || outcome.failed
      return [{ id: `shell:${message.id}`, kind: "tool", label: shellAction(message.command), summary: outcome.summary, state: failed ? "failed" : message.status === "running" ? "running" : "done", messageID: message.id, time: message.created }, ...artifacts]
    }
    if (message.kind !== "assistant") return artifacts
    const parts = message.parts.flatMap((part): readonly Raw[] => {
      if (part.kind === "text") return part.text.trim() === "" ? [] : [{ id: `reply:${message.id}:${part.ordinal}`, kind: "reply", label: message.agent ?? "Reply", summary: firstLine(part.text), state: "done", messageID: message.id, ...(message.completed === undefined ? {} : { time: message.completed }) }]
      if (part.kind !== "tool" || isProcessPart(part)) return []
      const child = childOf(part)
      if (child === undefined) {
        const elapsed = toolElapsed(part)
        const duration = elapsed === undefined ? undefined : formatPartDuration(elapsed)
        const output = part.structured
        const outcome = /^(shell|bash)$/i.test(part.name) ? shellOutcome(duration, output?.exit, output?.timeout === true, output?.memoryLimit === true) : undefined
        const time = part.started ?? part.ran
        return [{ id: `tool:${part.callID}`, kind: "tool", label: toolAction(part), summary: outcome?.summary ?? duration ?? "", state: outcome?.failed ? "failed" : toneState(toolTone(part)), messageID: message.id, ...(time === undefined ? {} : { time }) }]
      }
      const task = input.tasks.find((entry) => entry.sessionID === child)
      const state = taskState(task?.state, toneState(toolTone(part)))
      const agent = task?.agent ?? field(part, "agent") ?? "subagent"
      const description = task?.description ?? field(part, "description")
      const fork: Raw = { id: `fork:${child}`, kind: "fork", label: `Delegated to ${agent}`, ...(description === undefined ? {} : { summary: description }), state, messageID: message.id, sessionID: child, child, time: part.started ?? message.created }
      const settled = state === "done" || state === "failed"
      return settled ? [fork, { id: `merge:${child}`, kind: "merge", label: state === "failed" ? `${agent} failed` : `${agent} returned`, ...(description === undefined ? {} : { summary: description }), state, messageID: message.id, sessionID: child, child, ...(part.completed === undefined ? {} : { time: part.completed }) }] : [fork]
    })
    return [...parts, ...artifacts]
  })
}

/**
 * The selected unit as a git-graph chronology: the root agent's lane and one lane per subagent
 * that forks off at its delegation and merges back when it settles. Only resident durable state
 * is read; an event without a reported time keeps its order after the previous one.
 */
export function swimlanes(input: SwimlaneInput): Swimlanes {
  const raw = rawEvents(input)
  const timed = raw.map((event, index) => ({ event, index, time: event.time ?? raw.slice(0, index).findLast((entry) => entry.time !== undefined)?.time }))
  const ordered = timed.toSorted((left, right) => (left.time ?? 0) - (right.time ?? 0) || left.index - right.index).map((entry) => entry.event)
  const gates = input.gates.map((gate): Raw => ({ id: `gate:${gate.key}`, kind: "gate", label: gate.title, state: "waiting", gateKey: gate.key, ...(gate.sessionID === undefined ? {} : { sessionID: gate.sessionID, child: gate.sessionID }) }))
  const events = [...ordered, ...gates]
  const last = Math.max(events.length - 1, 0)
  const lanes: { id: string; column: number; label: string; state: LaneState; from: number; to: number; merged: boolean }[] = []
  let toolNumber = 0
  const nodes = events.map((event, row): TimelineNode => {
    const open = lanes.filter((lane) => !lane.merged || lane.to >= row)
    if (event.kind === "fork" && event.child !== undefined) {
      const busy = new Set(open.map((lane) => lane.column))
      const column = [1, 2, 3, 4, 5, 6, 7, 8].find((candidate) => !busy.has(candidate)) ?? lanes.length + 1
      lanes.push({ id: event.child, column, label: event.label, state: event.state, from: row, to: last, merged: false })
    }
    const lane = lanes.find((entry) => entry.id === event.child)
    if (event.kind === "merge" && lane !== undefined) Object.assign(lane, { to: row, merged: true })
    const column = event.kind === "gate" && lane !== undefined && !lane.merged ? lane.column : 0
    const at = event.time !== undefined && input.unit.started !== undefined && event.time >= input.unit.started ? event.time - input.unit.started : undefined
    const summary = event.kind === "tool" ? [`Tool ${++toolNumber}`, event.summary].filter(Boolean).join(" · ") : event.summary
    return { id: event.id, kind: event.kind, column, label: event.label, state: event.state, ...(summary === undefined ? {} : { summary }), ...(at === undefined ? {} : { at }), ...(event.messageID === undefined ? {} : { messageID: event.messageID }), ...(event.gateKey === undefined ? {} : { gateKey: event.gateKey }), ...(event.sessionID === undefined ? {} : { sessionID: event.sessionID }) }
  })
  return {
    nodes,
    lanes: [{ id: "root", column: 0, label: input.unit.agent ?? "Agent", state: input.unit.status === "running" ? "running" : input.unit.status === "failed" ? "failed" : "done", from: 0, to: last, merged: false }, ...lanes],
    running: input.unit.status === "running",
  }
}

/** `+m:ss` from the unit start. */
export function relativeStamp(ms: number): string {
  const seconds = Math.floor(ms / 1000)
  const hours = Math.floor(seconds / 3600)
  const minutes = Math.floor((seconds % 3600) / 60)
  const rest = String(seconds % 60).padStart(2, "0")
  return hours > 0 ? `+${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `+${minutes}:${rest}`
}

/** Timeline loops run only while the view is visible and something runs or waits on the user. */
export function timelineLive(input: { readonly visible: boolean; readonly running: boolean; readonly waiting: boolean }): boolean {
  return input.visible && (input.running || input.waiting)
}
