import { toolElapsed, toolTone, transcriptPartVisible, type AssistantPart } from "../projection"
import type { ToolCallMode } from "./workspace-display"
import { mediaLabels } from "../presentation/media-results"

type ToolPartView = Extract<AssistantPart, { kind: "tool" }>

export type AssistantPartGroup = {
  readonly kind: "text" | "reasoning" | "tool" | "tool-group"
  readonly key: string
  readonly parts: readonly AssistantPart[]
}

const ungroupedToolNames = new Set(["question", "decision"])

const isGroupableTool = (part: AssistantPart): part is ToolPartView =>
  part.kind === "tool" && !ungroupedToolNames.has(part.name.toLowerCase()) && !mediaLabels(part).length

const partKeyFor = (part: AssistantPart): string =>
  part.kind === "tool" ? `tool:${part.callID}` : `${part.kind}:${part.ordinal}`

export function groupAssistantParts(parts: readonly AssistantPart[], mode: ToolCallMode): readonly AssistantPartGroup[] {
  const result: AssistantPartGroup[] = []
  for (const part of parts) {
    if (!transcriptPartVisible(part)) continue
    const previous = result.at(-1)
    if (part.kind === "reasoning" && previous?.kind === "reasoning") {
      result[result.length - 1] = { ...previous, parts: [...previous.parts, part] }
      continue
    }
    if (mode === "grouped" && isGroupableTool(part) && previous && (previous.kind === "tool-group" || (previous.kind === "tool" && isGroupableTool(previous.parts[0]!)))) {
      const firstTool = previous.parts[0] as ToolPartView
      result[result.length - 1] = {
        kind: "tool-group",
        key: previous.kind === "tool-group" ? previous.key : `tool-group:${firstTool.callID}`,
        parts: [...previous.parts, part],
      }
      continue
    }
    result.push({ kind: part.kind, key: partKeyFor(part), parts: [part] })
  }
  return result
}

export function summarizeToolGroup(tools: readonly ToolPartView[]): {
  readonly label: string
  readonly status: string
  readonly tone: "success" | "error" | "attention" | "running"
  readonly durationMs: number | undefined
} {
  let running = 0
  let failed = 0
  let attention = 0
  let completed = 0
  let totalMs = 0
  let timed = 0
  for (const tool of tools) {
    const tone = toolTone(tool)
    if (tone === "error") failed += 1
    else if (tone === "running") running += 1
    else if (tone === "attention") attention += 1
    else completed += 1
    const elapsed = toolElapsed(tool)
    if (elapsed !== undefined) {
      totalMs += elapsed
      timed += 1
    }
  }
  const statusParts = [
    failed > 0 ? `${failed} failed` : undefined,
    running > 0 ? `${running} running` : undefined,
    attention > 0 ? `${attention} pending` : undefined,
    completed > 0 ? `${completed} completed` : undefined,
  ].filter((item): item is string => item !== undefined)
  const tone = failed > 0 ? "error" : running > 0 ? "running" : attention > 0 ? "attention" : "success"
  return {
    label: `${tools.length} ${tools.length === 1 ? "tool call" : "tool calls"}`,
    status: statusParts.join(" · "),
    tone,
    durationMs: timed > 0 ? totalMs : undefined,
  }
}
