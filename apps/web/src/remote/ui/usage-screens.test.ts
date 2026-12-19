import { expect, test } from "bun:test"
import { resolveUsageDockScreen, resolveUsageScreen, USAGE_SCREEN_VIEWS } from "./usage-screens"

test("USAGE_SCREEN_VIEWS maps every v3 report ID 117..129 to its exact view, heading and group", () => {
  expect(USAGE_SCREEN_VIEWS.map((entry) => entry.screen)).toEqual([
    117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129,
  ])
  expect(resolveUsageScreen(117)).toEqual({
    screen: 117,
    view: "Overview",
    headingID: "usage-spend-title",
    title: "Usage overview",
    description: "Latest complete projections, cached totals and measured vs. estimated values.",
  })
  expect(resolveUsageScreen(118)).toEqual({
    screen: 118,
    view: "Models",
    headingID: "usage-breakdown-title",
    title: "Models",
    description: "Compare provider, model, effort and profile usage for the chosen period.",
    group: "model",
  })
  expect(resolveUsageScreen(119)?.group).toBe("day")
  expect(resolveUsageScreen(120)?.group).toBe("hour")
  expect(resolveUsageScreen(121)?.group).toBe("month")
  expect(resolveUsageScreen(122)?.group).toBe("session")
  expect(resolveUsageScreen(123)?.group).toBe("project")
  expect(resolveUsageScreen(124)).toEqual({
    screen: 124,
    view: "Stats",
    headingID: "usage-stats-title",
    title: "Performance stats",
    description: "Latency, throughput and cache utilization over the chosen window.",
  })
  expect(resolveUsageScreen(125)?.group).toBe("agent")
  expect(resolveUsageScreen(126)?.group).toBe("prompt")
  expect(resolveUsageScreen(127)?.group).toBe("task")
  expect(resolveUsageScreen(128)).toEqual({
    screen: 128,
    view: "Incidents",
    headingID: "incidents-title",
    title: "Model incidents",
    description: "Failures grouped by model and agent with evidence and eligible retries.",
  })
  expect(resolveUsageScreen(129)).toEqual({
    screen: 129,
    view: "Usage",
    headingID: "usage-allowances",
    title: "Provider limits",
    description: "Account quota windows, reset times, profiles, last success and refresh.",
  })
})

test("resolveUsageScreen rejects 0, negative, fractional, non-numeric and out-of-range details", () => {
  for (const invalid of [0, -1, 15, 16, 17, 116, 130, 117.5, Number.NaN, Number.POSITIVE_INFINITY, "117", null, undefined, {}]) {
    expect(resolveUsageScreen(invalid)).toBeUndefined()
  }
})

test("resolveUsageDockScreen maps 16 to Tokens/7d closed and 17 to Cost/4w quotas open", () => {
  expect(resolveUsageDockScreen(16)).toEqual({ range: "7d", metric: "tokens", quotasOpen: false })
  expect(resolveUsageDockScreen(17)).toEqual({ range: "4w", metric: "cost", quotasOpen: true })
  expect(resolveUsageDockScreen(14)).toBeUndefined()
  expect(resolveUsageDockScreen(117)).toBeUndefined()
  expect(resolveUsageDockScreen("16")).toBeUndefined()
})

test("all 13 report entries carry distinct titles and descriptions for v3 parity", () => {
  const titles = new Set(USAGE_SCREEN_VIEWS.map((entry) => entry.title))
  const descriptions = new Set(USAGE_SCREEN_VIEWS.map((entry) => entry.description))
  expect(titles.size).toBe(13)
  expect(descriptions.size).toBe(13)
  for (const entry of USAGE_SCREEN_VIEWS) {
    expect(entry.title.length).toBeGreaterThan(0)
    expect(entry.description.length).toBeGreaterThan(0)
  }
})
