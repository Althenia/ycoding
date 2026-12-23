import { describe, expect, test } from "bun:test"
import { RemoteLimits, WireLimit } from "@ycoding-ai/remote"
import type { RelayRequestView } from "../src/remote/wire-views"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { loadWorkspaces } from "./remote-queries"
import { waitFor } from "./relay-double"
import { createRemoteStoreClock } from "./remote-store-clock"
import { peakClientRate, startRelayCore } from "./core-peer"
import { fixtureSnapshot } from "./wire-peer"
import { answerScenarioList } from "./scenario-list"

async function harness(count: number, statusGate?: Promise<void>) {
  let statusReads = 0
  let statusAnswers = 0
  const half = Math.ceil(count / 2)
  const sessionList = (request: RelayRequestView) => {
    const offset = Number(request.input?.cursor ?? 0)
    const limit = Number(request.input?.limit ?? RemoteLimits.maxSessionListPage)
    const odd = request.input?.workspace === "wsp_odd" ? 1 : 0
    return {
      data: Array.from({ length: Math.max(0, Math.min(limit, half - offset)) }, (_, index) => ({
        id: `ses_${(offset + index) * 2 + odd}`,
        title: `Session ${(offset + index) * 2}`,
        time: { created: 1, updated: 1 },
      })),
      cursor: {
        ...(offset > 0 ? { previous: String(Math.max(0, offset - limit)) } : {}),
        ...(offset + limit < half ? { next: String(offset + limit) } : {}),
      },
    }
  }
  const answer = async (request: RelayRequestView): Promise<unknown> => {
    const operation = request.operation
    if (operation === "session.status") {
      if (statusGate && ++statusReads === 1) await statusGate
      statusAnswers += 1
      return { running: [], attention: [] }
    }
    if (operation === "session.interrupt") return "silent"
    if (operation === "session.active") return { data: {} }
    if (operation === "catalog.get") return { agents: [], models: [], commands: [], skills: [], references: [], resources: [] }
    if (operation === "fs.find") return { files: [{ path: "src/a.ts", uri: "file:///work/src/a.ts", kind: "file" }] }
    if (operation === "workspace.list")
      return {
        data: [
          { id: "wsp_even", projectID: "prj_even", directory: "/work/even" },
          { id: "wsp_odd", projectID: "prj_odd", directory: "/work/odd" },
        ],
      }
    if (operation === "session.list") return sessionList(request)
    if (operation === "telemetry.consent.get")
      return { data: { noticeVersion: 1, consent: { enabled: false, noticeVersion: 1, decidedAt: 1 } } }
    if (operation === "session.snapshot") return fixtureSnapshot(request.sessionID!).data
    if (operation === "session.log.read") return { data: [] }
    if (["session.todo.list", "session.permission.list", "session.guardrail.request.list", "session.pending.list", "session.capturedChanges.list", "session.review.list"].includes(operation))
      return { data: [] }
    if (operation === "session.form.list") return []
    if (operation === "session.scenario.list") return answerScenarioList(request)
    if (operation === "session.autonomy.get")
      return {
        data: {
          mode: "normal",
          permissions: "manual",
          guardrails: "manual",
          answers: "manual",
          effective: { permissions: "manual", guardrails: "manual", answers: "manual", inherited: {}, deferred: false, guardrailsEnabled: true, execution: "sandboxed" },
        },
      }
    if (operation === "session.guardrail.status")
      return { data: { rootSessionID: request.sessionID, customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [], decisions: [] } }
    if (operation === "session.usageReport")
      return { data: { group: "model", rows: [], rowCount: 0, scope: "session", total: { logical: 0, physical: 0, helpers: 0, continued: 0, fallback: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } } } }
    throw new Error(`Unexpected agent operation ${operation}`)
  }
  const core = await startRelayCore({ answer })
  return {
    core,
    requests: core.agentRequests,
    get statusAnswers() { return statusAnswers },
    store: (transport: Partial<Parameters<typeof createRemoteTransport>[0]> = {}, clock?: ReturnType<typeof createRemoteStoreClock>) =>
      createRemoteStore({
        http: createRemoteHttp({ baseURL: core.httpURL }),
        createTransport: (_deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: core.wsURL(), handlers, ...transport }),
        ...(clock === undefined ? {} : { schedule: clock.schedule, monotonicNow: clock.now }),
      }),
  }
}

