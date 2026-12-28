import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { remoteKeys } from "../queries"
import { createRemoteStore } from "../store"
import { UsageDock } from "./usage-dock"
import { UsagePage } from "./usage"
import { reportKey, usageReportInputs, usageStageReportKey, type UsageReport, type UsageStage } from "./usage-model"
import { usageRereadMs } from "./usage-reread"
import { usageTickRead, nextPreparingSettleDelay, rebindTodayFilters, REPORT_PREPARING_SETTLE_DELAYS_MS, shouldRetainBreakdown, usageRowNavigation, usageTaskOwner, usageViewForGroup } from "./usage-screens"

const now = Date.now()
const nowDate = new Date(now)
const dayStart = Date.UTC(nowDate.getUTCFullYear(), nowDate.getUTCMonth(), nowDate.getUTCDate())

function makeReportRow(
  key: string,
  label: string,
  overrides: Partial<UsageReport["rows"][number]> = {},
): UsageReport["rows"][number] {
  return {
    key,
    label,
    logical: 2,
    physical: 2,
    helpers: 0,
    continued: 0,
    fallback: 0,
    usageReportedRequests: 2,
    tokens: { input: 1000, output: 200, reasoning: 50, cache: { read: 400, write: 100 } },
    cost: 0.42,
    costProvenance: "recorded",
    costCoverage: { pricedRequests: 2, unpricedRequests: 0 },
    speed: {
      samples: 2,
      generationSamples: 2,
      providerTimedSamples: 2,
      observedSamples: 2,
      meanTokensPerSecond: 40,
      outputTokensPerSecond: 38,
      firstOutputP95Ms: 850,
    },
    ...overrides,
  }
}

function makeReport(group: UsageReport["group"], rows: readonly UsageReport["rows"][number][], extra: Partial<UsageReport> = {}): UsageReport {
  return {
    group,
    scope: "backend",
    rowCount: rows.length,
    total: {
      logical: rows.reduce((sum, row) => sum + row.logical, 0),
      physical: rows.reduce((sum, row) => sum + row.physical, 0),
      helpers: 0,
      continued: 0,
      fallback: 0,
      usageReportedRequests: rows.reduce((sum, row) => sum + (row.usageReportedRequests ?? 0), 0),
      tokens: {
        input: rows.reduce((sum, row) => sum + row.tokens.input, 0),
        output: rows.reduce((sum, row) => sum + row.tokens.output, 0),
        reasoning: rows.reduce((sum, row) => sum + row.tokens.reasoning, 0),
        cache: {
          read: rows.reduce((sum, row) => sum + row.tokens.cache.read, 0),
          write: rows.reduce((sum, row) => sum + row.tokens.cache.write, 0),
        },
      },
      cost: rows.reduce((sum, row) => sum + (row.cost ?? 0), 0),
      costCoverage: {
        pricedRequests: rows.reduce((sum, row) => sum + (row.costCoverage?.pricedRequests ?? 0), 0),
        unpricedRequests: rows.reduce((sum, row) => sum + (row.costCoverage?.unpricedRequests ?? 0), 0),
      },
    },
    rows,
    ...extra,
  }
}

