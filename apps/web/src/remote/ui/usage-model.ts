import type { RemoteUsageDashboard, RemoteUsageForecast, RemoteUsageProvider, RemoteUsageReportInput, RemoteUsageReportValue, RemoteUsageSummaryValue, RemoteUsageTokens } from "@ycoding-ai/remote"
import type { ModelRefView } from "../projection"
import { formatElapsed } from "./landing-model"
import { pricedCostText, type CostPresentation } from "./usage-accounting"
import type { UsageFiltersPresentation, UsageGroupPresentation } from "./usage-filter-model"

export type UsageProvider = RemoteUsageProvider
export type UsageWindow = RemoteUsageProvider["windows"][number]
export type UsageTokens = RemoteUsageTokens
export type UsageSummary = RemoteUsageSummaryValue["data"]
export type UsageReport = RemoteUsageReportValue["data"]
export type UsageReportRow = UsageReport["rows"][number]
export type UsageReportInput = RemoteUsageReportInput

export type UsageDashboardReady = Extract<RemoteUsageDashboard, { readonly status: "ready" }>
export const usageReportSlots = ["daily", "monthly", "breakdown"] as const
export type UsageReportSlot = (typeof usageReportSlots)[number]
export type UsageSectionName = UsageReportSlot | "overview" | "quota"
export type UsageSection<T> = {
  readonly phase: "loading" | "preparing" | "ready" | "error" | "unsupported"
  readonly data?: T
  readonly asOf?: number
  readonly revision?: string
  readonly message?: string
}
export type UsageOverview = Pick<UsageDashboardReady, "live" | "backfilling" | "features"> & { readonly featureIssue?: string }
export type UsageQuota = Extract<UsageDashboardReady["quota"], { readonly status: "ready" }>
export type UsageStage = {
  readonly overview?: UsageSection<UsageOverview>
  readonly quota?: UsageSection<UsageQuota>
  readonly reports: Readonly<Record<string, UsageSection<UsageReport>>>
}

export const usageStageReportKey = (slot: UsageReportSlot, input: UsageReportInput) => `${slot}:${reportKey(input)}`

export function settleUsageSection<T>(previous: UsageSection<T> | undefined, result: UsageSection<T>): UsageSection<T> {
  if (result.phase !== "ready") return { ...result, data: previous?.data, asOf: previous?.asOf, revision: previous?.revision }
  if (result.asOf !== undefined && previous?.asOf !== undefined && result.asOf < previous.asOf)
    return { ...previous, phase: "ready", message: undefined }
  return result
}

export const usageProviderKey = (provider: UsageProvider) => `${provider.providerID}\u0000${provider.profile ?? ""}\u0000${provider.source}`

export function matchingQuotaForecast(provider: UsageProvider, window: UsageWindow, providers: readonly UsageProvider[], forecasts: RemoteUsageForecast["quotas"] | undefined) {
  if ((provider.status !== "available" && provider.status !== "stale") || provider.source === "local_session") return undefined
  const sameProvider = (value: Pick<UsageProvider, "providerID" | "profile">) => value.providerID === provider.providerID && value.profile === provider.profile
  const windows = providers.filter((candidate) => candidate.source !== "local_session" && sameProvider(candidate)).flatMap((candidate) => candidate.windows)
  if (windows.filter((candidate) => candidate.id === window.id && candidate.unit === window.unit).length !== 1) return undefined
  const matches = forecasts?.filter((quota) => sameProvider(quota) && quota.windowID === window.id && quota.unit === window.unit)
  return matches?.length === 1 ? matches[0] : undefined
}

const legacyReportGroups: readonly UsageReportInput["group"][] = ["model", "hour", "day", "month", "session", "project", "agent"]

/** Older connectors reject these report groups, filters, and time zones with `invalid_message`. */
export const reportNeedsNewerConnector = (input: UsageReportInput) => !legacyReportGroups.includes(input.group) || input.timeZone !== undefined ||
  input.providerID !== undefined || input.profile !== undefined || input.modelID !== undefined || input.selectedEffort !== undefined

export function unsupportedReportMessage(input: UsageReportInput) {
  if (!legacyReportGroups.includes(input.group) || input.providerID !== undefined || input.profile !== undefined || input.modelID !== undefined || input.selectedEffort !== undefined)
    return "Update YCoding on this machine to use this grouping or filter."
  return input.timeZone !== undefined ? "Update YCoding on this machine to see Local usage. Switch to UTC to continue." : "Update YCoding on this machine to see usage."
}

export const reportKey = (input: UsageReportInput) => JSON.stringify({ group: input.group, providerID: input.providerID, profile: input.profile, modelID: input.modelID, selectedEffort: input.selectedEffort, timeZone: input.timeZone, from: input.from, to: input.to, offset: input.offset, limit: input.limit, sort: input.sort, order: input.order })

