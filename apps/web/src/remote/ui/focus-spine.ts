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

/** One spine node per transcript event row, keyed by row ID; Details toggles and notices carry the thread without a node. */
export function spineMarks(rows: readonly TranscriptRow[]): ReadonlyMap<string, SpineMark> {
  return new Map(rows.flatMap((row) => {
    const kind = rowKind(row)
    return kind === undefined ? [] : [[row.id, { kind }] as const]
  }))
}

/** The spine's "now" segment flows only while the Focus view is visible and the Session runs or waits on the user. */
export function spineLive(input: { readonly active: boolean; readonly visible: boolean; readonly running: boolean; readonly waiting: boolean }): boolean {
  return input.active && input.visible && (input.running || input.waiting)
}
