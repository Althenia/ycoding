import { dotSteerDisplay, type AssistantPart } from "../projection"
import { isProcessPart } from "./prompt-units"
import type { TranscriptRow } from "./transcript-rows"

export type SpineKind = "prompt" | "reply" | "tool" | "subagent" | "gate" | "error"

export type SpineMark = { readonly kind: SpineKind }

type ToolPart = Extract<AssistantPart, { kind: "tool" }>

const failed = (part: ToolPart) => part.status === "failed"

function rowKind(row: TranscriptRow): SpineKind | undefined {
  if (row.kind === "decision") return "gate"
  if (row.kind === "details") return undefined
  const message = row.message
  if (message.kind === "user" || dotSteerDisplay(message) !== undefined) return "prompt"
  if (message.kind === "shell") return message.exit !== undefined && message.exit !== 0 ? "error" : "tool"
  if (message.kind !== "assistant") return undefined
  const tools = message.parts.filter((part): part is ToolPart => part.kind === "tool" && !isProcessPart(part))
  if (message.error !== undefined || tools.some(failed)) return "error"
  if (tools.some((part) => part.name.toLowerCase() === "subagent")) return "subagent"
  if (message.parts.some((part) => part.kind === "text" && part.text.trim() !== "")) return "reply"
  return tools.length > 0 ? "tool" : undefined
}

const marks: Record<SpineKind, SpineMark> = {
  prompt: { kind: "prompt" }, reply: { kind: "reply" }, tool: { kind: "tool" },
  subagent: { kind: "subagent" }, gate: { kind: "gate" }, error: { kind: "error" },
}

export function spineMark(row: TranscriptRow): SpineMark | undefined {
  const kind = rowKind(row)
  return kind === undefined ? undefined : marks[kind]
}

/** The spine's "now" segment flows only while the Focus view is visible and the Session runs or waits on the user. */
export function spineLive(input: { readonly active: boolean; readonly visible: boolean; readonly running: boolean; readonly waiting: boolean }): boolean {
  return input.active && input.visible && (input.running || input.waiting)
}