function renderUsagePage(props: { readonly screen?: number; readonly projectKey?: string }, configureStage: (stage: UsageStage) => UsageStage, connected = true): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  const previousStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage")
  const previousMatchMedia = Object.getOwnPropertyDescriptor(globalThis, "matchMedia")
  const previousDocument = Object.getOwnPropertyDescriptor(globalThis, "document")
  const previousResizeObserver = Object.getOwnPropertyDescriptor(globalThis, "ResizeObserver")
  const storage = new Map<string, string>()
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: (key: string) => storage.get(key) ?? null, setItem: (key: string, value: string) => storage.set(key, value) },
  })
  Object.defineProperty(globalThis, "matchMedia", {
    configurable: true,
    value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
  })
  Object.defineProperty(globalThis, "ResizeObserver", {
    configurable: true,
    value: class { observe() {} disconnect() {} },
  })
  Object.defineProperty(globalThis, "document", {
    configurable: true,
    value: {
      fonts: { addEventListener: () => {}, removeEventListener: () => {}, ready: Promise.resolve() },
      addEventListener: () => {},
      removeEventListener: () => {},
      getElementById: () => null,
      querySelectorAll: () => [],
    },
  })
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      location: { search: "", hash: "" },
      innerWidth: 1440,
      innerHeight: 900,
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => true,
    },
  })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    store.container.setState((current) => ({
      ...current,
      activeDeviceID: "dev_alpha",
      generation: 1,
      transport: connected ? { kind: "open" as const } : { kind: "closed" as const, code: 1006, reason: "offline", retryable: true },
      connection: connected
        ? { kind: "connected" as const, deviceID: "dev_alpha", deviceName: "Studio Mac" }
        : { kind: "offline" as const, deviceID: "dev_alpha", deviceName: "Studio Mac" },
    }))
    const scope = { deviceID: "dev_alpha", generation: 1 }
    const baseStage: UsageStage = {
      overview: {
        phase: "ready",
        asOf: now,
        data: { backfilling: false, live: { asOf: now, active: 0, streaming: 0, models: [], history: [] } },
      },
      quota: {
        phase: "ready",
        asOf: now,
        data: {
          status: "ready",
          providers: [
            {
              providerID: "openai",
              label: "OpenAI",
              status: "available",
              source: "provider_api",
              stability: "stable",
              updatedAt: now - 120_000,
              windows: [{ id: "5h", label: "5 hours", unit: "percent", used: 27, remaining: 73, limit: 100 }],
            },
          ],
          forecast: { asOf: now, localScope: "backend", localRates: [], quotas: [] },
        },
      },
      reports: {},
    }
    store.queryClient.setQueryData(remoteKeys.usageStage(scope), configureStage(baseStage))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <UsagePage active={false} screen={props.screen} projectKey={props.projectKey} />
      </RemoteProvider>
    ))
  } finally {
    store.queryClient.unmount()
    store.dispose()
    const restore = (name: string, descriptor: PropertyDescriptor | undefined) => {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor)
      else Reflect.deleteProperty(globalThis, name)
    }
    restore("window", previousWindow)
    restore("localStorage", previousStorage)
    restore("matchMedia", previousMatchMedia)
    restore("document", previousDocument)
    restore("ResizeObserver", previousResizeObserver)
  }
}

