import { expect, test } from "bun:test"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { buildUsageDockSeries, niceAxisCeiling, usageDockProjectRows } from "./usage-dock-model"
import { UsageDock } from "./usage-dock"
import { readDockReturn } from "./usage-period"
import type { UsageReport } from "./usage-model"

const now = Date.UTC(2026, 11, 19, 12, 0, 0)

const makeRow = (key: string, input: number, output: number, cost: number | undefined, priced = 1, unpriced = 0) => ({
  key,
  label: key,
  logical: priced + unpriced,
  physical: priced + unpriced,
  helpers: 0,
  continued: 0,
  fallback: 0,
  usageReportedRequests: priced + unpriced,
  tokens: { input, output, reasoning: 0, cache: { read: 0, write: 0 } },
  ...(cost === undefined ? {} : { cost }),
  costCoverage: { pricedRequests: priced, unpricedRequests: unpriced },
})

const dailyReport: UsageReport = {
  group: "day",
  rowCount: 7,
  total: {
    logical: 14,
    physical: 14,
    helpers: 0,
    continued: 0,
    fallback: 0,
    usageReportedRequests: 14,
    tokens: { input: 2_700_000, output: 310_000, reasoning: 0, cache: { read: 0, write: 0 } },
    cost: 145.5,
    costCoverage: { pricedRequests: 14, unpricedRequests: 0 },
  },
  rows: [
    makeRow("2026-12-13", 255_000, 31_000, 12.9),
    makeRow("2026-12-14", 341_000, 38_000, 18.2),
    makeRow("2026-12-15", 290_000, 32_000, 15.5),
    makeRow("2026-12-16", 468_000, 52_000, 25.7),
    makeRow("2026-12-17", 320_000, 35_000, 16.8),
    makeRow("2026-12-18", 553_000, 65_000, 30.24),
    makeRow("2026-12-19", 473_000, 57_000, 26.16),
  ],
}

const projectReport: UsageReport = {
  group: "project",
  rowCount: 2,
  total: dailyReport.total,
  rows: [
    makeRow("proj_ycoding", 1_944_000, 223_200, 104.76),
    makeRow("proj_design", 756_000, 86_800, 40.74),
  ],
}

test("7-day and 4-week series aggregate real daily input, output and cost without fabricating missing buckets", () => {
  const seven = buildUsageDockSeries(dailyReport, "7d", "tokens", now, "UTC")
  expect(seven.bars).toHaveLength(7)
  expect(seven.totalInput).toBe(2_700_000)
  expect(seven.totalOutput).toBe(310_000)
  expect(seven.totalTokens).toBe(3_010_000)
  expect(seven.totalCost).toBeCloseTo(145.5, 4)
  expect(seven.axisLimit).toBe(700_000)

  const fourWeeks = buildUsageDockSeries(dailyReport, "4w", "cost", now, "UTC")
  expect(fourWeeks.bars.map((bar) => bar.label)).toEqual(["W1", "W2", "W3", "W4"])
  expect(fourWeeks.bars[3]!.cost).toBeCloseTo(145.5, 4)
  expect(fourWeeks.bars[0]!.requests).toBe(0)
  expect(fourWeeks.bars[0]!.cost).toBeUndefined()
  expect(niceAxisCeiling(0, "tokens")).toBe(100)
  expect(niceAxisCeiling(145.5, "cost")).toBe(150)
})

test("the axis fits small spend and small token counts, so their bars can be seen", () => {
  expect(niceAxisCeiling(0.15, "cost")).toBeCloseTo(0.15, 10)
  expect(niceAxisCeiling(0.004, "cost")).toBeCloseTo(0.004, 10)
  expect(niceAxisCeiling(7.2, "cost")).toBe(8)
  expect(niceAxisCeiling(1, "tokens")).toBe(2)
  expect(niceAxisCeiling(3_500, "tokens")).toBe(4_000)
  expect(niceAxisCeiling(96_000, "tokens")).toBe(100_000)
  const small = buildUsageDockSeries({ ...dailyReport, rows: [makeRow("2026-12-19", 900, 100, 0.15)] }, "7d", "cost", now, "UTC")
  expect(Math.max(...small.bars.map((bar) => bar.value)) / small.axisLimit).toBeGreaterThan(0.9)
})

