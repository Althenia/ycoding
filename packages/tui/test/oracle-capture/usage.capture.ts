import { test } from "bun:test"
import { json } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID, type Screen } from "./common"

const tokens = (input: number, output: number, reasoning: number, read: number, write: number) => ({ input, output, reasoning, cache: { read, write } })
const opus = { id: "claude-opus-4-1", providerID: "anthropic", variant: "high", profile: "work" }
const gpt = { id: "gpt-5.6", providerID: "openai" }
const local = { id: "qwen3-coder", providerID: "ollama" }

const summary = {
  logical: 1234,
  physical: 1301,
  helpers: 9,
  continued: 4,
  fallback: 1,
  cacheReadReported: true,
  cost: 48.125,
  tokens: tokens(2_345_678, 123_456, 45_678, 987_654, 12_345),
  models: [
    { model: opus, requests: 1000, tokens: tokens(2_000_000, 100_000, 40_000, 900_000, 12_000), cacheReadReported: true, cost: 41.5, costProvenance: "recorded" },
    { model: gpt, requests: 200, tokens: tokens(300_000, 20_000, 5_678, 87_654, 345), cacheReadReported: true, cost: 6.625, costProvenance: "current_catalog" },
    { model: local, requests: 34, tokens: tokens(45_678, 3_456, 0, 0, 0) },
  ],
}

const live = {
  asOf: 9,
  active: 2,
  streaming: 1,
  outputTokensPerSecond: 42.5,
  models: [
    { model: opus, active: 2, streaming: 1, outputTokensPerSecond: 38.25 },
    { model: local, active: 0, streaming: 0 },
  ],
  history: [
    { at: 1, active: 1, outputTokensPerSecond: 10 },
    { at: 2, active: 2, outputTokensPerSecond: 40 },
    { at: 3, active: 2, outputTokensPerSecond: 25 },
    { at: 4, active: 2 },
  ],
}

const providers = [
  {
    providerID: "openai", label: "OpenAI", profile: "work", status: "available", source: "response_headers", stability: "observed", updatedAt: 1_790_000_000_000,
    windows: [
      { id: "five-hour", label: "5 hours", group: "Codex", unit: "percent", used: 42.5, limit: 100, remaining: 57.5, unlimited: false },
      { id: "weekly", label: "Weekly", group: "Codex", unit: "percent", used: 93, unlimited: false },
      { id: "credits", label: "Credits", unit: "usd", used: 12.5, limit: 50, remaining: 37.5, unlimited: false },
    ],
  },
  {
    providerID: "anthropic", label: "Anthropic", status: "error", source: "provider_api", stability: "best_effort", updatedAt: 0, windows: [],
    message: "Quota endpoint rejected the request",
  },
  { providerID: "zai", label: "Z.ai", status: "unsupported", source: "provider_api", stability: "stable", updatedAt: 0, windows: [] },
]

const forecast = {
  asOf: 1_790_000_000_000,
  localScope: "location",
  localRates: [
    { providerID: "openai", profile: "work", modelID: "gpt-5.6", observedFrom: 1_789_999_000_000, observedTo: 1_790_000_000_000, tokensPerMinute: 1234.5, tokensPerMinute5: 900, tokensPerMinute60: 999.25, estimatedUSDPerHour: 0.5, coverage: { pricedRequests: 3, unpricedRequests: 1 } },
    { providerID: "ollama", modelID: "qwen3-coder", observedFrom: 1_789_999_000_000, observedTo: 1_790_000_000_000, tokensPerMinute: 42.25, coverage: { pricedRequests: 0, unpricedRequests: 4 } },
  ],
  quotas: [
    { providerID: "openai", profile: "work", windowID: "five-hour", unit: "percent", source: "response_headers", stability: "observed", updatedAt: 1_790_000_000_000, state: "estimated", method: "quota-delta-ema", evidence: "medium", observedFrom: 1_789_999_000_000, observedTo: 1_790_000_000_000, ratePerHour: 3.5, pace: { verdict: "cutting-it-close", projectedUsedAtReset: 88.75 } },
    { providerID: "openai", profile: "work", windowID: "weekly", unit: "percent", source: "response_headers", stability: "observed", updatedAt: 1_790_000_000_000, state: "insufficient", evidence: "insufficient", reason: "No increase observed in the window" },
  ],
}

