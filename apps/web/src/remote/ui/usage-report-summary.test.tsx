import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import type { UsageReportRow } from "./usage-model"
import { UsageReportSummary, activityValue } from "./usage-report-summary"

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

test("a report shows two summary cards, an Activity card with three measures and one bar per row", () => {
  const html = renderToString(() => <UsageReportSummary group="Model" rows={[row("Gemini", {}), row("Local", {})]} total={row("Total", {})} rowCount={7} metric="requests" onMetric={() => {}} label={(item) => item.label} />)
  expect(html).toContain("Models")
  expect(html).toContain("Estimated cost")
  expect(html).toContain("Cost not reported")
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
