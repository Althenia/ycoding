import { expect, test } from "bun:test"
import { cacheHitFigure, cacheReadFigure, cacheWriteFigure, usageOfflineStatus, usageReadFailure, usageStatus, breakdownRowNote, compactUsageTotal, reportNeedsNewerConnector, unsupportedReportMessage, dailySpend, dayCostText, donutGeometry, matchingQuotaForecast, modelIdentity, money, providerDistribution, providerFilterOptions, providerHeading, quotaGroupHeading, quotaWindow, relativeFreshness, reportKey, reportCostText, reportIdentity, reportLabel, spendCostText, spendMetrics, tooltipPosition, tokenFigure, providerLimitStatus, usageBounds, usageCoverage, settleUsageSection, usageReportInputs, usageStatsInputs, usageScopeLabel, visibleProviders, reportingProviders, type UsageProvider } from "./usage-model"

const tokens = { input: 900, output: 100, reasoning: 20, cache: { read: 300, write: 40 } }
const row = (label: string, cost?: number, costProvenance?: "recorded" | "current_catalog") => ({
  key: label, label, logical: 2, physical: 3, helpers: 0, continued: 0, fallback: 0, tokens, cost, costProvenance,
})

test("request coverage distinguishes unavailable, partial, and reported zero", () => {
  const empty = { ...row("helper"), tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } }
  expect(usageCoverage({ ...empty, usageReportedRequests: 0 })).toBe("No requests reported token usage")
  expect(usageCoverage({ ...empty, usageReportedRequests: 1 })).toBe("Token usage partial: 1/2 requests reported")
  expect(usageCoverage({ ...empty, usageReportedRequests: 2 })).toBeUndefined()
  expect(reportCostText({ usageReportedRequests: 0, costCoverage: { pricedRequests: 0, unpricedRequests: 2 } })).toBe("No prices for these 2 requests")
})

test("a quota forecast uses its own observation in a uniquely paired dashboard window", () => {
  const window = { id: "week", label: "Weekly", unit: "percent" as const, used: 50 }
  const provider: UsageProvider = { providerID: "openai", profile: "Work", label: "OpenAI", status: "available", source: "provider_api", stability: "stable", updatedAt: 600_001, windows: [window] }
  const quota = { providerID: "openai", profile: "Work", windowID: "week", unit: "percent" as const, source: "provider_api" as const, stability: "stable" as const, updatedAt: 600_000, state: "estimated" as const, evidence: "medium" as const, method: "quota-delta-ema" as const, observedFrom: 0, observedTo: 600_000, ratePerHour: 10 }
  const match = (current: UsageProvider, candidate = window) => matchingQuotaForecast(current, candidate, [current], [quota])
  expect(match(provider)).toBe(quota)
  expect(match({ ...provider, providerID: "anthropic" })).toBeUndefined()
  expect(match({ ...provider, profile: "Personal" })).toBeUndefined()
  expect(match(provider, { ...window, id: "month" })).toBeUndefined()
  expect(matchingQuotaForecast(provider, { ...window, unit: "usd" }, [provider], [quota])).toBeUndefined()
  expect(match({ ...provider, status: "error" })).toBeUndefined()
  expect(matchingQuotaForecast(provider, window, [provider, { ...provider, updatedAt: 600_000 }], [quota])).toBeUndefined()
  expect(matchingQuotaForecast(provider, window, [provider], [quota, { ...quota, updatedAt: 599_000 }])).toBeUndefined()
})

test("quota omits unknown values and calculates pace against the elapsed period", () => {
  const now = Date.UTC(2026, 8, 27, 12)
  expect(quotaWindow({ id: "week", label: "Weekly", unit: "percent", used: 30, limit: 100, resetAt: now + 3 * 86_400_000, periodSeconds: 7 * 86_400 }, now)).toMatchObject({
    used: "30%", remaining: undefined, fill: 30, pace: "Below pace", reset: "Resets in 3 days",
  })
  expect(quotaWindow({ id: "balance", label: "Balance", unit: "usd", remaining: 12.5 }, now)).toMatchObject({
    used: undefined, remaining: "$12.50", fill: undefined, reset: undefined, pace: undefined,
  })
  expect(quotaWindow({ id: "session", label: "Session", unit: "percent", used: 38, resetAt: now + 2 * 3600_000, periodSeconds: 5 * 3600 }, now)).toMatchObject({
    used: "38%", limit: undefined, fill: 38, pace: "Below pace",
  })
  expect(quotaWindow({ id: "none", label: "Unknown", unit: "count" }, now).used).toBeUndefined()
})

test("a reported full or empty window is exhausted, while missing limits and partial use never are", () => {
  const now = 1_000_000
  expect(quotaWindow({ id: "week", label: "Weekly", unit: "percent", used: 100 }, now).exhausted).toBe(true)
  expect(quotaWindow({ id: "week", label: "Weekly", unit: "percent", used: 120 }, now).exhausted).toBe(true)
  expect(quotaWindow({ id: "credits", label: "Credits", unit: "count", used: 1000, limit: 1000, remaining: 0 }, now).exhausted).toBe(true)
  expect(quotaWindow({ id: "balance", label: "Balance", unit: "usd", remaining: 0 }, now).exhausted).toBe(true)
  expect(quotaWindow({ id: "credits", label: "Credits", unit: "usd", remaining: 0, unlimited: true }, now).exhausted).toBe(false)
  expect(quotaWindow({ id: "week", label: "Weekly", unit: "percent", used: 100, unlimited: true }, now).exhausted).toBe(false)
  expect(quotaWindow({ id: "week", label: "Weekly", unit: "percent", used: 99.9 }, now).exhausted).toBe(false)
  expect(quotaWindow({ id: "spend", label: "Spend", unit: "usd", used: 40 }, now).exhausted).toBe(false)
  expect(quotaWindow({ id: "daily", label: "Today", unit: "usd", used: 0 }, now).exhausted).toBe(false)
  expect(quotaWindow({ id: "none", label: "Unknown", unit: "count" }, now).exhausted).toBe(false)
})

