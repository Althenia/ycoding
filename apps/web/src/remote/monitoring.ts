type Availability = "unavailable" | "fresh" | "stale"

export type Monitoring = {
  readonly scope: "machine"
  readonly live: {
    readonly state: "healthy" | "stalled"
    readonly observedAtMs: number
    readonly rssBytes?: number
    readonly cpuPct?: number
  }
  readonly provider?: { readonly availability: Availability; readonly generatedAtMs?: number; readonly windowStartMs?: number; readonly samples?: number; readonly completed?: number; readonly failed?: number; readonly cancelled?: number; readonly firstTokenSamples?: number; readonly firstTokenP95Ms?: number; readonly totalSamples?: number; readonly totalP95Ms?: number; readonly generationSamples?: number; readonly generationTokensPerSecond?: number }
  readonly tasks?: { readonly availability: Availability; readonly generatedAtMs?: number; readonly windowStartMs?: number; readonly samples?: number; readonly nonterminal?: number; readonly completed?: number; readonly failed?: number; readonly cancelled?: number; readonly lost?: number; readonly unknown?: number }
  readonly historical: {
    readonly availability: Availability
    readonly generatedAtMs?: number
    readonly windowStartMs?: number
    readonly runtimeGeneration?: number
    readonly version?: string
    readonly build?: string
    readonly droppedSamples?: number
    readonly rows: readonly { readonly metric: string; readonly unit: string; readonly generatedAtMs?: number; readonly windowStartMs?: number; readonly lastObservedAtMs?: number; readonly cohort?: string; readonly samples: number; readonly failures: number; readonly mean: number; readonly p50?: number; readonly p95?: number }[]
    readonly incidents: readonly { readonly metric: string; readonly outcome: string; readonly atMs: number; readonly precedingSamples: number; readonly class: string; readonly keyMatches: number; readonly occurrences: number }[]
    readonly regressions: readonly { readonly metric: string; readonly baselineVersion: string; readonly baselineBuild?: string; readonly workload?: number; readonly matchedHours: number; readonly baselineSamples: number; readonly currentSamples: number; readonly changeFraction: number }[]
  }
}

type History = Monitoring["historical"]
type Provider = NonNullable<Monitoring["provider"]>
type Tasks = NonNullable<Monitoring["tasks"]>

const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const number = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)
const count = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const optional = <T>(value: unknown, valid: (value: unknown) => value is T): value is T | undefined => value === undefined || valid(value)
const string = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.length <= 128
const availability = (value: unknown): value is Availability => value === "fresh" || value === "stale" || value === "unavailable"

const row = (value: unknown): value is History["rows"][number] => record(value) && string(value.metric) && string(value.unit) &&
  count(value.samples) && count(value.failures) && number(value.mean) && optional(value.p50, number) && optional(value.p95, number) &&
  optional(value.generatedAtMs, count) && optional(value.windowStartMs, count) && optional(value.lastObservedAtMs, count) && optional(value.cohort, string)
const incident = (value: unknown): value is History["incidents"][number] => record(value) && string(value.metric) &&
  string(value.outcome) && count(value.atMs) && count(value.precedingSamples) && string(value.class) && count(value.keyMatches) && count(value.occurrences)
const regression = (value: unknown): value is History["regressions"][number] => record(value) && string(value.metric) &&
  string(value.baselineVersion) && optional(value.baselineBuild, string) && count(value.baselineSamples) && count(value.currentSamples) &&
  number(value.changeFraction) && (value.workload === undefined || count(value.workload) && value.workload >= 1 && value.workload <= 8192) && count(value.matchedHours)
const provider = (value: unknown): value is Provider => record(value) && availability(value.availability) &&
  ["generatedAtMs", "windowStartMs", "samples", "completed", "failed", "cancelled", "firstTokenSamples", "totalSamples", "generationSamples"].every((key) => optional(value[key], count)) &&
  ["firstTokenP95Ms", "totalP95Ms", "generationTokensPerSecond"].every((key) => optional(value[key], number))

const tasks = (value: unknown): value is Tasks => record(value) && availability(value.availability) &&
  ["generatedAtMs", "windowStartMs", "samples", "nonterminal", "completed", "failed", "cancelled", "lost", "unknown"].every((key) => optional(value[key], count))

const items = <T>(value: unknown, valid: (item: unknown) => item is T): readonly T[] | undefined =>
  value === undefined ? [] : Array.isArray(value) && value.length <= 4096 && value.every(valid) ? value : undefined

export function readMonitoring(value: unknown): Monitoring | undefined {
  if (!record(value) || value.scope !== "machine" || !record(value.live) || !record(value.historical) || !optional(value.provider, provider) || !optional(value.tasks, tasks)) return undefined
  const live = value.live
  const h = value.historical
  if ((live.state !== "healthy" && live.state !== "stalled") || !count(live.observedAtMs) ||
    !optional(live.rssBytes, count) || !optional(live.cpuPct, (item): item is number => number(item) && item >= 0) ||
    !availability(h.availability) ||
    !optional(h.generatedAtMs, count) || !optional(h.windowStartMs, count) || !optional(h.runtimeGeneration, count) ||
    !optional(h.version, string) || !optional(h.build, string) || !optional(h.droppedSamples, count)) return undefined
  const rows = items(h.rows, row)
  const incidents = items(h.incidents, incident)
  const regressions = items(h.regressions, regression)
  if (!rows || !incidents || !regressions) return undefined
  return { ...(value.provider === undefined ? {} : { provider: value.provider }), ...(value.tasks === undefined ? {} : { tasks: value.tasks }), scope: "machine", live: {
    state: live.state,
    observedAtMs: live.observedAtMs,
    ...(live.rssBytes === undefined ? {} : { rssBytes: live.rssBytes }),
    ...(live.cpuPct === undefined ? {} : { cpuPct: live.cpuPct }),
  }, historical: {
    availability: h.availability, generatedAtMs: h.generatedAtMs, windowStartMs: h.windowStartMs, runtimeGeneration: h.runtimeGeneration,
    version: h.version, build: h.build, droppedSamples: h.droppedSamples, rows, incidents, regressions,
  } }
}
