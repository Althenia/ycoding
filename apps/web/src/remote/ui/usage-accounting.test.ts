import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { UsageStatisticsDetails } from "./usage-cost"
import { consumptionNeedsProfile, consumptionRow, costCoverage, costText, forecastDetails, forecastStatus, joinParts, measuredSpeedLines, providerProvenanceLines, residentUnitCosts, unitCostLines, type UnitCostPresentation } from "./usage-accounting"

const zero = { total: 0, known: 0, pricedRequests: 1, unpricedRequests: 0 }
const partial = { known: 0, pricedRequests: 1, unpricedRequests: 2 }

test("usage details separate reported reasoning without claiming all remaining output is visible", () => {
  const text = renderToString(() => UsageStatisticsDetails({ tokens: { input: 1, output: 18, reasoning: 2, cache: { read: 0, write: 0 } } })).replace(/<!--[^>]*-->/g, "")
  expect(text).toContain("Output (excluding reported reasoning) 18")
  expect(text).toContain("Reported reasoning 2")
})

test("cache accounting: measured model usage names both missing cache counts and distinguishes reported zero", () => {
  const details = (coverage: { cacheReadReported?: boolean; cacheWriteReported?: boolean }) => renderToString(() => UsageStatisticsDetails({
    tokens: { input: 1000, output: 5, reasoning: 0, cache: { read: 0, write: 0 } },
    tokenCoverage: { logical: 1, usageReportedRequests: 1, ...coverage },
  })).replace(/<!--[^>]*-->/g, "")
  const missing = details({ cacheReadReported: false, cacheWriteReported: false })
  expect(missing).toContain("Input 1,000 · Output (excluding reported reasoning) 5 · Reported reasoning 0")
  expect(missing).toContain("Cache read not reported · Cache write not reported")
  expect(details({})).toContain("Cache read not reported · Cache write not reported")
  expect(details({ cacheReadReported: true })).toContain("Cache read 0 · Cache write not reported")
  expect(details({ cacheWriteReported: true })).toContain("Cache read not reported · Cache write 0")
  expect(details({ cacheReadReported: true, cacheWriteReported: true })).toContain("Cache read 0 · Cache write 0")
})

test("cache accounting: cache-only details keep both known amounts and never fabricate general token counts", () => {
  const details = (read: number, write: number, cacheWriteReported: boolean) => renderToString(() => UsageStatisticsDetails({
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read, write } },
    tokenCoverage: { logical: 2, usageReportedRequests: 0, cacheReadReported: false, cacheWriteReported },
  })).replace(/<!--[^>]*-->/g, "")
  expect(details(12, 8, false)).toContain("Only cache counts were reported")
  expect(details(12, 8, false)).toContain("Cache read ≥12 · Cache write ≥8")
  expect(details(12, 8, false)).not.toMatch(/Input 0|Output \(|No requests reported token usage/)
  expect(details(12, 0, true)).toContain("Cache read ≥12 · Cache write 0")
  expect(details(0, 0, false)).not.toContain("Cache read")
})

const unit: UnitCostPresentation = { inputID: "first", cost: partial, main: zero, children: partial, helpers: [{ label: "Decision", cost: zero }], settled: false, complete: false, reason: "Historical attribution is partial" }

test("cost shows the known amount, keeps an explicit zero, and is empty when nothing is priced", () => {
  expect(costText(zero)).toBe("$0.00")
  expect(costText(partial)).toBe("$0.00")
  expect(costText({ total: 5, known: 3, pricedRequests: 1, unpricedRequests: 1 })).toBe("$3.00")
  expect(costText({ total: 5, known: 5, pricedRequests: 2, unpricedRequests: 0 })).toBe("$5.00")
  expect(costText({ pricedRequests: 0, unpricedRequests: 2 })).toBe("")
  expect(costText(undefined)).toBe("")
  expect(costCoverage({ ...partial, provenance: "current_catalog" })).toBe("1 of 3 requests priced · estimated from current catalog prices")
})

test("joined parts drop empty values", () => {
  expect(joinParts(["$5.00", "", undefined, "3 requests"])).toBe("$5.00 · 3 requests")
  expect(joinParts(["", undefined])).toBe("")
  expect(joinParts(["a", "b"], ", ")).toBe("a, b")
})