const number = (value: number) => new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 }).format(value)
export const money = (value: number, digits = value > 0 && value < 0.01 ? 4 : 2) => new Intl.NumberFormat(undefined, { style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: digits }).format(value)
export function compactUsageTotal(value: number, metric: "spend" | "tokens") {
  if (Math.abs(value) < 1_000) return metric === "spend" ? money(value) : new Intl.NumberFormat().format(value)
  const suffixes = ["k", "m", "b"]
  let magnitude = Math.min(Math.floor(Math.log10(Math.abs(value)) / 3), suffixes.length)
  let scaled = value / 1_000 ** magnitude
  if (Math.abs(Math.round(scaled * 10) / 10) >= 1_000 && magnitude < suffixes.length) {
    magnitude += 1
    scaled = value / 1_000 ** magnitude
  }
  const formatted = new Intl.NumberFormat(undefined, { minimumFractionDigits: 1, maximumFractionDigits: 1 }).format(scaled)
  return metric === "spend" ? `$${formatted}${suffixes[magnitude - 1]}` : `${formatted}${suffixes[magnitude - 1]}`
}
export const inputTokens = (value: UsageTokens) => value.input + value.cache.read + value.cache.write
export const outputTokens = (value: UsageTokens) => value.output + value.reasoning
export const tokenCount = (value: UsageTokens) => inputTokens(value) + outputTokens(value)

export const cacheLowerBound = (row: Pick<UsageReportRow, "cacheReadReported" | "cacheWriteReported">) => row.cacheReadReported === false || row.cacheWriteReported === false
export const partialUsage = (row: RequestUsageCoverage) => row.usageReportedRequests !== undefined && row.usageReportedRequests < row.logical
export const tokenLowerBound = (row: CacheTotal) => partialUsage(row) || (cacheLowerBound(row) && tokenCount(row.tokens) > 0)
export const totalTokenFigure = (row: CacheTotal, total = tokenCount(row.tokens)) => tokenFigure(row, total, cacheLowerBound(row))

export function tooltipPosition(
  card: { readonly left: number; readonly top: number; readonly width: number; readonly height: number },
  viewport: { readonly width: number; readonly height: number },
  anchor: { readonly x: number; readonly y: number },
  tooltip: { readonly width: number; readonly height: number },
) {
  const left = Math.max(card.left + 8, 8)
  const top = Math.max(card.top + 8, 8)
  return {
    left: Math.min(Math.max(anchor.x + 12, left), Math.max(left, Math.min(card.left + card.width, viewport.width) - tooltip.width - 8)) - card.left,
    top: Math.min(Math.max(anchor.y + 12, top), Math.max(top, Math.min(card.top + card.height, viewport.height) - tooltip.height - 8)) - card.top,
  }
}

export function providerHeading(provider: Pick<UsageProvider, "label" | "profile"> & Partial<Pick<UsageProvider, "providerID">>) {
  const label = provider.providerID === "antigravity" ? provider.label.replace(/^[^·]+/, "Antigravity ").trimEnd() : provider.label
  if (provider.profile) return { name: label, plan: provider.profile }
  const separator = label.indexOf(" · ")
  return separator < 0 ? { name: label, plan: undefined } : {
    name: label.slice(0, separator), plan: label.slice(separator + 3),
  }
}

export function relativeFreshness(updatedAt: number, now: number) {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0 || updatedAt > now) return "unknown"
  const elapsed = now - updatedAt
  if (elapsed < 60_000) return "just now"
  if (elapsed < 3_600_000) return `${Math.floor(elapsed / 60_000)}m ago`
  if (elapsed < 86_400_000) return `${Math.floor(elapsed / 3_600_000)}h ago`
  return `${Math.floor(elapsed / 86_400_000)}d ago`
}

export function modelIdentity(key: string, providers: readonly Pick<UsageProvider, "providerID" | "label">[], model?: ModelRefView) {
  if (model) return { providerID: model.providerID,
    provider: providerHeading(providers.find((item) => item.providerID === model.providerID) ?? { label: model.providerID }).name,
    model: `${model.id}${model.variant ? ` · selected effort ${model.variant}` : ""}${model.profile ? ` · profile ${model.profile}` : ""}` }
  const parts = key.split("/")
  if (parts.length < 2 || parts.length > 4) return undefined
  const providerID = new URLSearchParams(`id=${parts[0]}`).get("id")
  const modelID = new URLSearchParams(`id=${parts[1]}`).get("id")
  if (!providerID || !modelID) return undefined
  const variant = parts[2] ? new URLSearchParams(`id=${parts[2]}`).get("id") : undefined
  const profile = parts[3] ? new URLSearchParams(`id=${parts[3]}`).get("id") : undefined
  return { providerID, provider: providerHeading(providers.find((item) => item.providerID === providerID) ?? { label: providerID }).name,
    model: `${modelID}${variant ? ` · selected effort ${variant}` : ""}${profile ? ` · profile ${profile}` : ""}` }
}