test("provider token distributions preserve free, unpriced, partial and unpaged price coverage", () => {
  const rows = [
    { ...row("free/model", 0, "recorded"), costCoverage: { pricedRequests: 2, unpricedRequests: 0 } },
    { ...row("unknown/model"), costCoverage: { pricedRequests: 0, unpricedRequests: 2 } },
    { ...row("partial/model", 1, "recorded"), costCoverage: { pricedRequests: 1, unpricedRequests: 1 } },
  ] as const
  const total = { ...row("total", 1, "recorded"), logical: 6, physical: 9, tokens: { input: 2700, output: 300, reasoning: 60, cache: { read: 900, write: 120 } }, costCoverage: { pricedRequests: 3, unpricedRequests: 3 } }
  const report = { group: "model" as const, rows, total, rowCount: 3 }
  const labels = new Map(providerDistribution(report, [], "tokens").segments.map((segment) => [segment.providerID, segment.costLabel]))
  expect(labels.get("free")).toBe("$0.00")
  expect(labels.get("unknown")).toBe("No prices for these 2 requests")
  expect(labels.get("partial")).toBe("$1.00 recorded")
  const paged = providerDistribution({ ...report, rows: [rows[0], rows[2]], nextOffset: 2 }, [], "tokens")
  expect(paged.segments.find((segment) => segment.providerID === "other")?.costLabel).toBe("No prices for these 2 requests")
  expect(paged.total).toBe(4080)
})

test("daily token subtotals keep request coverage without treating omitted coverage as complete", () => {
  const now = Date.UTC(2026, 8, 27, 14)
  const empty = { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }
  const report = { group: "day" as const, rows: [
    { ...row("2026-09-25"), tokens: empty, usageReportedRequests: 0 },
    { ...row("2026-09-26"), tokens: empty, usageReportedRequests: 2 },
    row("2026-09-27"),
  ], total: row("total"), rowCount: 3 }
  const days = dailySpend(report, now)
  expect(days.at(-3)).toMatchObject({ logical: 2, usageReportedRequests: 0 })
  expect(days.at(-2)).toMatchObject({ logical: 2, usageReportedRequests: 2 })
  expect(spendMetrics(days.slice(0, -1))).toMatchObject({ logical: 4, usageReportedRequests: 2 })
  expect(spendMetrics(days).usageReportedRequests).toBeUndefined()
  expect(tokenFigure(days.at(-3)!, 0)).toBeUndefined()
  expect(tokenFigure(days.at(-2)!, 0)).toBe("0")
  expect(tokenFigure(spendMetrics(days.slice(0, -1)), 0)).toBe("≥0")
  expect(tokenFigure(days.at(-1)!, 0)).toBe("0")
})

test("daily spend uses UTC days, all token buckets, zeroes unknown cost, and labels only catalog estimates", () => {
  const now = Date.UTC(2026, 8, 27, 14)
  const report = { group: "day" as const, rows: [row("2026-09-26", 3, "recorded"), row("2026-09-27", 5, "current_catalog")], total: row("total"), rowCount: 2 }
  const days = dailySpend(report, now)
  expect(days).toHaveLength(30)
  expect(days.at(-1)).toMatchObject({ label: "Today", cost: 5, provenance: "estimate", requests: 3 })
  expect(days.at(-2)).toMatchObject({ label: "Yesterday", cost: 3, provenance: undefined })
  expect(spendMetrics(days)).toMatchObject({ cost: 8, requests: 6, tokens: 2720, provenance: "estimate" })
  expect(reportKey({ group: "model", limit: 25, sort: "cost", order: "desc" })).toBe(reportKey({ order: "desc", sort: "cost", limit: 25, group: "model" }))
})

test("Provider limits keep every configured account, including sign-in and no-limit providers", () => {
  const snapshot = (providerID: string, status: UsageProvider["status"], windows: UsageProvider["windows"], message?: string): UsageProvider => ({
    providerID, label: providerID, status, windows, message, source: "provider_api", stability: "stable", updatedAt: 1,
  })
  const window = [{ id: "week", label: "Week", unit: "percent" as const, used: 25 }]
  expect(visibleProviders([
    snapshot("connected", "available", window), snapshot("stale", "stale", window), snapshot("failed", "error", [], "Quota refresh failed"),
    snapshot("unsupported", "unsupported", window), snapshot("unauthorized", "unauthorized", window),
    snapshot("unauthorized-message", "unauthorized", [], "Reconnect this provider"), snapshot("unauthorized-empty", "unauthorized", []),
    snapshot("available-empty", "available", []), snapshot("stale-empty", "stale", []), snapshot("error-empty", "error", []),
  ]).map((item) => item.providerID)).toEqual(["connected", "stale", "failed", "unsupported", "unauthorized", "unauthorized-message", "unauthorized-empty", "available-empty", "stale-empty", "error-empty"])
  expect(visibleProviders([snapshot("unsupported", "unsupported", [])]).map((item) => item.providerID)).toEqual(["unsupported"])
})