test("project rows come only from real project report rows and never fabricate percentage splits", () => {
  expect(usageDockProjectRows(undefined, "tokens")).toEqual([])
  const rows = usageDockProjectRows(projectReport, "cost")
  expect(rows).toEqual([
    { key: "proj_ycoding", label: "proj_ycoding", tokens: 2_167_200, tokensMeasured: true, cost: 104.76, valueText: "$104.76" },
    { key: "proj_design", label: "proj_design", tokens: 842_800, tokensMeasured: true, cost: 40.74, valueText: "$40.74" },
  ])
})

const renderDock = (props: Parameters<typeof UsageDock>[0], state: Partial<RemoteStoreState> = {}) => {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
  try {
    store.container.setState((current) => ({ ...current, ...state }))
    return renderToString((): JSX.Element => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}><UsageDock {...props} /></RemoteProvider>)
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}


test("expanded quota reports every account window, stale observation and reset without borrowing local spend", () => {
  const provider = { providerID: "openai", label: "OpenAI", profile: "Work", source: "provider_api", stability: "stable", status: "stale", updatedAt: now - 180_000, message: "Timed out", windows: [
    { id: "hour", label: "Hourly", unit: "percent", used: 15, resetAt: now + 3600_000 },
    { id: "week", label: "Weekly credits", unit: "usd", remaining: 12.5, limit: 30 },
    { id: "unlimited", label: "Chat", unit: "requests", unlimited: true, used: 1, limit: 1 },
  ] } as const
  const html = renderDock({ initialOpenQuota: true, now, timeZone: "UTC", providers: [provider, { ...provider, source: "local_session", label: "Local spend" }] })
  for (const label of ["Work", "85% left", "Hourly", "Resets", "Weekly credits", "$12.50", "$30.00", "Unlimited", "stale", "Timed out", "Last success", "3m ago"]) expect(html).toContain(label)
  expect(html).not.toContain("Local spend")
  expect(html).not.toMatch(/\b0% left/)
})

test("Back to the usage summary restores the range, metric and open quotas the drilldown left", () => {
  const previousHistory = Object.getOwnPropertyDescriptor(globalThis, "history")
  const left = { screen: 16, path: "/remote/session", range: "4w", metric: "cost", quotasOpen: false } as const
  Object.defineProperty(globalThis, "history", { configurable: true, value: { state: { usageDock: left }, replaceState(state: unknown) { this.state = state as typeof this.state } } })
  try {
    const html = renderDock({ returnScreen: 16, initialRange: "7d", initialMetric: "tokens", now, timeZone: "UTC" })
    expect(html).toMatch(/aria-pressed="true"[^>]*>Cost</)
    expect(html).toMatch(/aria-pressed="true"[^>]*>4 weeks</)
    const other = renderDock({ returnScreen: 17, initialRange: "7d", initialMetric: "tokens", now, timeZone: "UTC" })
    expect(other).toMatch(/aria-pressed="true"[^>]*>Tokens</)
  } finally {
    if (previousHistory) Object.defineProperty(globalThis, "history", previousHistory)
    else Reflect.deleteProperty(globalThis, "history")
  }
  expect(readDockReturn({ usageDock: left })).toEqual(left)
  expect(readDockReturn({ usageDock: { ...left, range: "year" } })).toBeUndefined()
  expect(readDockReturn(null)).toBeUndefined()
})

test("a restored view is taken once, so a later reopen or Back keeps newer choices and other history state", () => {
  const previousHistory = Object.getOwnPropertyDescriptor(globalThis, "history")
  const left = { screen: 16, path: "/remote/session", range: "4w", metric: "cost", quotasOpen: false } as const
  const history = { state: { settingsSession: "kept", usageDock: left } as object, replaceState(state: object) { this.state = state } }
  Object.defineProperty(globalThis, "history", { configurable: true, value: history })
  try {
    const back = renderDock({ returnScreen: 16, initialRange: "7d", initialMetric: "tokens", now, timeZone: "UTC" })
    expect(back).toMatch(/aria-pressed="true"[^>]*>4 weeks</)
    expect(history.state).toEqual({ settingsSession: "kept" })
    expect(readDockReturn(history.state)).toBeUndefined()
    const reopened = renderDock({ returnScreen: 16, initialRange: "7d", initialMetric: "tokens", now, timeZone: "UTC" })
    expect(reopened).toMatch(/aria-pressed="true"[^>]*>7 days</)
    expect(reopened).toMatch(/aria-pressed="true"[^>]*>Tokens</)
  } finally {
    if (previousHistory) Object.defineProperty(globalThis, "history", previousHistory)
    else Reflect.deleteProperty(globalThis, "history")
  }
})

