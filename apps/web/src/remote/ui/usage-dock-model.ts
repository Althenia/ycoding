import { compactTokens } from "./focus-context-model"
import { cacheLowerBound, cacheOnlyNote, inputTokens, money, outputTokens, tokenCount, tokenLowerBound, type UsageReport, type UsageReportRow } from "./usage-model"

export type UsageDockRange = "7d" | "4w"
export type UsageDockMetric = "tokens" | "cost"

export type UsageDockBar = {
  readonly key: string
  readonly label: string
  readonly input: number
  readonly output: number
  readonly totalTokens: number
  readonly tokensMeasured: boolean
  readonly cost: number | undefined
  readonly requests: number
  readonly usageReportedRequests: number
  readonly partialCache: boolean
  readonly cacheNote?: string
  readonly pricedRequests: number
  readonly unpricedRequests: number
  readonly value: number
}

export type UsageDockSeries = {
  readonly range: UsageDockRange
  readonly metric: UsageDockMetric
  readonly hasReport: boolean
  readonly tokensMeasured: boolean
  readonly bars: readonly UsageDockBar[]
  readonly totalInput: number
  readonly totalOutput: number
  readonly totalTokens: number
  readonly totalCost: number | undefined
  readonly totalRequests: number
  readonly usageReportedRequests: number
  readonly partialCache: boolean
  readonly cacheNote?: string
  readonly pricedRequests: number
  readonly unpricedRequests: number
  readonly anyPriced: boolean
  readonly allPriced: boolean
  readonly axisLimit: number
}

export type UsageDockProjectRow = {
  readonly key: string
  readonly label: string
  readonly tokens: number
  readonly tokensMeasured: boolean
  readonly cost: number | undefined
  readonly valueText: string
}

const dayMs = 86_400_000

