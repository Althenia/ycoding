import { createSignal, Show } from "solid-js"
import { render } from "solid-js/web"
import { RemoteProvider } from "../src/remote/context"
import type { RemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import type { RemoteRequestOutcome, RemoteTransportHandlers, RemoteTransportRequest } from "../src/remote/transport"
import { UsagePage } from "../src/remote/ui/usage"
import { type UsageProvider, type UsageReportInput, type UsageReportRow } from "../src/remote/ui/usage-model"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/ui/button.css"

const params = new URLSearchParams(location.search)
const staged = location.pathname.endsWith("/usage-staged-fixture.html")
const today = Math.floor(Date.now() / 86_400_000) * 86_400_000
let old = new URLSearchParams(location.search).has("old")
const invalid = new URLSearchParams(location.search).has("invalid")
const quotaError = new URLSearchParams(location.search).has("quota-error")
let quotaReleased = !new URLSearchParams(location.search).has("quota-preparing")
const offline = new URLSearchParams(location.search).has("offline")
const none = new URLSearchParams(location.search).has("none")
const paged = new URLSearchParams(location.search).has("paged")
const pageError = new URLSearchParams(location.search).has("page-error")
const refreshCycle = new URLSearchParams(location.search).has("refresh-cycle")
const initialLoading = new URLSearchParams(location.search).has("initial-loading")
const largeValues = new URLSearchParams(location.search).has("large-values")
const unknownUsage = new URLSearchParams(location.search).has("unknown-usage")
const forecastMode = new URLSearchParams(location.search).get("forecast")
const longDistribution = new URLSearchParams(location.search).has("distribution-long-values")
const quotaScenario = new URLSearchParams(location.search).get("quota")
const observedQuota = quotaScenario === "observed" || quotaScenario === "pending"
const states = forecastMode === "states"
const providers: UsageProvider[] = [
  { providerID: "openai", label: longDistribution ? "Provider with a long descriptive name and a shared workspace plan" : "Codex", profile: "Personal", status: "available", source: "provider_api", stability: "stable", updatedAt: Date.now(), windows: [
    { id: "session", label: "Session allowance", unit: "percent", used: 38, resetAt: Date.now() + 2 * 3600_000, periodSeconds: 5 * 3600 },
    { id: "week", label: "Weekly allowance", unit: "percent", used: states ? 100 : 72, resetAt: Date.now() + 3 * 86_400_000, periodSeconds: 7 * 86_400 },
  ] },
  { providerID: "anthropic", label: "Claude", profile: "Max · Personal", status: "available", source: "provider_api", stability: "best_effort", updatedAt: Date.now(), windows: [
    { id: "session", label: "Current session", unit: "percent", used: 23, resetAt: Date.now() + 3 * 3600_000, periodSeconds: 5 * 3600 },
    { id: "weekly", label: "Weekly allowance", unit: "percent", used: 64, resetAt: Date.now() + 4 * 86_400_000, periodSeconds: 7 * 86_400 },
    { id: "extra", label: "Extra usage", unit: "usd", used: 14.8, limit: 50, remaining: 35.2 },
  ] },
  { providerID: "openai", label: "Codex app-server", status: "stale", source: "local_client_rpc", stability: "client_contract", updatedAt: Date.now() - 3600_000, windows: [
    { id: "credits", label: "App credits", unit: "percent", used: 38, resetAt: Date.now() + 13 * 86_400_000, periodSeconds: 30 * 86_400 },
    { id: "extra-usage", label: "Extra usage", unit: "count", used: 12 },
    { id: "org-credits", label: "Org credits", unit: "count", used: 384, limit: 1000, remaining: 616 },
    { id: "org-spend", label: "Org spend", unit: "usd", used: 4.4 },
    { id: "chat", label: "Chat", unit: "percent", used: 19 },
    { id: "completions", label: "Completions", unit: "percent", used: 42 },
  ] },
  { providerID: "openrouter", label: "OpenRouter · Pay as you go", status: "available", source: "provider_api", stability: "stable", updatedAt: Date.now(), windows: [
    { id: "balance", label: "Balance", unit: "usd", remaining: 38.42 },
    { id: "credits", label: "Credits", unit: "usd", used: 30, limit: 100, remaining: 70 },
    { id: "daily", label: "Today", unit: "usd", used: 0 },
    { id: "weekly", label: "This Week", unit: "usd", used: 8.21 },
    { id: "monthly", label: "This Month", unit: "usd", used: 27.65 },
    { id: "key", label: "Key Limit", unit: "usd", used: 12, limit: 50, remaining: 38 },
  ] },
  { providerID: "openai", label: "Local spend", profile: "YCoding local", status: "available", source: "local_session", stability: "stable", updatedAt: Date.now(), windows: [{ id: "today", label: "Today", unit: "usd", used: 1 }] },
  { providerID: "other", label: "Other provider", status: "unsupported", source: "local_session", stability: "best_effort", updatedAt: Date.now(), windows: [] },
  { providerID: "openai", label: "Unauthorized OpenAI", profile: "Unavailable", status: "unauthorized", source: "provider_api", stability: "stable", updatedAt: Date.now(), windows: [], message: "Provider usage credentials are unauthorized" },
  { providerID: "disconnected", label: "Disconnected provider", status: "unauthorized", source: "provider_api", stability: "stable", updatedAt: Date.now(), windows: [{ id: "old", label: "Old allowance", unit: "percent", used: 10 }] },
  { providerID: "empty", label: "Empty provider", status: "available", source: "provider_api", stability: "stable", updatedAt: Date.now(), windows: [] },
  { providerID: "failed", label: "Provider with an error", status: "error", source: "provider_api", stability: "best_effort", updatedAt: Date.now(), windows: [], message: "Quota refresh failed." },
]
const observedProvider: UsageProvider = { providerID: "anthropic", label: "Claude Stream", profile: "Work", status: "available", source: "response_stream", stability: "observed", updatedAt: Date.now(), windows: [
  { id: "window", label: "5-hour window", unit: "percent", used: 35, resetAt: Date.now() + 2 * 3600_000, periodSeconds: 18_000 },
  { id: "weekly", label: "Weekly", unit: "percent", used: 64, resetAt: Date.now() + 4 * 86_400_000, periodSeconds: 604_800 },
] }
const pendingProvider: UsageProvider = { ...observedProvider, status: "unsupported", windows: [], message: "Quota is reported after the next response" }
let quotaRefreshed = false
const tokens = longDistribution
  ? { input: 1_000_000_000, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }
  : { input: 12_400, output: 3_200, reasoning: 1_440, cache: { read: 5_600, write: 320 } }
const speedFor = (index: number) => index % 5 === 4 ? {} : { speed: {
  samples: 4, generationSamples: 4 + index, generationP50TokensPerSecond: 30 + index, generationP90TokensPerSecond: 50 + index, generationP95TokensPerSecond: 55 + index, meanTokensPerSecond: 35 + index,
  providerTimedSamples: 2, observedSamples: 2 + index, firstOutputP50Ms: 300 + index * 10, firstOutputP95Ms: 900 + index * 20, firstOutputP99Ms: 1500, totalP50Ms: 4000, totalP95Ms: 9000, totalP99Ms: 12000, outputTokensPerSecond: 33 + index,
} }
const outcomesFor = (index: number, requests: number) => {
  const failed = index % 3 === 0 ? 1 : 0
  const cancelled = index % 7 === 3 ? 1 : 0
  return { outcomes: { completed: requests - failed - cancelled, failed, cancelled } }
}
const liveMode = new URLSearchParams(location.search).has("live")
let liveActive = liveMode ? 2 : 0
const liveSnapshot = () => {
  const asOf = Date.now()
  const rate = liveActive > 0 ? 42.5 + revision : undefined
  return {
    asOf, active: liveActive, streaming: liveActive > 0 ? 1 : 0, ...(rate === undefined ? {} : { outputTokensPerSecond: rate }),
    models: liveActive > 0 ? [{ model: { providerID: "openai", id: "gpt-6-sol" }, active: liveActive, streaming: 1, outputTokensPerSecond: rate }] : [],
    history: liveMode ? Array.from({ length: 24 }, (_, index) => ({ at: asOf - (23 - index) * 5000, active: index % 5 === 0 ? 1 : 2, ...(index % 7 === 3 ? {} : { outputTokensPerSecond: 20 + index * 2 }) })) : [],
  }
}
const rows: UsageReportRow[] = Array.from({ length: 30 }, (_, index) => ({
  ...speedFor(index), ...outcomesFor(index, index + 1), concurrency: 0.4 + index * 0.01,
  key: new Date(today - (29 - index) * 86_400_000).toISOString().slice(0, 10),
  label: new Date(today - (29 - index) * 86_400_000).toISOString().slice(0, 10),
  logical: index + 1, physical: index + 2, helpers: 0, continued: 0, fallback: 0,
  cost: index % 6 === 0 ? undefined : (index + 1) * 0.18,
  costProvenance: index % 6 === 0 ? undefined : index % 3 === 0 ? "current_catalog" : "recorded", tokens,
  costCoverage: { pricedRequests: index % 6 === 0 ? 0 : index + 1, unpricedRequests: index % 6 === 0 ? index + 1 : 0 },
}))
const monthlyRows: UsageReportRow[] = ([
  { ...rows[1]!, key: "openai/gpt-6-sol", label: "openai/gpt-6-sol", cost: longDistribution ? 12_000_000 : 6, costProvenance: "recorded" },
  { ...rows[2]!, key: "openai/gpt-5", label: "openai/gpt-5", cost: longDistribution ? 3_000_000 : 4, costProvenance: "current_catalog" },
  { ...rows[3]!, key: "openrouter/deepseek-v4", label: "openrouter/deepseek-v4", cost: longDistribution ? 5_000_000 : 5, costProvenance: "recorded" },
  { ...rows[0]!, key: "anthropic/claude-sonnet-4", label: "anthropic/claude-sonnet-4", cost: undefined, costProvenance: undefined },
] as UsageReportRow[]).map(({ speed: _speed, ...row }, index) => ({ ...row, ...speedFor(index === 3 ? 4 : index) }))
const sample = ["GPT-6 Sol", "Claude Opus", "Gemini Pro", "DeepSeek V3", "Llama 4", "Qwen 3"]
const entries = (input: UsageReportInput): UsageReportRow[] => input.group === "day" ? input.timeZone === undefined ? rows : rows.map((row, index) => {
  const parts = new Intl.DateTimeFormat("en-US", { timeZone: input.timeZone, year: "numeric", month: "2-digit", day: "2-digit" }).formatToParts(Date.now())
  const value = (type: string) => Number(parts.find((part) => part.type === type)?.value)
  const key = new Date(Date.UTC(value("year"), value("month") - 1, value("day")) - (29 - index) * 86_400_000).toISOString().slice(0, 10)
  return { ...row, key, label: key }
}) : Array.from({ length: 41 }, (_, index) => ({
  ...rows[index % 30]!, key: input.group === "model" ? `${["openai", "anthropic", "openrouter", "google"][index % 4]}/${encodeURIComponent(sample[index % sample.length]!.toLowerCase().replaceAll(" ", "-"))}-${index + 1}` : `${input.group}-${index}`,
  label: input.group === "model" ? `${sample[index % sample.length]} ${index + 1}` : `${input.group === "session" ? "Session" : input.group === "project" ? "Project" : "Agent"} ${index + 1}`,
  ...speedFor(index), ...outcomesFor(index, 41 - index),
  logical: 41 - index, physical: 41 - index, cost: (41 - index) * 0.45, costProvenance: index % 3 === 0 ? "current_catalog" : "recorded", costCoverage: { pricedRequests: 41 - index, unpricedRequests: 0 },
}))
const insufficient = (reason: string) => ({ state: "insufficient" as const, evidence: "insufficient" as const, reason })
const stateFor = (providerID: string, windowID: string, asOf: number) => {
  if (providerID === "openai" && windowID === "session") return { state: "estimated" as const, evidence: "low" as const, method: "quota-delta-ema" as const, ratePerHour: 10.25, exhaustionAt: asOf + 7_200_000, projectedUsedAtReset: 83.5, observedFrom: asOf - 3_600_000, observedTo: asOf }
  if (providerID === "openai" && windowID === "week") return { state: "exhausted" as const, evidence: "medium" as const }
  if (providerID === "anthropic" && windowID === "session") return insufficient("Quota observations are stale")
  if (providerID === "anthropic" && windowID === "weekly") return insufficient("Quota window has expired")
  if (providerID === "anthropic") return insufficient("No increase observed")
  return insufficient("Warming up after restart")
}
const localRates = [
  { providerID: "openai", profile: "Personal", modelID: "gpt-6-sol", observedFrom: 1_700_000_000_000, observedTo: 1_700_003_600_000, tokensPerMinute: 12_345.678, tokensPerMinute5: 15_000.25, tokensPerMinute60: 9_876.5, estimatedUSDPerHour: 1.23456, coverage: { pricedRequests: 40, unpricedRequests: 0 } },
  { providerID: "provider-with-an-extremely-long-identifier-that-must-wrap-inside-its-row", modelID: "model-with-an-extremely-long-identifier-v2-20260101-preview-extra-long-suffix", observedFrom: 1_700_000_000_000, observedTo: 1_700_003_600_000, tokensPerMinute: 0.4, coverage: { pricedRequests: 0, unpricedRequests: 7 } },
  { providerID: "anthropic", profile: "Max · Personal", modelID: "claude-opus", observedFrom: 1_700_000_000_000, observedTo: 1_700_003_600_000, tokensPerMinute: 0, tokensPerMinute5: 0, estimatedUSDPerHour: 0.0042, coverage: { pricedRequests: 3, unpricedRequests: 2 } },
]
const observedRate = { providerID: "anthropic", profile: "Work", modelID: "claude-sonnet-4", observedFrom: 1_700_000_000_000, observedTo: 1_700_003_600_000, tokensPerMinute: 120, tokensPerMinute5: 180, tokensPerMinute60: 120, coverage: { pricedRequests: 0, unpricedRequests: 3 } }
const requests: { operation: string; input?: unknown }[] = []
let releasePage: (() => void) | undefined
let releaseReload: (() => void) | undefined
let pendingReload: Promise<void> | undefined
let releaseInitial: (() => void) | undefined
const pendingInitial = initialLoading ? new Promise<void>((resolve) => { releaseInitial = resolve }) : undefined
let revision = 0
let retryFailure = false
let outage = false
let handlers: RemoteTransportHandlers | undefined
const deviceHandlers = new Map<string, RemoteTransportHandlers>()
let quotaSnapshots = providers
const beginReload = () => { revision += 1; pendingReload = new Promise<void>((resolve) => { releaseReload = resolve }) }
const refreshedProviders = () => providers.map((provider) => ({ ...provider, updatedAt: Date.now(), windows: provider.windows.map((window) => ({ ...window,
  ...(window.used === undefined ? {} : { used: window.used + revision }),
})) }))
const failure = (code: "unknown_operation" | "invalid_message" | "internal_error", message: string): RemoteRequestOutcome => ({ status: "failed", error: { code, message } })
const ok = (data: unknown): RemoteRequestOutcome => ({ status: "ok", value: { data } })
const unknown: RemoteRequestOutcome = { status: "unknown", error: { code: "outcome_unknown", message: "Agent disconnected before settling this request" } }

const dimensionsFor = (group: UsageReportInput["group"], index: number) => {
  const providerID = ["openai", "anthropic", "openrouter", "google"][index % 4]!
  const modelID = `model-${index + 1}`
  const profile = index % 2 === 0 ? "Personal" : undefined
  const state = profile === undefined ? { profileState: "provider-default" as const } : { profile, profileState: "recorded" as const }
  if (group === "provider") return { dimensions: { group, providerID } }
  if (group === "provider-model") return { dimensions: { group, providerID, modelID } }
  if (group === "provider-profile-model") return { dimensions: { group, providerID, modelID, ...state } }
  if (group === "model-id") return { dimensions: { group, modelID } }
  if (group === "profile") return { dimensions: { group, providerID, ...state } }
  if (group === "prompt" || group === "task") return { dimensions: { group, attribution: "unattributed" as const } }
  return {}
}

const report = (input: UsageReportInput) => {
  if (input.group === "model" && input.limit === 200) return { group: "model", rows: refreshCycle ? monthlyRows.map((row) => ({ ...row, cost: row.cost === undefined ? undefined : row.cost + revision })) : monthlyRows,
    total: { logical: 10, physical: 14, helpers: 0, continued: 0, fallback: 0, costCoverage: { pricedRequests: 9, unpricedRequests: 1 },
      outcomes: { completed: 13, failed: 1, cancelled: 0 },
      cost: (longDistribution ? 20_000_000 : 15) + (refreshCycle ? 3 * revision : 0), costProvenance: "current_catalog", tokens: { input: tokens.input * 4, output: tokens.output * 4, reasoning: tokens.reasoning * 4, cache: { read: tokens.cache.read * 4, write: tokens.cache.write * 4 } } },
    rowCount: monthlyRows.length,
    speed: { samples: 15, generationSamples: 15, providerTimedSamples: 6, observedSamples: 9, meanTokensPerSecond: 36.1, outputTokensPerSecond: 34, firstOutputP50Ms: 330, firstOutputP95Ms: 940 } }
  const all = entries(input).map((row, index) => ({ ...row, ...dimensionsFor(input.group, index),
    ...(refreshCycle && revision > 0 && input.group === "day" ? { cost: (row.cost ?? 0) + revision, costProvenance: "current_catalog" as const, costCoverage: { pricedRequests: row.logical, unpricedRequests: 0 } } : {}),
    ...(params.has("cache-coverage") && input.group === "day" ? {
      cacheReadReported: index === 1 || index > 2, cacheWriteReported: index >= 2,
      tokens: { ...tokens, cache: { read: index < 2 ? 0 : 5_600, write: index === 0 || index === 2 ? 0 : 320 } },
    } : {}),
    ...(largeValues && input.group === "day" && index === 29 ? { physical: 7_720, tokens: { input: 2_267_963_225, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } } : {}),
  }))
  const sorted = input.group === "day" ? all : [...all].sort((a, b) => {
    const value = (row: UsageReportRow) => input.sort === "key" ? row.label : input.sort === "steps" ? row.physical : input.sort === "tokens" || input.sort === "input" ? row.tokens.input : input.sort === "output" ? row.tokens.output : input.sort === "reasoning" ? row.tokens.reasoning : input.sort === "cacheRead" ? row.tokens.cache.read : row.cost ?? 0
    const first = value(a)
    const second = value(b)
    return (first < second ? -1 : first > second ? 1 : 0) * (input.order === "asc" ? 1 : -1)
  })
  const offset = input.offset ?? 0
  return { group: input.group, rows: sorted.slice(offset, offset + (input.limit ?? 25)), total: {
    logical: all.reduce((sum, row) => sum + row.logical, 0), physical: all.reduce((sum, row) => sum + row.physical, 0), helpers: 0, continued: 0, fallback: 0,
    cost: all.some((row) => row.cost !== undefined) ? all.reduce((sum, row) => sum + (row.cost ?? 0), 0) : undefined, costProvenance: "current_catalog" as const,
    costCoverage: { pricedRequests: all.reduce((sum, row) => sum + (row.costCoverage?.pricedRequests ?? 0), 0), unpricedRequests: all.reduce((sum, row) => sum + (row.costCoverage?.unpricedRequests ?? 0), 0) },
    outcomes: { completed: all.reduce((sum, row) => sum + (row.outcomes?.completed ?? 0), 0), failed: all.reduce((sum, row) => sum + (row.outcomes?.failed ?? 0), 0), cancelled: all.reduce((sum, row) => sum + (row.outcomes?.cancelled ?? 0), 0) },
    tokens: { input: all.reduce((sum, row) => sum + row.tokens.input, 0), output: all.reduce((sum, row) => sum + row.tokens.output, 0), reasoning: all.reduce((sum, row) => sum + row.tokens.reasoning, 0), cache: { read: all.reduce((sum, row) => sum + row.tokens.cache.read, 0), write: all.reduce((sum, row) => sum + row.tokens.cache.write, 0) } },
  }, rowCount: all.length, ...((offset + (input.limit ?? 25)) < all.length ? { nextOffset: offset + (input.limit ?? 25) } : {}) }
}

type DashboardRequest = { readonly daily?: UsageReportInput; readonly monthly?: UsageReportInput; readonly breakdown?: UsageReportInput; readonly refresh?: boolean }

const providerSnapshot = (refresh: boolean) => {
  if (quotaScenario === "pending" && refresh) quotaRefreshed = true
  const provider = quotaScenario === "pending"
    ? quotaRefreshed ? { ...observedProvider, windows: observedProvider.windows.map((window) => window.id === "window" ? { ...window, used: 0 } : window) } : pendingProvider
    : observedProvider
  quotaSnapshots = quotaScenario === "antigravity" ? [{ providerID: "antigravity", label: "Antigravity", profile: "Pro", status: "stale", source: "local_client_rpc", stability: "client_contract", updatedAt: Date.now(), message: "Refresh failed", windows: [{ id: "daily", label: "Daily allowance", unit: "percent", used: 42 }] }, ...providers] : observedQuota ? [provider, ...providers] : none ? providers.filter((provider) => provider.status === "unsupported") : refreshCycle ? refreshedProviders() : providers
  return quotaSnapshots
}

const forecastSnapshot = () => {
  const asOf = Date.now()
  const quotas = quotaSnapshots.flatMap((provider) => provider.windows.map((window) => ({
    providerID: provider.providerID, ...(provider.profile === undefined ? {} : { profile: provider.profile }), windowID: window.id, unit: window.unit,
    source: provider.source, stability: provider.stability, updatedAt: provider.updatedAt,
    ...(observedQuota && provider.providerID === observedProvider.providerID && provider.profile === observedProvider.profile ? { state: "insufficient" as const, evidence: "insufficient" as const, reason: "Quota observations are warming up" }
      : forecastMode === "past" ? { state: "estimated" as const, evidence: "medium" as const, method: "quota-delta-ema" as const, ratePerHour: 10, exhaustionAt: asOf - 60_000 }
      : states ? stateFor(provider.providerID, window.id, asOf)
      : { state: "insufficient" as const, evidence: "insufficient" as const, reason: "Warming up after restart" }),
  })))
  return { asOf, localScope: "backend", ...(forecastMode === "rates-absent" ? {} : { localRates: observedQuota ? [observedRate, ...localRates] : states ? localRates : [] }), ...(forecastMode === "quotas-absent" ? {} : { quotas }) }
}

type Plan = { readonly hold?: boolean; readonly quota?: "ready" | "preparing" | "error" | "provider-error" | "empty"; readonly fail?: boolean; readonly unknown?: boolean; readonly backfilling?: boolean; readonly omitMonthly?: boolean; readonly omitBreakdown?: boolean; readonly prepareQuota?: boolean; readonly dashboardPreparing?: boolean; readonly label?: string }
const plans: Plan[] = params.has("hold-first") ? [{ hold: true }] : []
const holds = new Map<number, () => void>()
const log: { n: number; at: number; refresh: boolean; slots: string[]; input: DashboardRequest; settledAt?: number; plan: Plan; deviceID: string }[] = []
const quotaPublications = new Map<string, "preparing" | "ready" | "error">()
const quotaDemand: { request: number; kind: "prepare" | "lookup" }[] = []
const intervals = new Map<number, () => void>()
const realNow = Date.now
let clockAdvance = 0
if (staged) Date.now = () => realNow() + clockAdvance
const nativeSetInterval = window.setInterval.bind(window)
const nativeClearInterval = window.clearInterval.bind(window)
let clockID = 0
if (staged) window.setInterval = ((callback: TimerHandler, delay?: number, ...rest: unknown[]) => {
  if (delay === 60_000 && typeof callback === "function") { const id = --clockID; intervals.set(id, () => callback()); return id }
  return nativeSetInterval(callback, delay, ...rest)
}) as typeof window.setInterval
if (staged) window.clearInterval = (id) => { if (typeof id === "number" && id < 0) intervals.delete(id); else nativeClearInterval(id as number | undefined) }

const incidentRequests: string[] = []
const answer = async (deviceID: string, operation: string, request?: RemoteTransportRequest): Promise<RemoteRequestOutcome> => {
  if (operation === "incident.report") {
    if (staged) incidentRequests.push(deviceID)
    return ok({ rows: [], groups: 0 })
  }
  if (!operation.startsWith("usage.")) return ok([])
  const input = request?.input as DashboardRequest | undefined
  if (operation !== "usage.dashboard") return failure("unknown_operation", "Unknown operation")
  const refresh = input?.refresh === true
  if (staged) {
    const plan = plans.shift() ?? {}
    const entry = { n: log.length + 1, at: performance.now(), refresh, input: input ?? {}, slots: (["daily", "monthly", "breakdown"] as const).filter((slot) => input?.[slot] !== undefined), plan, deviceID } as (typeof log)[number]
    log.push(entry)
    if (plan.prepareQuota) quotaPublications.set(deviceID, "preparing")
    if (plan.hold) await new Promise<void>((resolve) => { holds.set(entry.n, resolve) })
    entry.settledAt = performance.now()
    if (plan.unknown) return unknown
    if (plan.fail) return failure("internal_error", "Synthetic usage failure.")
    if (plan.dashboardPreparing) return ok({ status: "preparing" })
    quotaDemand.push({ request: entry.n, kind: refresh ? "prepare" : "lookup" })
    const quota = plan.quota ?? (plan.prepareQuota ? "preparing" : quotaPublications.get(deviceID))
    revision = entry.n
    const previous = quotaSnapshots
    const snapshots = providerSnapshot(refresh).filter((provider) => provider.providerID !== "failed").map((provider) => {
      if (provider.providerID !== "openai" || provider.profile !== "Personal") return provider
      if (deviceID === "dev_other" || plan.label !== undefined) return { ...provider, label: plan.label ?? "Second machine provider" }
      return quota === "provider-error" ? { ...previous.find((item) => item.providerID === provider.providerID && item.profile === provider.profile)!, status: "stale" as const, message: "Synthetic provider failed." } : provider
    })
    const namedReport = (reportInput: UsageReportInput) => {
      const value = report(reportInput)
      return plan.label === undefined || reportInput.group === "day" || reportInput.limit === 200 ? value : {
        ...value, rows: value.rows.map((row) => ({ ...row, key: `${encodeURIComponent(plan.label ?? "")}-${row.key.replaceAll("/", "-")}`, label: `${plan.label}: ${row.label}` })),
      }
    }
    return ok({
      status: "ready", asOf: Date.now(), revision: `staged-${deviceID}-${log.findLast((item) => item.deviceID === deviceID && item.refresh && item.slots.length === 3)?.n ?? 0}`, summary: { logical: 980, physical: 1084, helpers: 0, continued: 0, fallback: 0, tokens, cost: 104.32 },
      backfilling: plan.backfilling, live: liveSnapshot(), quota: quota === "error" ? { status: "error", message: "Provider quotas are unavailable right now." }
        : quota === "empty" ? { status: "ready", providers: [], forecast: { asOf: Date.now(), localScope: "backend", localRates: [], quotas: [] } }
        : quota === "preparing" ? { status: "preparing" } : { status: "ready", providers: snapshots, forecast: forecastSnapshot() },
      ...(input?.daily ? { daily: namedReport(input.daily) } : {}), ...(input?.monthly && !plan.omitMonthly ? { monthly: namedReport(input.monthly) } : {}), ...(input?.breakdown && !plan.omitBreakdown ? { breakdown: namedReport(input.breakdown) } : {}),
    })
  }
  if (refreshCycle && refresh && requests.length > 0 && !pendingReload) beginReload()
  requests.push({ operation, ...(input === undefined ? {} : { input }) })
  if (releaseInitial && pendingInitial) await pendingInitial
  if (outage) return unknown
  if (old) return failure("unknown_operation", "Unknown operation")
  if (unknownUsage && retryFailure) return failure("internal_error", "Usage retry failed.")
  if (invalid) return failure("invalid_message", "The usage request was rejected.")
  if (refreshCycle && pendingReload) await pendingReload
  const breakdown = input?.breakdown
  if (paged && breakdown && breakdown.group !== "day" && breakdown.limit !== 200 && ((breakdown.offset ?? 0) > 0 || breakdown.group !== "model" || breakdown.order === "asc")) {
    await new Promise<void>((resolve) => { releasePage = resolve })
    releasePage = undefined
    if (pageError) return failure("internal_error", "The usage page could not be loaded.")
  }
  const snapshots = providerSnapshot(refresh)
  return ok({
    status: "ready", asOf: Date.now(), revision: `fixture-${revision}`,
    summary: { logical: 980, physical: 1084, helpers: 0, continued: 0, fallback: 0, tokens, cost: 104.32 },
    live: liveSnapshot(),
    quota: quotaError ? { status: "error", message: "Provider quotas are unavailable right now." } : quotaReleased ? { status: "ready", providers: snapshots, forecast: forecastSnapshot() } : { status: "preparing" },
    ...(input?.daily ? { daily: report(input.daily) } : {}), ...(input?.monthly ? { monthly: report(input.monthly) } : {}), ...(breakdown ? { breakdown: report(breakdown) } : {}),
  })
}

const devices = [{ id: "dev_fixture", name: "Studio Mac", createdAt: 1, status: "active" as const, online: true }, ...(staged ? [{ id: "dev_other", name: "Other Mac", createdAt: 2, status: "active" as const, online: true }] : [])]
const http: RemoteHttp = {
  me: async () => ({ ok: true, value: { user: { id: "user_fixture" }, session: { expiresAt: Date.now() + 60_000 }, devices } }),
  devices: async () => ({ ok: true, value: devices }),
  createEnrollment: async () => ({ ok: false, status: 503, message: "Not available in this fixture", kind: "http" }),
  enrollments: async () => ({ ok: true, value: [] }),
  revokeEnrollment: async () => ({ ok: false, status: 503, message: "Not available in this fixture", kind: "http" }),
  revokeDevice: async () => ({ ok: true, value: undefined }),
  setDeviceAlias: async (deviceID, alias) => ({ ok: true, value: { deviceID, alias } }),
  removeRevokedDevices: async () => ({ ok: true, value: undefined }),
  logout: async () => ({ ok: true, value: undefined }),
}
const store = createRemoteStore({
  http,
  deviceName: () => "Studio Mac",
  createTransport: (deviceID, callbacks) => {
    handlers = callbacks
    deviceHandlers.set(deviceID, callbacks)
    return {
      connect: () => { if (!offline && (staged || deviceID === "dev_fixture")) callbacks.onStatus?.({ kind: "open" }) },
      close: () => {},
      setPriority: () => {},
      status: () => ({ kind: "open" }),
      hasMatchingContract: () => true,
      request: (operation, request) => answer(deviceID, operation, request),
    }
  },
})
Object.assign(window, { usageRequests: () => requests, usageSetLive: (active: number) => { liveActive = active }, usageReleaseQuota: () => { quotaReleased = true }, usageReleaseInitial: () => { releaseInitial?.(); releaseInitial = undefined }, usageReleasePage: () => releasePage?.(), usageReleaseReload: () => {
  const release = releaseReload
  pendingReload = undefined
  releaseReload = undefined
  release?.()
}, usageOutage: () => {
  outage = true
  document.querySelector<HTMLButtonElement>(".usage-refresh")?.click()
}, usageAgentBack: (fail: boolean) => {
  retryFailure = fail
  outage = false
  handlers?.onSessionStatus?.({ running: [], attention: [] })
}, usageDowngrade: () => {
  old = true
}, usageSwitchDevice: () => {
  store.connect("dev_other")
}, usageDisconnect: () => {
  store.disconnect()
}, usageSignOut: () => {
  void store.logout()
}, usageConnect: () => {
  handlers?.onStatus?.({ kind: "open" })
} })

const [shown, setShown] = createSignal(!params.has("manual-enter"))
const sections = {
  quotas: ".usage-quotas", spend: ".usage-spend", daily: ".usage-visuals .usage-chart", monthly: ".usage-distribution", consumption: ".usage-consumption", breakdown: "#usage-breakdown-panel",
} as const
const content = {
  quotas: ".usage-provider", spend: ".usage-tile", daily: "svg rect.usage-chart__bar", monthly: ".usage-donut__arc", consumption: ".usage-consumption__list, :scope > .usage-message:not([role])", breakdown: "tbody tr",
} as const
const snapshot = () => {
  const page = document.querySelector(".usage-page")
  const refresh = page?.querySelector<HTMLButtonElement>(".usage-refresh")
  const sectionState = Object.fromEntries((Object.keys(sections) as (keyof typeof sections)[]).map((name) => {
    const host = page?.querySelector(sections[name])
    return [name, { content: host?.querySelectorAll(content[name]).length ?? 0, placeholders: host?.querySelectorAll(".loading-placeholder").length ?? 0,
      alerts: [...(host?.querySelectorAll('[role="alert"]') ?? [])].map((item) => item.textContent?.trim() ?? ""), retry: [...(host?.querySelectorAll("button") ?? [])].filter((button) => button.textContent?.trim() === "Retry").length,
      busy: host?.getAttribute("aria-busy") === "true" }]
  }))
  return {
    mounted: page !== null && page !== undefined,
    screenLoaders: document.querySelectorAll(".loading-placeholder--screen").length,
    pagePlaceholders: page?.querySelectorAll(".loading-placeholder").length ?? 0,
    refresh: refresh === null || refresh === undefined ? undefined : { disabled: refresh.disabled, busy: refresh.getAttribute("aria-busy") === "true" },
    sections: sectionState,
    values: { tile: page?.querySelector(".usage-tile strong")?.textContent ?? "", provider: page?.querySelector(".usage-window__top b")?.textContent ?? "",
      providerName: page?.querySelector("[data-provider-id=openai] h3")?.textContent?.trim() ?? "", live: page?.querySelector('[data-figure="live"]')?.textContent?.trim() ?? "",
      breakdown: page?.querySelector(".usage-breakdown tbody tr")?.textContent?.trim() ?? "" },
  }
}
const timeline: { t: number; state: ReturnType<typeof snapshot> }[] = []
let watching: MutationObserver | undefined
if (staged) Object.assign(window, {
  stageSwitch: () => store.connect("dev_other"),
  stageRequests: () => log,
  stageIncidentRequests: () => incidentRequests,
  stageQuotaDemand: () => quotaDemand,
  stageQuotaPublication: (deviceID = "dev_fixture") => quotaPublications.get(deviceID),
  stagePublishQuota: (status: "ready" | "error", deviceID = "dev_fixture") => {
    if (quotaPublications.get(deviceID) !== "preparing") throw new Error("No quota preparation to complete")
    quotaPublications.set(deviceID, status)
    deviceHandlers.get(deviceID)?.onSessions?.()
  },
  stageInventoryInvalidated: (deviceID = "dev_fixture") => deviceHandlers.get(deviceID)?.onSessions?.(),
  stageUsagePublished: (deviceID = "dev_fixture") => deviceHandlers.get(deviceID)?.onIndexNotices?.([{ kind: "INDEX_NOTICE_USAGE_UPDATED" }]),
  stageNext: (plan: Plan) => { plans.push(plan) },
  stageRelease: (request = holds.keys().next().value) => {
    if (request === undefined) throw new Error("No held dashboard reply")
    const release = holds.get(request)
    if (release === undefined) throw new Error(`Dashboard reply ${request} is not held`)
    holds.delete(request)
    release()
  },
  stageHeld: () => holds.size,
  stageEnter: () => setShown(true),
  stageLeave: () => setShown(false),
  stageSnapshot: snapshot,
  stageTick: () => { clockAdvance += 60_000; intervals.forEach((tick) => tick()) },
  stageIntervals: () => intervals.size,
  stageLink: (open: boolean) => { handlers?.onStatus?.(open ? { kind: "open" } : { kind: "closed", code: 1006, reason: "Connection lost", retryable: true }) },
  stageWatch: () => { timeline.length = 0; watching?.disconnect(); watching = new MutationObserver(() => timeline.push({ t: performance.now(), state: snapshot() })); watching.observe(document.body, { childList: true, subtree: true, attributes: true, characterData: true }); timeline.push({ t: performance.now(), state: snapshot() }) },
  stageTimeline: () => timeline,
  stageNow: () => performance.now(),
})

store.connect("dev_fixture")
render(() => <RemoteProvider createStore={() => store}><main style={{ padding: "0 var(--yc-gutter)" }}><Show when={shown()}><UsagePage active={shown()} /></Show></main></RemoteProvider>, document.getElementById("app")!)
