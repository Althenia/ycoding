import type { RemoteCompactionHistory } from "@ycoding-ai/remote"
import type { ContextBreakdownView, ContextPoint, RemoteMessageView } from "../projection"

export type ContextCategoryChild = {
  readonly label: string
  readonly tokens: number | undefined
  readonly estimated?: boolean
  readonly gapNote?: string
}

export type ContextCategoryGroup = {
  readonly id: "conversation" | "tools" | "files" | "memory" | "instructions"
  readonly label: string
  readonly toneVar: string
  readonly tokens: number | undefined
  readonly estimated?: boolean
  readonly gapNote?: string
  readonly children: readonly ContextCategoryChild[]
}

export type ContextCategoryResult = {
  readonly total: number
  readonly maxTokens: number
  readonly categories: readonly ContextCategoryGroup[]
}

export type ContextCompactionDetail = {
  readonly jobID?: string
  readonly trigger?: string
  readonly beforeTokens?: number
  readonly afterTokens?: number
  readonly deltaTokens?: number
  readonly source: "metrics" | "adjacent" | "unavailable"
}

export type ContextTurnPoint = {
  readonly index: number
  readonly at: number
  readonly used: number | undefined
  readonly limit: number | undefined
  readonly model?: string
  readonly isCompaction: boolean
  readonly compaction?: ContextCompactionDetail
}

export type ContextTurnChart = {
  readonly turns: readonly ContextTurnPoint[]
  readonly compactionIndexes: readonly number[]
  readonly ceiling: number
}

export type ContextSourceTask = {
  readonly sessionID: string
  readonly description: string
  readonly state?: string
}

export type ContextSourceResolution =
  | { readonly kind: "parent"; readonly id: string }
  | { readonly kind: "child"; readonly id: string; readonly task: ContextSourceTask }
  | { readonly kind: "missing"; readonly previousID: string }

const shellTools = new Set(["shell", "bash", "pty", "terminal", "exec", "command"])

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null
}

function estimateTextTokens(text: string): number {
  return Math.max(1, Math.ceil(text.length / 4))
}

function toolPartEstimate(messages: readonly RemoteMessageView[]): { readonly shell: number; readonly search: number } {
  const weights = messages.flatMap(message => message.kind === "assistant" ? message.parts : [])
    .filter((part): part is Extract<typeof part, { readonly kind: "tool" }> => part.kind === "tool")
    .map(part => {
      const text = part.content
        .map(block => block.kind === "text" ? block.text : "")
        .join("")
      const raw = `${part.inputText ?? ""}${text}${part.shellOutput?.text ?? ""}`
      const tokens = raw.length > 0 ? estimateTextTokens(raw) : 1
      return shellTools.has(part.name.toLowerCase()) ? { shell: tokens, search: 0 } : { shell: 0, search: tokens }
    })
  return {
    shell: weights.reduce((sum, item) => sum + item.shell, 0),
    search: weights.reduce((sum, item) => sum + item.search, 0),
  }
}

export function compactTokens(value: number): string {
  if (!Number.isFinite(value)) return "0"
  const abs = Math.abs(value)
  const sign = value < 0 ? "−" : ""
  if (abs >= 1_000_000) return `${sign}${Number((abs / 1_000_000).toFixed(2))}M`
  if (abs >= 1_000) return `${sign}${Number((abs / 1_000).toFixed(1))}k`
  return `${sign}${Math.round(abs)}`
}

