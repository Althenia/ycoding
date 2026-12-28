import { joinParts } from "./usage-accounting"
import { cacheCount, cacheReadFigure, cacheWriteFigure, dailySpend, modelIdentity, partialUsage, reportCostText, tokenFigure, type UsageDashboardReady, type UsageReport, type UsageReportRow } from "./usage-model"

export type UsageLive = UsageDashboardReady["live"]

const grouped = new Intl.NumberFormat("en-US")
const oneDecimal = new Intl.NumberFormat("en-US", { maximumFractionDigits: 1 })

export function rateLabel(value: number | undefined, estimated = false) {
  if (value === undefined) return ""
  return `${estimated ? "≈ " : ""}${value >= 100 ? grouped.format(Math.round(value)) : oneDecimal.format(value)} tok/s`
}

export function latencyLabel(milliseconds: number | undefined) {
  if (milliseconds === undefined) return ""
  return milliseconds < 1000 ? `${grouped.format(milliseconds)} ms` : `${oneDecimal.format(milliseconds / 1000)} s`
}

export function liveRate(live: Pick<UsageLive, "active" | "outputTokensPerSecond"> & { readonly history?: UsageLive["history"] }) {
  if (live.active === 0) return "Idle"
  if (live.outputTokensPerSecond !== undefined) return rateLabel(live.outputTokensPerSecond, true)
  const latest = live.history?.reduce<UsageLive["history"][number] | undefined>((best, point) => point.outputTokensPerSecond !== undefined && (best === undefined || point.at > best.at) ? point : best, undefined)
  return rateLabel(latest?.outputTokensPerSecond, true)
}

export function agoLabel(seconds: number) {
  if (seconds <= 0) return "now"
  return seconds < 60 ? `${seconds}s ago` : `${Math.round(seconds / 60)}m ago`
}

export function liveHistory(live: UsageLive) {
  return live.history.map((point) => ({
    at: point.at, active: point.active, rate: point.outputTokensPerSecond,
    label: agoLabel(Math.max(0, Math.round((live.asOf - point.at) / 1000))),
  }))
}

export function liveModels(live: UsageLive) {
  return live.models.filter((entry) => entry.active > 0).map((entry) => {
    const identity = modelIdentity("", [], entry.model)!
    return {
      key: `${entry.model.providerID}/${entry.model.id}/${entry.model.variant ?? ""}/${entry.model.profile ?? ""}`,
      provider: identity.provider, model: identity.model, active: entry.active, streaming: entry.streaming,
      rate: liveRate({ active: entry.active, outputTokensPerSecond: entry.outputTokensPerSecond }),
    }
  }).sort((a, b) => b.active - a.active || a.key.localeCompare(b.key))
}

export function dailyScopeLabel(provider: string, model: string, providerLabel?: string) {
  const parts = [provider === "" ? undefined : `Provider ${providerLabel ?? provider}`, model === "" ? undefined : `Model ${model}`].filter((part) => part !== undefined)
  return parts.length === 0 ? undefined : parts.join(" · ")
}

export type GenerationFigure = { readonly id: string; readonly label: string; readonly value: string; readonly note: string }
export const generationFigureIDs = ["active", "live", "average", "ttft", "requests", "tokens", "cache", "cost", "outcomes"] as const

