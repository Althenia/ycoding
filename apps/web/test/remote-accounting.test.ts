import { expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { usageSlots } from "../src/remote/ui/team-model"
import { sessionCostText } from "../src/remote/ui/status-footer-model"
import { accountingPresentation } from "../src/remote/ui/usage-accounting"
import { accountedTask } from "./usage-fixture"
import { startRelayDouble, waitFor } from "./relay-double"
import { createRemoteStoreClock } from "./remote-store-clock"
import { fixtureTokens } from "./wire-peer"

test("transcript hydration and settlement do not fetch per-prompt accounting", async () => {
  const relay = await startRelayDouble({ messages: { ses_a: [
    { id: "msg_first", type: "user", text: "First", files: [], agents: [], time: { created: 1, consumed: 2 } },
    { id: "msg_next", type: "user", text: "Next", files: [], agents: [], time: { created: 3, consumed: 4 } },
  ] } })
  const store = createRemoteStore({ http: createRemoteHttp({ baseURL: relay.httpURL }), createTransport: (id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers }) })
  try {
    await store.load()
    await waitFor(() => store.state().transport.kind === "open")
    await store.selectSession("ses_a")
    expect(store.state().view?.messages.map((message) => message.id)).toEqual(["msg_first", "msg_next"])
    expect(relay.requests.filter((request) => request.operation === "session.promptCosts")).toEqual([])
    relay.pushEvent("ses_a", { id: "evt_started", created: 10, type: "session.execution.started", data: { sessionID: "ses_a" } })
    await waitFor(() => store.state().view?.status === "running")
    relay.pushEvent("ses_a", { id: "evt_child_settled", created: 11, type: "session.task.updated", data: { sessionID: "ses_child", revision: 1, change: { type: "completed" } } })
    relay.pushEvent("ses_a", { id: "evt_usage", created: 12, type: "session.usage.updated", data: { sessionID: "ses_a", cost: 0, tokens: fixtureTokens } })
    relay.pushEvent("ses_a", { id: "evt_settled", created: 13, type: "session.execution.succeeded", data: { sessionID: "ses_a" } })
    await waitFor(() => store.state().view?.status === "idle")
    expect(relay.requests.filter((request) => request.operation === "session.promptCosts")).toEqual([])
    expect(store.state().view?.messages.map((message) => message.id)).toEqual(["msg_first", "msg_next"])
  } finally { store.dispose(); await relay.stop() }
})

test("Team accounting refreshes despite retained diagnostics and qualifies a failed lookup until recovery", async () => {
  const source = { failed: false, cost: 0.25 }
  const relay = await startRelayDouble({ handler: (request) => {
    if (request.operation === "session.subagent.list") return { ok: true, value: { data: [{ sessionID: "ses_child", parentID: "ses_a", description: "Task", agent: "builder", model: { providerID: "openai", id: "gpt-5" }, background: true, state: "running", revision: 1, time: { created: 1, updated: 2 } }], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }
    if (request.operation === "session.taskCosts") return source.failed ? { ok: false, code: "internal_error", message: "Unavailable" } : { ok: true, value: { data: { tasks: [accountedTask("ses_child", source.cost, 20)], total: accountedTask("ses_child", source.cost, 20).total, history: "retained" } } }
    if (request.operation === "session.team.economics") return { ok: true, value: { data: [{ sessionID: "ses_child", cost: 0.25, tokens: accountedTask("ses_child", 0.25, 20).total.tokens, cacheHitRatio: 0.75, contextTotal: 800, contextLimit: 2000 }] } }
    return "default"
  } })
  const clock = createRemoteStoreClock()
  const store = createRemoteStore({ http: createRemoteHttp({ baseURL: relay.httpURL }), createTransport: (id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers }), schedule: clock.schedule, monotonicNow: clock.now })
  const settle = async (expected: () => boolean) => { for (let attempt = 0; attempt < 200 && !expected(); attempt += 1) { await clock.advanceBy(100); await Bun.sleep(5) } }
  try {
    await store.load(); await waitFor(() => store.state().transport.kind === "open"); store.watchTeam(true); await store.selectSession("ses_a")
    await waitFor(() => store.state().team?.status === "ready"); await store.loadTeamControls()
    await waitFor(() => store.state().team?.tasks[0]?.accounting?.total.cost.total === 0.25 && store.state().team?.tasks[0]?.contextTotal === 800)
    source.failed = true
    await clock.advanceBy(5_000)
    relay.pushEvent("ses_a", { id: "evt_cost_failure", created: 10, type: "session.execution.succeeded", data: { sessionID: "ses_a" } })
    await settle(() => store.state().team?.tasks[0]?.accountingUnavailable === true)
    const previous = store.state().team!.tasks[0]!
    expect(usageSlots(previous, {})[1]?.value).toBe("$0.25 · last confirmed")
    expect(accountingPresentation(previous.accounting!, previous.accountingUnavailable).reason).toContain("The latest cost lookup failed")
    source.failed = false; source.cost = 2
    await clock.advanceBy(5_000)
    relay.pushEvent("ses_a", { id: "evt_cost_recovery", created: 11, type: "session.execution.succeeded", data: { sessionID: "ses_a" } })
    await settle(() => store.state().team?.tasks[0]?.accounting?.total.cost.total === 2)
    expect(usageSlots(store.state().team!.tasks[0]!, {}).map((slot) => slot.value)).toEqual(["20", "$2.00", "800 / 2,000", "75% hit"])
    expect(relay.requests.filter((request) => request.operation === "session.taskCosts")).toHaveLength(3)
  } finally { store.dispose(); await relay.stop() }
})

