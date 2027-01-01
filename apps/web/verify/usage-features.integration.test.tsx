import { expect, test } from "bun:test"
import { remotePayloadCodecs } from "@ycoding-ai/remote"
import { readWireMessage, writeWireMessage } from "@ycoding-ai/remote/wire"
import { renderToString } from "solid-js/web"
import { createRemoteSession } from "../src/remote/context"
import { readUsageOverview } from "../src/remote/queries"
import { FeatureReceipt, UsageFeatures } from "../src/remote/ui/usage-features"
import { featureTokenBound, selectFeatures } from "../src/remote/ui/usage-feature-model"
import { settleUsageSection } from "../src/remote/ui/usage-model"
import { decodeNumber, decodeRecord, decodeString } from "./cdp"

const codec = remotePayloadCodecs.get("usage.dashboard")!.result
const wire = (data: unknown) => {
  const bytes = codec.encode(writeWireMessage(codec.schema, { data }))
  const decoded = readWireMessage(codec.schema, codec.decode(bytes))
  return decodeRecord(decodeRecord(decoded).data)
}

test("the empty Rust usage.dashboard publication on stdin survives v5, staging, sorting and the Harness² receipt", async () => {
  if (process.stdin.isTTY) throw new Error("Pipe the empty Rust usage.dashboard publication into this check.")
  const source = decodeRecord(await Bun.stdin.json())
  const data = wire(source)
  expect(data.status).toBe("ready")
  expect(decodeRecord(data.summary).logical).toBe(0)
  expect(decodeRecord(data.features).status).toBe("no_observations")
  expect(decodeRecord(data.features).collection).toBe("undecided")
  expect(Bun.deepEquals(data.features, source.features)).toBe(true)
  const state = readUsageOverview(data)
  expect(data.features).toEqual(state?.data?.features)
  const report = state!.data!.features!
  const local = createRemoteSession()
  const unopened = local.store.state()
  const privateView = renderToString(() => <UsageFeatures state={state} connected={unopened.transport.kind === "open"} consent={unopened.telemetryConsent} />)
  local.store.dispose()
  expect(privateView).not.toContain("data-feature-id")
  expect(privateView).not.toContain(report.revision)
  expect(privateView).not.toContain("<button")
  expect(data.revision).toBe(report.revision)
  expect(data.asOf).toBe(report.asOf)
  expect(settleUsageSection(state, readUsageOverview(wire(source))!).data?.features).toEqual(report)
  const html = renderToString(() => <UsageFeatures state={state} connected />).replaceAll("<!--!$-->", "")
  expect(html).toContain("Feature comparison")
  expect(html).toContain("No observations")
  expect(html).toContain("Collection undecided")
  expect(html).toContain(new Date(report.asOf).toISOString())
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain('aria-label="View evidence for Harness² guidance"')
  expect(html).toContain('aria-haspopup="dialog"')
  expect(html).toContain('aria-describedby=')
  expect(html).not.toContain("Resources</span>")
  expect(html.match(/data-feature-id=/g)).toHaveLength(report.rows.length)
  expect(html).not.toMatch(/\$|per verified|improved|regressed|0 verified|0 ms|0 tokens|<polyline/i)
  for (const row of report.rows) expect(html).toContain(`data-feature-id="${row.id}"`)

  const ordered = selectFeatures(report.rows, {}, "observations", "desc")
  expect(ordered.at(-1)?.id).toBe("analytics.telemetry")
  expect(selectFeatures(report.rows, {}, "observations", "asc").at(-1)?.id).toBe("analytics.telemetry")
  expect(selectFeatures(report.rows, { status: "disabled" }, "label", "asc").map((row) => row.id)).toEqual(["analytics.telemetry"])
  const harness = selectFeatures(report.rows, { family: "harness" }, "label", "asc")
  expect(harness.map((row) => row.id)).toContain("service.harness")
  expect(harness.some((row) => row.id === "service.recall")).toBe(false)
  const row = harness.find((entry) => entry.id === "service.harness")!
  const details = renderToString(() => <FeatureReceipt row={row} report={report} />).replaceAll("<!--!$-->", "")
  expect(details).toContain(row.receipt)
  expect(details).toContain(decodeString(data.revision))
  expect(details).toContain("Policy decisions and holdout results are not included in this receipt.")
  expect(details).toContain("<dt>Exposed</dt><dd>0</dd>")
  expect(details).not.toContain("<dt>Verified</dt><dd>0</dd>")
  expect(details).not.toMatch(/\$|per verified|improved|regressed|0 verified|0 ms|<polyline/i)
  const provider = report.rows.find((entry) => entry.id === "service.provider")!
  const emptyTokens = decodeRecord(decodeRecord(data.summary).tokens)
  const emptyCache = decodeRecord(emptyTokens.cache)
  for (const count of [emptyTokens.reasoning, emptyCache.read, emptyCache.write]) {
    expect(count).toBe(0)
    expect(featureTokenBound(decodeNumber(count))).toBe("not reported")
  }
  const providerReceipt = renderToString(() => <FeatureReceipt row={provider} report={report} />)
  expect(providerReceipt).toContain(provider.receipt)
  for (const label of ["Reasoning tokens", "Cache read tokens", "Cache write tokens"]) {
    expect(providerReceipt).toContain(`<dt>${label}</dt><dd>not reported</dd>`)
    expect(providerReceipt).not.toContain(`<dt>${label}</dt><dd>0</dd>`)
  }
  expect(Bun.deepEquals(report, source.features)).toBe(true)

  const missing = readUsageOverview(wire({ ...data, features: undefined }))
  expect(missing?.phase).toBe("ready")
  expect(missing?.data?.features).toBeUndefined()
  expect(renderToString(() => <UsageFeatures state={missing} connected />)).toContain("Feature evidence is unavailable")
  const duplicate = [...report.rows, row]
  for (const damaged of [
    { ...report, revision: "" }, { ...report, revision: report.revision.slice(1) },
    { ...report, rows: duplicate }, { ...report, asOf: report.asOf - 1 },
  ]) {
    const damagedState = readUsageOverview(wire({ ...data, features: damaged }))
    expect(damagedState?.phase).toBe("ready")
    expect(data.live).toEqual(damagedState?.data?.live)
    expect(damagedState?.data?.features).toBeUndefined()
    expect(damagedState?.data?.featureIssue).toBeDefined()
    expect(renderToString(() => <UsageFeatures state={damagedState} connected />)).not.toContain("data-feature-id")
  }
  expect(() => wire({ ...data, features: { ...report, rows: [...report.rows, { ...row, receipt: row.receipt.repeat(1025) }] } })).toThrow()
})
