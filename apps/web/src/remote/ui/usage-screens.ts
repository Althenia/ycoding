import { isSessionID } from "@ycoding-ai/remote"
import { sessionURL } from "../alert"
import { parseScreenNumber } from "./focus-context-model"
import type { UsageDockMetric, UsageDockRange } from "./usage-dock-model"
import type { UsageFiltersPresentation, UsageGroupPresentation } from "./usage-filter-model"
import type { UsageReportInput, UsageReportRow, UsageSection } from "./usage-model"

export type UsageScreenView = {
  readonly screen: number
  readonly view:
    | "Overview"
    | "Usage"
    | "Models"
    | "Daily"
    | "Hourly"
    | "Monthly"
    | "Sessions"
    | "Projects"
    | "Stats"
    | "Agents"
    | "Prompts"
    | "Tasks"
    | "Incidents"
  readonly headingID: string
  readonly title: string
  readonly description: string
  readonly group?: UsageGroupPresentation
}

export const USAGE_SCREEN_VIEWS: readonly UsageScreenView[] = [
  {
    screen: 117,
    view: "Overview",
    headingID: "usage-spend-title",
    title: "Usage overview",
    description: "Latest complete projections, cached totals and measured vs. estimated values.",
  },
  {
    screen: 118,
    view: "Models",
    headingID: "usage-breakdown-title",
    title: "Models",
    description: "Compare provider, model, effort and profile usage for the chosen period.",
    group: "model",
  },
  {
    screen: 119,
    view: "Daily",
    headingID: "usage-breakdown-title",
    title: "Daily usage",
    description: "Local calendar days with token usage, cache and priced cost.",
    group: "day",
  },
  {
    screen: 120,
    view: "Hourly",
    headingID: "usage-breakdown-title",
    title: "Hourly usage",
    description: "Hourly volume and peak intervals in the selected time zone.",
    group: "hour",
  },
  {
    screen: 121,
    view: "Monthly",
    headingID: "usage-breakdown-title",
    title: "Monthly usage",
    description: "Compare months and inspect provider distribution with an accessible legend.",
    group: "month",
  },
  {
    screen: 122,
    view: "Sessions",
    headingID: "usage-breakdown-title",
    title: "Session usage",
    description: "Session-specific consumption with navigation to its source conversation.",
    group: "session",
  },
  {
    screen: 123,
    view: "Projects",
    headingID: "usage-breakdown-title",
    title: "Project usage",
    description: "Separate project and workspace scope and open the matching family.",
    group: "project",
  },
  {
    screen: 124,
    view: "Stats",
    headingID: "usage-stats-title",
    title: "Performance stats",
    description: "Latency, throughput and cache utilization over the chosen window.",
  },
  {
    screen: 125,
    view: "Agents",
    headingID: "usage-breakdown-title",
    title: "Agent usage",
    description: "Direct consumption and descendant totals without double-counting requests.",
    group: "agent",
  },
  {
    screen: 126,
    view: "Prompts",
    headingID: "usage-breakdown-title",
    title: "Prompt usage",
    description: "Per-turn input, output and caching without loading transcript bodies.",
    group: "prompt",
  },
  {
    screen: 127,
    view: "Tasks",
    headingID: "usage-breakdown-title",
    title: "Task usage",
    description: "Inclusive task cost, duration and owner linked to the related workload.",
    group: "task",
  },
  {
    screen: 128,
    view: "Incidents",
    headingID: "incidents-title",
    title: "Model incidents",
    description: "Failures grouped by model and agent with evidence and eligible retries.",
  },
  {
    screen: 129,
    view: "Usage",
    headingID: "usage-allowances",
    title: "Provider limits",
    description: "Account quota windows, reset times, profiles, last success and refresh.",
  },
]

export function resolveUsageScreen(detail: unknown): UsageScreenView | undefined {
  const screen = parseScreenNumber(detail)
  if (screen === undefined) return undefined
  return USAGE_SCREEN_VIEWS.find((entry) => entry.screen === screen)
}

export type UsageDockScreenPreset = {
  readonly range: UsageDockRange
  readonly metric: UsageDockMetric
  readonly quotasOpen: boolean
}

export type UsageActiveSurface = "Dock" | UsageScreenView["view"]

export type UsageSectionVisibility = {
  readonly dock: boolean
  readonly overview: boolean
  readonly quotas: boolean
  readonly breakdown: boolean
  readonly stats: boolean
  readonly incidents: boolean
}

export function usageSectionVisibility(surface: UsageActiveSurface): UsageSectionVisibility {
  return {
    dock: surface === "Dock",
    overview: surface === "Overview",
    quotas: surface === "Usage",
    breakdown:
      surface === "Models" ||
      surface === "Daily" ||
      surface === "Hourly" ||
      surface === "Monthly" ||
      surface === "Sessions" ||
      surface === "Projects" ||
      surface === "Agents" ||
      surface === "Prompts" ||
      surface === "Tasks",
    stats: surface === "Stats",
    incidents: surface === "Incidents",
  }
}

export function resolveUsageDockScreen(detail: unknown): UsageDockScreenPreset | undefined {
  const screen = parseScreenNumber(detail)
  if (screen === 16) return { range: "7d", metric: "tokens", quotasOpen: false }
  if (screen === 17) return { range: "4w", metric: "cost", quotasOpen: true }
  return undefined
}