export function buildContextCategories(
  breakdown: ContextBreakdownView,
  messages: readonly RemoteMessageView[],
  goalText?: string,
): ContextCategoryResult {
  const conversationTokens = breakdown.user + breakdown.assistant + breakdown.reasoning
  const assistantTokens = breakdown.assistant + breakdown.reasoning
  const toolTokens = breakdown.toolCalls
  const fileTokens = breakdown.other
  const instructionTokens = breakdown.system + breakdown.tools
  const total = conversationTokens + toolTokens + fileTokens + instructionTokens

  const toolEstimate = toolPartEstimate(messages)
  const toolWeightTotal = toolEstimate.shell + toolEstimate.search
  const hasToolEstimate = toolTokens > 0 && toolWeightTotal > 0
  const shellShare = hasToolEstimate ? Math.round(toolTokens * (toolEstimate.shell / toolWeightTotal)) : undefined
  const searchShare = hasToolEstimate && shellShare !== undefined ? toolTokens - shellShare : undefined
  const toolGap = toolTokens > 0 && !hasToolEstimate
    ? "No loaded tool outputs in this window to apportion Shell output vs. Search results."
    : undefined

  const toolChildren: readonly ContextCategoryChild[] = hasToolEstimate
    ? [
        { label: "Shell output", tokens: shellShare, estimated: true },
        { label: "Search results", tokens: searchShare, estimated: true },
      ]
    : [
        { label: "Shell output", tokens: undefined, gapNote: toolGap },
        { label: "Search results", tokens: undefined, gapNote: toolGap },
      ]

  const instructionChildren: readonly ContextCategoryChild[] = [
    { label: "Workspace rules", tokens: breakdown.system },
    { label: "Tool definitions", tokens: breakdown.tools },
    ...(goalText !== undefined && goalText.trim() !== ""
      ? [{
          label: `Session goal · ${goalText.trim()}`,
          tokens: undefined,
          gapNote: "Included in Workspace rules; backend does not report goal tokens separately.",
        }]
      : []),
  ]

  const categories: readonly ContextCategoryGroup[] = [
    {
      id: "conversation",
      label: "Conversation",
      toneVar: "var(--yc-accent-graphic)",
      tokens: conversationTokens,
      children: [
        { label: "Your messages", tokens: breakdown.user },
        { label: "Assistant replies", tokens: assistantTokens },
      ],
    },
    {
      id: "tools",
      label: "Tool results",
      toneVar: "var(--yc-note-graphic)",
      tokens: toolTokens,
      ...(hasToolEstimate ? { estimated: true } : {}),
      ...(toolGap ? { gapNote: toolGap } : {}),
      children: toolChildren,
    },
    {
      id: "files",
      label: "Source files",
      toneVar: "var(--yc-warning-graphic)",
      tokens: fileTokens,
      gapNote: "Backend diagnostics group Read tool results under Tool results; this count reflects non-text residual parts only.",
      children: [
        {
          label: "Workspace files",
          tokens: undefined,
          gapNote: "Read tool output is counted in Tool results by backend diagnostics.",
        },
        {
          label: "Attached files",
          tokens: fileTokens > 0 ? fileTokens : undefined,
          gapNote: "Residual non-text parts from backend diagnostics.",
        },
      ],
    },
    {
      id: "memory",
      label: "Memory",
      toneVar: "var(--yc-info-graphic)",
      tokens: undefined,
      gapNote: "Backend diagnostics do not separate Memory/Recall tokens from system and conversation buckets.",
      children: [
        { label: "Project notes", tokens: undefined, gapNote: "Not reported separately." },
        { label: "Retrieved references", tokens: undefined, gapNote: "Not reported separately." },
      ],
    },
    {
      id: "instructions",
      label: "Instructions",
      toneVar: "var(--yc-danger-graphic)",
      tokens: instructionTokens,
      children: instructionChildren,
    },
  ]

  const maxTokens = Math.max(1, ...categories.map(category => category.tokens ?? 0))
  return { total, maxTokens, categories }
}

export function buildEmptyContextCategories(gapNote: string): ContextCategoryResult {
  const child = (label: string): ContextCategoryChild => ({
    label,
    tokens: undefined,
    gapNote,
  })
  return {
    total: 0,
    maxTokens: 1,
    categories: [
      {
        id: "conversation",
        label: "Conversation",
        toneVar: "var(--yc-accent-graphic)",
        tokens: undefined,
        gapNote,
        children: [child("Your messages"), child("Assistant replies")],
      },
      {
        id: "tools",
        label: "Tool results",
        toneVar: "var(--yc-note-graphic)",
        tokens: undefined,
        gapNote,
        children: [child("Shell output"), child("Search results")],
      },
      {
        id: "files",
        label: "Source files",
        toneVar: "var(--yc-warning-graphic)",
        tokens: undefined,
        gapNote,
        children: [child("Workspace files"), child("Attached files")],
      },
      {
        id: "memory",
        label: "Memory",
        toneVar: "var(--yc-info-graphic)",
        tokens: undefined,
        gapNote,
        children: [child("Project notes"), child("Retrieved references")],
      },
      {
        id: "instructions",
        label: "Instructions",
        toneVar: "var(--yc-danger-graphic)",
        tokens: undefined,
        gapNote,
        children: [child("Workspace rules"), child("Tool definitions")],
      },
    ],
  }
}

export type MeasuredPlotPoint = {
  readonly x: number
  readonly y: number | undefined
  readonly used: number | undefined
}