export function generationFigures(live: UsageLive, monthly: UsageReport | undefined): readonly GenerationFigure[] {
  const total = monthly?.total
  const speed = monthly?.speed
  const samples = speed?.generationSamples ?? 0
  const average = samples > 0 ? speed?.meanTokensPerSecond : undefined
  const firstOutput = speed?.firstOutputP50Ms !== undefined || speed?.firstOutputP95Ms !== undefined
  const input = total && tokenFigure(total, total.tokens.input)
  const read = total && cacheReadFigure(total)
  const write = total && cacheWriteFigure(total)
  const outcomes = total?.outcomes
  const finished = outcomes === undefined ? 0 : outcomes.completed + outcomes.failed + outcomes.cancelled
  return [
    { id: "active", label: "Active generations", value: grouped.format(live.active), note: `${grouped.format(live.streaming)} streaming now` },
    { id: "live", label: "Live output", value: liveRate(live), note: "Aggregate of the last 5 s · estimated from received text" },
    { id: "average", label: "Average generation speed", value: rateLabel(average),
      note: average === undefined ? "No measurable requests this month" : `Mean of ${grouped.format(samples)} per-request rates this month` },
    { id: "ttft", label: "Time to first output", value: joinParts([speed?.firstOutputP50Ms === undefined ? undefined : `p50 ${latencyLabel(speed.firstOutputP50Ms)}`, speed?.firstOutputP95Ms === undefined ? undefined : `p95 ${latencyLabel(speed.firstOutputP95Ms)}`]),
      note: firstOutput ? "Percentiles of this month's requests" : "No first-output samples this month" },
    { id: "requests", label: "Requests", value: total === undefined ? "" : grouped.format(total.physical), note: "Provider requests this month" },
    { id: "tokens", label: "Input and output tokens", value: input === undefined || !total ? "" : `${input} in · ${tokenFigure(total, total.tokens.output)} out`,
      note: input === undefined || !total ? "" : `${tokenFigure(total, total.tokens.reasoning)} reasoning tokens` },
    { id: "cache", label: "Cache usage", value: read === undefined ? "" : `${read} read`,
      note: total === undefined ? "" : write === undefined ? "writes not reported" : `${write} written` },
    { id: "cost", label: "Cost", value: total === undefined ? "" : reportCostText(total),
      note: total?.costProvenance === "current_catalog" ? "Estimate at current catalog prices" : total?.costProvenance === "recorded" ? "Recorded provider cost" : "An estimate, not a bill" },
    { id: "outcomes", label: "Request outcomes", value: outcomes === undefined ? "" : `${grouped.format(outcomes.completed)} completed · ${grouped.format(outcomes.failed)} failed · ${grouped.format(outcomes.cancelled)} cancelled`,
      note: outcomes === undefined ? "No outcome data recorded" : finished !== total!.logical ? `Outcomes recorded for ${finished} of ${total!.logical} requests` : finished === 0 ? "No finished requests" : `${oneDecimal.format(outcomes.failed / finished * 100)}% failed` },
  ]
}

export type TrendDay = {
  readonly key: string
  readonly label: string
  readonly requests: number
  readonly input?: number
  readonly output?: number
  readonly reasoning?: number
  readonly cacheRead?: number
  readonly cacheWrite?: number
  readonly partialTokens: boolean
  readonly partialRead: boolean
  readonly partialWrite: boolean
  readonly errorRate?: number
  readonly ttftP50?: number
  readonly ttftP95?: number
  readonly totalP50?: number
  readonly totalP95?: number
  readonly rate?: number
  readonly concurrency?: number
}

export function trendDays(report: UsageReport | undefined, now: number, timeZone?: string): TrendDay[] {
  const rows = new Map(report?.rows.map((row) => [row.key, row]) ?? [])
  return dailySpend(report, now, timeZone).map((day) => {
    const row = rows.get(day.key)
    const read = cacheCount(row?.tokens.cache.read, row?.cacheReadReported)
    const write = cacheCount(row?.tokens.cache.write, row?.cacheWriteReported)
    const missing = day.logical > 0 && day.usageReportedRequests === 0
    const outcomes = row?.outcomes
    const finished = outcomes === undefined ? 0 : outcomes.completed + outcomes.failed + outcomes.cancelled
    return {
      key: day.key, label: day.label, requests: row?.physical ?? 0,
      input: missing ? undefined : row?.tokens.input ?? 0,
      output: missing ? undefined : row?.tokens.output ?? 0,
      reasoning: missing ? undefined : row?.tokens.reasoning ?? 0,
      partialTokens: !missing && partialUsage(day),
      cacheRead: read?.value, partialRead: read?.lowerBound ?? false,
      cacheWrite: write?.value, partialWrite: write?.lowerBound ?? false,
      ...(outcomes === undefined || finished === 0 || finished !== row!.logical ? {} : { errorRate: outcomes.failed / finished * 100 }),
      ...(row?.speed?.firstOutputP50Ms === undefined ? {} : { ttftP50: row.speed.firstOutputP50Ms }),
      ...(row?.speed?.firstOutputP95Ms === undefined ? {} : { ttftP95: row.speed.firstOutputP95Ms }),
      ...(row?.speed?.totalP50Ms === undefined ? {} : { totalP50: row.speed.totalP50Ms }),
      ...(row?.speed?.totalP95Ms === undefined ? {} : { totalP95: row.speed.totalP95Ms }),
      ...(row?.speed?.outputTokensPerSecond === undefined ? {} : { rate: row.speed.outputTokensPerSecond }),
      ...(row?.concurrency === undefined ? {} : { concurrency: row.concurrency }),
    }
  })
}