test("a partially priced project and its period bar disclose missing prices", () => {
  const report = { ...dailyReport, rows: [makeRow("2026-12-19", 50, 12, 4, 1, 2)] }
  expect(usageDockProjectRows(report, "cost")[0]?.valueText).toContain("2 unpriced")
  const html = renderDock({ dailyReport: report, now, initialMetric: "cost", timeZone: "UTC" })
  expect(html).toMatch(/aria-label="Sat · \$4.00 \(2 unpriced\)"/)
})

test("UsageDock defaults to Tokens and 7 days, and supports Spend & quotas mode", () => {
  const tokensHtml = renderDock({ initialRange: "7d", initialMetric: "tokens" })
  expect(tokensHtml).toContain("All reports")
  expect(tokensHtml).toContain("7 days")
  expect(tokensHtml).toContain("4 weeks")
  expect(tokensHtml).toContain("Total tokens")
  expect(tokensHtml).toContain("Tokens")
  expect(tokensHtml).toContain("Cost")
  expect(tokensHtml).toContain("Provider quotas")
  expect(tokensHtml).toContain("By project")
  expect(tokensHtml).toContain("Context window")

  const spendHtml = renderDock({ initialRange: "4w", initialMetric: "cost", initialOpenQuota: true })
  expect(spendHtml).toContain("Total spend")
  expect(spendHtml).toContain("W1")
  expect(spendHtml).toContain("W4")
})

test("UsageDock distinguishes unknown or unreported totals from measured zero and keeps unknown quotas distinct", () => {
  const missingTokens: UsageReport = {
    group: "day",
    rowCount: 1,
    total: {
      logical: 2,
      physical: 2,
      helpers: 0,
      continued: 0,
      fallback: 0,
      usageReportedRequests: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
      costCoverage: { pricedRequests: 0, unpricedRequests: 2 },
    },
    rows: [makeRow("2026-12-19", 0, 0, undefined, 0, 2)],
  }
  const missingRow = { ...missingTokens.rows[0]!, usageReportedRequests: 0 }
  const unreportedReport: UsageReport = { ...missingTokens, rows: [missingRow] }

  const unreportedSeries = buildUsageDockSeries(unreportedReport, "7d", "tokens", now, "UTC")
  expect(unreportedSeries.hasReport).toBe(true)
  expect(unreportedSeries.tokensMeasured).toBe(false)
  expect(unreportedSeries.bars[6]!.tokensMeasured).toBe(false)

  const emptySeries = buildUsageDockSeries(undefined, "7d", "tokens", now, "UTC")
  expect(emptySeries.hasReport).toBe(false)
  expect(emptySeries.tokensMeasured).toBe(false)

  const zeroMeasured: UsageReport = {
    ...missingTokens,
    rows: [makeRow("2026-12-19", 0, 0, 0, 1, 0)],
  }
  const zeroSeries = buildUsageDockSeries(zeroMeasured, "7d", "tokens", now, "UTC")
  expect(zeroSeries.tokensMeasured).toBe(true)
  expect(zeroSeries.totalTokens).toBe(0)
  expect(zeroSeries.totalCost).toBe(0)

  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
  try {
    const unreportedHtml = renderToString((): JSX.Element => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <UsageDock
          initialRange="7d"
          initialMetric="tokens"
          dailyReport={unreportedReport}
          providers={[{
            providerID: "openai",
            label: "OpenAI",
            source: "provider_api",
            stability: "stable",
            status: "available",
            updatedAt: now,
            windows: [{ id: "w1", label: "Daily", unit: "requests" }],
          }]}
          now={now}
          timeZone="UTC"
          onRefreshQuotas={() => {}}
        />
      </RemoteProvider>
    ))
    expect(unreportedHtml).toContain("No token counts")
    expect(unreportedHtml).toContain("usage-dock__quota-fill--unknown")
    expect(unreportedHtml).toContain("Refresh quotas")
    expect(unreportedHtml).not.toContain('width:0%">')
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
})

test("UsageDock CSS avoids unconditional zero-bar height and ships v3 scaleY bar animation with reduced-motion guard", async () => {
  const css = await Bun.file(`${import.meta.dir}/usage-dock.css`).text()
  const barRule = css.match(/\.usage-dock__bar\s*\{[^}]*\}/)?.[0] ?? ""
  expect(barRule).not.toContain("min-block-size: 2px")
  expect(css).toContain("@keyframes usage-dock-bar-grow")
  expect(css).toContain("transform-origin: bottom")
  expect(css).toContain("prefers-reduced-motion: reduce")
  expect(css).toMatch(/animation:\s*none/)
})