test("provider filter options list each provider once, named by its first shown quota card", () => {
  const snapshot = (providerID: string, label: string, overrides: Partial<UsageProvider> = {}): UsageProvider => ({
    providerID, label, status: "available", source: "provider_api", stability: "stable", updatedAt: 1, windows: [{ id: "week", label: "Week", unit: "percent", used: 25 }], ...overrides,
  })
  expect(providerFilterOptions([
    snapshot("openai", "Local spend", { source: "local_session" }), snapshot("openai", "Codex", { profile: "Personal" }), snapshot("openai", "Codex app-server", { status: "stale" }),
    snapshot("openai", "Unauthorized OpenAI", { status: "unauthorized", windows: [] }), snapshot("openrouter", "OpenRouter · Pay as you go"),
    snapshot("other", "Other provider", { status: "unsupported", windows: [] }),
  ])).toEqual([{ id: "openai", label: "Codex" }, { id: "openrouter", label: "OpenRouter" }, { id: "other", label: "Other provider" }])
  expect(providerFilterOptions([])).toEqual([])
})

test("typed unsupported and response-only snapshots stay visible with their own explanation", () => {
  const pending: UsageProvider = {
    providerID: "anthropic", label: "Claude", status: "unsupported", source: "response_stream", stability: "observed",
    updatedAt: 1, windows: [], message: "Quota is reported after the next response",
  }
  expect(visibleProviders([pending])).toEqual([pending])
  expect(providerLimitStatus(pending, "UTC")?.text).toBe("Limits appear after the first response that includes quota data.")
  expect(providerLimitStatus({ ...pending, source: "provider_api" }, "UTC")?.text).toBe("Claude does not provide limits for this account type.")
  expect(providerLimitStatus({ ...pending, status: "available" }, "UTC")?.text).toBe("Limits appear after the first response that includes quota data.")
  expect(visibleProviders([{ ...pending, providerID: "disconnected", status: "unauthorized", windows: [{ id: "window", label: "Window", unit: "percent", used: 10 }] }]).map((item) => item.providerID)).toEqual(["disconnected"])
  const observed: UsageProvider = { ...pending, status: "available", message: undefined, windows: [{ id: "window", label: "5-hour window", unit: "percent", used: 0 }] }
  expect(visibleProviders([observed]).map((item) => item.providerID)).toEqual(["anthropic"])
  expect(quotaWindow(observed.windows[0]!, 1_000).used).toBe("0%")
})

test("monthly model report groups encoded provider keys and puts only the unpaged remainder into Other", () => {
  const metric = (input: number, cost?: number) => ({ ...row("unused", cost, cost === undefined ? undefined : "recorded"), tokens: { input, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } })
  const report = { group: "model" as const, rows: [
    { ...metric(120, 2), key: "openai/gpt-6-sol" }, { ...metric(80, 3), key: "openai/gpt-5" },
    { ...metric(300, 5), key: "open%2Frouter/deepseek-v4" }, { ...metric(100), key: "anthropic/claude-sonnet-4" },
  ], total: metric(700, 12), rowCount: 201, nextOffset: 200 }
  const providers = [{ providerID: "openai", label: "Codex" }, { providerID: "open/router", label: "OpenRouter" }]
  expect(providerDistribution(report, providers, "spend")).toMatchObject({ total: 12, segments: [
    { providerID: "openai", label: "Codex", value: 5 }, { providerID: "open/router", label: "OpenRouter", value: 5 },
    { providerID: "other", label: "Other", value: 2 },
  ] })
  expect(providerDistribution(report, providers, "tokens")).toMatchObject({ total: 700, segments: [
    { providerID: "openai", value: 200 }, { providerID: "open/router", value: 300 },
    { providerID: "anthropic", value: 100 }, { providerID: "other", value: 100 },
  ] })
  expect(providerDistribution({ ...report, nextOffset: undefined, total: metric(600, 10) }, providers, "spend").segments.some((segment) => segment.label === "Other")).toBe(false)
})

test("donut geometry allocates one nonoverlapping circumference in report order", () => {
  const geometry = donutGeometry([{ providerID: "a", label: "A", value: 2, share: 0.25, costLabel: "" }, { providerID: "b", label: "B", value: 6, share: 0.75, costLabel: "$1.00" }], 60)
  expect(geometry).toHaveLength(2)
  expect(geometry[0]?.length).toBeCloseTo(30 * Math.PI)
  expect(geometry[0]?.offset).toBeCloseTo(0)
  expect(geometry[1]?.offset).toBeCloseTo(-30 * Math.PI)
  expect(geometry.reduce((sum, segment) => sum + segment.length, 0)).toBeCloseTo(120 * Math.PI)
})