function formatDayKey(epochMs: number, timeZone: string | undefined): string {
  if (timeZone === undefined || timeZone === "UTC") {
    return new Date(epochMs).toISOString().slice(0, 10)
  }
  const parts = new Intl.DateTimeFormat("en-CA", {
    timeZone,
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).formatToParts(new Date(epochMs))
  const year = parts.find(part => part.type === "year")?.value ?? "1970"
  const month = parts.find(part => part.type === "month")?.value ?? "01"
  const day = parts.find(part => part.type === "day")?.value ?? "01"
  return `${year}-${month}-${day}`
}

function dayEpochFromKey(key: string): number {
  const parts = key.split("-").map(part => Number(part))
  const year = parts[0] ?? 1970
  const month = parts[1] ?? 1
  const day = parts[2] ?? 1
  return Date.UTC(year, month - 1, day)
}

function shortWeekday(epochMs: number): string {
  return new Intl.DateTimeFormat("en-US", { weekday: "short", timeZone: "UTC" }).format(new Date(epochMs))
}

function rowTokens(row: UsageReportRow | undefined): {
  readonly input: number
  readonly output: number
  readonly measured: boolean
  readonly reported: number
} {
  if (!row) return { input: 0, output: 0, measured: false, reported: 0 }
  const reported = row.usageReportedRequests ?? row.logical
  const measured = reported > 0
  return {
    input: inputTokens(row.tokens),
    output: outputTokens(row.tokens),
    measured,
    reported,
  }
}

export function niceAxisCeiling(maxValue: number, metric: UsageDockMetric): number {
  if (!Number.isFinite(maxValue) || maxValue <= 0) return metric === "cost" ? 10 : 100
  const magnitude = 10 ** Math.floor(Math.log10(maxValue))
  const step = maxValue / magnitude < 2 ? magnitude / 2 : magnitude
  const ceiling = Math.max(maxValue, Math.ceil(maxValue / step - 1e-9) * step)
  return metric === "tokens" ? Math.ceil(ceiling / 2) * 2 : ceiling
}

export function buildUsageDockSeries(
  report: UsageReport | undefined,
  range: UsageDockRange,
  metric: UsageDockMetric,
  now: number,
  timeZone?: string,
): UsageDockSeries {
  const hasReport = report !== undefined
  const todayKey = formatDayKey(now, timeZone)
  const todayEpoch = dayEpochFromKey(todayKey)
  const rowMap = new Map((report?.rows ?? []).map(row => [row.key.slice(0, 10), row]))

  const rowCoverage = (row: UsageReportRow | undefined): { readonly priced: number; readonly unpriced: number } => {
    if (!row) return { priced: 0, unpriced: 0 }
    if (row.costCoverage) {
      return {
        priced: row.costCoverage.pricedRequests,
        unpriced: row.costCoverage.unpricedRequests,
      }
    }
    if (row.cost !== undefined) return { priced: row.physical, unpriced: 0 }
    return { priced: 0, unpriced: row.physical }
  }

  const rawBars: readonly UsageDockBar[] = range === "7d"
    ? Array.from({ length: 7 }, (_, index) => {
        const epoch = todayEpoch - (6 - index) * dayMs
        const key = new Date(epoch).toISOString().slice(0, 10)
        const row = rowMap.get(key)
        const tokens = rowTokens(row)
        const coverage = rowCoverage(row)
        const totalTokens = tokens.input + tokens.output
        const requests = row?.logical ?? 0
        const cost = row?.cost
        const value = metric === "cost" ? cost ?? 0 : tokens.measured ? totalTokens : 0
        return {
          key,
          label: shortWeekday(epoch),
          input: tokens.input,
          output: tokens.output,
          totalTokens,
          tokensMeasured: tokens.measured,
          cost,
          requests,
          usageReportedRequests: tokens.reported,
          partialCache: row !== undefined && cacheLowerBound(row),
          cacheNote: row && !tokens.measured ? cacheOnlyNote([row]) : undefined,
          pricedRequests: coverage.priced,
          unpricedRequests: coverage.unpriced,
          value,
        }
      })
    : Array.from({ length: 4 }, (_, weekIndex) => {
        const days = Array.from({ length: 7 }, (_, dayIndex) => {
          const offset = (3 - weekIndex) * 7 + (6 - dayIndex)
          const key = new Date(todayEpoch - offset * dayMs).toISOString().slice(0, 10)
          return rowMap.get(key)
        }).filter((row): row is UsageReportRow => row !== undefined)
        const tokenParts = days.map(rowTokens)
        const input = tokenParts.reduce((sum, part) => sum + part.input, 0)
        const output = tokenParts.reduce((sum, part) => sum + part.output, 0)
        const usageReportedRequests = tokenParts.reduce((sum, part) => sum + part.reported, 0)
        const tokensMeasured = tokenParts.some(part => part.measured)
        const requests = days.reduce((sum, row) => sum + row.logical, 0)
        const pricedRequests = days.reduce((sum, row) => sum + rowCoverage(row).priced, 0)
        const unpricedRequests = days.reduce((sum, row) => sum + rowCoverage(row).unpriced, 0)
        const pricedDays = days.filter(row => row.cost !== undefined)
        const cost = pricedDays.length > 0 ? pricedDays.reduce((sum, row) => sum + (row.cost ?? 0), 0) : undefined
        const totalTokens = input + output
        return {
          key: `W${weekIndex + 1}`,
          label: `W${weekIndex + 1}`,
          input,
          output,
          totalTokens,
          tokensMeasured,
          cost,
          requests,
          usageReportedRequests,
          partialCache: days.some(cacheLowerBound),
          cacheNote: tokensMeasured ? undefined : cacheOnlyNote(days),
          pricedRequests,
          unpricedRequests,
          value: metric === "cost" ? cost ?? 0 : tokensMeasured ? totalTokens : 0,
        }
      })

  const totalInput = rawBars.reduce((sum, bar) => sum + bar.input, 0)
  const totalOutput = rawBars.reduce((sum, bar) => sum + bar.output, 0)
  const totalTokens = totalInput + totalOutput
  const totalRequests = rawBars.reduce((sum, bar) => sum + bar.requests, 0)
  const usageReportedRequests = rawBars.reduce((sum, bar) => sum + bar.usageReportedRequests, 0)
  const tokensMeasured = hasReport && usageReportedRequests > 0
  const pricedRequests = rawBars.reduce((sum, bar) => sum + bar.pricedRequests, 0)
  const unpricedRequests = rawBars.reduce((sum, bar) => sum + bar.unpricedRequests, 0)
  const barsWithRequests = rawBars.filter(bar => bar.requests > 0)
  const pricedBars = barsWithRequests.filter(bar => bar.cost !== undefined)
  const anyPriced = pricedBars.length > 0
  const allPriced = anyPriced && unpricedRequests === 0 && pricedBars.length === barsWithRequests.length
  const totalCost = anyPriced ? pricedBars.reduce((sum, bar) => sum + (bar.cost ?? 0), 0) : undefined
  const peak = Math.max(0, ...rawBars.map(bar => bar.value))
  const axisLimit = niceAxisCeiling(peak, metric)

  return {
    range,
    metric,
    hasReport,
    tokensMeasured,
    bars: rawBars,
    totalInput,
    totalOutput,
    totalTokens,
    totalCost,
    totalRequests,
    usageReportedRequests,
    partialCache: rawBars.some(bar => bar.partialCache),
    cacheNote: tokensMeasured ? undefined : cacheOnlyNote((report?.rows ?? []).filter(row => {
      const day = dayEpochFromKey(row.key.slice(0, 10))
      return day <= todayEpoch && day > todayEpoch - (range === "7d" ? 7 : 28) * dayMs
    })),
    pricedRequests,
    unpricedRequests,
    anyPriced,
    allPriced,
    axisLimit,
  }
}

export function dockCost(cost: number, unpriced: number) {
  return unpriced > 0 ? `${money(cost)} (${unpriced} unpriced)` : money(cost)
}

export function usageDockProjectRows(
  report: UsageReport | undefined,
  metric: UsageDockMetric,
): readonly UsageDockProjectRow[] {
  return (report?.rows ?? []).filter(row => row.key !== "" && row.key !== "global").map(row => projectFigure(row, metric))
}

export function usageDockOutsideProject(report: UsageReport | undefined, metric: UsageDockMetric) {
  const outside = report?.rows.find(row => row.key === "global")
  return outside && projectFigure(outside, metric)
}

function projectFigure(row: UsageReportRow, metric: UsageDockMetric): UsageDockProjectRow {
  const tokens = tokenCount(row.tokens)
  const tokensMeasured = (row.usageReportedRequests ?? row.logical) > 0
  const valueText = metric === "cost"
    ? row.cost !== undefined
      ? dockCost(row.cost, row.costCoverage?.unpricedRequests ?? 0)
      : "Not priced"
    : tokensMeasured
      ? `${tokenLowerBound(row) ? "≥" : ""}${compactTokens(tokens)}`
      : cacheOnlyNote([row]) ?? "No counts"
  return {
    key: row.key,
    label: row.label || row.key,
    tokens,
    tokensMeasured,
    cost: row.cost,
    valueText,
  }
}
