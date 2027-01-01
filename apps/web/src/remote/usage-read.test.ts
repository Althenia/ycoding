import { expect, test } from "bun:test"
import { accountedTask } from "../../test/usage-fixture"
import { readPromptCosts, readSessionUsage, readSessionUsageResult, readTaskCosts, readUsageCost, readUsageForecast } from "./usage-read"
import { accountingPresentation, unitCostLines } from "./ui/usage-accounting"

test("frozen accounting reads preserve zero and partial pricing and reject false complete totals", () => {
  const task = accountedTask("ses_child", 0, 0)
  expect(readTaskCosts({ tasks: [task], total: task.total, history: "retained" })?.tasks[0]?.total.cost.total).toBe(0)
  expect(readUsageCost({ ...task.total.cost, unpricedRequests: 1 })).toBeUndefined()
  expect(readUsageCost({ known: 1, pricedRequests: 0, unpricedRequests: 1, provenance: "recorded" })).toBeUndefined()
  const cost = { known: 2, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" as const }
  const prompt = { anchor: { sessionID: "ses_root", inputID: "msg_first" }, status: "so-far" as const, attribution: "partial" as const, history: "partial" as const, total: { ...task.total, cost }, main: task.main, children: { ...task.total, cost }, helpers: [{ ...task.total, source: "decision" as const }] }
  const response = readPromptCosts({ units: [prompt], unattributed: task.total, history: "partial" })
  expect(response?.units).toEqual([prompt])
  const view = accountingPresentation(prompt)
  expect(view.inputID).toBe("msg_first")
  expect(unitCostLines(view)).toContain("Prompt cost at least $2.00 recorded · so far")
  expect(unitCostLines(view)).toContain("Some requests could not be attributed; amounts are lower bounds · Older history was removed by retention; amounts are lower bounds")
  expect(view.helpers[0]?.label).toBe("Decision")
  expect(accountingPresentation(accountedTask(), true)).toMatchObject({ complete: false, reason: "The latest cost lookup failed; showing the last confirmed result" })
  expect(accountingPresentation({ ...task, total: { ...task.total, cost } }).complete).toBe(false)
})

test("forecast decoder preserves native-unit evidence and rejects invented numeric values", () => {
  const quota = { providerID: "openai", windowID: "week", unit: "percent", source: "provider_api", stability: "stable", updatedAt: 600_000, state: "insufficient", evidence: "insufficient", reason: "Warming up" }
  const value = { asOf: 600_000, localScope: "backend", localRates: [], quotas: [quota] }
  expect(readUsageForecast(value)?.quotas?.[0]?.ratePerHour).toBeUndefined()
  expect(readUsageForecast({ ...value, quotas: [{ ...quota, ratePerHour: NaN }] })).toBeUndefined()
  expect(readUsageForecast({ ...value, quotas: [{ ...quota, ratePerHour: -1 }] })).toBeUndefined()
  expect(readUsageForecast({ ...value, quotas: [{ ...quota, unit: "invented" }] })).toBeUndefined()
})

test("a signed task credit preserves its measured input and rejects inconsistent totals", () => {
  const task = accountedTask("ses_child", -0.5, -0.25)
  const answer = { tasks: [task], total: task.total, history: "retained" as const }
  expect(readTaskCosts(answer)).toEqual(answer)
  expect(readUsageCost({ ...task.total.cost, known: -1 })).toBeUndefined()
  expect(readUsageCost({ ...task.total.cost, total: -Infinity, known: -Infinity })).toBeUndefined()
  expect(readUsageCost({ ...task.total.cost, pricedRequests: -1 })).toBeUndefined()
})

test("an absent forecast section stays absent while an empty one stays empty", () => {
  const quota = { providerID: "openai", windowID: "week", unit: "percent", source: "provider_api", stability: "stable", updatedAt: 600_000, state: "insufficient", evidence: "insufficient" }
  const base = { asOf: 600_000, localScope: "backend" as const }
  expect(readUsageForecast({ ...base, quotas: [quota] })?.quotas).toHaveLength(1)
  expect(readUsageForecast({ ...base, quotas: [quota] })?.localRates).toBeUndefined()
  expect(readUsageForecast({ ...base, localRates: [] })?.quotas).toBeUndefined()
  expect(readUsageForecast({ ...base, localRates: [], quotas: [] })).toMatchObject({ localRates: [], quotas: [] })
  expect(readUsageForecast({ ...base, localRates: "none" })).toBeUndefined()
  expect(readUsageForecast({ ...base, quotas: {} })).toBeUndefined()
})

test("a Session usage report total keeps its cost coverage and rejects descendant scopes or malformed coverage", () => {
  const tokens = { input: 1, output: 2, reasoning: 0, cache: { read: 0, write: 0 } }
  const total = { logical: 2, physical: 2, helpers: 0, continued: 0, fallback: 0, tokens, cost: 0.14, costProvenance: "recorded", costCoverage: { pricedRequests: 1, unpricedRequests: 1 } }
  const report = (patch: Record<string, unknown> = {}) => ({ group: "model", rows: [], rowCount: 1, scope: "session", total, ...patch })
  expect(readSessionUsage({ data: report() })).toEqual({ cost: 0.14, costCoverage: { pricedRequests: 1, unpricedRequests: 1 }, tokens: 3, logical: 2 })
  expect(readSessionUsage({ data: report({ total: { ...total, cost: undefined, costProvenance: undefined, costCoverage: { pricedRequests: 0, unpricedRequests: 2 } } }) })).toEqual({ costCoverage: { pricedRequests: 0, unpricedRequests: 2 }, tokens: 3, logical: 2 })
  expect(readSessionUsage({ data: report({ total: { ...total, costCoverage: undefined } }) })).toEqual({ cost: 0.14, tokens: 3, logical: 2 })
  expect(readSessionUsage({ data: report({ scope: "subtree" }) })).toBeUndefined()
  expect(readSessionUsage({ data: report({ total: { ...total, cost: -1, tokens: { ...tokens, input: -0.25 } } }) })).toEqual({ cost: -1, costCoverage: total.costCoverage, tokens: 1.75, logical: 2 })
  expect(readSessionUsage({ data: report({ total: { ...total, cost: "-1" } }) })).toBeUndefined()
  expect(readSessionUsage({ data: report({ total: { ...total, cost: -1, costProvenance: undefined } }) })).toBeUndefined()
  expect(readSessionUsage({ data: report({ total: { ...total, costCoverage: { pricedRequests: 1.5, unpricedRequests: 0 } } }) })).toBeUndefined()
  expect(readSessionUsage({ data: {} })).toBeUndefined()
})

test("readSessionUsageResult classifies decode failures with safe typed codes and no raw payload", () => {
  const tokens = { input: 1, output: 2, reasoning: 0, cache: { read: 0, write: 0 } }
  const total = { logical: 2, physical: 2, helpers: 0, continued: 0, fallback: 0, tokens, cost: 0.14, costProvenance: "recorded", costCoverage: { pricedRequests: 1, unpricedRequests: 1 } }
  const report = (patch: Record<string, unknown> = {}) => ({ group: "model", rows: [], rowCount: 1, scope: "session", total, secret: "sk-must-not-leak", ...patch })

  expect(readSessionUsageResult({ data: report() })).toEqual({
    status: "ok",
    total: { cost: 0.14, costCoverage: { pricedRequests: 1, unpricedRequests: 1 }, tokens: 3, logical: 2 },
  })
  const wrongScope = readSessionUsageResult({ data: report({ scope: "subtree" }) })
  expect(wrongScope.status).toBe("invalid")
  if (wrongScope.status === "invalid") {
    expect(wrongScope.failure.code).toBe("unexpected_scope")
    expect(wrongScope.failure.message).not.toContain("sk-must-not-leak")
  }
  const missing = readSessionUsageResult({ data: { secret: "sk-must-not-leak" } })
  expect(missing.status).toBe("invalid")
  if (missing.status === "invalid") {
    expect(missing.failure.code).toBe("missing_data")
    expect(missing.failure.message).not.toContain("sk-must-not-leak")
  }
  const badCost = readSessionUsageResult({ data: report({ total: { ...total, cost: -Infinity } }) })
  expect(badCost.status).toBe("invalid")
  if (badCost.status === "invalid") {
    expect(badCost.failure.code).toBe("invalid_metrics")
    expect(badCost.failure.message).not.toContain("sk-must-not-leak")
  }
})

test("an explicit partial request retains its known subtotal without claiming a total", () => {
  const partial = { pricedRequests: 0, unpricedRequests: 1, partialRequests: 1, known: 0, provenance: "recorded" } as const
  expect(readUsageCost(partial)).toEqual(partial)
  expect(readUsageCost({ ...partial, total: 0 })).toBeUndefined()
  expect(readUsageCost({ ...partial, partialRequests: 2 })).toBeUndefined()
  expect(readUsageCost({ ...partial, partialRequests: 0.5 })).toBeUndefined()
  expect(readUsageCost({ ...partial, partialRequests: 0 })).toBeUndefined()
  expect(readUsageCost({ ...partial, known: undefined, provenance: undefined })).toBeUndefined()
})