test("prompt cost separates children and helpers and qualifies running and historical coverage", () => {
  expect(unitCostLines(unit)).toEqual(["Prompt cost $0.00 recorded · so far", "Main $0.00 · Children $0.00", "Decision $0.00", "1 of 3 requests priced", "Historical attribution is partial"])
  expect(unitCostLines({ ...unit, settled: true, complete: true, cost: zero })[0]).toBe("Prompt cost $0.00")
  expect(unitCostLines(unit, "Task cost (inclusive)")[0]).toBe("Task cost (inclusive) $0.00 recorded · so far")
})

test("prompt cost lines drop parts and helpers with no cost and keep the headline, coverage and reason", () => {
  const missing = { pricedRequests: 0, unpricedRequests: 2 }
  expect(unitCostLines({ ...unit, cost: missing, settled: true }, "Task cost (inclusive)")[0]).toBe("Task cost (inclusive) No prices for these 2 requests")
  expect(unitCostLines({ ...unit, children: missing, helpers: [{ label: "Decision", cost: missing }, { label: "Title", cost: zero }] })).toEqual(["Prompt cost $0.00 recorded · so far", "Main $0.00", "Title $0.00", "1 of 3 requests priced", "Historical attribution is partial"])
  expect(unitCostLines({ ...unit, cost: { ...missing, provenance: "current_catalog" }, main: missing, children: missing, helpers: [{ label: "Decision", cost: missing }], reason: "" })).toEqual(["Prompt cost No prices for these 2 requests · so far", "0 of 2 requests priced · estimated from current catalog prices"])
  expect(unitCostLines({ ...unit, settled: true, complete: true, cost: zero, main: missing, children: missing, helpers: [] })).toEqual(["Prompt cost $0.00", "1 of 1 requests priced", "Historical attribution is partial"])
})

test("pruned and synthetic anchors never mount or transfer to a newer resident prompt", () => {
  const newer = { ...unit, inputID: "newer", cost: zero }
  const synthetic = { ...unit, inputID: "synthetic" }
  expect(residentUnitCosts([unit, newer, newer, synthetic], [{ id: "newer", role: "user" }, { id: "synthetic", role: "user", synthetic: true }])).toEqual([newer])
  expect(residentUnitCosts([unit], [{ id: "first", role: "assistant" }])).toEqual([])
})

test("measured request percentiles, timing coverage, throughput and latency populations stay distinct", () => {
  expect(measuredSpeedLines({ generationSamples: 4, generationP50TokensPerSecond: 20, generationP90TokensPerSecond: 50, providerTimedSamples: 1, observedSamples: 3, outputTokensPerSecond: 32, samples: 2 })).toEqual(["Measured generation median 20 tok/s · p90 50 tok/s", "4 measured requests · 1 provider-timed · 3 observed", "Weighted throughput 32 tok/s · 2 first-output latency samples"])
  expect(measuredSpeedLines({ generationSamples: 4, providerTimedSamples: 1, observedSamples: 3, samples: 2, meanTokensPerSecond: 27.5, generationP95TokensPerSecond: 61, firstOutputP50Ms: 300, firstOutputP95Ms: 1200, firstOutputP99Ms: 2500, totalP95Ms: 9000 })).toEqual([
    "4 measured requests · 1 provider-timed · 3 observed",
    "2 first-output latency samples",
    "Mean of per-request rates 27.5 tok/s · p95 61 tok/s",
    "First output p50 300 ms · p95 1.2 s · p99 2.5 s",
    "Total request p95 9 s",
  ])
  expect(measuredSpeedLines({ generationSamples: 1, generationP90TokensPerSecond: 50, providerTimedSamples: 0, observedSamples: 1, samples: 0 })[0]).toBe("Measured generation p90 50 tok/s")
  expect(measuredSpeedLines(undefined)).toEqual([])
})

test("Usage accounting output never prints a missing-value placeholder", () => {
  const placeholder = /unreported|unknown|known|n\/a|waiting|measuring|\?/i
  const sparse = consumptionRow({ ...rate, profile: undefined, tokensPerMinute5: undefined, tokensPerMinute60: undefined, estimatedUSDPerHour: undefined, coverage: { pricedRequests: 0, unpricedRequests: 7 } })
  const partialRate = consumptionRow({ ...rate, coverage: { pricedRequests: 3, unpricedRequests: 2 } })
  for (const text of [...measuredSpeedLines(undefined), ...measuredSpeedLines({ generationSamples: 0, providerTimedSamples: 0, observedSamples: 0, samples: 0 }), sparse.cost, ...sparse.details, partialRate.cost, ...partialRate.details, costText(partial), costText(undefined), ...unitCostLines({ ...unit, children: { pricedRequests: 0, unpricedRequests: 1 }, helpers: [{ label: "Decision", cost: { pricedRequests: 0, unpricedRequests: 1 } }] })])
    expect(text).not.toMatch(placeholder)
})