describe("usage screen state and drilldown transitions", () => {
  test("usageViewForGroup keeps active view and screen aligned with breakdown group selections", () => {
    expect(usageViewForGroup("model")).toBe("Models")
    expect(usageViewForGroup("provider")).toBe("Models")
    expect(usageViewForGroup("provider-model")).toBe("Models")
    expect(usageViewForGroup("provider-profile-model")).toBe("Models")
    expect(usageViewForGroup("model-id")).toBe("Models")
    expect(usageViewForGroup("profile")).toBe("Models")
    expect(usageViewForGroup("day")).toBe("Daily")
    expect(usageViewForGroup("hour")).toBe("Hourly")
    expect(usageViewForGroup("month")).toBe("Monthly")
    expect(usageViewForGroup("session")).toBe("Sessions")
    expect(usageViewForGroup("project")).toBe("Projects")
    expect(usageViewForGroup("agent")).toBe("Agents")
    expect(usageViewForGroup("prompt")).toBe("Prompts")
    expect(usageViewForGroup("task")).toBe("Tasks")
  })

  test("usageRowNavigation produces real session, project and model drilldowns and refuses global or invalid targets", () => {
    expect(usageRowNavigation(makeReportRow("ses_abc123", "Release chat"), "session", "dev_alpha")).toMatchObject({
      kind: "open-session",
      sessionID: "ses_abc123",
      href: "/remote/session?session_id=ses_abc123&device_id=dev_alpha",
    })
    expect(usageRowNavigation(makeReportRow("not a valid id!", "Bad"), "session", "dev_alpha")).toBeUndefined()

    expect(usageRowNavigation(makeReportRow("proj_ycoding", "YCoding"), "project", "dev_alpha")).toMatchObject({
      kind: "open-projects",
      projectKey: "proj_ycoding",
      href: "/remote/projects",
    })
    expect(usageRowNavigation(makeReportRow("global", "Global (no project)"), "project", "dev_alpha")).toBeUndefined()

    expect(usageRowNavigation(makeReportRow("p1", "Prompt 1", { dimensions: { group: "prompt", anchor: { sessionID: "ses_prompt1", inputID: "inp_1" }, attribution: "complete" } }), "prompt", "dev_alpha")).toMatchObject({
      kind: "open-session",
      sessionID: "ses_prompt1",
      href: "/remote/session?session_id=ses_prompt1&device_id=dev_alpha",
    })
    expect(usageRowNavigation(makeReportRow("p2", "Unattributed", { dimensions: { group: "prompt", attribution: "unattributed" } }), "prompt", "dev_alpha")).toBeUndefined()

    expect(usageRowNavigation(makeReportRow("t1", "Task 1", { dimensions: { group: "task", sessionID: "ses_task1", attribution: "complete" } }), "task", "dev_alpha")).toMatchObject({
      kind: "open-session",
      sessionID: "ses_task1",
      href: "/remote/session?session_id=ses_task1&device_id=dev_alpha",
    })
    expect(usageRowNavigation(makeReportRow("t2", "Unattributed", { dimensions: { group: "task", attribution: "unattributed" } }), "task", "dev_alpha")).toBeUndefined()

    expect(usageRowNavigation(makeReportRow("prov:openai", "OpenAI", { dimensions: { group: "provider", providerID: "openai" } }), "provider", "dev_alpha")).toMatchObject({
      kind: "drill-provider-models",
      providerID: "openai",
    })
    expect(usageRowNavigation(makeReportRow("prof:openai:work", "OpenAI · Work", { dimensions: { group: "profile", providerID: "openai", profile: "work", profileState: "recorded" } }), "profile", "dev_alpha")).toMatchObject({
      kind: "drill-profile",
      providerID: "openai",
      profile: "work",
    })
    expect(usageRowNavigation(makeReportRow("prof:openai:default", "OpenAI · default", { dimensions: { group: "profile", providerID: "openai", profileState: "provider-default" } }), "profile", "dev_alpha")).toBeUndefined()
    expect(usageRowNavigation(makeReportRow("mid:gpt-6", "gpt-6", { dimensions: { group: "model-id", modelID: "gpt-6" } }), "model-id", "dev_alpha")).toMatchObject({
      kind: "drill-model-id",
      modelID: "gpt-6",
    })
    expect(usageRowNavigation(makeReportRow("pm:openai:gpt-6", "openai/gpt-6", { dimensions: { group: "provider-model", providerID: "openai", modelID: "gpt-6" } }), "provider-model", "dev_alpha")).toBeUndefined()
  })

  test("shouldRetainBreakdown keeps the table mounted only for same-group updates and never retains stale cross-group rows", () => {
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "session", "error")).toBe(true)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "session", "loading")).toBe(true)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "session", "preparing")).toBe(true)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "session", undefined)).toBe(true)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "session", "unsupported")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "session", "ready")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "agent" } }, "s1", "prompt", "loading")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "agent" } }, "s1", "prompt", "preparing")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "agent" } }, "s1", "prompt", undefined)).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "project", "error")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "project", "unsupported")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s1", "project", "ready")).toBe(false)
    expect(shouldRetainBreakdown({ scope: "s1", input: { group: "session" } }, "s2", "session", "loading")).toBe(false)
  })

  test("nextPreparingSettleDelay bounds idle report settlement retries and stops after exhausting delays", () => {
    expect(REPORT_PREPARING_SETTLE_DELAYS_MS.length).toBeGreaterThanOrEqual(2)
    expect(nextPreparingSettleDelay(-1)).toBeUndefined()
    expect(nextPreparingSettleDelay(0)).toBe(REPORT_PREPARING_SETTLE_DELAYS_MS[0])
    expect(nextPreparingSettleDelay(REPORT_PREPARING_SETTLE_DELAYS_MS.length - 1)).toBe(
      REPORT_PREPARING_SETTLE_DELAYS_MS[REPORT_PREPARING_SETTLE_DELAYS_MS.length - 1],
    )
    expect(nextPreparingSettleDelay(REPORT_PREPARING_SETTLE_DELAYS_MS.length)).toBeUndefined()
  })

  test("a page whose reports are still preparing reads again until they are there, inside the idle request target", () => {
    const quick = REPORT_PREPARING_SETTLE_DELAYS_MS.reduce((sum, delay) => sum + delay, 0)
    expect(quick).toBeGreaterThanOrEqual(usageRereadMs)
    expect(Math.max(...REPORT_PREPARING_SETTLE_DELAYS_MS)).toBeLessThanOrEqual(9_000)
    expect(REPORT_PREPARING_SETTLE_DELAYS_MS.length + 600_000 / usageRereadMs).toBeLessThanOrEqual(20)
    for (const phases of [["preparing", "ready"], ["ready", undefined, "ready", "preparing"]])
      expect(usageTickRead(phases)).toEqual({ reason: "settle" })
    expect(usageTickRead(["ready", "error", undefined])).toEqual({ reason: "reconnect", section: "quota" })
  })

  test("rebindTodayFilters updates Today bounds when timezone changes while leaving custom user ranges intact", () => {
    const utcToday = { from: Date.UTC(2026, 11, 20), to: Date.UTC(2026, 11, 21) }
    const localToday = { from: Date.UTC(2026, 11, 19, 17), to: Date.UTC(2026, 11, 20, 17) }
    const customRange = { from: Date.UTC(2026, 11, 1), to: Date.UTC(2026, 11, 10) }

    expect(rebindTodayFilters({ provider: "openai", profile: "", model: "", effort: "", range: "custom", ...utcToday }, utcToday, localToday)).toEqual({
      provider: "openai", profile: "", model: "", effort: "", range: "custom", ...localToday,
    })
    expect(rebindTodayFilters({ provider: "openai", profile: "", model: "", effort: "", range: "custom", ...customRange }, utcToday, localToday)).toEqual({
      provider: "openai", profile: "", model: "", effort: "", range: "custom", ...customRange,
    })
    expect(rebindTodayFilters({ provider: "", profile: "", model: "", effort: "", range: "last7" }, utcToday, localToday)).toEqual({
      provider: "", profile: "", model: "", effort: "", range: "last7",
    })
  })

  test("#124, #122, #123 and #129 expose honest error, unsupported, offline and stale states", () => {
    const inputs = usageReportInputs(dayStart, undefined, { group: "session", offset: 0, sort: "cost", order: "desc" })
    const statsErrorHtml = renderUsagePage({ screen: 124 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("daily", inputs.daily)]: { phase: "error", message: "Daily trend query timed out." },
        [usageStageReportKey("monthly", inputs.monthly)]: { phase: "unsupported", message: "Update YCoding on this machine to compare model speed." },
      },
    }))
    expect(statsErrorHtml).toContain("Daily trend query timed out.")
    expect(statsErrorHtml).toContain("Update YCoding on this machine to compare model speed.")

    const sessionUnsupportedHtml = renderUsagePage({ screen: 122 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", inputs.breakdown)]: { phase: "unsupported", message: "Update YCoding on this machine to use this grouping or filter." },
      },
    }))
    expect(sessionUnsupportedHtml).toContain("Update YCoding on this machine to use this grouping or filter.")
    expect(sessionUnsupportedHtml).not.toContain("Open session")

    const projectInputs = usageReportInputs(dayStart, undefined, { group: "project", offset: 0, sort: "cost", order: "desc" })
    const offlineProjectHtml = renderUsagePage({ screen: 123 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", projectInputs.breakdown)]: {
          phase: "ready",
          asOf: now - 300_000,
          data: makeReport("project", [makeReportRow("proj_alpha", "Alpha")]),
        },
      },
    }), false)
    expect(offlineProjectHtml).toContain("Offline · showing the last saved breakdown")
    expect(offlineProjectHtml).toContain("Open projects")

    const limitsHtml = renderUsagePage({ screen: 129 }, (stage) => ({
      ...stage,
      quota: {
        phase: "ready",
        asOf: now,
        data: {
          status: "ready",
          providers: [
            {
              providerID: "openai",
              label: "OpenAI",
              status: "stale",
              source: "provider_api",
              stability: "stable",
              updatedAt: now - 3_600_000,
              message: "Quota check timed out.",
              windows: [{ id: "5h", label: "5 hours", unit: "percent", used: 60, remaining: 40, limit: 100 }],
            },
            {
              providerID: "anthropic",
              label: "Anthropic",
              status: "error",
              source: "provider_api",
              stability: "stable",
              updatedAt: now - 600_000,
              message: "Provider returned HTTP 503.",
              windows: [],
            },
          ],
          forecast: { asOf: now, localScope: "backend", localRates: [], quotas: [] },
        },
      },
    }))
    expect(limitsHtml).toContain('data-report-screen="129"')
    expect(limitsHtml).toContain("Last success")
    expect(limitsHtml).toContain("Quota check timed out.")
    expect(limitsHtml).toContain("Provider returned HTTP 503.")
    expect(limitsHtml).toContain("Retry")
  })
  test("#129 orders active provider quotas ahead of unsupported accounts with no windows", () => {
    const html = renderUsagePage({ screen: 129 }, (stage) => ({
      ...stage,
      quota: {
        phase: "ready",
        asOf: now,
        data: {
          status: "ready",
          providers: [
            {
              providerID: "pending-stream",
              label: "Pending Stream",
              status: "unsupported",
              source: "response_stream",
              stability: "observed",
              updatedAt: now - 60_000,
              windows: [],
            },
            {
              providerID: "unsupported-api",
              label: "Legacy API",
              status: "unsupported",
              source: "provider_api",
              stability: "stable",
              updatedAt: now - 60_000,
              windows: [],
            },
            {
              providerID: "openai",
              label: "OpenAI",
              status: "available",
              source: "provider_api",
              stability: "stable",
              updatedAt: now,
              windows: [{ id: "5h", label: "5 hours", unit: "percent", used: 27, remaining: 73, limit: 100 }],
            },
            {
              providerID: "anthropic",
              label: "Anthropic",
              status: "stale",
              source: "provider_api",
              stability: "stable",
              updatedAt: now - 300_000,
              message: "Timeout",
              windows: [{ id: "5h", label: "5 hours", unit: "percent", used: 14, remaining: 86, limit: 100 }],
            },
          ],
          forecast: { asOf: now, localScope: "backend", localRates: [], quotas: [] },
        },
      },
    }))
    const ids = [...html.matchAll(/data-provider-id="([^"]+)"/g)].map((match) => match[1])
    expect(ids).toEqual(["openai", "anthropic", "pending-stream", "unsupported-api"])
  })

  test("#117 Overview activity chart exposes Cost, Tokens and Requests metric switching and selected bar readout", () => {
    const inputs = usageReportInputs(dayStart, undefined)
    const html = renderUsagePage({ screen: 117 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("daily", inputs.daily)]: {
          phase: "ready",
          asOf: now,
          data: makeReport("day", [makeReportRow(new Date(dayStart).toISOString().slice(0, 10), new Date(dayStart).toISOString().slice(0, 10))]),
        },
      },
    }))
    expect(html).toContain('aria-label="Activity metric"')
    expect(html).toContain(">Cost</button>")
    expect(html).toContain(">Tokens</button>")
    expect(html).toContain(">Requests</button>")
    expect(html).toContain("usage-chart__readout")
  })
})

