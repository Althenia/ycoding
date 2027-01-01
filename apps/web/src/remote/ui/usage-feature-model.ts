import type { RemoteFeatureReport, RemoteFeatureRow } from "@ycoding-ai/remote"
import type { RemoteStoreState } from "../store"
import { cacheCount, money, type UsageOverview, type UsageSection } from "./usage-model"

export const featureSorts = [
  { value: "label", label: "Feature" }, { value: "status", label: "Evidence" }, { value: "observations", label: "Observations" },
  { value: "verified", label: "Verified" }, { value: "effect", label: "Effect" }, { value: "knownCost", label: "Known cost" },
  { value: "costPerVerified", label: "Cost per verified outcome" }, { value: "p95Ms", label: "P95 latency" },
] as const
export type FeatureSort = (typeof featureSorts)[number]["value"]
export type FeatureDirection = "asc" | "desc"

export const featureDimensions = [
  { key: "status", label: "Evidence" }, { key: "basis", label: "Basis" }, { key: "version", label: "Feature revision" },
  { key: "providerID", label: "Provider" }, { key: "modelID", label: "Model" }, { key: "route", label: "Route" },
  { key: "build", label: "Build" }, { key: "taskClass", label: "Task class" }, { key: "day", label: "Trend day (UTC)" },
] as const
type Dimension = (typeof featureDimensions)[number]["key"]
export type FeatureFilters = Readonly<Partial<Record<Dimension, string>>> & { readonly family?: "harness" }

const labels: Readonly<Record<string, string>> = {
  partial: "Partial evidence", unavailable: "Evidence unavailable", legacy: "Legacy evidence", unknown: "Outcome unknown",
  disabled: "Disabled", uninstrumented: "Not instrumented", no_observations: "No observations", insufficient_evidence: "Insufficient evidence",
  randomized_assignment: "Randomized assignment", paired_holdout: "Paired holdout", observational: "Observational", durable_transition: "Durable transition",
  consent_undecided: "Collection undecided", collection_disabled: "Collection off", separate_retention_window: "Separate retention window",
  no_verified_task_outcome: "No verified task outcome", exposure_not_assignment: "Exposure, not assignment", pre_measurement_2: "Predates measurement v2",
  incomplete_receipts: "Some receipts are missing", incomplete_follow_up: "Follow-up is missing", single_pair: "One paired task",
  parent_acceptance_unobserved: "Parent acceptance not observed", downstream_use_unobserved: "Downstream use not observed",
  catalog_estimate: "Catalog estimate", catalog_estimate_incomplete: "Catalog estimate · some attempts unpriced",
  recorded_legacy_subtotal: "Recorded legacy subtotal", recorded_and_current_catalog_subtotal: "Recorded and current catalog subtotal",
  all_probe_catalog_estimates: "Catalog estimates for all probes",
}

export function featureLabel(code: string) {
  return Object.hasOwn(labels, code) ? labels[code]! : code.charAt(0).toUpperCase() + code.slice(1).replaceAll("_", " ")
}

export const featureTime = (time: number) => new Date(time).toISOString()
export const featureDay = (time: number) => featureTime(time).slice(0, 10)
const number = new Intl.NumberFormat("en-US", { maximumFractionDigits: 20 })
export const featureNumber = (value: number) => value !== 0 && Math.abs(value) < 1e-20 ? String(value) : number.format(value)
export const featureCost = (amount: number) => amount > 0 && amount < 1e-20 ? `USD ${amount}` : money(amount, 20)
export const harnessFeature = (row: RemoteFeatureRow) => /^(?:service\.harness(?:_|$)|learning\.|harness\.)/.test(row.id)
export const hasFeatureCache = (row: RemoteFeatureRow) => row.cacheReadTokens !== undefined || row.cacheWriteTokens !== undefined ||
  cacheCount(row.tokens?.cache.read) !== undefined || cacheCount(row.tokens?.cache.write) !== undefined
export const hasResources = (row: RemoteFeatureRow) => row.knownCost !== undefined || row.priced !== undefined && row.physical !== undefined ||
  row.p95Ms !== undefined || row.contextTokens !== undefined || row.tokens !== undefined || hasFeatureCache(row)

export function featureTokenBound(value: number | undefined) {
  const observed = cacheCount(value)
  return observed ? `≥${featureNumber(observed.value)}` : "not reported"
}

export function featureCacheBound(row: RemoteFeatureRow, side: "read" | "write") {
  const measured = side === "read" ? row.cacheReadTokens : row.cacheWriteTokens
  return measured === 0 ? "0 reported" : featureTokenBound(measured ?? row.tokens?.cache[side])
}

export function featureSubtotal(row: RemoteFeatureRow) {
  if (row.knownCost === undefined) return undefined
  const partial = row.priced !== undefined && row.physical !== undefined && row.priced < row.physical ||
    row.costBasis?.endsWith("incomplete") || row.costBasis?.endsWith("subtotal")
  return [featureCost(row.knownCost), partial ? "· incomplete" : ""].join(" ").trimEnd()
}

export function visibleFeatureReport(state: UsageSection<UsageOverview> | undefined, consent?: RemoteStoreState["telemetryConsent"]): RemoteFeatureReport | undefined {
  const report = state?.data?.features
  if (!report || report.revision !== state?.revision || report.asOf !== state.asOf || state.phase === "unsupported") return undefined
  if (consent && (consent.status !== report.collection || consent.consent !== undefined && consent.consent.decidedAt > report.asOf)) return undefined
  return report
}

export function featureValues(row: RemoteFeatureRow, key: Dimension): readonly string[] {
  if (key === "day") return row.trend?.map((point) => featureDay(point.from)) ?? []
  const value = row[key]
  return value === undefined ? [] : [String(value)]
}

export function selectFeatures(rows: readonly RemoteFeatureRow[], filters: FeatureFilters, sort: FeatureSort, direction: FeatureDirection) {
  const selected = rows.filter((row) => (!filters.family || harnessFeature(row)) &&
    featureDimensions.every(({ key }) => !filters[key] || featureValues(row, key).includes(filters[key])))
  return selected.sort((a, b) => {
    const left = a[sort]
    const right = b[sort]
    if (left === undefined && right !== undefined) return 1
    if (right === undefined && left !== undefined) return -1
    const order = typeof left === "string" && typeof right === "string" ? left.localeCompare(right) :
      typeof left === "number" && typeof right === "number" ? left - right : 0
    return (direction === "asc" ? order : -order) || a.label.localeCompare(b.label) || a.id.localeCompare(b.id)
  })
}