const cold = { state: "insufficient" as const, unit: "percent", evidence: "insufficient" as const, updatedAt: 0, reason: "Warming up after restart" }
const estimated = { ...cold, state: "estimated" as const, method: "quota-delta-ema" as const, evidence: "medium" as const, ratePerHour: 10.25, projectedUsedAtReset: 60, observedFrom: 0, observedTo: 600_000, updatedAt: 600_000, reason: undefined }

test("the default forecast status is one concise line that names the state, never the diagnostics", () => {
  expect(forecastStatus(cold, 0)).toBe("Not enough quota observations for a forecast")
  expect(forecastStatus({ ...cold, reason: "No increase observed" }, 0)).toBe("No increase observed")
  expect(forecastStatus({ ...cold, reason: "Quota observations are stale" }, 0)).toBe("Forecast stale")
  expect(forecastStatus({ ...cold, reason: "Quota window has expired" }, 0)).toBe("Forecast expired")
  expect(forecastStatus({ ...cold, reason: "Quota observations are stale and the window has expired" }, 0)).toBe("Forecast expired")
  expect(forecastStatus({ ...cold, state: "unlimited", reason: undefined }, 0)).toBe("Unlimited")
  expect(forecastStatus({ ...cold, state: "exhausted", reason: undefined }, 0)).toBe("Exhausted")
  expect(forecastStatus({ ...cold, reason: undefined }, 0)).toBe("Not enough quota observations for a forecast")
})

test("an estimated status leads with the run-out, else the projection, else the burn, plus its evidence level", () => {
  expect(forecastStatus({ ...estimated, exhaustionAt: 600_000 }, 700_000)).toBe("Estimated · run-out now · medium evidence")
  expect(forecastStatus({ ...estimated, exhaustionAt: 500_000 }, 700_000)).toBe("Estimated · run-out now · medium evidence")
  expect(forecastStatus({ ...estimated, evidence: "low", exhaustionAt: 3_660_000 }, 700_000)).toBe("Estimated · run-out 1970-01-01 01:01 UTC · low evidence")
  expect(forecastStatus(estimated, 700_000)).toBe("Estimated · projected 60 percentage points at reset · medium evidence")
  expect(forecastStatus({ ...estimated, projectedUsedAtReset: undefined }, 700_000)).toBe("Estimated · 10.3 percentage points/hour burn · medium evidence")
  expect(forecastStatus({ ...estimated, projectedUsedAtReset: undefined, ratePerHour: undefined }, 700_000)).toBe("Estimated · medium evidence")
  expect(forecastStatus({ ...estimated, ratePerHour: 0, projectedUsedAtReset: 40 }, 700_000)).toBe("No increase observed")
  expect(forecastStatus({ ...estimated, ratePerHour: 0, exhaustionAt: 3_660_000 }, 700_000)).toBe("Estimated · run-out 1970-01-01 01:01 UTC · medium evidence")
  const text = forecastStatus({ ...estimated, exhaustionAt: 600_000 }, 700_000)
  for (const hidden of ["half-life", "Observed", "Updated", "quota-delta", "1970-01-01T"]) expect(text).not.toContain(hidden)
})

test("forecast details keep exact native-unit values, method, observation interval, exact freshness and the raw reason", () => {
  expect(forecastDetails(cold, 120_000)).toEqual(["No supported method · insufficient evidence", "Updated 1970-01-01T00:00:00.000Z (2m ago)", "Reason: Warming up after restart"])
  const lines = forecastDetails({ ...estimated, exhaustionAt: 600_000 }, 700_000, 600_000)
  expect(lines).toContain("Quota burn 10.25 percentage points/hour")
  expect(lines).toContain("Projected at reset 60 percentage points")
  expect(lines).toContain("Estimated exhaustion now")
  expect(lines).toContain("Recent quota deltas · 15m half-life · 1h horizon · medium evidence")
  expect(lines).toContain("Observed 1970-01-01T00:00:00.000Z – 1970-01-01T00:10:00.000Z")
  expect(lines).toContain("Updated 1970-01-01T00:10:00.000Z (1m ago)")
  expect(forecastDetails({ ...estimated, exhaustionAt: 600_001 }, 700_000, 600_000)).toContain("Estimated exhaustion 1970-01-01T00:10:00.001Z")
  expect(forecastDetails({ ...estimated, unit: "usd", ratePerHour: 0.00123 }, 700_000)).toContain("Quota burn $0.00123/hour")
})