test("donut total stays exact below the compact threshold and rounds compact values up through k, m, and b", () => {
  expect(compactUsageTotal(999.99, "spend")).toBe(money(999.99))
  expect(compactUsageTotal(999.99, "tokens")).toBe("999.99")
  expect(compactUsageTotal(1_000, "spend")).toBe("$1.0k")
  expect(compactUsageTotal(1_000, "tokens")).toBe("1.0k")
  expect(compactUsageTotal(999_950, "tokens")).toBe("1.0m")
  expect(compactUsageTotal(1_000_000, "spend")).toBe("$1.0m")
  expect(compactUsageTotal(123_456_789, "tokens")).toBe("123.5m")
  expect(compactUsageTotal(1_000_000_000, "tokens")).toBe("1.0b")
  expect(compactUsageTotal(1_234_567_890, "spend")).toBe("$1.2b")
  expect(compactUsageTotal(0.0001, "spend")).toBe(money(0.0001))
  expect(compactUsageTotal(-1_234, "spend")).toBe("$-1.2k")
  expect(compactUsageTotal(-1_234, "tokens")).toBe("-1.2k")
})

test("pace pills warn only when a window is consumed faster than its period elapses", async () => {
  const css = await Bun.file(new URL("./usage.css", import.meta.url)).text()
  const rule = (selector: string) => css.match(new RegExp(`\\${selector} \\{([^}]*)\\}`))?.[1] ?? ""
  expect(rule(".usage-pace--ahead")).toContain("var(--yc-warning-ink)")
  expect(rule(".usage-pace--below")).not.toMatch(/danger|yellow/)
  expect(rule(".usage-pace--below")).toContain("var(--yc-ink-secondary)")
})

test("usage surface uses rounded tokens and disables entrance motion when reduced motion is preferred", async () => {
  const css = await Bun.file(new URL("./usage.css", import.meta.url)).text()
  expect(css).toContain("border-radius: calc(var(--yc-radius-composer) - var(--yc-space-2))")
  expect(css).toContain("border-radius: var(--yc-radius-pill)")
  expect(css).toContain("@media (prefers-reduced-motion: reduce)")
  expect(css).toContain(".usage-meter > span, .usage-donut__arc, .usage-chart__tooltip, .usage-distribution__tooltip { animation: none; }")
  expect(css).toContain(".usage-toggle button { transition: none; }")
  expect(css).toContain(".usage-breakdown__head .custom-select")
  expect(css).toContain(".usage-chart__tooltip, .usage-distribution__tooltip { animation: none; }")
})

test("quota headers separate a reported plan and show truthful relative freshness", () => {
  expect(providerHeading({ label: "OpenRouter · Pay as you go" })).toEqual({ name: "OpenRouter", plan: "Pay as you go" })
  expect(providerHeading({ label: "Codex", profile: "Pro" })).toEqual({ name: "Codex", plan: "Pro" })
  expect(providerHeading({ label: "Claude" })).toEqual({ name: "Claude", plan: undefined })
  expect(providerHeading({ providerID: "antigravity", label: "Google · Pro" })).toEqual({ name: "Antigravity", plan: "Pro" })
  const now = Date.UTC(2026, 8, 27, 12)
  expect(relativeFreshness(now + 1, now)).toBe("unknown")
  expect(relativeFreshness(0, now)).toBe("unknown")
  expect(relativeFreshness(now - 35_000, now)).toBe("just now")
  expect(relativeFreshness(now - 2 * 60_000, now)).toBe("2m ago")
  expect(relativeFreshness(now - 3 * 3_600_000, now)).toBe("3h ago")
})

test("model breakdown uses the encoded provider and model rather than guessing from its display label", () => {
  const providers = [{ providerID: "open/router", label: "OpenRouter · Pay as you go" }]
  expect(modelIdentity("open%2Frouter/deepseek%2Fv4/high", providers)).toEqual({ providerID: "open/router", provider: "OpenRouter", model: "deepseek/v4 · selected effort high" })
  expect(modelIdentity("openai/gpt-6-sol", [])).toEqual({ providerID: "openai", provider: "openai", model: "gpt-6-sol" })
  expect(modelIdentity("openai/gpt-6-sol/high/work", [], { providerID: "openai", id: "gpt-6-sol", variant: "high", profile: "work" })?.model).toBe("gpt-6-sol · selected effort high · profile work")
  expect(modelIdentity("openai/gpt-6-sol//work", [], { providerID: "openai", id: "gpt-6-sol", profile: "work" })?.model).toBe("gpt-6-sol · profile work")
  expect(modelIdentity("openai/gpt//same", [])?.model).toBe("gpt · profile same")
  expect(modelIdentity("openai/gpt/same", [])?.model).toBe("gpt · selected effort same")
  expect(modelIdentity("openai/gpt/same/same", [])?.model).toBe("gpt · selected effort same · profile same")
  expect(modelIdentity("model_without_separator", providers)).toBeUndefined()
})

test("frozen report dimensions and filters preserve provider/profile identity and retained Session labels", () => {
  const base = row("mixed", 0)
  expect(reportIdentity({ ...base, dimensions: { group: "provider-profile-model", providerID: "openai", modelID: "shared", profileState: "provider-default" } }, [])).toMatchObject({ providerID: "openai", model: "shared · provider default at request time" })
  expect(reportIdentity({ ...base, dimensions: { group: "profile", providerID: "other", profile: "Work", profileState: "recorded" } }, [])).toMatchObject({ providerID: "other", model: "profile Work" })
  expect(reportLabel({ key: "ses_deleted", label: "" }, "session")).toBe("Session ses_deleted")
  expect(reportLabel({ key: "ses_deleted", label: "ses_deleted" }, "session")).toBe("Session ses_deleted")
  expect(reportLabel({ key: "ses_live", label: "Named session" }, "session")).toBe("Named session")
  const now = Date.UTC(2026, 9, 15)
  expect(usageReportInputs(now, undefined, { group: "prompt", range: "all", selectedEffort: "high", providerID: "openai", profile: "Work", modelID: "shared" }).breakdown).toEqual({ group: "prompt", selectedEffort: "high", providerID: "openai", profile: "Work", modelID: "shared", limit: 25, offset: undefined, sort: undefined, order: undefined })
  expect(reportKey({ group: "profile", providerID: "openai", profile: "Work" })).not.toBe(reportKey({ group: "profile", providerID: "other", profile: "Work" }))
  expect(reportKey({ group: "model", selectedEffort: "high" })).not.toBe(reportKey({ group: "model", selectedEffort: "low" }))
})

