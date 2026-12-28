import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { taskDurationText, type UsageReportRow } from "./usage-model"
import { UsageReportSummary, activityValue, summaryCards } from "./usage-report-summary"

const tokens = { input: 900, output: 100, reasoning: 0, cache: { read: 0, write: 0 } }
const row = (label: string, patch: Record<string, unknown>) => ({ key: label, label, logical: 2, physical: 3, usageReportedRequests: 2, tokens, ...patch }) as unknown as UsageReportRow

test("an unreported cost or token count reads as not reported, never zero", () => {
  const silent = row("Silent", { usageReportedRequests: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } })
  expect(activityValue(silent, "tokens").value).toBeUndefined()
  expect(activityValue(silent, "cost").value).toBeUndefined()
  expect(activityValue(silent, "tokens").text).toBe("not reported")
  expect(activityValue(silent, "requests").text).toBe("3 requests")
  expect(activityValue(row("Gemini", {}), "tokens").text).toBe("1,000 tokens")
})

test("a task's duration reads as finished, still running or not reported", () => {
  const done = row("Done", { duration: { milliseconds: 3_900_000, running: false, resumed: false } })
  const busy = row("Busy", { duration: { milliseconds: 65_000, running: true, resumed: false } })
  const untimed = row("Untimed", {})
  expect(taskDurationText(done)).toBe("1h 05m")
  expect(taskDurationText(busy)).toBe("1m 05s so far, running")
  expect(taskDurationText(row("Again", { duration: { milliseconds: 65_000, running: false, resumed: true } }))).toBe("1m 05s, resumed, includes idle time")
  expect(taskDurationText(untimed)).toBe("not reported")
  expect(summaryCards("Task", [busy, done, untimed], row("Total", {}), 3)[1]).toEqual({ label: "Longest", value: "1h 05m" })
  expect(summaryCards("Task", [done], row("Total", {}), 40)[1]).toEqual({ label: "Longest", value: "not reported" })
  expect(summaryCards("Task", [untimed], row("Total", {}), 1)[1]).toEqual({ label: "Longest", value: "not reported" })
})

test("a report shows two summary cards, an Activity card with three measures and one bar per row", () => {
  const html = renderToString(() => <UsageReportSummary group="Model" rows={[row("Gemini", {}), row("Local", {})]} total={row("Total", {})} rowCount={7} metric="requests" onMetric={() => {}} label={(item) => item.label} />)
  expect(html).toContain("Top model")
  expect(html).toContain("Profiles")
  expect(html).toContain("not reported")
  expect(html).not.toContain("$0.00")
  for (const name of ["Activity", "Tokens", "Cost", "Requests", 'aria-label="Gemini: 3 requests"', 'aria-label="Local: 3 requests"']) expect(html).toContain(name)
})

test("the page is titled by its report and keeps range, views and filters behind one control each", async () => {
  const page = await Bun.file(new URL("./usage.tsx", import.meta.url)).text()
  expect(page).toContain('<p class="usage-head__eyebrow">Usage reports</p>')
  expect(page).toContain("<summary>Range and reports</summary>")
  expect(page).toContain("<summary>Filters and grouping</summary>")
  expect(page).toContain("<UsageReportSummary")
})

test("each report names its two cards and never turns a missing figure into zero", () => {
  const total = row("Total", { usageReportedRequests: 0 })
  const shown = (group: string, count: number) => summaryCards(group, [], total, count).map((card) => `${card.label}:${card.value}`)
  expect(shown("Session", 4)).toEqual(["Sessions:4", "Requests:3"])
  expect(shown("Project", 2)).toEqual(["Projects:2", "Requests:3"])
  expect(shown("Agent", 3)).toEqual(["Subagents:3", "Requests:3"])
  expect(shown("Month", 0)).toEqual(["Monthly spend:not reported", "Requests:3"])
  expect(summaryCards("Hour", [row("2020-01-05T07:00 UTC", { physical: 2 })], total, 1)[0]).toEqual({ label: "Busiest hour", value: "Jan 5 07:00" })
  expect(summaryCards("Hour", [row("15:00", { physical: 241 })], total, 1).map((card) => `${card.label}:${card.value}`)).toEqual(["Busiest hour:15:00", "Peak requests:241"])
})

test("every breakdown row starts with the activity mark", async () => {
  const page = await Bun.file(new URL("./usage.tsx", import.meta.url)).text()
  expect(page.match(/<strong class="usage-mobile-row__name"><Icon name="usage" size=\{16\} \/>/g)?.length).toBe(2)
})

test("an hourly row reads as its time, with the day only when it is not today", async () => {
  const { reportLabel } = await import("./usage-model")
  const now = Date.UTC(2026, 11, 26, 9, 30)
  const label = (value: string) => reportLabel({ key: value, label: value }, "hour", now)
  expect(label("2026-12-26T07:00 UTC")).toBe("07:00")
  expect(label("2026-12-25T07:00 UTC")).toBe("Dec 25 07:00")
  expect(label("2026-12-26T16:00 +07:00")).toBe("16:00")
  expect(label("2026-12-25T23:00 -11:00")).toBe("23:00")
  expect(label("2026-13-42T08:00 UTC")).toBe("2026-13-42T08:00 UTC")
  expect(label("Gemini")).toBe("Gemini")
  expect(reportLabel({ key: "d", label: "2026-12-26T07:00 UTC" }, "day", now)).toBe("2026-12-26T07:00 UTC")
})

