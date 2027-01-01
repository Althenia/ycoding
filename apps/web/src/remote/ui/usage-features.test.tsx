import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { createRemoteSession } from "../context"
import { UsageSectionFeedback } from "./usage-sections"
import { readFeatureReport } from "@ycoding-ai/remote"
import { FeatureReceipt, UsageFeatures } from "./usage-features"
import { selectFeatures } from "./usage-feature-model"

test("an unopened machine has no feature verdict, zero cost or unscoped retry", () => {
  const session = createRemoteSession()
  const options = session.queries.usageStage(undefined)
  const stage = session.store.queryClient.getQueryData(options.queryKey)
  const connected = session.store.state().transport.kind === "open"
  const html = renderToString(() => <UsageSectionFeedback state={stage?.overview} connected={connected}
    label="feature comparisons" offline="Connect to a machine to see feature comparisons." />).replaceAll("<!--!$-->", "")
  const features = renderToString(() => <UsageFeatures state={stage?.overview} connected={connected} consent={session.store.state().telemetryConsent} />).replaceAll("<!--!$-->", "")
  session.store.dispose()
  expect(stage).toBeUndefined()
  expect(connected).toBe(false)
  expect(html).toContain("Connect to a machine to see feature comparisons.")
  expect(html).toContain('role="status"')
  expect(html).not.toMatch(/\$|<button|<svg|improved|regressed|no observations/i)
  expect(features).toContain(html)
  expect(features).not.toMatch(/\$|<button|<svg|improved|regressed|no observations|data-feature-id/i)
})

test("the Usage overview exposes feature comparison without opening More or changing report controls", async () => {
  const page = await Bun.file(new URL("./usage.tsx", import.meta.url)).text()
  const overview = page.slice(page.indexOf('<section class="usage-spend"'), page.indexOf('<summary>More</summary>', page.indexOf('<section class="usage-spend"')))
  expect(page).toContain('<summary>Range and reports</summary>')
  expect(page).toContain('<summary>Filters and grouping</summary>')
  expect(overview.includes("<UsageFeatures")).toBe(true)
  expect(page.match(/<UsageFeatures\b/g)).toHaveLength(1)
  expect(overview).toContain('reports(), "reconnect", "overview"')
})

test("feature rows use the Usage container, touch targets and ledger typography in both layouts", async () => {
  const css = await Bun.file(new URL("./usage-features.css", import.meta.url)).text()
  expect(css).toMatch(/@container \(max-width: 767px\) \{[\s\S]*?\.usage-features__row \{ grid-template-columns: minmax\(0, 1fr\) var\(--yc-space-4\);/)
  expect(css).toMatch(/\.usage-features__row \{[^}]*min-block-size: var\(--yc-hit-min\)/)
  expect(css).toMatch(/\.usage-features__row strong,[^{]*\{[^}]*var\(--yc-font-sans\)[^}]*tabular-nums/)
  expect(css).toMatch(/\.usage-features__row small,[^{]*\{[^}]*var\(--yc-font-mono\)/)
  expect(css).not.toMatch(/animation|transition|white-space: nowrap|--yc-accent-ink|overflow: hidden/)
})

test("only feature comparison and its receipt raise their line height with enlarged type", async () => {
  const sheet = await readStylesheet("../remote/ui/usage-features.css")
  for (const name of [".usage-features__controls .button", ".usage-features__summary strong", ".usage-features__note", ".usage-features__row small", ".usage-features__row strong", ".feature-receipt", ".feature-receipt__source", ".feature-receipt h3", ".feature-facts dt", ".feature-facts dd", ".feature-trend li", ".feature-trend time"]) {
    const rule = declarationsWhere(sheet, (item) => item.header.split(",").some((selector) => selector.trim() === name))
    expect(rule["line-height"] ?? rule.font, name).toMatch(/max\(var\(--yc-leading-[a-z0-9]+\), calc\(1em \* 4 \/ 3\)\)/)
  }
  for (const rule of sheet.rules) {
    for (const item of rule.header.split(",")) expect(item.trim()).toMatch(/^\.(usage-features|feature-receipt|feature-facts|feature-trend)(?:\b|__)/)
  }
})

test("a published Learning comparison keeps its policy decision, unit and uncertainty without claiming a live change", () => {
  const discovery = {
    id: "learning.discovery", label: "Compare isolated source checks", version: 1, coverage: "instrumented",
    status: "insufficient_evidence", basis: "local_paired", unit: "source_check", taskClass: "committed_source_checks",
    observations: 7, attempted: 7, verified: 6, failed: 1,
    receipt: "Learning · Retained incumbent; next abstain. Isolated Git only. No live change.",
    uncertainty: "One untouched evaluation task per policy; no general benefit established.",
  }
  const published = {
    scope: "backend", status: "insufficient_evidence", collection: "enabled", revision: "unit-test", asOf: 12, legacy: 0, unknown: 0,
    rows: [discovery, { id: "service.harness", label: "Harness² guidance", version: 1, coverage: "instrumented", basis: "observational",
      unit: "logical_request", status: "no_observations", receipt: "No observations." }],
  }
  const report = readFeatureReport(published, published.revision, published.asOf)!
  const rows = selectFeatures(report.rows, { family: "harness" }, "label", "asc")
  expect(rows.map(item => item.id)).toEqual(["learning.discovery", "service.harness"])
  const render = (index: number) => renderToString(() => <FeatureReceipt report={report} row={rows[index]!} />).replaceAll("<!--!$-->", "")
  const html = render(0)
  for (const expected of [discovery.receipt, discovery.uncertainty, "Insufficient evidence", "Source check", "learning.discovery · v1",
    "<dt>Observations</dt><dd>7</dd>", "<dt>Verified</dt><dd>6</dd>", "<dt>Failed</dt><dd>1</dd>"]) expect(html).toContain(expected)
  expect(html).not.toMatch(/Policy decisions and holdout results are not included|improved|regressed|\$0/)
  expect(render(1)).toContain("Policy decisions and holdout results are not included in this receipt.")
  expect(readFeatureReport(published, "other-scope", published.asOf)).toBeUndefined()
  expect(readFeatureReport({ ...published, rows: [discovery, discovery] }, published.revision, published.asOf)).toBeUndefined()
})
