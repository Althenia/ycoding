import type { UsageDockRange } from "./usage-dock-model"
import type { UsageFiltersPresentation } from "./usage-filter-model"

export type UsagePeriod = Pick<UsageFiltersPresentation, "range" | "from" | "to">

export const usagePeriodEvent = "ycoding:usage-period"
const periodKey = "ycoding.web.usage-period"
const dockKey = (entry: UsageDockRange) => `ycoding.web.usage-dock-range.${entry}`
const storage = () => typeof sessionStorage === "undefined" ? undefined : sessionStorage

export function readDockRange(entry: UsageDockRange): UsageDockRange | undefined {
  const value = storage()?.getItem(dockKey(entry))
  return value === "7d" || value === "4w" ? value : undefined
}

export function writeDockRange(entry: UsageDockRange, range: UsageDockRange) {
  storage()?.setItem(dockKey(entry), range)
}

export function readUsagePeriod(): UsagePeriod | undefined {
  const [range, from, to] = storage()?.getItem(periodKey)?.split(":") ?? []
  if (range === "custom" && Number(from) < Number(to)) return { range, from: Number(from), to: Number(to) }
  if (range === "last7" || range === "last30" || range === "all") return { range, from: undefined, to: undefined }
  return undefined
}

export function writeUsagePeriod(period: UsagePeriod) {
  storage()?.setItem(periodKey, period.range === "custom" ? `custom:${period.from}:${period.to}` : period.range)
}

export function carryDockPeriod(range: UsageDockRange, bounds: { readonly from: number; readonly to: number }) {
  writeUsagePeriod(range === "7d" ? { range: "last7" } : { range: "custom", from: bounds.from, to: bounds.to })
  if (typeof window !== "undefined") window.dispatchEvent?.(new CustomEvent(usagePeriodEvent))
}