test("Team cost reads use frozen recursive task results while context/cache stay diagnostic", async () => {
  const task = accountedTask("ses_child", 0.25, 20)
  const partial = { ...task, status: "so-far" as const, attribution: "partial" as const, total: { ...task.total, cost: { known: 0.25, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" as const } } }
  const relay = await startRelayDouble({ handler: (request) => {
    if (request.operation === "session.subagent.list") return { ok: true, value: { data: [{ sessionID: "ses_child", parentID: "ses_a", description: "Recursive task", agent: "builder", model: { providerID: "openai", id: "gpt-5" }, background: true, state: "running", revision: 1, time: { created: 1, updated: 2 } }], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }
    if (request.operation === "session.taskCosts") return { ok: true, value: { data: { tasks: [partial, accountedTask("ses_foreign", 999)], total: partial.total, history: "retained" } } }
    if (request.operation === "session.team.economics") return { ok: true, value: { data: [{ sessionID: "ses_child", cost: 999, tokens: task.total.tokens, cacheHitRatio: 0.75, contextTotal: 800, contextLimit: 2000 }] } }
    return "default"
  } })
  const store = createRemoteStore({ http: createRemoteHttp({ baseURL: relay.httpURL }), createTransport: (id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers }) })
  try {
    await store.load(); await waitFor(() => store.state().transport.kind === "open")
    store.watchTeam(true)
    await store.selectSession("ses_a")
    await waitFor(() => store.state().team?.status === "ready")
    await store.loadTeamControls()
    await waitFor(() => store.state().team?.tasks[0]?.accounting !== undefined)
    const row = store.state().team!.tasks[0]!
    expect(row.accounting).toEqual(partial)
    expect(usageSlots(row, {}).map((slot) => slot.value)).toEqual(["20", "at least $0.25 recorded · so far", "800 / 2,000", "75% hit"])
    expect(relay.requests.filter((request) => request.operation === "session.taskCosts").map((request) => request.input)).toEqual([{ sessionIDs: ["ses_child"] }])
    expect(store.state().team?.tasks).toHaveLength(1)
  } finally { store.dispose(); await relay.stop() }
})

function manyTasks(count: number) {
  return Array.from({ length: count }, (_, index) => ({ sessionID: `ses_task_${index}`, parentID: "ses_a", description: `Task ${index}`, agent: "builder", model: { providerID: "openai", id: "gpt-5" }, background: true, state: "running", revision: 1, time: { created: 1, updated: 2 } }))
}

test("with more than 100 tasks and continuous events one task-cost read completes every page, and rereads wait out the interval", async () => {
  const gate = Promise.withResolvers<void>()
  let held = true
  const relay = await startRelayDouble({ handler: async (request) => {
    if (request.operation === "session.subagent.list") return { ok: true, value: { data: manyTasks(150), summary: { total: 150, active: 150, running: 150, waiting: 0 }, cursor: {} } }
    if (request.operation === "session.taskCosts") {
      if (held) await gate.promise
      const ids = (request.input as { sessionIDs: string[] }).sessionIDs
      return { ok: true, value: { data: { tasks: ids.map((id) => accountedTask(id, 0.25, 20)), total: accountedTask("ses_a").total, history: "retained" } } }
    }
    return "default"
  } })
  const clock = createRemoteStoreClock()
  const store = createRemoteStore({ http: createRemoteHttp({ baseURL: relay.httpURL }), createTransport: (id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers }), schedule: clock.schedule, monotonicNow: clock.now })
  const costReads = () => relay.requests.filter((request) => request.operation === "session.taskCosts").map((request) => (request.input as { sessionIDs: string[] }).sessionIDs.length)
  const burst = async (prefix: string) => {
    for (let index = 0; index < 20; index += 1) relay.pushEvent("ses_a", { id: `evt_${prefix}_${index}`, created: 10 + index, type: "session.usage.updated", data: { sessionID: "ses_a", cost: 0, tokens: fixtureTokens } })
    await Bun.sleep(40)
    await clock.advanceBy(100)
    await Bun.sleep(20)
  }
  const accounted = () => store.state().team?.tasks.filter((task) => task.accounting !== undefined).length ?? 0
  try {
    await store.load(); await waitFor(() => store.state().transport.kind === "open"); store.watchTeam(true); await store.selectSession("ses_a")
    await waitFor(() => costReads().length === 1)
    await burst("held")
    expect(costReads()).toEqual([100])
    held = false
    gate.resolve()
    await waitFor(() => accounted() === 150)
    expect(costReads()).toEqual([100, 50])
    await burst("settled")
    expect(costReads()).toEqual([100, 50])
    await clock.advanceBy(4_999)
    expect(costReads()).toEqual([100, 50])
    await clock.advanceBy(1)
    await waitFor(() => costReads().length === 4)
    expect(costReads()).toEqual([100, 50, 100, 50])
    await burst("again")
    await clock.advanceBy(4_000)
    expect(costReads()).toEqual([100, 50, 100, 50])
  } finally { gate.resolve(); store.dispose(); await relay.stop() }
})

test("a connector without task costs shows the update state once and is not asked again", async () => {
  const relay = await startRelayDouble({ handler: (request) => {
    if (request.operation === "session.subagent.list") return { ok: true, value: { data: manyTasks(2), summary: { total: 2, active: 2, running: 2, waiting: 0 }, cursor: {} } }
    if (request.operation === "session.taskCosts") return { ok: false, code: "unknown_operation", message: "Unavailable" }
    return "default"
  } })
  const clock = createRemoteStoreClock()
  const store = createRemoteStore({ http: createRemoteHttp({ baseURL: relay.httpURL }), createTransport: (id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers }), schedule: clock.schedule, monotonicNow: clock.now })
  try {
    await store.load(); await waitFor(() => store.state().transport.kind === "open"); store.watchTeam(true); await store.selectSession("ses_a")
    await waitFor(() => store.state().team?.accountingUnsupported === true)
    const task = store.state().team!.tasks[0]!
    expect(usageSlots(task, { accountingUnsupported: true }).slice(0, 2).map((slot) => [slot.state, slot.value])).toEqual([["unsupported", "Update YCoding"], ["unsupported", "Update YCoding"]])
    expect(usageSlots(task, {}).slice(0, 2).map((slot) => slot.state)).toEqual(["unreported", "unreported"])
    relay.pushEvent("ses_a", { id: "evt_after_unsupported", created: 10, type: "session.execution.succeeded", data: { sessionID: "ses_a" } })
    await Bun.sleep(40); await clock.advanceBy(10_000); await Bun.sleep(20)
    expect(relay.requests.filter((request) => request.operation === "session.taskCosts")).toHaveLength(1)
    expect(store.state().team?.tasks.every((entry) => entry.accountingUnavailable !== true)).toBe(true)
  } finally { store.dispose(); await relay.stop() }
})

test("the open Session reads its own usage total, rereads after usage changes once per interval, qualifies a failed lookup and hides when unsupported", async () => {
  const source = { cost: 0.14, unpriced: 0, failed: false, supported: true }
  const relay = await startRelayDouble({ handler: (request) => {
    if (request.operation !== "session.usageReport") return "default"
    if (!source.supported) return { ok: false, code: "unknown_operation", message: "Unknown operation" }
    if (source.failed) return { ok: false, code: "internal_error", message: "Unavailable" }
    return { ok: true, value: { data: { group: "model", rows: [], rowCount: 1, scope: "session", total: { logical: 3, physical: 3, helpers: 0, continued: 0, fallback: 0,
      tokens: fixtureTokens, cost: source.cost, costProvenance: "recorded", costCoverage: { pricedRequests: 3 - source.unpriced, unpricedRequests: source.unpriced } } } } }
  } })
  const clock = createRemoteStoreClock()
  const store = createRemoteStore({ http: createRemoteHttp({ baseURL: relay.httpURL }), createTransport: (id, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers }), schedule: clock.schedule, monotonicNow: clock.now })
  const settle = async (expected: () => boolean) => { for (let attempt = 0; attempt < 200 && !expected(); attempt += 1) { await clock.advanceBy(100); await Bun.sleep(5) } }
  const reads = () => relay.requests.filter((request) => request.operation === "session.usageReport")
  const text = () => store.state().sessionUsage?.sessionID === "ses_a" ? sessionCostText(store.state().sessionUsage?.total, store.state().sessionUsage?.unavailable) : undefined
  const usage = (id: string) => relay.pushEvent("ses_a", { id, created: 10, type: "session.usage.updated", data: { sessionID: "ses_a", cost: source.cost, tokens: fixtureTokens } })
  try {
    await store.load(); await waitFor(() => store.state().transport.kind === "open"); await store.selectSession("ses_a")
    await settle(() => text() === "$0.14")
    expect(text()).toBe("$0.14")
    expect(reads().map((request) => [request.sessionID, request.input])).toEqual([["ses_a", { group: "model", scope: "session", limit: 1 }]])
    source.cost = 0.2; source.unpriced = 1
    usage("evt_usage_1")
    await settle(() => text() === "$0.20 recorded")
    expect(text()).toBe("$0.20 recorded")
    expect(reads()).toHaveLength(2)
    source.failed = true
    usage("evt_usage_2")
    await settle(() => store.state().sessionUsage?.unavailable === true)
    expect(text()).toBe("$0.20 recorded · last confirmed")
    source.failed = false; source.unpriced = 0
    usage("evt_usage_3")
    await settle(() => text() === "$0.20")
    expect(text()).toBe("$0.20")
    source.supported = false
    usage("evt_usage_4")
    await settle(() => store.state().sessionUsage === undefined)
    expect(text()).toBeUndefined()
    const before = reads().length
    usage("evt_usage_5")
    await clock.advanceBy(10_000); await Bun.sleep(20)
    expect(reads()).toHaveLength(before)
  } finally { store.dispose(); await relay.stop() }
})