test("report, daily and summary costs qualify unpriced requests independently of token reporting", () => {
  expect(reportCostText({ cost: 0, costCoverage: { pricedRequests: 1, unpricedRequests: 0 } })).toBe("$0.00")
  expect(reportCostText({ cost: 0, costCoverage: { pricedRequests: 1, unpricedRequests: 1 } })).toBe("$0.00 recorded")
  expect(reportCostText({ cost: 2.5, costCoverage: { pricedRequests: 1, unpricedRequests: 1 } })).toBe("$2.50 recorded")
  expect(reportCostText({ cost: 2.5 })).toBe("$2.50")
  expect(reportCostText({ costCoverage: { pricedRequests: 0, unpricedRequests: 1 } })).toBe("No price for this request")
  expect(reportCostText({})).toBe("")
  const days = dailySpend({ group: "day", rows: [{ ...row("2026-10-15"), costCoverage: { pricedRequests: 0, unpricedRequests: 3 } }], rowCount: 1, total: row("total") }, Date.UTC(2026, 9, 15))
  expect(spendCostText(days.at(-1)!)).toBe("No prices for these 3 requests")
  expect(dayCostText(days.at(-1)!)).toBe("No prices for these 3 requests")
  expect(spendCostText(spendMetrics(days))).toBe("No prices for these 3 requests")
  expect(spendCostText(days.at(-2)!)).toBe("No retained requests")
  expect(dayCostText(days.at(-2)!)).toBe("")
  const freeDays = dailySpend({ group: "day", rows: [{ ...row("2026-10-15", 0, "recorded"), costCoverage: { pricedRequests: 1, unpricedRequests: 0 } }], rowCount: 1, total: row("total") }, Date.UTC(2026, 9, 15))
  expect(dayCostText(freeDays.at(-1)!)).toBe("$0.00")
})

test("chart detail stays beside its anchor but inside both card and viewport", () => {
  const card = { left: 16, top: 100, width: 358, height: 360 }
  expect(tooltipPosition(card, { width: 390, height: 844 }, { x: 50, y: 250 }, { width: 220, height: 80 })).toEqual({ left: 46, top: 162 })
  expect(tooltipPosition(card, { width: 390, height: 844 }, { x: 360, y: 430 }, { width: 220, height: 80 })).toEqual({ left: 130, top: 272 })
  expect(tooltipPosition({ ...card, top: 700 }, { width: 390, height: 844 }, { x: 50, y: 810 }, { width: 220, height: 80 })).toEqual({ left: 46, top: 56 })
})

test("local report bounds use exact DST and non-hour-offset midnights", () => {
  expect(usageBounds(Date.UTC(2026, 2, 8, 18), "America/New_York")).toMatchObject({
    to: Date.UTC(2026, 2, 9, 4),
    monthFrom: Date.UTC(2026, 2, 1, 5),
  })
  expect(usageBounds(Date.UTC(2026, 4, 1, 1), "Asia/Kathmandu")).toMatchObject({
    to: Date.UTC(2026, 4, 1, 18, 15),
    monthFrom: Date.UTC(2026, 3, 30, 18, 15),
  })
  const now = Date.UTC(2026, 2, 8, 18)
  const report = { group: "day" as const, rows: [row("2026-03-07", 1, "recorded"), row("2026-03-08", 2, "recorded")], total: row("total"), rowCount: 2 }
  expect(dailySpend(report, now, "America/New_York").slice(-2).map((day) => [day.key, day.cost])).toEqual([["2026-03-07", 1], ["2026-03-08", 2]])
  expect(reportKey({ group: "day", timeZone: "America/New_York" })).not.toBe(reportKey({ group: "day" }))
})

test("usage report inputs stay identical within one day so the clock does not change the recipe", () => {
  const morning = Date.UTC(2026, 8, 27, 1)
  const evening = Date.UTC(2026, 8, 27, 22)
  expect(usageReportInputs(evening, undefined)).toEqual(usageReportInputs(morning, undefined))
  expect(usageReportInputs(morning, "Asia/Bangkok")).toEqual(usageReportInputs(Date.UTC(2026, 8, 27, 12), "Asia/Bangkok"))
  expect(usageReportInputs(evening, "Asia/Bangkok"), "a new local day starts new reads").not.toEqual(usageReportInputs(morning, "Asia/Bangkok"))
  const inputs = usageReportInputs(morning, "Asia/Bangkok")
  const bounds = usageBounds(morning, "Asia/Bangkok")
  expect(inputs.daily).toEqual({ group: "day", from: bounds.from, to: bounds.to, timeZone: "Asia/Bangkok", limit: 30, sort: "key", order: "asc" })
  expect(inputs.monthly).toEqual({ group: "model", from: bounds.monthFrom, to: bounds.to, timeZone: "Asia/Bangkok", limit: 200, sort: "cost", order: "desc" })
  expect(inputs.breakdown).toEqual({ group: "model", from: bounds.from, to: bounds.to, timeZone: "Asia/Bangkok", offset: 0, limit: 25, sort: "cost", order: "desc" })
  expect(usageReportInputs(morning, undefined, { group: "agent", offset: 25, sort: "tokens", order: "asc" }).breakdown).toEqual({
    group: "agent", from: usageBounds(morning).from, to: usageBounds(morning).to, offset: 25, limit: 25, sort: "tokens", order: "asc",
  })
})