export function usageScopeLabel(scope: UsageReport["scope"]) {
  if (scope === "backend") return "Backend · every retained request"
  if (scope === "session") return "Session · its own requests"
  if (scope === "family") return "Family · root and descendants"
  if (scope === "subtree") return "Subtree · Session and descendants"
  return undefined
}

export function breakdownRowNote(group: UsageReportInput["group"]) {
  if (group === "session") return "Each Session row counts only that Session's own requests; child Sessions appear as separate rows."
  if (group === "prompt") return "Prompt rows include descendant work the prompt dispatched."
  if (group === "task") return "Inclusive task rows overlap; do not add them for a family total. Duration runs from first start to last end and includes idle time."
  return undefined
}

export function taskDurationText(row: Pick<UsageReportRow, "duration">) {
  if (row.duration === undefined) return "not reported"
  return `${formatElapsed(row.duration.milliseconds)}${row.duration.running ? " so far, running" : ""}${row.duration.resumed ? ", resumed, includes idle time" : ""}`
}

const hourDay = new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric", timeZone: "UTC" })

function hourName(label: string, now: number) {
  const parts = /^(\d{4}-\d\d-\d\d)T(\d\d:\d\d) (?:UTC|([+-])(\d\d):(\d\d))$/.exec(label)
  if (parts === null) return label
  const day = parts[1]!
  const time = parts[2]!
  const date = new Date(day)
  if (!Number.isFinite(date.getTime()) || date.toISOString().slice(0, 10) !== day) return label
  const offset = (parts[3] === "-" ? -1 : 1) * (Number(parts[4] ?? 0) * 60 + Number(parts[5] ?? 0))
  if (new Date(now + offset * 60_000).toISOString().slice(0, 10) === day) return time
  return `${hourDay.format(date)} ${time}`
}

export function reportLabel(row: Pick<UsageReportRow, "key" | "label">, group: UsageReportInput["group"], now = Date.now()) {
  if (group === "hour") return hourName(row.label, now)
  return group === "session" && (!row.label.trim() || row.label === row.key) ? `Session ${row.key}` : row.label
}

export const visibleProviders = (providers: readonly UsageProvider[]) => providers.filter((provider) => provider.source !== "local_session")

const isUnsupportedOnly = (provider: UsageProvider) => provider.status === "unsupported" && provider.windows.length === 0

export const reportingProviders = (providers: readonly UsageProvider[]) => providers.filter((provider) => !isUnsupportedOnly(provider))

export function sortProvidersActiveFirst(providers: readonly UsageProvider[]): readonly UsageProvider[] {
  return [
    ...providers.filter((provider) => !isUnsupportedOnly(provider)),
    ...providers.filter(isUnsupportedOnly),
  ]
}

export const zonedTime = (time: number, timeZone?: string) => new Intl.DateTimeFormat("en-US", { hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZone, timeZoneName: "short" }).format(time)

export function providerLimitStatus(provider: UsageProvider, timeZone?: string): { readonly text: string; readonly action?: "sign-in" | "retry" } | undefined {
  const name = providerHeading(provider).name
  if (provider.status === "unauthorized") return { text: `Sign in to ${name} to see limits`, action: "sign-in" }
  const responseOnly = provider.windows.length === 0 && (provider.source === "response_headers" || provider.source === "response_stream")
  if (provider.status === "unsupported" && !responseOnly) return { text: `${name} does not provide limits for this account type.` }
  if (provider.status === "error") return { text: provider.message ?? `${name} limits could not be checked.`, action: "retry" }
  if (provider.status === "stale") return { text: joinSentences(`Last checked successfully at ${zonedTime(provider.updatedAt, timeZone)}.`, provider.message), ...(provider.message === undefined ? {} : { action: "retry" as const }) }
  if (provider.windows.length > 0) return undefined
  if (responseOnly) return { text: "Limits appear after the first response that includes quota data." }
  return { text: provider.message ?? `${name} returned no limit windows for this account.` }
}

const joinSentences = (...parts: readonly (string | undefined)[]) => parts.filter(Boolean).join(" ")

export function providerFilterOptions(providers: readonly UsageProvider[]) {
  const named = [...visibleProviders(providers), ...providers]
  return [...new Set(providers.map((provider) => provider.providerID))].flatMap((id) => {
    const provider = named.find((item) => item.providerID === id)
    return provider === undefined ? [] : [{ id, label: providerHeading(provider).name }]
  })
}