test("INDEX_NOTICE_USAGE_UPDATED refreshes the open Session cost only for matching or unscoped publications", async () => {
  const source: { cost?: number; priced: number; unpriced: number } = { cost: undefined, priced: 0, unpriced: 2 }
  let indexHandlers: { readonly onIndexNotices?: (notices: readonly unknown[]) => void } | undefined
  const relay = await startRelayDouble({ handler: (request) => {
    if (request.operation !== "session.usageReport") return "default"
    return { ok: true, value: { data: { group: "model", rows: [], rowCount: 1, scope: "session", total: { logical: 2, physical: 2, helpers: 0, continued: 0, fallback: 0,
      tokens: fixtureTokens, ...(source.cost === undefined ? {} : { cost: source.cost, costProvenance: "current_catalog" }),
      costCoverage: { pricedRequests: source.priced, unpricedRequests: source.unpriced } } } } }
  } })
  const clock = createRemoteStoreClock()
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (id, handlers, fence) => {
      indexHandlers = handlers
      return createRemoteTransport({ ...fence, url: relay.wsURL(id), handlers })
    },
    schedule: clock.schedule,
    monotonicNow: clock.now,
  })
  const settle = async (expected: () => boolean) => { for (let attempt = 0; attempt < 200 && !expected(); attempt += 1) { await clock.advanceBy(100); await Bun.sleep(5) } }
  const reads = () => relay.requests.filter((request) => request.operation === "session.usageReport")
  const text = () => store.state().sessionUsage?.sessionID === "ses_a" ? sessionCostText(store.state().sessionUsage?.total, store.state().sessionUsage?.unavailable) : undefined
  try {
    await store.load(); await waitFor(() => store.state().transport.kind === "open"); await store.selectSession("ses_a")
    await settle(() => text() === "No prices for these 2 requests")
    expect(reads()).toHaveLength(1)

    source.cost = 438.37; source.priced = 1; source.unpriced = 1
    indexHandlers?.onIndexNotices?.([{ kind: "INDEX_NOTICE_USAGE_UPDATED", session_id: "ses_other" }])
    indexHandlers?.onIndexNotices?.([{ kind: "INDEX_NOTICE_QUOTA_PACE" }])
    await clock.advanceBy(10_000); await Bun.sleep(20)
    expect(reads()).toHaveLength(1)
    expect(text()).toBe("No prices for these 2 requests")

    indexHandlers?.onIndexNotices?.([{ kind: "INDEX_NOTICE_USAGE_UPDATED", session_id: "ses_a" }])
    await settle(() => text() === "$438.37 recorded")
    expect(reads()).toHaveLength(2)

    source.cost = 438.41; source.priced = 2; source.unpriced = 0
    indexHandlers?.onIndexNotices?.([{ kind: "INDEX_NOTICE_USAGE_UPDATED" }])
    await settle(() => text() === "$438.41")
    expect(reads()).toHaveLength(3)
  } finally { store.dispose(); await relay.stop() }
})