test("provider provenance keeps source, stability and the exact update time for the accessible details", () => {
  expect(providerProvenanceLines({ source: "provider_api", stability: "best_effort", updatedAt: 0 })).toEqual(["Source provider API · stability best effort", "Updated 1970-01-01T00:00:00.000Z"])
})

const rate = { providerID: "openai", profile: "Personal", modelID: "gpt-6-sol", observedFrom: 0, observedTo: 3_600_000, tokensPerMinute: 12_345.678, tokensPerMinute5: 15_000.25, tokensPerMinute60: 9_876.5, estimatedUSDPerHour: 1.23456, coverage: { pricedRequests: 40, unpricedRequests: 0 } }

test("a recorded consumption row aligns provider, model and profile with a whole compact token rate and an estimated cost rate", () => {
  expect(consumptionRow(rate)).toMatchObject({ identity: "openai · gpt-6-sol · profile Personal", tokens: "12.3k tokens/min", cost: "$1.23/hour est." })
  expect(consumptionRow({ ...rate, profile: undefined, modelID: undefined }).identity).toBe("openai · default profile")
  expect(consumptionRow({ ...rate, tokensPerMinute: 842.4 }).tokens).toBe("842 tokens/min")
  expect(consumptionRow({ ...rate, tokensPerMinute: 0.4 }).tokens).toBe("<1 tokens/min")
  expect(consumptionRow({ ...rate, tokensPerMinute: 0 }).tokens).toBe("0 tokens/min")
  expect(consumptionRow({ ...rate, tokensPerMinute: 2_500_000 }).tokens).toBe("2.5m tokens/min")
})

test("a recorded consumption row leaves a missing cost rate empty and shows only the known part of a partial one", () => {
  expect(consumptionRow({ ...rate, estimatedUSDPerHour: undefined }).cost).toBe("")
  expect(consumptionRow({ ...rate, estimatedUSDPerHour: 0 }).cost).toBe("$0.00/hour est.")
  expect(consumptionRow({ ...rate, coverage: { pricedRequests: 3, unpricedRequests: 2 } }).cost).toBe("$1.23/hour est.")
})

test("recorded consumption details keep exact rates, windows, coverage, observation interval and profile default", () => {
  const lines = consumptionRow(rate).details
  expect(lines).toContain("Rate 12,345.678 tokens/min")
  expect(lines).toContain("5m 15,000.25 tokens/min · 60m 9,876.5 tokens/min")
  expect(lines).toContain("Estimated cost rate $1.23456/hour")
  expect(lines).toContain("40 of 40 requests priced")
  expect(lines).toContain("Observed 1970-01-01T00:00:00.000Z – 1970-01-01T01:00:00.000Z")
  const sparse = consumptionRow({ ...rate, profile: undefined, tokensPerMinute5: undefined, tokensPerMinute60: undefined, estimatedUSDPerHour: undefined, coverage: { pricedRequests: 0, unpricedRequests: 7 } }).details
  expect(sparse.some((line) => line.startsWith("5m") || line.startsWith("Estimated cost rate"))).toBe(false)
  expect(sparse).toContain("Profile provider default at request time")
  expect(sparse).toContain("0 of 7 requests priced")
  expect(consumptionRow({ ...rate, tokensPerMinute60: undefined }).details).toContain("5m 15,000.25 tokens/min")
  expect(consumptionRow({ ...rate, tokensPerMinute5: undefined }).details).toContain("60m 9,876.5 tokens/min")
})

test("a recorded consumption row exposes provider, model and profile separately and asks for the profile only when rows would otherwise look identical", () => {
  expect(consumptionRow(rate).parts).toEqual({ provider: "openai", model: "gpt-6-sol", profile: "profile Personal" })
  expect(consumptionRow({ ...rate, profile: undefined }).parts.profile).toBe("default profile")
  const other = { ...rate, profile: "Work" }
  expect(consumptionNeedsProfile([rate, other], rate)).toBe(true)
  expect(consumptionNeedsProfile([rate, { ...rate, providerID: "anthropic" }], rate)).toBe(false)
  expect(consumptionNeedsProfile([rate], rate)).toBe(false)
})