export type DistributionSegment = { readonly providerID: string; readonly label: string; readonly value: number; readonly share: number; readonly costLabel: string; readonly lowerBound?: boolean }

export function providerDistribution(report: UsageReport | undefined, providers: readonly Pick<UsageProvider, "providerID" | "label">[], metric: "spend" | "tokens") {
  if (report === undefined) return { total: 0, segments: [] as DistributionSegment[] }
  const amount = (row: CacheTotal & { readonly cost?: number }) => {
    if (metric === "spend") return row.cost ?? 0
    return row.logical > 0 && row.usageReportedRequests === 0 ? 0 : tokenCount(row.tokens)
  }
  const grouped = new Map<string, { value: number; lowerBound: boolean; cost?: number; costCoverage?: UsageReportRow["costCoverage"] }>()
  const add = (providerID: string, value: number, price: Pick<UsageReportRow, "cost" | "costCoverage">, lowerBound: boolean) => {
    const current = grouped.get(providerID)
    grouped.set(providerID, {
      value: (current?.value ?? 0) + value,
      lowerBound: current?.lowerBound === true || lowerBound,
      cost: current?.cost === undefined && price.cost === undefined ? undefined : (current?.cost ?? 0) + (price.cost ?? 0),
      costCoverage: current === undefined ? price.costCoverage : current.costCoverage && price.costCoverage ? {
        pricedRequests: current.costCoverage.pricedRequests + price.costCoverage.pricedRequests,
        unpricedRequests: current.costCoverage.unpricedRequests + price.costCoverage.unpricedRequests,
      } : undefined,
    })
  }
  report.rows.forEach((row) => {
    const providerID = modelIdentity(row.key, providers, row.model)?.providerID ?? "other"
    add(providerID, amount(row), row, metric === "tokens" && tokenLowerBound(row))
  })
  const listed = report.rows.reduce((sum, row) => sum + amount(row), 0)
  const remainder = report.nextOffset === undefined ? 0 : Math.max(0, amount(report.total) - listed)
  if (report.nextOffset !== undefined) {
    const costCoverage = report.total.costCoverage && report.rows.every((row) => row.costCoverage !== undefined) ? {
      pricedRequests: Math.max(0, report.total.costCoverage.pricedRequests - report.rows.reduce((sum, row) => sum + row.costCoverage!.pricedRequests, 0)),
      unpricedRequests: Math.max(0, report.total.costCoverage.unpricedRequests - report.rows.reduce((sum, row) => sum + row.costCoverage!.unpricedRequests, 0)),
    } : undefined
    const cost = report.total.cost === undefined ? undefined : Math.max(0, report.total.cost - report.rows.reduce((sum, row) => sum + (row.cost ?? 0), 0))
    add("other", remainder, { costCoverage, cost: (costCoverage?.pricedRequests ?? 0) > 0 || cost !== undefined && cost > 0.000001 ? cost : undefined }, metric === "tokens" && tokenLowerBound(report.total))
  }
  const total = [...grouped.values()].reduce((sum, value) => sum + value.value, 0)
  return { total, segments: [...grouped].filter(([, value]) => value.value > 0).map(([providerID, value]) => ({
    providerID, label: providerID === "other" ? "Other" : providerHeading(providers.find((provider) => provider.providerID === providerID) ?? { label: providerID }).name,
    value: value.value, share: value.value / total, costLabel: reportCostText(value), ...(value.lowerBound ? { lowerBound: true } : {}),
  })) }
}

export function donutGeometry(segments: readonly DistributionSegment[], radius: number) {
  const circumference = 2 * Math.PI * radius
  return segments.map((segment, index) => ({ ...segment, length: circumference * segment.share,
    offset: -circumference * segments.slice(0, index).reduce((sum, previous) => sum + previous.share, 0), circumference }))
}

export function quotaGroupHeading(windows: readonly Pick<UsageWindow, "group">[], index: number) {
  const group = windows[index]?.group
  return group !== undefined && group !== windows[index - 1]?.group ? group : undefined
}

