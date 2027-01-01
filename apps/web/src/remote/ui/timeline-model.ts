import { commandPreview } from "@ycoding-ai/remote/atelier"
import { answerProse } from "./intelligent/answer"
import { formatPartDuration, toolElapsed, toolTone, type AssistantPart, type RemoteMessageView } from "../projection"
import { liveControlNotice } from "../live-control"
import { toolDisplayName } from "../presentation/tool-display"
import { mediaLabels } from "../presentation/media-results"
import { attachedUnitTasks, type BoardChanges, type BoardGate, type BoardTask } from "./board-model"
import { isProcessPart, type PromptUnit } from "./prompt-units"

export type LaneState = "interrupted" | "running" | "done" | "failed" | "waiting"

export type TimelineNode = {
  readonly id: string
  readonly unitID: string
  readonly attachments?: PromptUnit["attachments"]
  readonly kind: "prompt" | "tool" | "control" | "artifact" | "gate" | "reply" | "fork" | "merge"
  /** Lane column: 0 is the root agent, each subagent takes the lowest free column while it runs. */
  readonly column: number
  readonly label: string
  readonly summary?: string
  readonly check?: boolean
  readonly state: LaneState
  /** Milliseconds since the unit started, when both times are reported. */
  readonly at?: number
  readonly timestamp?: number
  readonly messageID?: string
  readonly gateKey?: string
  readonly sessionID?: string
  readonly answer?: { readonly ordinal: number; readonly text: string }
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

export type TimelineRange = {
  readonly from: string
  readonly through: string
  readonly filter: "all" | "checks" | "failed" | "changes"
}

export const historyKey = (node: TimelineNode) => JSON.stringify([node.id, node.messageID, node.sessionID])

export function historyMatches(nodes: readonly TimelineNode[], range: TimelineRange): { readonly events: readonly TimelineNode[]; readonly error?: string } {
  const keys = nodes.map(historyKey)
  const from = keys.indexOf(range.from)
  const through = keys.indexOf(range.through)
  if (from < 0 || through < 0 || nodes[from]?.kind === "gate" || nodes[through]?.kind === "gate") return { events: [], error: "Range unavailable. Choose another endpoint or return to live." }
  if (from > through) return { events: [], error: "Choose a start at or before the end." }
  const endpoints = new Set([nodes[from]!.id, nodes[through]!.id])
  if (new Set(keys).size !== nodes.length || nodes.some((node, index) => (index < from || index > through) && endpoints.has(node.id))) return { events: [], error: "Duplicate event IDs. History cannot identify a single record." }
  const events = nodes.slice(from, through + 1).filter(node => {
    if (node.kind === "gate") return false
    if (range.filter === "failed") return node.state === "failed"
    if (range.filter === "checks") return node.check
    if (range.filter === "changes") return node.kind === "artifact"
    return true
  })
  return { events }
}

export type SwimlaneInput = {
  readonly units: readonly PromptUnit[]
  readonly messages: readonly RemoteMessageView[]
  readonly tasks: readonly BoardTask[]
  readonly changes: readonly BoardChanges[]
  readonly gates: readonly BoardGate[]
}

type ToolPart = Extract<AssistantPart, { kind: "tool" }>
type Raw = Omit<TimelineNode, "column" | "at" | "unitID"> & { readonly time?: number; readonly child?: string }

function toolState(part: ToolPart): LaneState {
  if (part.status === "unknown") return "interrupted"
  if (part.status === "completed" && /^(shell|bash)$/i.test(part.name) && part.structured?.status === "running") return "running"
  const tone = toolTone(part)
  return tone === "success" ? "done" : tone === "running" ? "running" : "failed"
}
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

function shellAction(command?: string) {
  const preview = commandPreview(command)
  if (!preview) return "Run command"
  if (preview.endsWith(" test") || ["pytest", "vitest", "jest"].includes(preview)) return "Run tests"
  if (preview.endsWith(" build")) return "Build project"
  if (preview === "git status") return "Check working tree"
  if (preview === "git diff") return "Compare changes"
  if (["cat", "head", "tail", "sed", "less"].includes(preview)) return "Inspect files"
  if (["rg", "grep", "find", "ls"].includes(preview)) return "Search files"
  return "Run command"
}

function toolAction(part: ToolPart) {
  const media = mediaLabels(part)
  if (media.length) return media.join(" · ")
  switch (part.name.toLowerCase()) {
    case "bash":
    case "shell": return shellAction(field(part, "command") ?? field(part, "commandPreview"))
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

function rawEvents(input: SwimlaneInput, messages: readonly RemoteMessageView[], running: boolean): readonly Raw[] {
  return messages.flatMap((message): readonly Raw[] => {
    const artifacts = input.changes.filter((change) => change.placementMessageID === message.id).map((change, index): Raw => {
      const additions = change.files.reduce((sum, file) => sum + file.additions, 0)
      const deletions = change.files.reduce((sum, file) => sum + file.deletions, 0)
      return { id: `artifact:${message.id}:${index}`, kind: "artifact", label: `${change.files.length} ${change.files.length === 1 ? "file" : "files"} changed`, summary: `+${additions} −${deletions}`, state: "done", messageID: message.id, ...(message.kind === "assistant" && message.completed !== undefined ? { time: message.completed } : {}) }
    })
    if (message.kind === "shell") {
      const duration = message.completed !== undefined && message.completed >= message.created ? formatPartDuration(message.completed - message.created) : undefined
      const label = shellAction(message.command)
      const outcome = shellOutcome(duration, message.exit)
      const failed = message.status === "failed" || outcome.failed
      return [{ id: `shell:${message.id}`, kind: "tool", label, check: label === "Run tests", summary: outcome.summary, state: failed ? "failed" : message.status === "running" ? "running" : "done", messageID: message.id, time: message.created }, ...artifacts]
    }
    if (message.kind === "synthetic") {
      const live = liveControlNotice(message.metadata)
      return live === undefined ? artifacts : [{ id: `control:${message.id}`, kind: "control", label: live.label, ...(live.summary === undefined ? {} : { summary: live.summary }), state: live.state, messageID: message.id, time: message.created }, ...artifacts]
    }
    if (message.kind !== "assistant") return artifacts
    const replyState = message.error !== undefined ? "failed" : running && message.completed === undefined ? "running" : "done"
    const label = message.shortened ? "Shortened reply" : message.agent ?? "Reply"
    const parts = message.parts.flatMap((part): readonly Raw[] => {
      if (part.kind === "text") return part.text.trim() === "" ? [] : [{ id: `reply:${message.id}:${part.ordinal}`, kind: "reply", label, summary: firstLine(answerProse(part.text)), state: replyState, messageID: message.id, ...(message.completed === undefined ? {} : { time: message.completed }), ...(!message.shortened && part.text.includes("```ycoding-ui") ? { answer: { ordinal: part.ordinal, text: part.text } } : {}) }]
      if (part.kind !== "tool" || isProcessPart(part)) return []
      const child = childOf(part)
      if (child === undefined) {
        const elapsed = toolElapsed(part)
        const duration = elapsed === undefined ? undefined : formatPartDuration(elapsed)
        const output = part.structured
        const label = toolAction(part)
        const outcome = /^(shell|bash)$/i.test(part.name) ? shellOutcome(duration, output?.exit, output?.timeout === true, output?.memoryLimit === true) : undefined
        const time = part.started ?? part.ran
        return [{ id: `tool:${part.callID}`, kind: "tool", label, check: outcome !== undefined && label === "Run tests", summary: outcome?.summary ?? duration ?? "", state: outcome?.failed ? "failed" : toolState(part), messageID: message.id, ...(time === undefined ? {} : { time }) }]
      }
      const task = input.tasks.find((entry) => entry.sessionID === child)
      const state = taskState(task?.state, toolState(part))
      const agent = task?.agent ?? field(part, "agent") ?? "subagent"
      const description = task?.description ?? field(part, "description")
      const fork: Raw = { id: `fork:${part.callID}`, kind: "fork", label: `Delegated to ${agent}`, ...(description === undefined ? {} : { summary: description }), state, messageID: message.id, sessionID: child, child, time: part.started ?? message.created }
      const settled = state === "done" || state === "failed"
      return settled ? [fork, { id: `merge:${part.callID}`, kind: "merge", label: state === "failed" ? `${agent} failed` : `${agent} returned`, ...(description === undefined ? {} : { summary: description }), state, messageID: message.id, sessionID: child, child, ...(part.completed === undefined ? {} : { time: part.completed }) }] : [fork]
    })
    if ((message.error !== undefined || message.shortened) && !parts.some(part => part.kind === "reply")) {
      const failed = message.error !== undefined
      parts.push({ id: `reply:${message.id}:${failed ? "error" : "preview"}`, kind: "reply", label, summary: failed ? "Response failed" : "Read the whole message in Focus.", state: replyState, messageID: message.id, time: message.completed })
    }
    return [...parts, ...artifacts]
  })
}

export function swimlanes(input: SwimlaneInput): Swimlanes {
  const byID = new Map(input.messages.map((message) => [message.id, message] as const))
  const newest = input.units.at(-1)
  const events = input.units.flatMap((unit, index) => {
    const messages = unit.messageIDs.flatMap((id) => byID.get(id) ?? [])
    const attached = attachedUnitTasks(input.units, input.tasks, index).flatMap((task): readonly Raw[] => {
      const state = taskState(task.state, "running")
      const agent = task.agent ?? "subagent"
      const fork: Raw = {
        id: `fork:${task.sessionID}`,
        kind: "fork",
        label: `Delegated to ${agent}`,
        ...(task.description === undefined ? {} : { summary: task.description }),
        state,
        sessionID: task.sessionID,
        child: task.sessionID,
        ...(task.startedAt === undefined ? {} : { time: task.startedAt }),
      }
      const settled = state === "done" || state === "failed"
      return settled
        ? [
            fork,
            {
              id: `merge:${task.sessionID}`,
              kind: "merge",
              label: state === "failed" ? `${agent} failed` : `${agent} returned`,
              ...(task.description === undefined ? {} : { summary: task.description }),
              state,
              sessionID: task.sessionID,
              child: task.sessionID,
              ...(task.updatedAt === undefined ? {} : { time: task.updatedAt }),
            },
          ]
        : [fork]
    })
    let time = unit.started ?? 0
    const ordered = [...attached, ...rawEvents(input, messages, unit.status === "running")].map((event) => {
      const message = event.messageID ? byID.get(event.messageID) : undefined
      const start = message && "created" in message ? message.created : undefined
      const order = event.time ?? Math.max(start ?? time, time)
      if (event.kind !== "merge") time = order
      return { event, time: order }
    }).toSorted((left, right) => left.time - right.time)
    const gates = unit === newest ? input.gates.map((gate): Raw => ({ id: `gate:${gate.key}`, kind: "gate", label: gate.title, state: "waiting", gateKey: gate.key, ...(gate.sessionID === undefined ? {} : { sessionID: gate.sessionID, child: gate.sessionID }) })) : []
    const prompt: Raw = {
      id: `prompt:${unit.id}`, kind: "prompt", label: unit.prompt?.trim() || (unit.promptID ? "Prompt" : "Continued work"),
      messageID: unit.promptID ?? unit.id, state: gates.length ? "waiting" : unit.status,
      attachments: unit.attachments,
    }
    return [prompt, ...ordered.map(entry => entry.event), ...gates].map(event => ({ event, unit }))
  })
  const last = Math.max(events.length - 1, 0)
  const lanes: TimelineLane[] = []
  const active = new Map<string, TimelineLane>()
  let toolNumber = 0
  const nodes = events.map(({ event, unit }, row): TimelineNode => {
    if (event.kind === "prompt") toolNumber = 0
    if (event.kind === "fork" && event.child !== undefined) {
      const busy = new Set([...active.values()].map(lane => lane.column))
      let column = 1
      while (busy.has(column)) column++
      const fork = { id: event.id, column, label: event.label, state: event.state, from: row, to: last, merged: false }
      lanes.push(fork)
      active.set(event.child, fork)
    }
    const lane = event.child === undefined ? undefined : active.get(event.child)
    if (event.kind === "merge" && event.child !== undefined && lane !== undefined) {
      Object.assign(lane, { to: row, merged: true })
      active.delete(event.child)
    }
    const column = event.kind === "gate" && lane !== undefined && !lane.merged ? lane.column : 0
    const timestamp = event.kind === "prompt" ? unit.started : event.time
    const at = event.time !== undefined && unit.started !== undefined && event.time >= unit.started ? event.time - unit.started : undefined
    const summary = event.kind === "tool" ? [`Tool ${++toolNumber}`, event.summary].filter(Boolean).join(" · ") : event.summary
    return { id: event.id, kind: event.kind, unitID: unit.id, column, label: event.label, state: event.state, ...(event.check ? { check: true } : {}), ...(event.attachments?.length ? { attachments: event.attachments } : {}), ...(summary === undefined ? {} : { summary }), ...(at === undefined ? {} : { at }), ...(timestamp === undefined || !Number.isFinite(new Date(timestamp).getTime()) ? {} : { timestamp }), ...(event.messageID === undefined ? {} : { messageID: event.messageID }), ...(event.gateKey === undefined ? {} : { gateKey: event.gateKey }), ...(event.sessionID === undefined ? {} : { sessionID: event.sessionID }), ...(event.answer === undefined ? {} : { answer: event.answer }) }
  })
  return {
    nodes,
    lanes: [{ id: "root", column: 0, label: newest?.agent ?? "Agent", state: newest?.status ?? "done", from: 0, to: last, merged: false }, ...lanes],
    running: newest?.status === "running",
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

export function timelineScrollTarget(view: Pick<HTMLElement, "scrollHeight" | "clientHeight" | "scrollTop">, following: boolean): number | undefined {
  if (!following) return undefined
  const bottom = Math.max(0, view.scrollHeight - view.clientHeight)
  return bottom - view.scrollTop > 1 ? bottom : undefined
}