describe("UsagePage real component rendering for #117, #122, #123, #124, #126, #127", () => {
  test("#117 Overview exposes direct drilldowns to Provider limits, Model incidents and Breakdown without mounting quota cards", () => {
    const inputs = usageReportInputs(dayStart, undefined)
    const html = renderUsagePage({ screen: 117 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("daily", inputs.daily)]: { phase: "ready", asOf: now, data: makeReport("day", [makeReportRow("2026-12-20", "2026-12-20")]) },
      },
    }))
    expect(html).toContain('data-report-screen="117"')
    expect(html).toContain("View limits")
    expect(html).toContain("Model incidents")
    expect(html).toContain("View breakdown")
    expect(html).not.toContain('id="usage-allowances"')
    expect(html).not.toContain('class="management-layout"')
    expect(html).not.toContain('aria-label="Usage sections"')
    const spendIndex = html.indexOf('class="usage-spend"')
    const visualsIndex = html.indexOf('class="usage-visuals"')
    const generationIndex = html.indexOf('id="usage-generation-title"')
    expect(spendIndex).toBeGreaterThan(-1)
    expect(visualsIndex).toBeGreaterThan(spendIndex)
    expect(generationIndex).toBeGreaterThan(visualsIndex)
  })

  test("#126 marks breakdown busy while preparing without leaking stale rows or disabling refresh", () => {
    const promptInputs = usageReportInputs(dayStart, undefined, { group: "prompt", offset: 0, sort: "cost", order: "desc" })
    const html = renderUsagePage({ screen: 126 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", promptInputs.breakdown)]: { phase: "preparing" },
      },
    }))
    expect(html).toContain('data-report-screen="126"')
    expect(html).toMatch(/id="usage-breakdown-panel"[^>]*aria-busy="true"/)
    expect(html).toContain("Preparing breakdown")
    expect(html).toMatch(/class="usage-refresh"[^>]*aria-busy="false"/)
    expect(html).not.toContain("Agent by usage")
  })

  test("cache accounting: performance trend names omit missing peaks and qualify mixed counts", () => {
    const inputs = usageReportInputs(dayStart, undefined)
    const key = new Date(dayStart).toISOString().slice(0, 10)
    const summary = (read: number, cacheReadReported: boolean) => {
      const row = makeReportRow(key, key, { cacheReadReported, tokens: { input: 30, output: 400, reasoning: 50, cache: { read, write: 0 } } })
      const html = renderUsagePage({ screen: 124 }, (stage) => ({
        ...stage,
        reports: { [usageStageReportKey("daily", inputs.daily)]: { phase: "ready", asOf: now, data: makeReport("day", [row]) } },
      }))
      return html.match(/aria-label="Token consumption: ([^"]+)"/)?.[1]
    }
    expect(summary(0, false)).toContain("Input peak 30")
    expect(summary(0, false)).not.toContain("Cache read peak")
    expect(summary(0, true)).toContain("Cache read peak 0")
    expect(summary(120, false)).toContain("Cache read peak ≥120")
    expect(summary(120, true)).toContain("Cache read peak 120")
    expect(summary(120, true)).not.toContain("Cache write peak")
  })

  test("#124 Performance stats renders UsageTrends and ModelSpeedComparison from real reports", () => {
    const inputs = usageReportInputs(dayStart, undefined)
    const html = renderUsagePage({ screen: 124 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("daily", inputs.daily)]: { phase: "ready", asOf: now, data: makeReport("day", [makeReportRow("2026-12-20", "2026-12-20")]) },
        [usageStageReportKey("monthly", inputs.monthly)]: { phase: "ready", asOf: now, data: makeReport("model", [makeReportRow("openai/gpt-6", "GPT-6")]) },
      },
    }))
    expect(html).toContain('data-report-screen="124"')
    expect(html).toContain('data-chart="ttft"')
    expect(html).toContain('data-chart="throughput"')
    expect(html).toContain('data-group="comparison"')
  })

  test("#122 Session usage renders real session source links in both mobile and table rows", () => {
    const inputs = usageReportInputs(dayStart, undefined, { group: "session", offset: 0, sort: "cost", order: "desc" })
    const html = renderUsagePage({ screen: 122 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", inputs.breakdown)]: {
          phase: "ready",
          asOf: now,
          data: makeReport("session", [makeReportRow("ses_real1", "Release session")]),
        },
      },
    }))
    expect(html).toContain('href="/remote/session?session_id=ses_real1&amp;device_id=dev_alpha"')
    expect(html).toContain("Open session")
    expect(html).toContain("Last 30 days")
    expect(html).not.toContain("Reset filters")
    expect(reportKey(inputs.breakdown)).toContain('"group":"session"')
  })

  test("#123 Project usage links real projects to /remote/projects and omits link for Global (no project)", () => {
    const inputs = usageReportInputs(dayStart, undefined, { group: "project", offset: 0, sort: "cost", order: "desc" })
    const html = renderUsagePage({ screen: 123, projectKey: "proj_alpha" }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", inputs.breakdown)]: {
          phase: "ready",
          asOf: now,
          data: makeReport("project", [
            makeReportRow("proj_alpha", "Alpha · /repo/alpha"),
            makeReportRow("global", "Global (no project)"),
          ]),
        },
      },
    }))
    expect(html).toContain("usage-breakdown-row--selected")
    expect(html).toContain('href="/remote/projects"')
    expect(html.match(/Open projects/g)?.length).toBe(2)
  })

  test("#126 Prompt and #127 Task rows link to their real session when attributed and omit links when unattributed", () => {
    const promptInputs = usageReportInputs(dayStart, undefined, { group: "prompt", offset: 0, sort: "cost", order: "desc" })
    const promptHtml = renderUsagePage({ screen: 126 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", promptInputs.breakdown)]: {
          phase: "ready",
          asOf: now,
          data: makeReport("prompt", [
            makeReportRow("prompt:1", "inp_1", { dimensions: { group: "prompt", anchor: { sessionID: "ses_p1", inputID: "inp_1" }, attribution: "complete" } }),
            makeReportRow("prompt:2", "Unattributed", { dimensions: { group: "prompt", attribution: "unattributed" } }),
          ]),
        },
      },
    }))
    expect(promptHtml).toContain('href="/remote/session?session_id=ses_p1&amp;device_id=dev_alpha"')
    expect(promptHtml.match(/Open session/g)?.length).toBe(2)

    const taskInputs = usageReportInputs(dayStart, undefined, { group: "task", offset: 0, sort: "cost", order: "desc" })
    const taskHtml = renderUsagePage({ screen: 127 }, (stage) => ({
      ...stage,
      reports: {
        [usageStageReportKey("breakdown", taskInputs.breakdown)]: {
          phase: "ready",
          asOf: now,
          data: makeReport("task", [
            makeReportRow("task:1", "ses_t1", { dimensions: { group: "task", sessionID: "ses_t1", attribution: "complete" }, owner: { sessionID: "ses_owner", title: "Release run" } }),
            makeReportRow("task:2", "Unattributed", { dimensions: { group: "task", attribution: "unattributed" } }),
          ]),
        },
      },
    }))
    expect(taskHtml).toContain('href="/remote/session?session_id=ses_t1&amp;device_id=dev_alpha"')
    expect(taskHtml.match(/Open task/g)?.length).toBe(2)
    expect(taskHtml).toContain('href="/remote/session?session_id=ses_owner&amp;device_id=dev_alpha"')
    expect(taskHtml.match(/aria-label="Open owner Release run"/g)?.length).toBe(2)
  })

  test("a task's owner opens the launching Session and a removed owner is named without a link", () => {
    expect(usageTaskOwner({ owner: { sessionID: "ses_owner", title: "Release run" } }, "dev_alpha")).toEqual({ sessionID: "ses_owner", name: "Release run", href: "/remote/session?session_id=ses_owner&device_id=dev_alpha" })
    expect(usageTaskOwner({ owner: { sessionID: "ses_gone" } }, "dev_alpha")).toEqual({ sessionID: "ses_gone", name: "ses_gone", href: undefined })
    expect(usageTaskOwner({}, "dev_alpha")).toBeUndefined()
  })
})

describe("UsageDock partial token coverage honesty", () => {
  test("UsageDock qualifies partial token totals with ≥ and reported request count", () => {
    const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
    Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "", hash: "" } } })
    const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
    try {
      const partialDaily = makeReport("day", [
        makeReportRow(new Date(now).toISOString().slice(0, 10), new Date(now).toISOString().slice(0, 10), {
          logical: 4,
          physical: 4,
          usageReportedRequests: 1,
          tokens: { input: 2000, output: 500, reasoning: 0, cache: { read: 0, write: 0 } },
        }),
      ])
      const html = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
          <UsageDock initialRange="7d" initialMetric="tokens" dailyReport={partialDaily} projectReport={makeReport("project", [])} providers={[]} timeZone="UTC" now={now} />
        </RemoteProvider>
      ))
      expect(html).toContain("≥2.5k")
      expect(html).toContain("1/4 reported")
    } finally {
      store.queryClient.unmount()
      store.dispose()
      if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
      else Reflect.deleteProperty(globalThis, "window")
    }
  })
})