export function quotaWindow(window: UsageWindow, now: number) {
  const format = (value: number) => window.unit === "usd" ? money(value) : `${number(value)}${window.unit === "percent" ? "%" : ""}`
  const used = window.used === undefined ? undefined : format(window.used)
  const limit = window.limit === undefined ? undefined : format(window.limit)
  const remaining = window.remaining === undefined ? undefined : format(window.remaining)
  const fill = window.unit === "percent" && window.used !== undefined
    ? Math.max(0, Math.min(100, window.used))
    : window.limit !== undefined && window.limit > 0 && window.used !== undefined
      ? Math.max(0, Math.min(100, window.used / window.limit * 100)) : undefined
  const elapsed = window.resetAt !== undefined && window.periodSeconds !== undefined && window.periodSeconds > 0
    ? 1 - (window.resetAt - now) / (window.periodSeconds * 1000) : undefined
  const pace = fill !== undefined && elapsed !== undefined && elapsed > 0 && elapsed < 1
    ? fill > elapsed * 100 + 3 ? "Ahead of pace" : fill < elapsed * 100 - 3 ? "Below pace" : "On pace" : undefined
  const seconds = window.resetAt === undefined ? undefined : Math.max(0, Math.ceil((window.resetAt - now) / 1000))
  const reset = seconds === undefined ? undefined : seconds === 0 ? "Reset due" : seconds >= 86_400
    ? `Resets in ${Math.ceil(seconds / 86_400)} ${Math.ceil(seconds / 86_400) === 1 ? "day" : "days"}`
    : seconds >= 3600 ? `Resets in ${Math.ceil(seconds / 3600)} ${Math.ceil(seconds / 3600) === 1 ? "hour" : "hours"}`
    : `Resets in ${Math.ceil(seconds / 60)} ${Math.ceil(seconds / 60) === 1 ? "minute" : "minutes"}`
  const exhausted = window.unlimited !== true && ((fill !== undefined && fill >= 100) || window.remaining === 0)
  return { used, limit, remaining, fill, pace, reset, exhausted }
}

type RequestUsageCoverage = Pick<UsageReportRow, "logical" | "usageReportedRequests">

export type Spend = RequestUsageCoverage & { readonly partialCache?: boolean; readonly hasCache?: boolean; readonly cost: number; readonly tokens: number; readonly requests: number; readonly provenance?: "estimate"; readonly costReported?: boolean; readonly costCoverage?: { readonly pricedRequests: number; readonly unpricedRequests: number } }
export type SpendDay = Spend & { readonly key: string; readonly label: string }

function localDate(time: number, formatter: Intl.DateTimeFormat) {
  const parts = formatter.formatToParts(time)
  const part = (type: Intl.DateTimeFormatPartTypes) => Number(parts.find((entry) => entry.type === type)?.value)
  return { year: part("year"), month: part("month"), day: part("day") }
}

function localMidnight(year: number, month: number, day: number, formatter: Intl.DateTimeFormat) {
  const target = Date.UTC(year, month - 1, day)
  const start = target - 48 * 3_600_000
  const ordinal = (time: number) => {
    const date = localDate(time, formatter)
    return Date.UTC(date.year, date.month - 1, date.day)
  }
  for (let end = start + 3_600_000; end <= target + 48 * 3_600_000; end += 3_600_000) {
    if (ordinal(end - 3_600_000) >= target || ordinal(end) < target) continue
    let low = end - 3_600_000
    let high = end
    while (high - low > 1) {
      const middle = Math.floor((low + high) / 2)
      if (ordinal(middle) >= target) high = middle
      else low = middle
    }
    return high
  }
  throw new RangeError("Local calendar boundary is unavailable")
}

export function usageBounds(now: number, timeZone?: string, days = 30) {
  const formatter = timeZone === undefined ? undefined : new Intl.DateTimeFormat("en-US", { timeZone, year: "numeric", month: "2-digit", day: "2-digit" })
  const date = formatter ? localDate(now, formatter) : { year: new Date(now).getUTCFullYear(), month: new Date(now).getUTCMonth() + 1, day: new Date(now).getUTCDate() }
  const today = Date.UTC(date.year, date.month - 1, date.day)
  const start = new Date(today - (days - 1) * 86_400_000)
  const tomorrow = new Date(today + 86_400_000)
  return {
    from: formatter ? localMidnight(start.getUTCFullYear(), start.getUTCMonth() + 1, start.getUTCDate(), formatter) : start.getTime(),
    to: formatter ? localMidnight(tomorrow.getUTCFullYear(), tomorrow.getUTCMonth() + 1, tomorrow.getUTCDate(), formatter) : tomorrow.getTime(),
    monthFrom: formatter ? localMidnight(date.year, date.month, 1, formatter) : Date.UTC(date.year, date.month - 1, 1),
  }
}

export const usageZoneKey = "ycoding.remote.usage.timeZone"

export type UsageBreakdown = Pick<UsageReportInput, "offset" | "sort" | "order" | "providerID" | "profile" | "modelID" | "selectedEffort" | "from" | "to"> & { readonly group: UsageGroupPresentation; readonly range?: UsageFiltersPresentation["range"] }