const metrics = (logical: number, t: ReturnType<typeof tokens>, cost?: number) => ({
  logical, physical: logical + 1, helpers: 0, continued: 0, fallback: 0, tokens: t, cacheReadReported: true,
  ...(cost === undefined ? {} : { cost, costProvenance: "recorded", costCoverage: { pricedRequests: logical, unpricedRequests: 0 } }),
  outcomes: { completed: logical, failed: 0, cancelled: 0 },
})

const reportRows = [
  { key: "anthropic/claude-opus-4-1/high/work", label: "Claude Opus", model: opus, ...metrics(1000, tokens(2_000_000, 100_000, 40_000, 900_000, 12_000), 41.5) },
  { key: "openai/gpt-5.6", label: "GPT 5.6", model: gpt, ...metrics(200, tokens(300_000, 20_000, 5_678, 87_654, 345), 6.625) },
  { key: "ollama/qwen3-coder", label: "Qwen", model: local, ...metrics(34, tokens(45_678, 3_456, 0, 0, 0)) },
]

type Query = { group: string; sort?: string; order?: string; offset?: number; limit?: number }
type Row = Omit<(typeof reportRows)[number], "model">
const metric = (row: Row, sort: string) => {
  const t = row.tokens
  if (sort === "key") return row.key
  if (sort === "steps") return row.logical
  if (sort === "input") return t.input
  if (sort === "output") return t.output
  if (sort === "reasoning") return t.reasoning
  if (sort === "cacheRead") return t.cache.read
  if (sort === "cacheWrite") return t.cache.write
  if (sort === "cost") return row.cost ?? 0
  return t.input + t.output + t.reasoning + t.cache.read + t.cache.write
}

function report(query: Query, rows: Row[]) {
  const sort = query.sort ?? "tokens"
  const sorted = rows.toSorted((left, right) => {
    const a = metric(left, sort)
    const b = metric(right, sort)
    const comparison = typeof a === "number" && typeof b === "number" ? a - b : String(a).localeCompare(String(b))
    return query.order === "asc" ? comparison : -comparison
  })
  return {
    group: query.group,
    rows: sorted,
    total: metrics(1234, tokens(2_345_678, 123_456, 45_678, 987_654, 12_345), 48.125),
    rowCount: rows.length,
  }
}

const DAY = 86_400_000
const dailyRows = (now: number) => {
  const today = Math.floor(now / DAY) * DAY
  return [0, 1, 2, 3, 5, 8, 9, 13, 21, 34, 35, 36, 55, 89, 144, 233].map((ago, index) => {
    const key = new Date(today - ago * DAY).toISOString().slice(0, 10)
    const scale = [9, 3, 6, 1, 12, 2, 7, 4, 10, 5, 8, 1, 11, 3, 6, 2][index]
    return { key, label: key, ...metrics(scale * 3, tokens(scale * 40_000, scale * 2_000, scale * 500, scale * 30_000, scale * 100), scale * 0.75) }
  })
}

