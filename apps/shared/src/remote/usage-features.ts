import { messages } from "../protocol/generated/v5/contract"
import type { RemoteUsageTokens } from "./index"

const report = messages["ycoding.v5.FeatureValue_Report"]
const row = messages["ycoding.v5.FeatureValue_Row"]
const arm = messages["ycoding.v5.FeatureValue_Arm"]
const point = messages["ycoding.v5.FeatureValue_Point"]
const rows = messages["ycoding.v5.FeatureValue_Report_rows"].fields[0]
const arms = messages["ycoding.v5.FeatureValue_Row_arms"].fields[0]
const trend = messages["ycoding.v5.FeatureValue_Row_trend"].fields[0]

type Shape = typeof report | typeof row | typeof arm | typeof point
type Scalar<T extends Shape> = Extract<T["fields"][number], { target: "" | "ycoding.v5.LosslessString" }>
type Fields<T extends Shape> = {
  readonly [F in Extract<Scalar<T>, { required: true }> as F["name"]]: F["target"] extends "" ? number : string
} & {
  readonly [F in Extract<Scalar<T>, { required: false }> as F["name"]]?: F["target"] extends "" ? number : string
}

export type RemoteFeatureArm = Fields<typeof arm>
export type RemoteFeaturePoint = Fields<typeof point>
export type RemoteFeatureRow = Fields<typeof row> & {
  readonly tokens?: RemoteUsageTokens
  readonly arms?: readonly RemoteFeatureArm[]
  readonly trend?: readonly RemoteFeaturePoint[]
}
export type RemoteFeatureReport = Fields<typeof report> & {
  readonly scope: "backend"
  readonly collection: "enabled" | "disabled" | "undecided"
  readonly rows: readonly RemoteFeatureRow[]
}

const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)
const timestamp = (value: number) => Number.isFinite(new Date(value).getTime())
const statuses = new Set(["no_observations", "insufficient_evidence", "disabled", "unavailable", "partial", "legacy", "unknown", "uninstrumented", "ineligible", "unsupported", "stale", "measured"])

function fields<T extends Shape>(value: unknown, shape: T): value is Fields<T> & Record<string, unknown> {
  return record(value) && shape.fields.every((field) => {
    const item = value[field.name]
    if (item === undefined) return !field.required
    if (field.target === "ycoding.v5.LosslessString") return typeof item === "string" && item.length <= field.constraints.utf16Max
    if (field.type === 4) return finite(item) && Number.isSafeInteger(item) && item >= Number(field.constraints.integerMin)
    return field.type !== 1 || finite(item)
  })
}

function validRow(value: unknown): value is RemoteFeatureRow {
  if (!fields(value, row) || !value.id || !value.label || !value.status || !value.unit || !value.basis || !value.receipt) return false
  if (value.knownCost !== undefined && value.knownCost < 0 || value.costPerVerified !== undefined && (value.costPerVerified < 0 || !value.verified || value.knownCost === undefined)) return false
  if (value.priced !== undefined && value.reported !== undefined && value.priced > value.reported ||
      value.reported !== undefined && value.physical !== undefined && value.reported > value.physical) return false
  if (value.cacheReadTokens !== undefined && value.cacheReadTokens < 0 || value.cacheWriteTokens !== undefined && value.cacheWriteTokens < 0) return false
  const tokens = value.tokens
  if (tokens !== undefined) {
    if (!record(tokens) || !record(tokens.cache) || ![tokens.input, tokens.output, tokens.reasoning, tokens.cache.read, tokens.cache.write].every(finite)) return false
    if (value.cacheReadTokens !== undefined && value.cacheReadTokens !== tokens.cache.read ||
        value.cacheWriteTokens !== undefined && value.cacheWriteTokens !== tokens.cache.write) return false
  }
  if (value.arms !== undefined && (!Array.isArray(value.arms) || value.arms.length > arms.constraints.countMax || !value.arms.every((item: unknown) => fields(item, arm) && item.name.length > 0))) return false
  const points = value.trend
  return points === undefined || Array.isArray(points) && points.length <= trend.constraints.countMax && points.every((item: unknown, index) =>
    fields(item, point) && timestamp(item.from) && (index === 0 || points[index - 1].from < item.from) && (item.knownCost === undefined || item.knownCost >= 0))
}

export function readFeatureReport(value: unknown, revision: string, asOf: number): RemoteFeatureReport | undefined {
  if (!fields(value, report) || value.scope !== "backend" || !value.revision || value.revision !== revision || value.asOf !== asOf || !timestamp(value.asOf)) return undefined
  if (!statuses.has(value.status) || value.collection !== "enabled" && value.collection !== "disabled" && value.collection !== "undecided") return undefined
  if (value.from !== undefined && !timestamp(value.from) || value.to !== undefined && !timestamp(value.to) || value.from !== undefined && value.to !== undefined && value.from > value.to) return undefined
  if (!Array.isArray(value.rows) || value.rows.length > rows.constraints.countMax || !value.rows.every(validRow) || new Set(value.rows.map((entry) => entry.id)).size !== value.rows.length) return undefined
  return { ...value, scope: value.scope, collection: value.collection, rows: value.rows }
}