/** The day boundary, not the display clock, defines the report recipes. */
export function usageStatsInputs(now: number, filters: Pick<UsageFiltersPresentation, "provider" | "profile" | "model" | "effort">) {
  const day = 86_400_000
  const today = Math.floor(now / day) * day
  const range = {
    from: today - (51 * 7 + new Date(today).getUTCDay()) * day, to: today + day,
    ...(filters.provider ? { providerID: filters.provider } : {}), ...(filters.profile ? { profile: filters.profile } : {}),
    ...(filters.model ? { modelID: filters.model } : {}), ...(filters.effort ? { selectedEffort: filters.effort } : {}),
    offset: 0, limit: 1,
  }
  return {
    daily: { ...range, group: "day", sort: "key", order: "asc" },
    monthly: { ...range, group: "model", sort: "tokens", order: "desc" },
    breakdown: { ...range, group: "session", sort: "key", order: "asc" },
  } as const satisfies Record<UsageReportSlot, UsageReportInput>
}

export function usageReportInputs(now: number, timeZone: string | undefined, breakdown: UsageBreakdown = { group: "model", offset: 0, sort: "cost", order: "desc" }) {
  const bounds = usageBounds(now, timeZone)
  const zone = timeZone === undefined ? {} : { timeZone }
  const range = { from: bounds.from, to: bounds.to, ...zone }
  return {
    daily: { group: "day", ...range, ...(breakdown.providerID ? { providerID: breakdown.providerID } : {}), ...(breakdown.modelID ? { modelID: breakdown.modelID } : {}), limit: 30, sort: "key", order: "asc" } satisfies UsageReportInput,
    monthly: { group: "model", from: bounds.monthFrom, to: bounds.to, ...zone, limit: 200, sort: "cost", order: "desc" } satisfies UsageReportInput,
    breakdown: { group: breakdown.group, ...(breakdown.range === "all" ? zone : breakdown.range === "custom" ? { ...zone, from: breakdown.from, to: breakdown.to } : { ...range, ...(breakdown.range === "last7" ? { from: usageBounds(now, timeZone, 7).from } : {}) }),
      ...(breakdown.providerID ? { providerID: breakdown.providerID } : {}), ...(breakdown.profile ? { profile: breakdown.profile } : {}), ...(breakdown.modelID ? { modelID: breakdown.modelID } : {}), ...(breakdown.selectedEffort ? { selectedEffort: breakdown.selectedEffort } : {}),
      offset: breakdown.offset, limit: 25, sort: breakdown.sort, order: breakdown.order } satisfies UsageReportInput & UsageBreakdown,
  }
}

export function usageCoverage(value: RequestUsageCoverage & { readonly hasCache?: boolean; readonly tokens?: number | UsageTokens; readonly cacheReadReported?: boolean; readonly cacheWriteReported?: boolean }) {
  const reported = value.usageReportedRequests
  if (reported === undefined || value.logical === 0 || reported >= value.logical) return undefined
  if (reported === 0 && (value.hasCache || (typeof value.tokens === "object" && hasCache(value.tokens, value)))) return "Only cache counts were reported"
  return reported === 0 ? "No requests reported token usage" : `Token usage partial: ${reported.toLocaleString("en-US")}/${value.logical.toLocaleString("en-US")} requests reported`
}

export function tokenFigure(coverage: RequestUsageCoverage & { readonly partialCache?: boolean }, tokens: number, partialCache = coverage.partialCache) {
  if (coverage.logical > 0 && coverage.usageReportedRequests === 0) return undefined
  const partial = partialUsage(coverage) || (partialCache && tokens > 0)
  return `${partial ? "≥" : ""}${tokens.toLocaleString("en-US")}`
}

type CacheTotal = RequestUsageCoverage & {
  readonly tokens: UsageTokens
  readonly cacheReadReported?: boolean
  readonly cacheWriteReported?: boolean
  readonly cacheReportedInput?: number
}

export function cacheCount(tokens: number | undefined, reported?: boolean) {
  if (tokens === undefined || !Number.isFinite(tokens) || tokens < 0 || (tokens === 0 && !reported)) return undefined
  return { value: tokens, lowerBound: reported !== true }
}

function hasCache(tokens: UsageTokens, coverage: Pick<CacheTotal, "cacheReadReported" | "cacheWriteReported">) {
  return cacheCount(tokens.cache.read, coverage.cacheReadReported) !== undefined || cacheCount(tokens.cache.write, coverage.cacheWriteReported) !== undefined
}

function cacheFigure(tokens: number, reported?: boolean) {
  const count = cacheCount(tokens, reported)
  return count === undefined ? undefined : `${count.lowerBound ? "≥" : ""}${count.value.toLocaleString("en-US")}`
}

export const cacheReadFigure = (total: CacheTotal) => cacheFigure(total.tokens.cache.read, total.cacheReadReported)
export const cacheWriteFigure = (total: CacheTotal) => cacheFigure(total.tokens.cache.write, total.cacheWriteReported)