const incidentRows = [
  { providerID: "anthropic", modelID: "claude-opus-4-1", fallbacks: 3, escalated: 2, rejected: 1, last: 1_789_990_000_000 },
  { providerID: "openai", modelID: "gpt-5.6", fallbacks: 1_204, escalated: 0, rejected: 7, last: 1_789_900_000_000 },
  { providerID: "ollama", modelID: "qwen3-coder", fallbacks: 0, escalated: 5, rejected: 0, last: 1_789_000_000_000 },
]
const incidentAgentRows = [
  { ...incidentRows[0], agent: "build" },
  { ...incidentRows[0], agent: "plan", fallbacks: 1, escalated: 0 },
  { ...incidentRows[1], agent: "build" },
]
const recentItems = [
  { id: "inc_3", time: 1_789_990_000_000, kind: "guardrail-escalated", category: "destructive-git", ruleIDs: ["git-force-push", "git-reset-hard"], agent: "build" },
  { id: "inc_2", time: 1_789_980_000_000, kind: "fallback", category: "quota", ruleIDs: [], agent: "build", target: { providerID: "openai", id: "gpt-5.6", variant: "high" } },
  { id: "inc_1", time: 1_789_970_000_000, kind: "guardrail-rejected", category: "outside-repository", ruleIDs: [], agent: "plan" },
]

type Incidents = { status?: "fail" | "empty"; guidance?: "fail" | "none" | "disabled"; recent?: "fail" | "empty" }

type Dashboard = {
  status?: "ready" | "preparing" | "error" | "fail" | "slow"
  quota?: unknown
  summary?: typeof summary
  backfilling?: boolean
  rows?: typeof reportRows
  reportStatus?: "error"
  incidents?: Incidents
}

type Exchange = { request: unknown; response: unknown }

function incidents(options: Incidents, url: URL, request: Request, exchanges: Exchange[]) {
  const query = Object.fromEntries([...url.searchParams].filter(([key]) => !key.startsWith("location")))
  const reply = (response: unknown, init?: ResponseInit) => {
    exchanges.push({ request: { method: request.method, path: url.pathname, query }, response })
    return json(response, init)
  }
  if (url.pathname === "/api/incident/report") {
    if (options.status === "fail") return reply({ message: "boom" }, { status: 500 })
    const rows = options.status === "empty" ? [] : query.group === "agent" ? incidentAgentRows : incidentRows
    return reply({ data: { rows, groups: rows.length } })
  }
  if (url.pathname === "/api/incident/recent") {
    if (options.recent === "fail") return reply({ message: "boom" }, { status: 500 })
    const items = options.recent === "empty" ? [] : recentItems.filter((item) => query.agent === undefined || item.agent === query.agent)
    return reply({ data: { items } })
  }
  if (url.pathname === "/api/incident/guidance") {
    if (request.method === "DELETE") return reply({ data: { clearedAt: 1_789_995_000_000, enabled: true } })
    if (options.guidance === "fail") return reply({ message: "boom" }, { status: 500 })
    if (options.guidance === "none") return reply({ data: { enabled: true } })
    return reply({ data: { text: `Prefer smaller, reviewable edits for ${query.provider}/${query.model}; it escalated destructive Git twice this week.`, enabled: options.guidance !== "disabled" } })
  }
  return undefined
}

function dashboard(options: Dashboard, exchanges: Exchange[]) {
  return async (url: URL, request: Request) => {
    if (url.pathname.startsWith("/api/incident/")) return incidents(options.incidents ?? {}, url, request, exchanges) ?? route(url)
    if (url.pathname !== "/api/usage/dashboard") return route(url)
    const body = (await request.json()) as { breakdown?: Query; daily?: Query; monthly?: Query }
    const reply = (response: unknown, init?: ResponseInit) => {
      exchanges.push({ request: body, response })
      return json(response, init)
    }
    if (options.status === "slow") {
      exchanges.push({ request: body, response: "pending" })
      await Bun.sleep(30_000)
      return json({ data: { status: "preparing" } })
    }
    if (options.status === "fail") return reply({ message: "boom" }, { status: 500 })
    if (options.status === "preparing") return reply({ data: { status: "preparing" } })
    if (options.status === "error") return reply({ data: { status: "error", message: "Synthetic preparation failed" } })
    if (body.breakdown && options.reportStatus === "error") return reply({ data: { status: "error", message: "Synthetic report failure" } })
    return reply({
      data: {
        status: "ready",
        asOf: 1_790_000_000_000,
        revision: "rev-1",
        ...(options.backfilling ? { backfilling: true } : {}),
        summary: options.summary ?? summary,
        quota: options.quota ?? { status: "ready", providers, forecast },
        live,
        ...(body.breakdown ? { breakdown: report(body.breakdown, options.rows ?? reportRows) } : {}),
        ...(body.daily ? { daily: report(body.daily, options.rows ?? dailyRows(Date.now())) } : {}),
        ...(body.monthly ? { monthly: report(body.monthly, options.rows ?? reportRows) } : {}),
      },
    })
  }
}