test("older connectors reject new report groups and filters, which the page answers with an update prompt", () => {
  expect(reportNeedsNewerConnector({ group: "day", limit: 30 })).toBe(false)
  expect(reportNeedsNewerConnector({ group: "model", limit: 25 })).toBe(false)
  for (const input of [{ group: "prompt" as const }, { group: "task" as const }, { group: "provider-profile-model" as const }, { group: "model" as const, providerID: "openai" },
    { group: "model" as const, profile: "work" }, { group: "model" as const, modelID: "gpt" }, { group: "model" as const, selectedEffort: "high" }, { group: "day" as const, timeZone: "UTC" }])
    expect(reportNeedsNewerConnector(input)).toBe(true)
  expect(unsupportedReportMessage({ group: "task" })).toBe("Update YCoding on this machine to use this grouping or filter.")
  expect(unsupportedReportMessage({ group: "model", providerID: "openai", timeZone: "UTC" })).toBe("Update YCoding on this machine to use this grouping or filter.")
  expect(unsupportedReportMessage({ group: "day", timeZone: "UTC" })).toBe("Update YCoding on this machine to see Local usage. Switch to UTC to continue.")
  expect(unsupportedReportMessage({ group: "day" })).toBe("Update YCoding on this machine to see usage.")
})

test("a quota group heading appears once before its consecutive pivoted windows", () => {
  const windows = [
    { id: "overall", label: "Overall limit", unit: "percent" as const, used: 10 },
    { id: "Gemini Models/weekly", label: "Weekly limit", group: "Gemini Models", unit: "percent" as const, used: 25 },
    { id: "Gemini Models/five-hour", label: "Five hour limit", group: "Gemini Models", unit: "percent" as const, used: 100 },
    { id: "Claude and GPT models/weekly", label: "Weekly limit", group: "Claude and GPT models", unit: "percent" as const, used: 60 },
    { id: "Gemini 4 Argon/weekly", label: "Weekly limit", group: "Gemini 4 Argon", unit: "percent" as const, used: 0 },
  ]
  expect(windows.map((_, index) => quotaGroupHeading(windows, index))).toEqual([undefined, "Gemini Models", undefined, "Claude and GPT models", "Gemini 4 Argon"])
  expect(quotaGroupHeading([], 0)).toBeUndefined()
})

test("an unsuccessful section settlement keeps its last good data and an older answer cannot replace it", () => {
  const ready = { phase: "ready", data: "visible", asOf: 2 } as const
  expect(settleUsageSection(ready, { phase: "preparing" })).toMatchObject({ phase: "preparing", data: "visible" })
  expect(settleUsageSection(ready, { phase: "error", message: "Report failed" })).toMatchObject({ phase: "error", message: "Report failed", data: "visible" })
  expect(settleUsageSection(ready, { phase: "ready", data: "older", asOf: 1 })).toEqual(ready)
  expect(settleUsageSection(ready, { phase: "ready", data: "newer", asOf: 3 })).toEqual({ phase: "ready", data: "newer", asOf: 3 })
})

test("the daily report follows the provider and model selection and no other breakdown filter", () => {
  const now = Date.UTC(2026, 9, 28, 12)
  expect(usageReportInputs(now, undefined).daily).not.toHaveProperty("providerID")
  const filtered = usageReportInputs(now, undefined, { group: "model", offset: 0, sort: "cost", order: "desc", providerID: "openai", modelID: "gpt-6-sol", profile: "Work", selectedEffort: "high" })
  expect(filtered.daily).toMatchObject({ group: "day", providerID: "openai", modelID: "gpt-6-sol", limit: 30 })
  expect(filtered.daily).not.toHaveProperty("profile")
  expect(filtered.daily).not.toHaveProperty("selectedEffort")
  expect(reportKey(filtered.daily)).not.toBe(reportKey(usageReportInputs(now, undefined).daily))
  expect(filtered.monthly).not.toHaveProperty("providerID")
})

test("breakdown scope names own versus recursive aggregation and row notes say which groups recurse", () => {
  expect(usageScopeLabel("backend")).toBe("Backend · every retained request")
  expect(usageScopeLabel("session")).toBe("Session · its own requests")
  expect(usageScopeLabel("family")).toBe("Family · root and descendants")
  expect(usageScopeLabel("subtree")).toBe("Subtree · Session and descendants")
  expect(usageScopeLabel(undefined)).toBeUndefined()
  expect(breakdownRowNote("session")).toContain("own requests")
  expect(breakdownRowNote("prompt")).toContain("descendant work")
  expect(breakdownRowNote("task")).toBe("Inclusive task rows overlap; do not add them for a family total. Duration runs from first start to last end and includes idle time.")
  expect(breakdownRowNote("model")).toBeUndefined()
})