export function cacheOnlyNote(rows: readonly UsageReportRow[]) {
  if (!rows.length || !rows.every((row) => row.usageReportedRequests === 0)) return undefined
  const figure = (key: "read" | "write", flag: "cacheReadReported" | "cacheWriteReported") => {
    const counts = rows.map((row) => cacheCount(row.tokens.cache[key], row[flag]))
    if (counts.every((count) => count === undefined)) return undefined
    const value = counts.reduce((sum, count) => sum + (count?.value ?? 0), 0)
    const lowerBound = counts.some((count) => count?.lowerBound !== false)
    if (value === 0 && lowerBound) return undefined
    return `${key} ${lowerBound ? "≥" : ""}${value.toLocaleString("en-US")}`
  }
  const parts = [figure("read", "cacheReadReported"), figure("write", "cacheWriteReported")].filter(Boolean)
  return parts.length ? `Cache ${parts.join(" · ")}` : undefined
}

export function cacheHitFigure(total: CacheTotal) {
  const reported = total.cacheReportedInput
  const read = total.tokens.cache.read
  const write = total.tokens.cache.write
  const input = inputTokens(total.tokens)
  if (total.logical > 0 && total.usageReportedRequests === 0) return undefined
  if (reported === undefined || !Number.isFinite(reported) || reported <= 0 || !Number.isFinite(input)) return undefined
  if (read < 0 || write < 0 || total.tokens.input < 0 || read > reported || reported > input) return undefined
  const partial = total.cacheReadReported === false || reported < input || partialUsage(total)
  return `${Math.round(read / reported * 100)}%${partial ? " · incomplete" : ""}`
}

export function reportCost(value: Pick<UsageReportRow, "cost" | "costCoverage" | "costProvenance">): CostPresentation | undefined {
  if (!value.costCoverage) return undefined
  return { ...value.costCoverage, known: value.cost, provenance: value.costProvenance,
    ...(value.costCoverage.unpricedRequests === 0 && value.cost !== undefined ? { total: value.cost } : {}) }
}

export function reportCostText(value: Pick<UsageReportRow, "cost" | "costCoverage" | "costProvenance" | "usageReportedRequests">) {
  const cost = reportCost(value)
  if (cost !== undefined) return pricedCostText(cost)
  return value.cost === undefined ? "" : money(value.cost)
}


export function reportIdentity(row: UsageReportRow, providers: readonly Pick<UsageProvider, "providerID" | "label">[], promptName?: string) {
  if (row.dimensions === undefined) return modelIdentity(row.key, providers, row.model)
  const dimension = row.dimensions
  if (dimension.group === "prompt") return { providerID: "", provider: dimension.attribution, model: dimension.anchor ? promptName ?? "Prompt" : "Unattributed" }
  if (dimension.group === "task") return { providerID: "", provider: `${dimension.attribution} · inclusive`, model: dimension.sessionID ?? "Unattributed" }
  const providerID = "providerID" in dimension ? dimension.providerID : ""
  const provider = providers.find((item) => item.providerID === providerID)?.label ?? providerID
  return { providerID, provider, model: ["modelID" in dimension ? dimension.modelID : undefined,
    "profileState" in dimension ? dimension.profileState === "provider-default" ? "provider default at request time" : `profile ${dimension.profile}` : undefined].filter(Boolean).join(" · ") || provider }
}

export function promptRowName(row: Pick<UsageReportRow, "dimensions">, position: number,
  sessions: readonly { readonly id: string; readonly title: string }[],
  view?: { readonly id: string; readonly messages: readonly { readonly id: string; readonly kind: string; readonly text?: string }[] }) {
  if (row.dimensions?.group !== "prompt" || !row.dimensions.anchor) return undefined
  const anchor = row.dimensions.anchor
  const held = view?.id === anchor.sessionID ? view.messages.find((message) => message.id === anchor.inputID && message.kind === "user") : undefined
  const line = held?.text?.split("\n").map((text) => text.trim()).find(Boolean)
  return [line?.slice(0, 60) ?? `Prompt ${position}`, sessions.find((session) => session.id === anchor.sessionID)?.title].filter(Boolean).join(" · ")
}