async function capture(name: string, width: number, height: number, options: Dashboard, keys: string[] = []) {
  const exchanges: Exchange[] = []
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…"),
    route: stableRoute(dashboard(options, exchanges)),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    screen.input.pressKey("x", { ctrl: true })
    await screen.renderOnce()
    screen.input.pressKey("u", { shift: true })
    await screen.renderOnce()
    await Bun.sleep(300)
    await screen.renderOnce()
    await press(screen, keys)
    await Bun.sleep(300)
    await screen.renderOnce()
    const file = `${fixtures}/usage-${name}-${width}x${height}`
    await Bun.write(`${file}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
    await Bun.write(`${file}.json`, JSON.stringify({ now: Date.now(), keys, exchanges }, null, 1) + "\n")
  } finally {
    await screen.dispose()
  }
}

async function press(screen: Screen, keys: string[]) {
  for (const key of keys) {
    const click = /^click:(\d+),(\d+)$/.exec(key)
    if (click) await screen.mouse.click(Number(click[1]), Number(click[2]))
    else if (key === "ctrl+d") screen.input.pressKey("d", { ctrl: true })
    else if (key === "pagedown") screen.input.pressKey("\u001b[6~")
    else if (key === "left" || key === "right" || key === "up" || key === "down") screen.input.pressArrow(key)
    else if (key === "tab") screen.input.pressTab()
    else if (key === "backtab") screen.input.pressTab({ shift: true })
    else if (key === "return") screen.input.pressEnter()
    else screen.input.pressKey(key === "end" ? "END" : key === "home" ? "HOME" : key)
    await Bun.sleep(150)
    await screen.renderOnce()
  }
}

for (const [width, height] of [[110, 40], [80, 24], [160, 40]]) {
  test(`overview ${width}x${height}`, () => capture("overview", width, height, {}), 40_000)
}
test("overview sort steps", () => capture("overview-steps", 110, 40, {}, ["s"]), 40_000)
test("overview sort steps asc", () => capture("overview-steps-asc", 110, 40, {}, ["s", "s"]), 40_000)
test("overview sort name", () => capture("overview-name", 110, 40, {}, ["d"]), 40_000)
test("overview loading", () => capture("overview-loading", 110, 40, { status: "slow" }), 60_000)
test("overview preparing", () => capture("overview-preparing", 110, 40, { status: "preparing" }), 40_000)
test("overview error", () => capture("overview-error", 110, 40, { status: "error" }), 40_000)
test("overview failed", () => capture("overview-failed", 110, 40, { status: "fail" }), 40_000)
test("overview backfilling", () => capture("overview-backfilling", 110, 40, { backfilling: true }), 40_000)
test("overview empty", () => capture("overview-empty", 110, 40, { summary: { ...summary, models: [], logical: 0, physical: 0, cost: undefined as never, tokens: tokens(0, 0, 0, 0, 0) } }), 40_000)
test("overview scroll", () => capture("overview-scroll", 80, 24, {}, ["down", "down", "down", "down", "down"]), 40_000)
for (const [width, height] of [[110, 40], [80, 24]]) {
  test(`quota ${width}x${height}`, () => capture("quota", width, height, {}, ["right"]), 40_000)
}
test("quota details", () => capture("quota-details", 110, 40, {}, ["right", "d"]), 40_000)
test("quota preparing", () => capture("quota-preparing", 110, 40, { quota: { status: "preparing" } }, ["tab"]), 40_000)
test("quota error", () => capture("quota-error", 110, 40, { quota: { status: "error", message: "Provider quota lookup failed" } }, ["tab"]), 40_000)
test("quota empty", () => capture("quota-empty", 110, 40, { quota: { status: "ready", providers: [], forecast: { asOf: 1, localScope: "location", localRates: [] } } }, ["tab"]), 40_000)
test("quota failed", () => capture("quota-failed", 110, 40, { status: "error" }, ["tab"]), 40_000)
for (const [width, height] of [[160, 40], [110, 40], [80, 24]]) {
  test(`models ${width}x${height}`, () => capture("models", width, height, {}, ["right", "right"]), 40_000)
}
test("models select", () => capture("models-select", 160, 40, {}, ["right", "right", "down", "down"]), 40_000)
test("models select end", () => capture("models-end", 110, 40, {}, ["right", "right", "end", "up"]), 40_000)
test("models sort cost", () => capture("models-cost", 160, 40, {}, ["right", "right", "c"]), 40_000)
test("models sort name", () => capture("models-name", 160, 40, {}, ["right", "right", "d", "d"]), 40_000)
test("models empty", () => capture("models-empty", 160, 40, { rows: [] }, ["right", "right"]), 40_000)
test("models error", () => capture("models-error", 160, 40, { reportStatus: "error" }, ["right", "right"]), 40_000)
test("daily", () => capture("daily", 160, 40, {}, ["right", "right", "right"]), 40_000)
for (const [name, next] of [
  ["hourly", 4], ["monthly", 5], ["sessions", 6], ["projects", 7], ["agents", 9], ["prompts", 10],
] as const) {
  test(`all views: ${name}`, () => {
    const keys = next <= 6 ? Array(next).fill("right") : Array(13 - next).fill("left")
    return capture(name, 110, 40, {}, keys)
  }, 40_000)
}
test("tasks", () => capture("tasks", 160, 40, {}, ["backtab", "backtab"]), 40_000)
test("nav window", () => capture("nav-tasks", 80, 24, {}, ["backtab", "backtab"]), 40_000)
test("nav wrap", () => capture("nav-wrap", 110, 40, {}, ["right", "right", "right", "right", "right", "right", "right", "right", "right", "right", "right", "right", "right"]), 40_000)
test("models group dialog", () => capture("models-group", 160, 40, {}, ["right", "right", "b"]), 40_000)
test("models range dialog", () => capture("models-range", 160, 40, {}, ["right", "right", "f"]), 40_000)
test("models effort filter", () => capture("models-effort", 160, 40, {}, ["right", "right", "e"]), 40_000)
test("models regroup", () => capture("models-regroup", 160, 40, {}, ["right", "right", "b", "down", "return"]), 40_000)
test("models last week", () => capture("models-week", 160, 40, {}, ["right", "right", "f", "down", "return"]), 40_000)
test("models effort typed", () => capture("models-effort-high", 160, 40, {}, ["right", "right", "e", "h", "i", "g", "h", "return"]), 40_000)
test("models custom range bad", () => capture("models-custom-bad", 160, 40, {}, ["right", "right", "f", "end", "return", "x", "return"]), 40_000)
for (const [width, height] of [[160, 40], [110, 40], [80, 40]]) {
  test(`stats ${width}x${height}`, () => capture("stats", width, height, {}, ["backtab", "backtab", "backtab", "backtab", "backtab"]), 40_000)
}
for (const [width, height] of [[160, 40], [110, 40], [80, 24]]) {
  test(`incidents ${width}x${height}`, () => capture("incidents", width, height, {}, ["backtab"]), 40_000)
  test(`models details ${width}x${height}`, () => capture("models-details", width, height, {}, ["right", "right", "return"]), 40_000)
}
test("stats empty", () => capture("stats-empty", 110, 40, { rows: [] }, ["backtab", "backtab", "backtab", "backtab", "backtab"]), 40_000)
test("incidents select", () => capture("incidents-select", 110, 40, {}, ["backtab", "down"]), 40_000)
test("incidents end", () => capture("incidents-end", 80, 24, {}, ["backtab", "end"]), 40_000)
test("incidents detail page", () => capture("incidents-page", 80, 24, {}, ["backtab", "pagedown"]), 40_000)
test("models details page", () => capture("models-details-page", 80, 20, {}, ["right", "right", "return", "pagedown"]), 40_000)
test("incidents agent group", () => capture("incidents-agent", 110, 40, {}, ["backtab", "b", "down", "return"]), 40_000)
test("incidents group dialog", () => capture("incidents-group", 110, 40, {}, ["backtab", "b"]), 40_000)
test("incidents range dialog", () => capture("incidents-range", 110, 40, {}, ["backtab", "f"]), 40_000)
test("incidents confirm clear", () => capture("incidents-confirm", 110, 40, {}, ["backtab", "ctrl+d"]), 40_000)
test("incidents cleared", () => capture("incidents-cleared", 110, 40, {}, ["backtab", "ctrl+d", "ctrl+d"]), 40_000)
test("incidents empty", () => capture("incidents-empty", 110, 40, { incidents: { status: "empty" } }, ["backtab"]), 40_000)
test("incidents failed", () => capture("incidents-failed", 110, 40, { incidents: { status: "fail" } }, ["backtab"]), 40_000)
test("incidents detail failed", () => capture("incidents-detail-failed", 110, 40, { incidents: { guidance: "fail", recent: "fail" } }, ["backtab"]), 40_000)
test("incidents no guidance", () => capture("incidents-none", 110, 40, { incidents: { guidance: "none", recent: "empty" } }, ["backtab"]), 40_000)
test("incidents disabled", () => capture("incidents-disabled", 110, 40, { incidents: { guidance: "disabled" } }, ["backtab"]), 40_000)
test("daily details", () => capture("daily-details", 110, 40, {}, ["right", "right", "right", "return"]), 40_000)
test("tasks details", () => capture("tasks-details", 160, 40, {}, ["backtab", "backtab", "return"]), 40_000)
test("models group narrow", () => capture("models-group", 80, 24, {}, ["right", "right", "b"]), 40_000)
test("models range narrow", () => capture("models-range", 80, 24, {}, ["right", "right", "f"]), 40_000)
test("models effort narrow", () => capture("models-effort", 80, 24, {}, ["right", "right", "e"]), 40_000)
test("models custom narrow", () => capture("models-custom", 80, 24, {}, ["right", "right", "f", "end", "return"]), 40_000)
test("click tab", () => capture("click-tab", 110, 40, {}, ["click:33,4"]), 40_000)
test("click row", () => capture("click-row", 160, 40, {}, ["right", "right", "click:10,11"]), 40_000)
test("click row details", () => capture("click-details", 160, 40, {}, ["right", "right", "click:10,10"]), 40_000)
test("click header", () => capture("click-header", 160, 40, {}, ["right", "right", "click:78,9"]), 40_000)
test("click sort", () => capture("click-sort", 160, 40, {}, ["right", "right", "click:29,36"]), 40_000)
test("click overview sort", () => capture("click-overview", 160, 40, {}, ["click:88,15"]), 40_000)
test("click details link", () => capture("click-link", 110, 40, {}, ["right", "click:5,6"]), 40_000)
test("click incident", () => capture("click-incident", 110, 40, {}, ["backtab", "click:10,11"]), 40_000)
test("click range option", () => capture("click-range", 160, 40, {}, ["right", "right", "f", "click:40,14"]), 40_000)
test("click backdrop", () => capture("click-backdrop", 160, 40, {}, ["right", "right", "f", "click:2,30"]), 40_000)
test("click group option", () => capture("click-group", 80, 24, {}, ["right", "right", "b", "click:20,14"]), 40_000)