test("the two summary figures are drawn as two bordered cards, label over figure", async () => {
  const { declarationsWhere, readStylesheet } = await import("../../styles/css-rules")
  const sheet = await readStylesheet("../remote/ui/usage.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".usage-summary .usage-tile")).toMatchObject({ display: "block", border: "var(--yc-border-width) solid var(--yc-line-divider)", "border-radius": "var(--yc-radius-card)", background: "var(--yc-plane-sheet)" })
})

test("cache accounting: Activity qualifies the total, never an independently reported cache read", () => {
  const entry = row("Model", { cacheReadReported: true, cacheWriteReported: false,
    tokens: { input: 60, output: 11, reasoning: 2, cache: { read: 25, write: 8 } } })
  expect(activityValue(entry, "tokens")).toEqual({ value: 106, text: "≥106 tokens" })
  expect(summaryCards("Prompt", [entry], entry, 1)[1].value).toBe("25")
  expect(activityValue({ ...entry, usageReportedRequests: 0 }, "tokens")).toEqual({ text: "not reported" })
  const zero = row("Zero", { tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, cacheReadReported: true, cacheWriteReported: true })
  const html = renderToString(() => <UsageReportSummary group="Model" rows={[zero]} total={zero} rowCount={1} metric="tokens" onMetric={() => {}} label={(item) => item.label} />)
  expect(html).toContain('aria-label="Zero: 0 tokens"')
  expect(html).not.toContain("No token counts reported")
  expect(html).not.toContain("NaN")
})

const dailyCost = (rows: readonly UsageReportRow[], total: UsageReportRow, rowCount = rows.length) =>
  renderToString(() => <UsageReportSummary group="Day" rows={rows} total={total} rowCount={rowCount} metric="cost" onMetric={() => {}} label={(item) => item.label} />)

test("daily pricing distinguishes unpriced requests, missing data and an empty report from free usage", () => {
  const unpriced = row("2026-12-27", { usageReportedRequests: 1, costCoverage: { pricedRequests: 0, unpricedRequests: 2 } })
  const missing = row("2026-12-26", {})
  const empty = row("Total", { logical: 0, physical: 0, usageReportedRequests: 0, costCoverage: { pricedRequests: 0, unpricedRequests: 0 } })
  const html = dailyCost([unpriced], unpriced)
  for (const report of [dailyCost([], empty), dailyCost([missing], missing)]) {
    expect(report.replace(/<[^>]+>/g, "")).toContain("Daily averagenot reported")
    expect(report).not.toMatch(/\$|NaN|Infinity/)
  }
  expect(html.replace(/<[^>]+>/g, "")).toContain("Daily averageNo prices for these 2 requests")
  expect(html).not.toContain("$0.00")
})

test("daily pricing preserves a measured zero in the average and the accessible activity chart", () => {
  const free = row("2026-12-27", { cost: 0, costProvenance: "recorded", costCoverage: { pricedRequests: 2, unpricedRequests: 0 } })
  const html = dailyCost([free], free)
  expect(html.replace(/<[^>]+>/g, "")).toContain("Daily average$0.00")
  expect(html).not.toMatch(/No cost reported|NaN|Infinity/)
  expect(html).toContain('aria-label="2026-12-27: $0.00"')
})

test("daily pricing uses all filtered days and keeps partial, estimated and coverage-free amounts distinct", () => {
  const day = row("2026-12-27", { cost: 1, costProvenance: "recorded", costCoverage: { pricedRequests: 2, unpricedRequests: 0 } })
  const average = (price: Partial<UsageReportRow>) => dailyCost([day], row("Total", { logical: 6, physical: 9, ...price }), 3).replace(/<[^>]+>/g, "")
  expect(average({ cost: 9, costProvenance: "recorded" })).toContain("Daily average$3.00Most active2026-12-27")
  expect(average({ cost: 7.5, costProvenance: "recorded", costCoverage: { pricedRequests: 4, unpricedRequests: 2 } })).toContain("Daily average$2.50 recorded")
  expect(average({ cost: 9, costProvenance: "current_catalog", costCoverage: { pricedRequests: 6, unpricedRequests: 0 } })).toContain("Daily average$3.00 estimated")
})

test("daily pricing keeps a partly priced zero distinct from an entirely free day", () => {
  const free = row("2026-12-26", { cost: 0, costProvenance: "recorded", costCoverage: { pricedRequests: 2, unpricedRequests: 0 } })
  const unpriced = row("2026-12-27", { costCoverage: { pricedRequests: 0, unpricedRequests: 2 } })
  const total = row("Total", { logical: 4, physical: 6, cost: 0, costProvenance: "recorded", costCoverage: { pricedRequests: 2, unpricedRequests: 2 } })
  const html = dailyCost([free, unpriced], total)
  expect(html.replace(/<[^>]+>/g, "")).toContain("Daily average$0.00 recorded")
  expect(html).toContain('aria-label="2026-12-26: $0.00"')
  expect(html).toContain('aria-label="2026-12-27: No prices for these 2 requests"')
})