export function buildMeasuredSegments<T extends MeasuredPlotPoint>(points: readonly T[]): readonly (readonly T[])[] {
  return points
    .reduce<readonly (readonly T[])[]>((runs, point) => {
      if (point.used === undefined || point.y === undefined) {
        return runs.length === 0 || runs.at(-1)?.length === 0 ? runs : [...runs, []]
      }
      const last = runs.at(-1)
      if (last === undefined) return [[point]]
      return [...runs.slice(0, -1), [...last, point]]
    }, [])
    .filter(run => run.length > 0)
}

function matchCompactionJob(
  at: number,
  jobs: readonly RemoteCompactionHistory["data"][number][],
  usedJobIDs: Set<string>,
): RemoteCompactionHistory["data"][number] | undefined {
  const candidates = jobs
    .filter(job => job.status === "completed" && !usedJobIDs.has(job.jobID))
    .map(job => ({ job, distance: Math.abs(job.created - at) }))
    .sort((left, right) => left.distance - right.distance)
  const best = candidates[0]
  if (!best || best.distance > 120_000) return undefined
  usedJobIDs.add(best.job.jobID)
  return best.job
}

function nearestMeasuredBefore(points: readonly ContextPoint[], index: number): number | undefined {
  const prior = points.slice(0, index).filter(point => point.used !== undefined)
  return prior.at(-1)?.used
}

function nearestMeasuredAfter(points: readonly ContextPoint[], index: number): number | undefined {
  return points.slice(index + 1).find(point => point.used !== undefined)?.used
}

export function buildContextTurns(
  points: readonly ContextPoint[],
  compactionHistory: RemoteCompactionHistory | undefined,
): ContextTurnChart {
  const jobs = compactionHistory?.data ?? []
  const usedJobIDs = new Set<string>()
  const turns: readonly ContextTurnPoint[] = points.map((point, index) => {
    const isCompaction = point.compaction === true
    if (!isCompaction) {
      return {
        index,
        at: point.at,
        used: point.used,
        limit: point.limit,
        model: point.model,
        isCompaction: false,
      }
    }
    const matched = matchCompactionJob(point.at, jobs, usedJobIDs)
    const metrics = matched?.metrics
    const beforeAdjacent = nearestMeasuredBefore(points, index)
    const afterAdjacent = nearestMeasuredAfter(points, index)
    const compaction: ContextCompactionDetail = metrics !== undefined
      ? {
          jobID: matched?.jobID,
          trigger: matched?.trigger,
          beforeTokens: metrics.inputTokens,
          afterTokens: metrics.retainedTokens,
          deltaTokens: metrics.retainedTokens - metrics.inputTokens,
          source: "metrics",
        }
      : beforeAdjacent !== undefined && afterAdjacent !== undefined
        ? {
            jobID: matched?.jobID,
            trigger: matched?.trigger,
            beforeTokens: beforeAdjacent,
            afterTokens: afterAdjacent,
            deltaTokens: afterAdjacent - beforeAdjacent,
            source: "adjacent",
          }
        : {
            jobID: matched?.jobID,
            trigger: matched?.trigger,
            source: "unavailable",
          }
    return {
      index,
      at: point.at,
      used: compaction.afterTokens ?? point.used,
      limit: point.limit,
      model: point.model,
      isCompaction: true,
      compaction,
    }
  })
  const compactionIndexes = turns.filter(turn => turn.isCompaction).map(turn => turn.index)
  const measured = turns.flatMap(turn => [turn.used ?? 0, turn.limit ?? 0])
  const ceiling = Math.max(1, ...measured)
  return { turns, compactionIndexes, ceiling }
}

export function resolveContextSource(
  selectedID: string | undefined,
  parentID: string,
  tasks: readonly ContextSourceTask[],
): ContextSourceResolution {
  if (selectedID === undefined || selectedID === parentID) {
    return { kind: "parent", id: parentID }
  }
  const task = tasks.find(item => item.sessionID === selectedID)
  if (task !== undefined) {
    return { kind: "child", id: task.sessionID, task }
  }
  return { kind: "missing", previousID: selectedID }
}

export function parseScreenNumber(detail: unknown): number | undefined {
  const raw = typeof detail === "number"
    ? detail
    : isRecord(detail) && typeof detail.screen === "number"
      ? detail.screen
      : undefined
  if (raw === undefined || !Number.isInteger(raw) || raw < 1 || raw > 135) return undefined
  return raw
}