test("partial pricing tracks exact priced and unpriced request counts without ambiguous wording", () => {
  const partial: UsageReport = {
    group: "day",
    rowCount: 2,
    total: dailyReport.total,
    rows: [
      makeRow("2026-12-18", 100_000, 10_000, 5.25, 2, 0),
      makeRow("2026-12-19", 50_000, 5_000, undefined, 0, 1),
    ],
  }
  const series = buildUsageDockSeries(partial, "7d", "cost", now, "UTC")
  expect(series.anyPriced).toBe(true)
  expect(series.allPriced).toBe(false)
  expect(series.pricedRequests).toBe(2)
  expect(series.unpricedRequests).toBe(1)
  expect(series.totalCost).toBeCloseTo(5.25, 4)

  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Must not connect") } })
  try {
    const html = renderToString((): JSX.Element => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <UsageDock initialRange="7d" initialMetric="cost" dailyReport={partial} now={now} timeZone="UTC" />
      </RemoteProvider>
    ))
    expect(html).toContain("$5.25")
    expect(html).toContain("1 unpriced")
    expect(html.toLowerCase()).not.toContain("incomplete")
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
})

test("a Global aggregate is not a project and a real project keeps its opaque key", () => {
  const rows = [{ ...makeRow("global", 123, 100, 2), label: "Every workspace" }, { ...makeRow("opaque::team/7", 10, 20, 3), label: "Studio" }]
  expect(usageDockProjectRows({ ...projectReport, rows }, "tokens").map(row => [row.key, row.label])).toEqual([["opaque::team/7", "Studio"]])
})

test("spend made outside any project shows under By project as a figure that opens nothing", () => {
  const outside = { ...projectReport, rows: [{ ...makeRow("global", 900, 100, 0.15), label: "Global (no project)" }] }
  const html = renderDock({ initialRange: "7d", initialMetric: "cost", dailyReport, projectReport: outside, providers: [], now, timeZone: "UTC" })
  expect(html).toContain("Outside a project")
  expect(html).toContain("$0.15")
  expect(html).not.toContain("No project usage rows")
  expect(html).not.toContain('class="usage-dock__project-btn"')
})

test("cache accounting: all five token categories contribute once to daily, weekly and project totals", () => {
  const row = { ...makeRow("2026-12-19", 60, 11, 1, 2), physical: 3, cacheReadReported: true,
    tokens: { input: 60, output: 11, reasoning: 2, cache: { read: 25, write: 8 } } }
  for (const [cacheWriteReported, expected] of [[false, "≥106"], [true, "106"], [undefined, "106"]] as const) {
    const entry = { ...row, cacheWriteReported }
    const report = { ...dailyReport, rows: [entry], total: entry, rowCount: 1 }
    for (const range of ["7d", "4w"] as const) {
      const series = buildUsageDockSeries(report, range, "tokens", now, "UTC")
      expect(series).toMatchObject({ totalInput: 93, totalOutput: 13, totalTokens: 106 })
      const html = renderDock({ initialRange: range, initialMetric: "tokens", dailyReport: report, providers: [], now, timeZone: "UTC" })
      expect(html).toContain(`aria-label="${range === "7d" ? "Sat" : "W4"} · ${expected}"`)
      const headline = html.match(/class="usage-dock__total"[^>]*>([\s\S]+?)<\/div>/)?.[1].replace(/<[^>]*>/g, "")
      expect(headline).toBe(`Total tokens${expected}`)
      expect(html).not.toContain("2/3 reported")
    }
    expect(usageDockProjectRows(report, "tokens")[0]?.valueText).toBe(expected)
  }
  const cacheOnly = { ...row, usageReportedRequests: 0, cacheReadReported: false, cacheWriteReported: false,
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 12, write: 8 } } }
  const only = { ...dailyReport, rows: [cacheOnly], total: cacheOnly, rowCount: 1 }
  const html = renderDock({ initialRange: "7d", initialMetric: "tokens", dailyReport: only, providers: [], now, timeZone: "UTC" })
  expect(html).toContain("Cache read ≥12 · write ≥8")
  expect(html).not.toContain("≥20")
  expect(html).not.toContain("No token counts reported")
})