test("quota presentation removes local spend without losing provider windows or diagnostics", () => {
  const base: UsageProvider = { providerID: "openrouter", label: "OpenRouter", status: "available", source: "provider_api", stability: "stable", updatedAt: 1, windows: [
    { id: "daily", label: "Today", unit: "usd", used: 0 },
    { id: "weekly", label: "This Week", unit: "usd", used: 8 },
    { id: "monthly", label: "This Month", unit: "usd", used: 20 },
    { id: "credits", label: "Credits", unit: "usd", used: 0, limit: 50 },
    { id: "balance", label: "Balance", unit: "usd", remaining: 0 },
    { id: "daily", label: "Daily limit", unit: "usd", used: 1, limit: 5 },
  ] }
  expect(visibleProviders([base])[0]?.windows.map((window) => window.label)).toEqual(["Today", "This Week", "This Month", "Credits", "Balance", "Daily limit"])
  expect(visibleProviders([{ ...base, source: "local_session" }])).toEqual([])
  expect(visibleProviders([{ ...base, windows: base.windows.slice(0, 3) }])[0]?.windows).toEqual(base.windows.slice(0, 3))
  expect(visibleProviders([{ ...base, status: "stale", windows: [], message: "Refresh failed" }])).toHaveLength(1)
  expect(visibleProviders([{ ...base, status: "error", windows: [], message: "Provider usage refresh failed" }])).toHaveLength(1)
  for (const providerID of ["openai", "anthropic"]) {
    const unauthorized: UsageProvider = { ...base, providerID, source: "provider_internal_api", status: "unauthorized", windows: [], message: "Provider usage credentials are unauthorized" }
    expect(visibleProviders([unauthorized])).toEqual([unauthorized])
    expect(visibleProviders([{ ...unauthorized, windows: [{ id: "week", label: "Week", unit: "percent", used: 25 }] }])).toHaveLength(1)
  }
})

test("Stats requests UTC week activity, top model by tokens and distinct Sessions with the same filter scope", () => {
  const input = usageStatsInputs(Date.UTC(2026, 11, 1, 23), { provider: "test", profile: "Second", model: "fixture", effort: "high" })
  for (const report of Object.values(input)) expect(report).toMatchObject({ from: Date.UTC(2025, 11, 7), to: Date.UTC(2026, 11, 2), providerID: "test", profile: "Second", modelID: "fixture", selectedEffort: "high" })
  expect(input.daily).toMatchObject({ group: "day", sort: "key", order: "asc" })
  expect(input.monthly).toMatchObject({ group: "model", sort: "tokens", order: "desc", limit: 1 })
  expect(input.breakdown).toMatchObject({ group: "session", limit: 1 })
})

test("a failed usage read names its cause, the saved sample time and the next action", () => {
  expect(usageReadFailure({ retained: true, time: "07:09 GMT+7", message: "Machine did not answer in 10 s", unsupported: false }))
    .toBe("Latest read failed: Machine did not answer in 10 s · showing usage from 07:09 GMT+7 · Retry to refresh")
  expect(usageReadFailure({ retained: false, message: "Usage is not available for this scope", unsupported: false }))
    .toBe("Could not read usage: Usage is not available for this scope · Check the machine connection, then Retry")
  expect(usageReadFailure({ retained: false, unsupported: false })).toBe("Could not read usage · Check the machine connection, then Retry")
  expect(usageReadFailure({ retained: true, time: "07:09 GMT+7", unsupported: true })).toBe("Usage needs a newer machine · showing usage from 07:09 GMT+7 · Update YCoding on this machine")
})

test("offline usage names the saved sample time and never claims one it does not have", () => {
  expect(usageOfflineStatus({ retained: true, time: "07:09 GMT+7" })).toBe("Offline · showing usage from 07:09 GMT+7")
  expect(usageOfflineStatus({ retained: true })).toBe("Offline · showing the last saved usage")
  expect(usageOfflineStatus({ retained: false, time: "07:09 GMT+7" })).toBe("Offline · connect this machine to read usage")
})

test("a section failure is named before unrelated stale limits and a preparing report keeps its real sample time", () => {
  const base = { connected: true, retained: true, time: "07:09 GMT+7", staleLimits: false, backfilling: false }
  const ready = ["ready", "ready", "ready", "ready", "ready"] as const
  expect(usageStatus({ ...base, phases: ["ready", "ready", "error", "ready", "ready"], failure: { message: "Daily report failed", unsupported: false }, staleLimits: true }))
    .toBe("Latest read failed: Daily report failed · showing usage from 07:09 GMT+7 · Retry to refresh")
  expect(usageStatus({ ...base, phases: ready, staleLimits: true })).toBe("Some limits are stale")
  expect(usageStatus({ ...base, phases: ["ready", "ready", "preparing", "ready", "ready"] }))
    .toBe("Reports are still being prepared on this machine · showing usage from 07:09 GMT+7 · Refresh to read them again")
  expect(usageStatus({ ...base, retained: false, time: undefined, phases: ["preparing", "preparing", "preparing", "preparing", "preparing"] }))
    .toBe("Reports are still being prepared on this machine. Refresh to read them again.")
  expect(usageStatus({ ...base, phases: ["loading", "ready", "ready", "ready", "ready"] })).toBe("Updating")
  expect(usageStatus({ ...base, connected: false, phases: ready })).toBe("Offline · showing usage from 07:09 GMT+7")
  expect(usageStatus({ ...base, phases: ready })).toBe("Updated 07:09 GMT+7")
  expect(usageStatus({ ...base, retained: false, time: undefined, phases: ready })).toBe("No usage report is available yet. Refresh to read it again.")
})