export function errorRateFallback(days: readonly TrendDay[]) {
  return days.some((day) => day.errorRate === 0) ? "0% failed on days with reported outcomes." : "No outcome data in this period."
}

export type ChartPoint = { readonly x: number; readonly y: number }

export const chartWidth = 900
export const chartHeight = 140

export function chartMax(series: readonly (readonly (number | undefined)[])[], stacked: boolean) {
  const length = Math.max(0, ...series.map((values) => values.length))
  const peak = stacked
    ? Math.max(0, ...Array.from({ length }, (_, index) => series.reduce((sum, values) => sum + (values[index] ?? 0), 0)))
    : Math.max(0, ...series.flatMap((values) => values.flatMap((value) => value === undefined ? [] : [value])))
  return peak > 0 ? peak : 1
}

export function lineSegments(values: readonly (number | undefined)[], max: number): ChartPoint[][] {
  const segments: ChartPoint[][] = []
  let current: ChartPoint[] = []
  values.forEach((value, index) => {
    if (value === undefined) {
      if (current.length > 0) segments.push(current)
      current = []
      return
    }
    current.push({ x: values.length === 1 ? chartWidth / 2 : index / (values.length - 1) * chartWidth, y: chartHeight - Math.min(1, value / max) * chartHeight })
  })
  if (current.length > 0) segments.push(current)
  return segments
}

export type ChartBar = { readonly x: number; readonly y: number; readonly width: number; readonly height: number }

export function stackedBars(series: readonly (readonly (number | undefined)[])[], max: number): ChartBar[][] {
  const length = Math.max(0, ...series.map((values) => values.length))
  const slot = chartWidth / Math.max(1, length)
  const floor = new Array<number>(length).fill(0)
  return series.map((values) => values.map((value, index) => {
    const height = Math.min(chartHeight, (value ?? 0) / max * chartHeight)
    const bar = { x: index * slot + slot * 0.22, y: chartHeight - floor[index]! - height, width: slot * 0.56, height }
    floor[index]! += height
    return bar
  }))
}

export type ModelSpeedRow = {
  readonly key: string
  readonly provider: string
  readonly model: string
  readonly requests: number
  readonly mean?: number
  readonly aggregate?: number
  readonly ttftP95?: number
  readonly output: number
  readonly cost: string
}

export function modelSpeedRows(report: UsageReport | undefined, providers: readonly { readonly providerID: string; readonly label: string }[]): ModelSpeedRow[] {
  return (report?.rows ?? []).flatMap((row) => {
    const identity = modelIdentity(row.key, providers, row.model)
    if (identity === undefined) return []
    return [{
      key: row.key, provider: identity.provider, model: identity.model, requests: row.physical, output: row.tokens.output, cost: reportCostText(row),
      ...(row.speed?.meanTokensPerSecond === undefined ? {} : { mean: row.speed.meanTokensPerSecond }),
      ...(row.speed?.outputTokensPerSecond === undefined ? {} : { aggregate: row.speed.outputTokensPerSecond }),
      ...(row.speed?.firstOutputP95Ms === undefined ? {} : { ttftP95: row.speed.firstOutputP95Ms }),
    }]
  })
}

export function fastestModels(rows: readonly ModelSpeedRow[], limit = 8) {
  return rows.filter((row) => row.mean !== undefined).sort((a, b) => b.mean! - a.mean! || a.key.localeCompare(b.key)).slice(0, limit)
}

export function speedCells(speed: UsageReportRow["speed"]) {
  return {
    average: rateLabel(speed?.meanTokensPerSecond),
    aggregate: rateLabel(speed?.outputTokensPerSecond),
    ttft: latencyLabel(speed?.firstOutputP95Ms),
  }
}