export function usageViewForGroup(group: UsageGroupPresentation): UsageScreenView["view"] {
  if (group === "day") return "Daily"
  if (group === "hour") return "Hourly"
  if (group === "month") return "Monthly"
  if (group === "session") return "Sessions"
  if (group === "project") return "Projects"
  if (group === "agent") return "Agents"
  if (group === "prompt") return "Prompts"
  if (group === "task") return "Tasks"
  return "Models"
}

export type UsageRowNavigation =
  | { readonly kind: "drill-provider-models"; readonly label: "Models"; readonly providerID: string }
  | { readonly kind: "drill-model-id"; readonly label: "By provider"; readonly modelID: string }
  | { readonly kind: "drill-profile"; readonly label: "Models"; readonly providerID: string; readonly profile: string }
  | { readonly kind: "open-session"; readonly label: "Open session" | "Open task"; readonly sessionID: string; readonly href: string }
  | { readonly kind: "open-projects"; readonly label: "Open projects"; readonly projectKey: string; readonly href: "/remote/projects" }

export function usageRowNavigation(
  row: Pick<UsageReportRow, "key" | "dimensions">,
  group: UsageReportInput["group"],
  deviceID?: string,
): UsageRowNavigation | undefined {
  const dimension = row.dimensions
  if (dimension?.group === "provider") {
    return { kind: "drill-provider-models", label: "Models", providerID: dimension.providerID }
  }
  if (dimension?.group === "model-id") {
    return { kind: "drill-model-id", label: "By provider", modelID: dimension.modelID }
  }
  if (dimension?.group === "profile" && dimension.profileState === "recorded" && dimension.profile) {
    return { kind: "drill-profile", label: "Models", providerID: dimension.providerID, profile: dimension.profile }
  }
  if (group === "session" && isSessionID(row.key)) {
    return { kind: "open-session", label: "Open session", sessionID: row.key, href: sessionURL(row.key, deviceID) }
  }
  if (dimension?.group === "prompt" && dimension.anchor && isSessionID(dimension.anchor.sessionID)) {
    return { kind: "open-session", label: "Open session", sessionID: dimension.anchor.sessionID, href: sessionURL(dimension.anchor.sessionID, deviceID) }
  }
  if (dimension?.group === "task" && dimension.sessionID && isSessionID(dimension.sessionID)) {
    return { kind: "open-session", label: "Open task", sessionID: dimension.sessionID, href: sessionURL(dimension.sessionID, deviceID) }
  }
  if (group === "project" && row.key !== "global") {
    return { kind: "open-projects", label: "Open projects", projectKey: row.key, href: "/remote/projects" }
  }
  return undefined
}

export function usageTaskOwner(row: Pick<UsageReportRow, "owner">, deviceID?: string) {
  const owner = row.owner
  if (owner === undefined) return undefined
  return {
    sessionID: owner.sessionID,
    name: owner.title || owner.sessionID,
    href: owner.title !== undefined && isSessionID(owner.sessionID) ? sessionURL(owner.sessionID, deviceID) : undefined,
  }
}

export const MISSING_REPORT_RETRY_DELAYS_MS: readonly number[] = [250, 750, 2000]
export const REPORT_PREPARING_SETTLE_DELAYS_MS: readonly number[] = [...MISSING_REPORT_RETRY_DELAYS_MS, 9000, 9000, 9000, 9000, 9000, 9000, 9000]

export function usageTickRead(phases: readonly (string | undefined)[]) {
  return phases.includes("preparing") ? { reason: "settle" } as const : { reason: "reconnect", section: "quota" } as const
}

export function nextPreparingSettleDelay(attempt: number): number | undefined {
  if (attempt < 0 || attempt >= REPORT_PREPARING_SETTLE_DELAYS_MS.length) return undefined
  return REPORT_PREPARING_SETTLE_DELAYS_MS[attempt]
}

export function shouldRetainBreakdown(
  previous: { readonly scope: string; readonly input: { readonly group: UsageGroupPresentation } } | undefined,
  currentScope: string,
  currentGroup: UsageGroupPresentation,
  currentPhase: UsageSection<unknown>["phase"] | undefined,
): boolean {
  return (
    previous !== undefined &&
    previous.scope === currentScope &&
    previous.input.group === currentGroup &&
    currentPhase !== "unsupported" &&
    currentPhase !== "ready"
  )
}

export function rebindTodayFilters(
  filters: UsageFiltersPresentation,
  previousToday: { readonly from: number; readonly to: number },
  nextToday: { readonly from: number; readonly to: number },
): UsageFiltersPresentation {
  if (filters.range === "custom" && filters.from === previousToday.from && filters.to === previousToday.to) {
    return { ...filters, from: nextToday.from, to: nextToday.to }
  }
  return filters
}

export function usageRangeLabel(
  filters: UsageFiltersPresentation,
  todayBounds: { readonly from: number; readonly to: number },
): string {
  if (filters.range === "last7") return "Last 7 days"
  if (filters.range === "last30") return "Last 30 days"
  if (filters.range === "all") return "All retained"
  if (filters.from === todayBounds.from && filters.to === todayBounds.to) return "Today"
  return "Custom UTC"
}
