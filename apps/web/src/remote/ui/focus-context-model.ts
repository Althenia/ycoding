import type { RemoteCompactionHistory } from "@ycoding-ai/remote"
import type { RecallState } from "../presentation/cue-recall"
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

export type RingArc = {
  readonly id: ContextCategoryGroup["id"]
  readonly toneVar: string
  readonly len: number
  readonly offset: number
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
const searchTools = new Set(["grep", "glob", "websearch", "webfetch", "search", "find", "lsp"])

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null
}

function estimateTextTokens(text: string): number {
  return Math.max(1, Math.ceil(text.length / 4))
}

function allocateByWeight(total: number, weights: readonly number[]): readonly number[] {
  const sum = weights.reduce((acc, weight) => acc + weight, 0)
  if (total <= 0 || sum <= 0) return weights.map(() => 0)
  const exact = weights.map(weight => (total * weight) / sum)
  const floors = exact.map(Math.floor)
  const remainder = total - floors.reduce((acc, value) => acc + value, 0)
  const ranked = exact
    .map((value, index) => ({ index, fraction: value - floors[index]! }))
    .sort((left, right) => right.fraction - left.fraction || left.index - right.index)
    .slice(0, Math.max(0, remainder))
  const bonus = new Set(ranked.map(item => item.index))
  return floors.map((value, index) => value + (bonus.has(index) ? 1 : 0))
}