const count = (requests: readonly RelayRequestView[], ...operations: readonly string[]) =>
  requests.filter((request) => operations.includes(request.operation)).length

describe("remote request budget integration", () => {
  test("a pending status read does not hold the Session list, next page, or a newer inventory", async () => {
    const status = Promise.withResolvers<void>()
    const fixture = await harness(100, status.promise)
    const store = fixture.store()
    try {
      await store.load()
      await waitFor(() => store.state().sessionListStatus === "ready" && store.state().sessions.length === 25)
      await store.nextSessionsPage()
      expect(store.state().sessions).toHaveLength(50)
      expect(await loadWorkspaces(store)).toHaveLength(2)
      const listed = count(fixture.requests, "workspace.list")
      await fixture.core.invalidate()
      await waitFor(() => count(fixture.requests, "workspace.list") > listed, 500)
      await fixture.core.status([], [])
      await waitFor(() => store.state().carouselStatus === "ready", 500)
      expect(fixture.statusAnswers).toBe(0)
      status.resolve()
      expect(fixture.core.closes).toEqual([])
      expect(fixture.core.failures).toEqual([])
    } finally { status.resolve(); store.dispose(); await fixture.core.stop() }
  }, 5_000)

  test("a failed status request leaves the small Session inventory and carousel readable", async () => {
    const fixture = await harness(10)
    const logged: unknown[][] = []
    const originalError = console.error
    console.error = (...args: unknown[]) => { logged.push(args) }
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: fixture.core.httpURL }),
      createTransport: (_deviceID, handlers) => {
        const transport = createRemoteTransport({ ...noResend, url: fixture.core.wsURL(), handlers })
        return { ...transport, request: (operation, input) => operation === "session.status"
          ? Promise.reject(new Error("Synthetic status transport failure token=secret")) : transport.request(operation, input) }
      },
    })
    try {
      await store.load()
      await waitFor(() => store.state().sessions.length === 5 && store.state().carouselSessions?.length === 5)
      expect(store.state().sessionListStatus).toBe("ready")
      expect(store.state().carouselStatus).toBe("ready")
      expect(fixture.core.closes).toEqual([])
      expect(count(fixture.requests, "session.status")).toBe(0)
      expect(logged).toEqual([["Session status read failed"]])
    } finally { console.error = originalError; store.dispose(); await fixture.core.stop() }
  })

  test("a status read cut off by a dropped socket is cancelled upstream and never resets the recovered carousel", async () => {
    const status = Promise.withResolvers<void>()
    const fixture = await harness(10, status.promise)
    const store = fixture.store({ resetDelayMs: 10, random: () => 0.5 })
    try {
      await store.load()
      await waitFor(() => store.state().sessions.length === 5 && count(fixture.requests, "session.status") === 1)
      const cut = fixture.core.agent.dispatches.find((dispatch) => dispatch.operation.diagnosticName === "session.status")!
      fixture.core.drop()
      await waitFor(() => fixture.core.agent.cancelled.has(cut.requestID))
      await waitFor(() => count(fixture.requests, "session.status") === 2 && fixture.statusAnswers === 1 &&
        store.state().carouselStatus === "ready" && store.state().carouselSessions?.length === 5, 5_000)
      const carousel = store.state().carouselSessions
      status.resolve()
      await waitFor(() => fixture.statusAnswers === 2)
      await Bun.sleep(50)
      expect(store.state().carouselSessions).toEqual(carousel)
      expect(store.state().connection.kind).toBe("connected")
      expect(fixture.core.closes).toEqual([])
      expect(fixture.core.failures).toEqual([])
    } finally { status.resolve(); store.dispose(); await fixture.core.stop() }
  }, 10_000)

  for (const selected of [false, true]) test(`loads the small running and recent inventory promptly after reconnect${selected ? " with a selected Session" : ""}`, async () => {
    const fixture = await harness(10)
    const store = fixture.store({ resetDelayMs: 10, random: () => 0.5 }, createRemoteStoreClock())
    try {
      await store.load()
      await waitFor(() => store.state().sessions.length === 5 && store.state().carouselSessions?.length === 5)
      if (selected) await store.selectSession("ses_0")
      const listed = count(fixture.requests, "workspace.list")
      const paged = fixture.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined).length
      fixture.core.drop()
      await waitFor(() => store.state().connection.kind !== "connected")
      await waitFor(() => store.state().connection.kind === "connected" && count(fixture.requests, "workspace.list") > listed &&
        fixture.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined).length > paged &&
        store.state().sessionListStatus === "ready" && store.state().sessions.length === 5, 5_000)
      await waitFor(() => store.state().carouselStatus === "ready" && store.state().carouselSessions?.length === 5, 1_000)
      expect(fixture.core.closes).toEqual([])
      expect(fixture.core.failures).toEqual([])
      if (selected) expect(store.state().activeSessionID).toBe("ses_0")
    } finally { store.dispose(); await fixture.core.stop() }
  }, 10_000)

  test("keeps status, catalog, file reads, and inventory invalidation bursts within the client rate and request budget", async () => {
    const fixture = await harness(200)
    const store = fixture.store()
    try {
      await store.load()
      await waitFor(() => store.state().sessions.length === 25, 25_000)
      await fixture.core.status(["ses_2"], ["ses_4"])
      await waitFor(() => store.state().sessionStatus?.running.has("ses_2") === true, 25_000)
      await Promise.all([
        store.loadCatalog({ sessionID: "ses_2" }), store.loadCatalog({ workspaceID: "wsp_even" }),
        store.findFiles({ sessionID: "ses_2" }, "a"), store.findFiles({ workspaceID: "wsp_even" }, "a"),
      ])
      for (let index = 0; index < 123; index += 1) await fixture.core.invalidate()
      for (let index = 0; index < 121; index += 1)
        expect((await store.findFiles({ sessionID: "ses_2" }, `query-${index}`)).status).toBe("ok")
      await waitFor(() => store.state().sessionListStatus === "ready" && store.state().catalogs["session:ses_2"]?.status === "ready", 30_000)
      expect(fixture.core.closes).toEqual([])
      expect(fixture.core.failures).toEqual([])
      expect(fixture.requests.length).toBeGreaterThan(WireLimit.CLIENT_RATE)
      expect(peakClientRate(fixture.core.clientFrames)).toBeLessThanOrEqual(WireLimit.CLIENT_RATE)
      expect(count(fixture.requests, "session.status")).toBe(1)
      expect(count(fixture.requests, "catalog.get")).toBe(4)
      expect(fixture.requests.filter(request => request.operation === "catalog.get" && request.input?.commandsOnly === true)).toHaveLength(2)
      expect(count(fixture.requests, "fs.find")).toBe(123)
      expect(store.state().connection.kind).toBe("connected")
    } finally { store.dispose(); await fixture.core.stop() }
  }, 60_000)

  test("loads a bounded first page of a large inventory and continues only on demand", async () => {
    const fixture = await harness(14_501)
    const store = fixture.store()
    try {
      await store.load()
      await waitFor(() => store.state().sessions.length === 25 || fixture.core.closes.length > 0, 25_000)
      expect(fixture.core.closes).toEqual([])
      expect(store.state().connection.kind).toBe("connected")
      expect(store.state().sessions).toHaveLength(25)
      expect(store.state().sessions.map((session) => session.id)).toContain("ses_0")
      expect(store.state().sessions.map((session) => session.id)).toContain("ses_48")
      expect(fixture.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined)).toHaveLength(1)
      expect(fixture.requests.filter((request) => request.operation === "session.list" && request.input?.workspace === undefined)
        .every((request) => typeof request.input?.limit === "number" && request.input.limit <= 10)).toBe(true)
      expect(store.state().sessionHasNext).toBe(true)
      await store.nextSessionsPage()
      expect(store.state().sessions).toHaveLength(50)
      for (let index = 0; index < 3; index += 1) await store.nextSessionsPage()
      expect(store.state().sessions).toHaveLength(75)
      expect(store.state().sessions.map((session) => session.id)).toContain("ses_248")
      expect(store.state().sessions.map((session) => session.id)).not.toContain("ses_0")
      await store.previousSessionsPage()
      expect(store.state().sessions.map((session) => session.id)).toContain("ses_50")
      expect(store.state().sessions.map((session) => session.id)).not.toContain("ses_248")
      expect(store.state().sessions).toHaveLength(75)
      store.selectWorkspace("wsp_odd")
      await waitFor(() => store.state().sessions[0]?.id === "ses_1")
      expect(store.state().sessions).toHaveLength(25)
      const initial = store.state().sessions
      fixture.core.drop()
      await waitFor(() => store.state().sessions !== initial || fixture.core.closes.length > 0, 25_000)
      expect(fixture.core.closes).toEqual([])
      expect(fixture.core.failures).toEqual([])
      expect(store.state().connection.kind).toBe("connected")
      expect(store.state().sessions.map((session) => session.id)).toEqual(initial.map((session) => session.id))
      expect(count(fixture.requests, "telemetry.consent.get")).toBe(2)
      expect(fixture.requests.every((request) => ["workspace.list", "session.list", "session.status", "telemetry.consent.get"].includes(request.operation))).toBe(true)
    } finally {
      store.dispose()
      await fixture.core.stop()
    }
  }, 60_000)

  test("bounds delayed requests, cancels unsent mutations on a drop, and never replays them", async () => {
    const pacedBudget = WireLimit.CLIENT_RATE - 3
    const fixture = await harness(0)
    const transport = createRemoteTransport({ ...noResend,
      url: fixture.core.wsURL(),
      resetDelayMs: 10,
      random: () => 1,
    })
    try {
      transport.connect()
      await waitFor(() => transport.status().kind === "open")
      for (let index = 0; index < pacedBudget - 2; index += 1)
        expect((await transport.request("session.active")).status).toBe("ok")
      const sent = transport.request("session.interrupt", { sessionID: "ses_test" })
      await waitFor(() => fixture.requests.length === pacedBudget - 1)
      const intentQueueBudget = WireLimit.PENDING_REQUESTS - Math.floor(WireLimit.PENDING_REQUESTS / 8)
      const queued = (timeoutMs: number) => Array.from({ length: intentQueueBudget }, () => transport.request("session.prompt", {
        sessionID: "ses_test",
        input: { text: "Never replay this prompt" },
        timeoutMs,
      }))
      const expired = await Promise.all(queued(1))
      expect(expired).toEqual(Array.from({ length: intentQueueBudget }, () => ({
        status: "failed", error: { code: "timeout", message: "The request timed out before it was sent." },
      })))
      expect(fixture.requests).toHaveLength(pacedBudget - 1)
      let settled = 0
      const delayed = queued(WireLimit.RATE_WINDOW_MS).map((pending) => pending.then((outcome) => {
        settled += 1
        return outcome
      }))
      const stopOverflow = new AbortController()
      let overflowSettled = 0
      const overflow = [
        transport.request("session.prompt", { sessionID: "ses_test", input: { text: "Overflow intent prompt" }, signal: stopOverflow.signal }),
        transport.request("session.active", { signal: stopOverflow.signal }),
      ].map((pending) => pending.then((outcome) => {
        overflowSettled += 1
        return outcome
      }))
      await Bun.sleep(5)
      expect(overflowSettled).toBe(0)
      stopOverflow.abort()
      expect(await Promise.all(overflow)).toEqual(overflow.map(() => ({ status: "unavailable", reason: "cancelled" })))
      expect(fixture.core.closes).toEqual([])
      expect(settled).toBe(0)
      expect(fixture.requests).toHaveLength(pacedBudget - 1)
      expect(peakClientRate(fixture.core.clientFrames)).toBeLessThanOrEqual(WireLimit.CLIENT_RATE)
      fixture.core.drop()
      expect((await sent).status).toBe("unknown")
      expect(await Promise.all(delayed)).toEqual(Array.from({ length: intentQueueBudget }, () => ({ status: "unavailable", reason: "connection-changed" })))
      expect(settled).toBe(intentQueueBudget)
      await waitFor(() => transport.status().kind === "open")
      expect((await transport.request("session.active")).status).toBe("ok")
      expect(count(fixture.requests, "session.prompt")).toBe(0)
      expect(count(fixture.requests, "session.interrupt")).toBe(1)
      expect(fixture.core.closes).toEqual([])
      expect(fixture.core.failures).toEqual([])
    } finally {
      transport.close()
      await fixture.core.stop()
    }
  })
})