test("the provider limits page counts and lists only providers that can report a limit", () => {
  const entry = (providerID: string, status: string, windows: number) => ({ providerID, status, windows: Array.from({ length: windows }, () => ({})) }) as unknown as UsageProvider
  const listed = reportingProviders([entry("codex", "available", 2), entry("catalogue", "unsupported", 0), entry("google", "stale", 0), entry("local", "unsupported", 1)])
  expect(listed.map((provider) => provider.providerID)).toEqual(["codex", "google", "local"])
})

test("cache figures count reads over the input that reported them and never invent a zero", () => {
  const total = (input: number, read: number, write: number, readReported: boolean, writeReported: boolean, cacheReportedInput?: number) =>
    ({ logical: 3, usageReportedRequests: 3, tokens: { input, output: 10, reasoning: 5, cache: { read, write } }, cacheReadReported: readReported, cacheWriteReported: writeReported, cacheReportedInput })
  const reported = total(600, 700, 100, true, true, 1400)
  expect([cacheReadFigure(reported), cacheWriteFigure(reported), cacheHitFigure(reported)]).toEqual(["700", "100", "50%"])
  const mixed = total(1600, 700, 100, false, false, 1400)
  expect([cacheReadFigure(mixed), cacheWriteFigure(mixed), cacheHitFigure(mixed)]).toEqual(["≥700", "≥100", "50% · incomplete"])
  const silent = total(1000, 0, 0, false, false)
  expect([cacheReadFigure(silent), cacheWriteFigure(silent), cacheHitFigure(silent)]).toEqual([undefined, undefined, undefined])
  expect(cacheHitFigure(total(600, 700, 100, false, false))).toBeUndefined()
  const zero = total(1000, 0, 0, true, true, 1000)
  expect([cacheReadFigure(zero), cacheWriteFigure(zero), cacheHitFigure(zero)]).toEqual(["0", "0", "0%"])
})

test("cache accounting: reported counters remain independent of general usage coverage and a partial hit cannot look complete", () => {
  const mixed = { logical: 2, physical: 3, usageReportedRequests: 2, cacheReadReported: false, cacheWriteReported: true,
    cacheReportedInput: 100, tokens: { input: 30, output: 450, reasoning: 250, cache: { read: 50, write: 20 } } }
  expect([cacheReadFigure(mixed), cacheWriteFigure(mixed), cacheHitFigure(mixed)]).toEqual(["≥50", "20", "50% · incomplete"])
  const complete = { ...mixed, cacheReadReported: true }
  expect(cacheHitFigure(complete)).toBe("50%")
  expect(cacheHitFigure({ ...complete, usageReportedRequests: 1 })).toBe("50% · incomplete")
  for (const cacheReportedInput of [0, 40, 101, undefined]) expect(cacheHitFigure({ ...complete, cacheReportedInput })).toBeUndefined()
  const cacheOnly = { ...mixed, usageReportedRequests: 0, cacheReportedInput: undefined, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 12, write: 0 } } }
  expect([cacheReadFigure(cacheOnly), cacheWriteFigure(cacheOnly), cacheHitFigure(cacheOnly)]).toEqual(["≥12", "0", undefined])
  const both = { ...cacheOnly, cacheWriteReported: false, tokens: { ...cacheOnly.tokens, cache: { read: 12, write: 8 } } }
  expect([cacheReadFigure(both), cacheWriteFigure(both), cacheHitFigure(both)]).toEqual(["≥12", "≥8", undefined])
  expect(usageCoverage(both)).toBe("Only cache counts were reported")
  expect(cacheHitFigure({ ...both, cacheReportedInput: 20 })).toBeUndefined()
  const daily = dailySpend({ group: "day", rows: [{ ...row("2026-10-28"), ...both }], rowCount: 1, total: { ...row("total"), ...both } }, Date.UTC(2026, 9, 28))
  expect(tokenFigure(daily.at(-1)!, daily.at(-1)!.tokens)).toBeUndefined()
  expect(usageCoverage(spendMetrics(daily))).toBe("Only cache counts were reported")
  expect(providerDistribution({ group: "day", rows: [{ ...row("2026-10-28"), ...both }], rowCount: 1, total: { ...row("total"), ...both } }, [], "tokens").segments).toEqual([])
})

test("cache accounting: an independently partial counter marks the day, period and provider amount as a lower bound", () => {
  const today = Date.UTC(2026, 9, 28, 12)
  const mixed = { ...row("2026-10-28"), usageReportedRequests: 2, cacheReadReported: true, cacheWriteReported: false,
    tokens: { input: 60, output: 11, reasoning: 2, cache: { read: 25, write: 8 } } }
  const report = { group: "day" as const, rows: [mixed], total: mixed, rowCount: 1 }
  const days = dailySpend(report, today)
  for (const day of [days.at(-1)!, spendMetrics(days)]) expect(tokenFigure(day, day.tokens)).toBe("≥106")
  expect([cacheReadFigure(mixed), cacheWriteFigure(mixed), tokenFigure(mixed, 60)]).toEqual(["25", "≥8", "60"])
  expect(providerDistribution(report, [], "tokens").segments[0]).toMatchObject({ value: 106, lowerBound: true })
})
