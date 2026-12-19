import { parseScreenNumber } from "./focus-context-model"
import type { UsageDockMetric, UsageDockRange } from "./usage-dock-model"
import type { UsageGroupPresentation } from "./usage-filter-model"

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