export function dailySpend(report: UsageReport | undefined, now: number, timeZone?: string): SpendDay[] {
  const date = timeZone === undefined ? undefined : localDate(now, new Intl.DateTimeFormat("en-US", { timeZone, year: "numeric", month: "2-digit", day: "2-digit" }))
  const today = date === undefined ? Math.floor(now / 86_400_000) * 86_400_000 : Date.UTC(date.year, date.month - 1, date.day)
  const rows = new Map(report?.rows.map((row) => [row.key, row]) ?? [])
  return Array.from({ length: 30 }, (_, index) => {
    const key = new Date(today - (29 - index) * 86_400_000).toISOString().slice(0, 10)
    const row = rows.get(key)
    return {
      key, label: index === 29 ? "Today" : index === 28 ? "Yesterday" : new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", timeZone: "UTC" }).format(new Date(`${key}T00:00:00Z`)),
      cost: row?.cost ?? 0, tokens: row ? tokenCount(row.tokens) : 0, requests: row?.physical ?? 0,
      logical: row?.logical ?? 0, usageReportedRequests: row?.usageReportedRequests, partialCache: row !== undefined && cacheLowerBound(row),
      hasCache: row !== undefined && hasCache(row.tokens, row),
      costReported: row?.cost !== undefined,
      costCoverage: row === undefined ? { pricedRequests: 0, unpricedRequests: 0 } : row.costCoverage,
      provenance: row?.costProvenance === "current_catalog" ? "estimate" as const : undefined,
    }
  })
}

export function spendMetrics(days: readonly Spend[]): Spend {
  return {
    cost: days.reduce((sum, day) => sum + day.cost, 0),
    tokens: days.reduce((sum, day) => sum + day.tokens, 0),
    requests: days.reduce((sum, day) => sum + day.requests, 0),
    partialCache: days.some((day) => day.partialCache),
    hasCache: days.some((day) => day.hasCache),
    logical: days.reduce((sum, day) => sum + day.logical, 0),
    usageReportedRequests: days.every((day) => day.logical === 0 || day.usageReportedRequests !== undefined)
      ? days.reduce((sum, day) => sum + (day.usageReportedRequests ?? 0), 0) : undefined,
    provenance: days.some((day) => day.provenance === "estimate") ? "estimate" : undefined,
    costReported: days.some((day) => day.requests > 0 && day.costReported !== false),
    costCoverage: days.every((day) => day.costCoverage !== undefined) ? { pricedRequests: days.reduce((sum, day) => sum + day.costCoverage!.pricedRequests, 0), unpricedRequests: days.reduce((sum, day) => sum + day.costCoverage!.unpricedRequests, 0) } : undefined,
  }
}

export function spendCostText(value: Spend) {
  if (value.requests === 0) return "No retained requests"
  return reportCostText({ cost: value.costReported === false ? undefined : value.cost, costCoverage: value.costCoverage })
}

export function dayCostText(entry: SpendDay) {
  return entry.requests > 0 ? spendCostText(entry) : ""
}

export function usageReadFailure(input: { readonly retained: boolean; readonly time?: string; readonly message?: string; readonly unsupported: boolean }): string {
  const saved = input.retained && input.time !== undefined ? ` · showing usage from ${input.time}` : ""
  if (input.unsupported) return `Usage needs a newer machine${saved} · Update YCoding on this machine`
  const cause = input.message === undefined || input.message === "" ? "" : `: ${input.message}`
  return input.retained
    ? `Latest read failed${cause}${saved} · Retry to refresh`
    : `Could not read usage${cause} · Check the machine connection, then Retry`
}

export function usageOfflineStatus(input: { readonly retained: boolean; readonly time?: string }): string {
  if (!input.retained) return "Offline · connect this machine to read usage"
  return input.time === undefined ? "Offline · showing the last saved usage" : `Offline · showing usage from ${input.time}`
}

export function usageStatus(input: {
  readonly connected: boolean
  readonly machine?: string
  readonly phases: readonly (UsageSection<unknown>["phase"] | undefined)[]
  readonly retained: boolean
  readonly time?: string
  readonly failure?: { readonly message?: string; readonly unsupported: boolean }
  readonly staleLimits: boolean
  readonly backfilling: boolean
}): string {
  if (!input.connected) return usageOfflineStatus({ retained: input.retained, time: input.time })
  if (input.phases.includes("loading")) return input.retained ? "Updating" : `Reading usage from ${input.machine ?? "this machine"}`
  if (input.failure !== undefined && (input.phases.includes("error") || input.phases.includes("unsupported")))
    return usageReadFailure({ retained: input.retained, time: input.time, message: input.failure.message, unsupported: input.failure.unsupported })
  if (input.phases.includes("preparing")) {
    const preparing = "Reports are still being prepared on this machine"
    return input.retained && input.time !== undefined ? `${preparing} · showing usage from ${input.time} · Refresh to read them again` : `${preparing}. Refresh to read them again.`
  }
  if (input.staleLimits) return "Some limits are stale"
  if (input.backfilling) return "Importing earlier usage"
  return input.time === undefined ? "No usage report is available yet. Refresh to read it again." : `Updated ${input.time}`
}