function toolPartEstimate(messages: readonly RemoteMessageView[]): { readonly shell: number; readonly search: number; readonly other: number } {
  const boundary = messages.findLastIndex(message => message.kind === "compaction" && message.status === "completed")
  const weights = messages.slice(boundary + 1).flatMap(message => message.kind === "assistant" ? message.parts : [])
    .filter((part): part is Extract<typeof part, { readonly kind: "tool" }> => part.kind === "tool")
    .map(part => {
      const text = part.content
        .map(block => block.kind === "text" ? block.text : block.kind === "other" ? block.summary : "")
        .join("")
      const raw = part.shellOutput?.text || text
      const tokens = raw && (part.status === "completed" || part.status === "failed") ? estimateTextTokens(raw) : 0
      const name = part.name.toLowerCase()
      if (part.shellOutput !== undefined || shellTools.has(name)) return { shell: tokens, search: 0, other: 0 }
      if (searchTools.has(name)) return { shell: 0, search: tokens, other: 0 }
      return { shell: 0, search: 0, other: tokens }
    })
  return {
    shell: weights.reduce((sum, item) => sum + item.shell, 0),
    search: weights.reduce((sum, item) => sum + item.search, 0),
    other: weights.reduce((sum, item) => sum + item.other, 0),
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

export function formatDeltaTokens(value: number): string {
  if (!Number.isFinite(value) || value === 0) return "0"
  return value > 0 ? `+${compactTokens(value)}` : compactTokens(value)
}

export function arcDashLength(len: number): number {
  if (!Number.isFinite(len) || len <= 0) return 0
  if (len <= 0.66) return len
  return Math.max(0.3, len - 0.66)
}

export function buildRingArcs(
  categories: readonly Pick<ContextCategoryGroup, "id" | "toneVar" | "tokens">[],
  totalBreakdownTokens: number,
  used: number,
  limit: number,
): readonly RingArc[] {
  if (used <= 0 || limit <= 0 || totalBreakdownTokens <= 0) return []
  const fillPct = Math.min(100, (used / limit) * 100)
  return categories.reduce<{ readonly offset: number; readonly items: readonly RingArc[] }>((acc, category) => {
    const value = category.tokens ?? 0
    if (value <= 0) return acc
    const len = Math.min(fillPct - acc.offset, (value / totalBreakdownTokens) * fillPct)
    if (len <= 0) return acc
    return {
      offset: acc.offset + len,
      items: [...acc.items, { id: category.id, toneVar: category.toneVar, len, offset: acc.offset }],
    }
  }, { offset: 0, items: [] }).items
}

export function buildContextCategories(
  breakdown: ContextBreakdownView,
  messages: readonly RemoteMessageView[],
  goalText?: string,
  recall?: RecallState,
  goalStatus?: string,
): ContextCategoryResult {
  const conversationTokens = breakdown.user + breakdown.assistant + breakdown.reasoning
  const assistantTokens = breakdown.assistant + breakdown.reasoning
  const toolTokens = breakdown.toolCalls
  const fileTokens = breakdown.other
  const instructionTokens = breakdown.system + breakdown.tools
  const total = conversationTokens + toolTokens + fileTokens + instructionTokens

  const toolEstimate = toolPartEstimate(messages)
  const toolWeightTotal = toolEstimate.shell + toolEstimate.search + toolEstimate.other
  const hasToolEstimate = toolTokens > 0 && toolWeightTotal > 0
  const toolGap = toolTokens > 0 && !hasToolEstimate
    ? "No loaded tool outputs in this window to apportion Shell output vs. Search results."
    : hasToolEstimate && toolEstimate.other > 0
      ? "Apportioned from loaded tool outputs in this window; Read tool results are counted under Tool results by backend diagnostics."
      : hasToolEstimate
        ? "Apportioned from loaded tool outputs in this window."
        : undefined

  const toolChildren: readonly ContextCategoryChild[] = toolTokens === 0
    ? [
        { label: "Shell output", tokens: 0 },
        { label: "Search results", tokens: 0 },
      ]
    : hasToolEstimate
      ? (() => {
          if (toolEstimate.other > 0) {
            const [shellShare = 0, searchShare = 0, otherShare = 0] = allocateByWeight(toolTokens, [
              toolEstimate.shell,
              toolEstimate.search,
              toolEstimate.other,
            ])
            return [
              { label: "Shell output", tokens: shellShare, estimated: true },
              { label: "Search results", tokens: searchShare, estimated: true },
              { label: "File reads & other tools", tokens: otherShare, estimated: true },
            ]
          }
          const [shellShare = 0, searchShare = 0] = allocateByWeight(toolTokens, [
            toolEstimate.shell,
            toolEstimate.search,
          ])
          return [
            { label: "Shell output", tokens: shellShare, estimated: true },
            { label: "Search results", tokens: searchShare, estimated: true },
          ]
        })()
      : [
          { label: "Shell output", tokens: undefined, gapNote: toolGap },
          { label: "Search results", tokens: undefined, gapNote: toolGap },
        ]

  const latestInjectedRecall = recall?.entries
    .filter(entry => entry.outcome === "injected" && entry.injectedTokens > 0)
    .at(-1)
  const latestRecallItems = latestInjectedRecall?.items
    .filter(item => item.stage === "injected" || item.stage === "restored")
    .length ?? 0

  const trimmedGoal = goalText?.trim()
  const goalStatusSuffix = goalStatus && goalStatus !== "active" ? ` Status: ${goalStatus}.` : ""
  const instructionChildren: readonly ContextCategoryChild[] = [
    { label: "Workspace rules", tokens: breakdown.system },
    { label: "Tool definitions", tokens: breakdown.tools },
    ...(trimmedGoal
      ? [{
          label: `Session goal · ${trimmedGoal}`,
          tokens: undefined,
          gapNote: `Included in Workspace rules; backend diagnostics do not measure goal tokens separately.${goalStatusSuffix}`,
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
          tokens: fileTokens,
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
        {
          label: "Project notes",
          tokens: undefined,
          gapNote: "Included in system and conversation estimates; not separated by backend diagnostics.",
        },
        latestInjectedRecall
          ? {
              label: "Retrieved references",
              tokens: latestInjectedRecall.injectedTokens,
              gapNote: `Latest recall receipt (${latestRecallItems} item${latestRecallItems === 1 ? "" : "s"}); included in backend totals and excluded from this sum to prevent double-counting.`,
            }
          : {
              label: "Retrieved references",
              tokens: undefined,
              gapNote: "No recall tokens separated from system and conversation buckets.",
            },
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

export function buildContextTurns(
  points: readonly ContextPoint[],
  compactionHistory: RemoteCompactionHistory | undefined,
): ContextTurnChart {
  const completed = compactionHistory?.data.filter(job => job.status === "completed") ?? []
  const linked = new Set(points.flatMap(point => point.jobID ? [point.jobID] : []))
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
    const candidates = completed.filter(job => point.jobID !== undefined ? job.jobID === point.jobID : !linked.has(job.jobID) && job.created === point.at)
    const matched = candidates.length === 1 && (point.jobID !== undefined || points.filter(other => other.compaction && other.at === point.at).length === 1) ? candidates[0] : undefined
    const jobID = point.jobID ?? matched?.jobID
    const metrics = point.metrics ?? matched?.metrics
    const before = points[index - 1]
    const after = points[index + 1]
    const comparable = before && after && !before.compaction && !after.compaction && before.model === after.model && before.limit === after.limit
    const beforeAdjacent = comparable ? before.used : undefined
    const afterAdjacent = comparable ? after.used : undefined
    const compaction: ContextCompactionDetail = metrics !== undefined
      ? {
          jobID,
          trigger: matched?.trigger,
          beforeTokens: metrics.inputTokens,
          afterTokens: metrics.retainedTokens,
          deltaTokens: metrics.retainedTokens - metrics.inputTokens,
          source: "metrics",
        }
      : beforeAdjacent !== undefined && afterAdjacent !== undefined
        ? {
            jobID,
            trigger: matched?.trigger,
            beforeTokens: beforeAdjacent,
            afterTokens: afterAdjacent,
            deltaTokens: afterAdjacent - beforeAdjacent,
            source: "adjacent",
          }
        : {
            jobID,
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

export function childContextNotice(input: { readonly connected: boolean; readonly fetching: boolean; readonly error: Error | null }): string {
  if (!input.connected) return "Reconnecting. This agent's context loads when the machine is connected."
  if (input.fetching || input.error === null) return "Reading agent context snapshot…"
  return `Could not load this agent's context snapshot. ${input.error.message}`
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

export function originalHistory(original: NonNullable<RemoteCompactionHistory["original"]>): string {
  const start = original.earliestMessageID === undefined ? "No message is stored." : `The first one stored is ${original.earliestMessageID}.`
  return `Whole history: ${original.messages.toLocaleString("en-US")} ${original.messages === 1 ? "message" : "messages"}, about ${original.estimatedTokens.toLocaleString("en-US")} tokens (estimate). ${start}${original.complete ? "" : " Earlier messages are no longer stored."}`
}
