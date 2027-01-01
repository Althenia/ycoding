import { afterEach, describe, expect, jest, test } from "bun:test"
import { QueryObserver } from "@tanstack/solid-query"
import type { RemoteUsageDashboard, RemoteUsageGroup } from "@ycoding-ai/remote"
import { createRemoteQueries, createRemoteQueryClient, keepAwakeState, remoteKeys, usageRead, type CoordinationOverview, type QueryScope, type RemoteLink } from "./queries"
import { usageStageReportKey } from "./ui/usage-model"
import { readProject } from "./coordination"
import { readMonitoring } from "./monitoring"
import type { RemoteRequestOutcome, RemoteTransportRequest } from "./transport"

type View<T> = { status: "pending" | "error" | "success"; fetchStatus: "fetching" | "paused" | "idle"; data: T | undefined; error: Error | null }

const pending = <T>(fetchStatus: View<T>["fetchStatus"]) => new Proxy({ status: "pending", fetchStatus, error: null } as View<T>, {
  get(target, property) {
    if (property === "data") throw new Error("A pending read suspends the route panel")
    return Reflect.get(target, property)
  },
})

describe("query read helpers", () => {
  test("usage reads describe a pending query without reading its data", () => {
    expect(usageRead(pending("fetching"))).toEqual({ status: "loading" })
    expect(usageRead(pending("idle"))).toEqual({ status: "idle" })
  })

  test("usage reads keep settled data while a refresh is in flight", () => {
    expect(usageRead({ status: "success", fetchStatus: "fetching", data: { status: "ready", data: 3 }, error: null })).toEqual({ status: "loading", data: 3 })
    expect(usageRead({ status: "error", fetchStatus: "idle", data: { status: "ready", data: 3 }, error: new Error("lost") })).toEqual({ status: "error", data: 3, message: "lost" })
    expect(usageRead({ status: "success", fetchStatus: "idle", data: { status: "unsupported" }, error: null })).toEqual({ status: "unsupported" })
  })

  test("keep-awake reads describe a pending query without reading its data", () => {
    expect(keepAwakeState(pending("fetching"))).toEqual({ read: "loading" })
    expect(keepAwakeState(pending("idle"))).toEqual({ read: "idle" })
  })

  test("keep-awake reads keep an unconfirmed change while the machine is read again", () => {
    const change = { state: "unknown" as const, enabled: true, message: "unconfirmed" }
    expect(keepAwakeState({ status: "success", fetchStatus: "fetching", data: { read: "error", message: "lost", change }, error: null })).toEqual({ read: "loading", change })
  })
})

const report = { rows: [{ providerID: "p", modelID: "m", fallbacks: 1, escalated: 2, rejected: 3, last: 4 }], groups: 1 }
const agentReport = { rows: [{ providerID: "p", modelID: "m", agent: "build", fallbacks: 0, escalated: 1, rejected: 0, last: 9 }], groups: 3 }
const recent = { items: [{ id: "inc_1", time: 5, kind: "guardrail-rejected", category: "hard", ruleIDs: ["standard.review.force-push"], agent: "build", decidedBy: "client" }] } as const
const note = { enabled: true, text: "note" }

function incidents(answer: (operation: string, request: RemoteTransportRequest | undefined, scope: QueryScope) => RemoteRequestOutcome | Promise<RemoteRequestOutcome> = (operation, request) => ({
  status: "ok",
  value: { data: operation === "incident.report" ? (request?.input?.group === "agent" ? agentReport : report) : operation === "incident.recent" ? recent : note },
}), recovered = false) {
  const calls: { operation: string; request: RemoteTransportRequest | undefined; scope: QueryScope }[] = []
  const link: RemoteLink = {
    request: async (scope, operation, request) => {
      calls.push({ operation, request, scope })
      return answer(operation, request, scope)
    },
    recoveries: () => 0,
    recovered: async () => recovered,
  }
  const client = createRemoteQueryClient()
  return { calls, client, queries: createRemoteQueries(link, client) }
}

const scope: QueryScope = { deviceID: "dev_1", generation: 1 }

describe("descendant reads", () => {
  const child = (sessionID = "ses_grandchild", parentID = "ses_child") => ({ sessionID, parentID, description: "Nested task", state: "waiting", revision: 1, time: { created: 1, updated: 2 }, question: { id: "qst_nested", text: "Proceed?" } })
  test("reads one v5 snapshot envelope and rejects another Session's history", async () => {
    const snapshot = { session: { id: "ses_child" }, messages: [], watermark: { aggregateID: "ses_child", seq: 4 }, sourceEpoch: "epoch_child" }
    const h = incidents(() => ({ status: "ok", value: { data: snapshot } }))
    expect(await h.client.fetchQuery(h.queries.childSnapshot(scope, true, "ses_child", 1))).toMatchObject({ sessionID: "ses_child", watermark: 4, sourceEpoch: "epoch_child", messages: [] })
    expect(h.calls).toEqual([{ operation: "session.snapshot", scope, request: { sessionID: "ses_child", input: { limit: 40 }, hydrateLive: false, signal: expect.any(AbortSignal) } }])
    h.client.clear()
    for (const value of [snapshot, { data: { ...snapshot, session: { id: "ses_other" } } }, { data: { ...snapshot, watermark: { aggregateID: "ses_other", seq: 4 } } }]) {
      const invalid = incidents(() => ({ status: "ok", value }))
      await expect(invalid.client.fetchQuery(invalid.queries.childSnapshot(scope, true, "ses_child", 1))).rejects.toThrow("different or unreadable")
      invalid.client.clear()
    }
  })
  test("requests a bounded page from the owning parent, with its opaque cursor", async () => {
    const h = incidents(() => ({ status: "ok", value: { data: { data: [child()], cursor: { next: "next-page" } } } }))
    const first = await h.client.fetchQuery(h.queries.childTeam(scope, true, "ses_root", "ses_child"))
    expect(first).toMatchObject({ tasks: [{ sessionID: "ses_grandchild", parentID: "ses_child", question: { id: "qst_nested" } }], next: "next-page" })
    expect(h.calls).toEqual([{ operation: "session.subagent.list", scope, request: { sessionID: "ses_child" } }])
    await h.client.fetchQuery(h.queries.childTeam(scope, true, "ses_root", "ses_child"))
    expect(h.calls).toHaveLength(1)
    const next = incidents(() => ({ status: "ok", value: { data: { data: [], cursor: {} } } }))
    expect(await next.client.fetchQuery(next.queries.childTeam(scope, true, "ses_root", "ses_child", "next-page"))).toEqual({ tasks: [] })
    expect(next.calls[0]?.request).toEqual({ sessionID: "ses_child", input: { cursor: "next-page" } })
    h.client.clear(); next.client.clear()
  })
  test("unrelated, malformed, duplicate and cyclic pages are errors, never empty success", async () => {
    for (const value of [{ data: [child("ses_root")] }, { data: [child("ses_child")] }, { data: [child("ses_other", "ses_wrong")] }, { data: [child(), child()] }, { data: [{}] }, { data: [], cursor: null }, { data: [], cursor: { next: 9 } }, { data: [], cursor: { next: "x".repeat(1_025) } }, { data: [], cursor: { next: "same" } }]) {
      const h = incidents(() => ({ status: "ok", value: { data: value } }))
      await expect(h.client.fetchQuery(h.queries.childTeam(scope, true, "ses_root", "ses_child", "same"))).rejects.toThrow("unreadable or unrelated")
      h.client.clear()
    }
    const unsupported = incidents(() => ({ status: "failed", error: { code: "unknown_operation", message: "unsupported" } }))
    await expect(unsupported.client.fetchQuery(unsupported.queries.childTeam(scope, true, "ses_root", "ses_child"))).rejects.toThrow()
    unsupported.client.clear()
  })
  test("late parent answers remain separate from a new parent, family, device and connection", async () => {
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const client = createRemoteQueryClient()
    const queries = createRemoteQueries({ recoveries: () => 0, recovered: async () => false, request: async (_scope, _operation, request) => request?.sessionID === "ses_child" ? held.promise : { status: "ok", value: { data: { data: [child("ses_deep", "ses_grandchild")], cursor: {} } } } }, client)
    const first = queries.childTeam(scope, true, "ses_root", "ses_child")
    const current = queries.childTeam(scope, true, "ses_root", "ses_grandchild")
    const old = client.fetchQuery(first)
    await client.fetchQuery(current)
    held.resolve({ status: "ok", value: { data: { data: [child()], cursor: {} } } })
    await old
    expect(client.getQueryData(current.queryKey)).toMatchObject({ tasks: [{ sessionID: "ses_deep" }] })
    for (const key of [remoteKeys.childTeam(scope, "ses_other_family", "ses_child"), remoteKeys.childTeam({ ...scope, deviceID: "dev_other" }, "ses_root", "ses_child"), remoteKeys.childTeam({ ...scope, generation: 2 }, "ses_root", "ses_child")]) expect(client.getQueryData(key)).toBeUndefined()
    client.clear()
  })
})

test("Usage refresh starts its cached forecast without waiting for provider quota refresh", async () => {
  const providerGate = Promise.withResolvers<RemoteRequestOutcome>()
  const forecastStarted = Promise.withResolvers<void>()
  let providerReads = 0
  let forecastReads = 0
  const summary = { logical: 0, physical: 0, helpers: 0, continued: 0, fallback: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } }
  const client = createRemoteQueryClient()
  const queries = createRemoteQueries({
    recoveries: () => 0,
    recovered: async () => false,
    request: async (_scope, operation) => {
      if (operation === "providerUsage.list") {
        providerReads++
        if (providerReads > 1) return providerGate.promise
        return { status: "ok", value: { data: [] } }
      }
      if (operation === "providerUsage.forecast") {
        forecastReads++
        if (forecastReads > 1) forecastStarted.resolve()
        return { status: "ok", value: { data: { asOf: 1, localScope: "backend", localRates: [], quotas: [] } } }
      }
      return { status: "ok", value: { data: summary } }
    },
  }, client)
  await Promise.all([client.fetchQuery(queries.usageProviders(scope, true)), client.fetchQuery(queries.usageSummary(scope, true)), client.fetchQuery(queries.usageForecast(scope, true))])
  const refresh = queries.refreshUsage(scope)
  const timeout = setTimeout(() => forecastStarted.reject(new Error("Forecast waited for the provider quota refresh")), 500)
  try {
    await forecastStarted.promise
    expect(providerReads).toBe(2)
    expect(forecastReads).toBe(2)
  } finally {
    clearTimeout(timeout)
    providerGate.resolve({ status: "ok", value: { data: [] } })
    await refresh
    client.clear()
  }
})

test("usage.report and providerUsage.list forward AbortSignal so rapid navigation cancels superseded requests instead of failing", async () => {
  const seen: { operation: string; signal: AbortSignal | undefined }[] = []
  const client = createRemoteQueryClient()
  const queries = createRemoteQueries({
    recoveries: () => 0,
    recovered: async () => false,
    request: async (_scope, operation, request) => {
      seen.push({ operation, signal: request?.signal })
      if (request?.signal?.aborted) return { status: "unavailable", reason: "cancelled" }
      return new Promise<RemoteRequestOutcome>((resolve) => {
        request?.signal?.addEventListener("abort", () => resolve({ status: "unavailable", reason: "cancelled" }), { once: true })
      })
    },
  }, client)
  const report16 = queries.usageReport(scope, true, { group: "day", from: 1, to: 7, timeZone: "UTC", limit: 30, sort: "key", order: "asc" })
  const providers16 = queries.usageProviders(scope, true)
  const p1 = client.fetchQuery(report16).catch((error: unknown) => error)
  const p2 = client.fetchQuery(providers16).catch((error: unknown) => error)
  await client.cancelQueries({ queryKey: report16.queryKey })
  await client.cancelQueries({ queryKey: providers16.queryKey })
  const [e1, e2] = await Promise.all([p1, p2])
  expect(seen.map((item) => item.operation)).toEqual(["usage.report", "providerUsage.list"])
  expect(seen.every((item) => item.signal instanceof AbortSignal && item.signal.aborted)).toBe(true)
  expect(e1).toBeInstanceOf(Error)
  expect(e2).toBeInstanceOf(Error)
  client.clear()
})

test("cancelled usage.report is not retried after an unknown outcome", async () => {
  let calls = 0
  const client = createRemoteQueryClient()
  const queries = createRemoteQueries({
    recoveries: () => 0,
    recovered: async () => true,
    request: async (_scope, _operation, request) => {
      calls++
      expect(request?.signal).toBeInstanceOf(AbortSignal)
      return { status: "unavailable", reason: "cancelled" }
    },
  }, client)
  const options = queries.usageReport(scope, true, { group: "project", from: 1, to: 7, timeZone: "UTC", limit: 12, sort: "tokens", order: "desc" })
  await expect(client.fetchQuery(options)).rejects.toThrow(/cancelled/i)
  expect(calls).toBe(1)
  client.clear()
})

describe("incident queries", () => {
  test("report reads forward the exact bounded input without a Session and key on every field", async () => {
    const { calls, client, queries } = incidents()
    const input = { group: "model", from: 1, to: 9, offset: 0, limit: 50 } as const
    expect(await client.fetchQuery(queries.incidentReport(scope, true, input))).toEqual({ status: "ready", data: report })
    expect(calls).toEqual([{ operation: "incident.report", request: { input }, scope }])
    await client.fetchQuery(queries.incidentReport(scope, true, input))
    expect(calls).toHaveLength(1)
    for (const changed of [{ ...input, group: "agent" }, { ...input, from: 2 }, { ...input, to: 10 }, { ...input, offset: 1 }, { ...input, limit: 51 }] as const)
      await client.fetchQuery(queries.incidentReport(scope, true, changed))
    expect(calls).toHaveLength(6)
    expect(new Set(calls.map((call) => JSON.stringify(remoteKeys.incidentReport(call.scope, call.request!.input as typeof input)))).size).toBe(6)
    expect(calls.every((call) => call.request?.sessionID === undefined)).toBe(true)
  })

  test("report reads keep the grouped agent column and drop fields the contract does not carry", async () => {
    const { client, queries } = incidents(() => ({ status: "ok", value: { data: { ...agentReport, rows: [{ ...agentReport.rows[0], directory: "/private", command: "rm" }] } } }))
    expect(await client.fetchQuery(queries.incidentReport(scope, true, { group: "agent" }))).toEqual({ status: "ready", data: agentReport })
  })

  test("report and recent reads are disabled outside their bounds and unreadable answers fail", async () => {
    const { calls, client, queries } = incidents()
    for (const options of [
      queries.incidentReport(scope, true, { group: "model", limit: 201 }), queries.incidentReport(scope, true, { group: "model", limit: 0 }),
      queries.incidentReport(scope, true, { group: "model", offset: -1 }), queries.incidentReport(scope, true, { group: "model", from: 5, to: 4 }),
      queries.incidentReport(undefined, true, { group: "model" }), queries.incidentReport(scope, false, { group: "model" }),
      queries.incidentRecent(scope, true, { provider: "p", model: "m", limit: 51 }), queries.incidentRecent(scope, true, { provider: "p", model: "m", limit: 0 }),
      queries.incidentRecent(scope, true, { provider: "", model: "m" }), queries.incidentRecent(undefined, true, { provider: "p", model: "m" }),
      queries.incidentGuidance(scope, true, { provider: "p", model: "" }), queries.incidentGuidance(undefined, true, { provider: "p", model: "m" }),
    ]) expect(options.enabled).toBe(false)
    expect(calls).toEqual([])
    const broken = incidents(() => ({ status: "ok", value: { data: { rows: [{ providerID: "p" }], groups: 1 } } }))
    await expect(broken.client.fetchQuery(broken.queries.incidentReport(scope, true, { group: "model" }))).rejects.toThrow("unreadable")
    const mismatched = incidents(() => ({ status: "ok", value: { data: agentReport } }))
    await expect(mismatched.client.fetchQuery(mismatched.queries.incidentReport(scope, true, { group: "model" }))).rejects.toThrow("unreadable")
  })

  test("recent reads forward the model filter and failed incident reads stay errors", async () => {
    const { calls, client, queries } = incidents()
    const input = { provider: "p", model: "m", agent: "build", limit: 20 }
    expect(await client.fetchQuery(queries.incidentRecent(scope, true, input))).toEqual({ status: "ready", data: recent })
    expect(calls).toEqual([{ operation: "incident.recent", request: { input }, scope }])
    const old = incidents(() => ({ status: "failed", error: { code: "invalid_message", message: "Unknown operation" } }))
    await expect(old.client.fetchQuery(old.queries.incidentRecent(scope, true, { provider: "p", model: "m" }))).rejects.toThrow("Unknown operation")
    await expect(old.client.fetchQuery(old.queries.incidentReport(scope, true, { group: "model" }))).rejects.toThrow("Unknown operation")
    await expect(old.client.fetchQuery(old.queries.incidentGuidance(scope, true, { provider: "p", model: "m" }))).rejects.toThrow("Unknown operation")
  })

  test("only unknown incident read operations identify an older connector", async () => {
    const old = incidents(() => ({ status: "failed", error: { code: "unknown_operation", message: "Unavailable" } }))
    const model = { provider: "p", model: "m" }
    expect(await old.client.fetchQuery(old.queries.incidentReport(scope, true, { group: "model" }))).toEqual({ status: "unsupported" })
    expect(await old.client.fetchQuery(old.queries.incidentRecent(scope, true, model))).toEqual({ status: "unsupported" })
    expect(await old.client.fetchQuery(old.queries.incidentGuidance(scope, true, model))).toEqual({ status: "unsupported" })
    expect(old.calls.map((call) => call.operation)).toEqual(["incident.report", "incident.recent", "incident.guidance.get"])
    old.client.clear()
  })

  test("guidance reads address the optional Session at the frame, never in the input, and key on it", async () => {
    const { calls, client, queries } = incidents()
    expect(await client.fetchQuery(queries.incidentGuidance(scope, true, { provider: "p", model: "m" }))).toEqual({ status: "ready", data: note })
    expect(await client.fetchQuery(queries.incidentGuidance(scope, true, { provider: "p", model: "m", sessionID: "ses_1" }))).toEqual({ status: "ready", data: note })
    expect(await client.fetchQuery(queries.incidentGuidance(scope, true, { provider: "p", model: "m", sessionID: "ses_2" }))).toEqual({ status: "ready", data: note })
    expect(calls.map((call) => [call.operation, call.request])).toEqual([
      ["incident.guidance.get", { input: { provider: "p", model: "m" } }],
      ["incident.guidance.get", { input: { provider: "p", model: "m" }, sessionID: "ses_1" }],
      ["incident.guidance.get", { input: { provider: "p", model: "m" }, sessionID: "ses_2" }],
    ])
  })

  test("clearing guidance sends the mutation once, returns the new Guidance and refreshes only that model's guidance reads", async () => {
    const cleared = { enabled: true, clearedAt: 12 }
    const { calls, client, queries } = incidents((operation) => ({
      status: "ok",
      value: { data: operation === "incident.guidance.clear" ? cleared : operation === "incident.guidance.get" ? note : operation === "incident.report" ? report : recent },
    }))
    const model = { provider: "p", model: "m" }
    const other = { provider: "p", model: "other" }
    await client.fetchQuery(queries.incidentReport(scope, true, { group: "model" }))
    await client.fetchQuery(queries.incidentRecent(scope, true, model))
    await client.fetchQuery(queries.incidentGuidance(scope, true, model))
    await client.fetchQuery(queries.incidentGuidance(scope, true, { ...model, sessionID: "ses_1" }))
    await client.fetchQuery(queries.incidentGuidance(scope, true, other))
    calls.length = 0
    expect(await queries.clearIncidentGuidance(scope, { ...model, sessionID: "ses_1" })).toEqual(cleared)
    expect(calls).toEqual([{ operation: "incident.guidance.clear", request: { input: model, sessionID: "ses_1" }, scope }])
    const state = (options: { queryKey: readonly unknown[] }) => client.getQueryState(options.queryKey)?.isInvalidated
    expect(state(queries.incidentGuidance(scope, true, model))).toBe(true)
    expect(state(queries.incidentGuidance(scope, true, { ...model, sessionID: "ses_1" }))).toBe(true)
    expect(state(queries.incidentGuidance(scope, true, other))).toBe(false)
    expect(state(queries.incidentReport(scope, true, { group: "model" }))).toBe(false)
    expect(state(queries.incidentRecent(scope, true, model))).toBe(false)
  })

  test("an unconfirmed, failed, unavailable or unreadable clear is neither replayed nor reported as done", async () => {
    const unknown = incidents(() => ({ status: "unknown", error: { code: "outcome_unknown", message: "Socket closed" } }))
    await expect(unknown.queries.clearIncidentGuidance(scope, { provider: "p", model: "m" })).rejects.toThrow("Socket closed")
    expect(unknown.calls).toHaveLength(1)
    const rejected = incidents(() => ({ status: "failed", error: { code: "invalid_message", message: "Input does not match" } }))
    await expect(rejected.queries.clearIncidentGuidance(scope, { provider: "p", model: "m" })).rejects.toThrow("Input does not match")
    const closed = incidents(() => ({ status: "unavailable", reason: "not-connected" }))
    await expect(closed.queries.clearIncidentGuidance(scope, { provider: "p", model: "m" })).rejects.toThrow("unavailable")
    const unreadable = incidents(() => ({ status: "ok", value: { data: { enabled: "yes" } } }))
    await expect(unreadable.queries.clearIncidentGuidance(scope, { provider: "p", model: "m" })).rejects.toThrow("unreadable")
    expect(unknown.calls.length + rejected.calls.length + closed.calls.length + unreadable.calls.length).toBe(4)
  })

  test("an exhausted incident read replays nothing until its explicit retry issues one fresh read and clears the exhaustion", async () => {
    let lost = true
    const unknown: RemoteRequestOutcome = { status: "unknown", error: { code: "outcome_unknown", message: "Socket closed" } }
    const { calls, client, queries } = incidents((operation) => lost ? unknown : { status: "ok", value: { data: operation === "incident.report" ? report : operation === "incident.recent" ? recent : note } }, true)
    const input = { group: "model", offset: 0, limit: 25 } as const
    const recentInput = { provider: "p", model: "m", limit: 20 }
    const guidanceInput = { provider: "p", model: "m" }
    const reads = [
      () => client.fetchQuery(queries.incidentReport(scope, true, input)),
      () => client.fetchQuery(queries.incidentRecent(scope, true, recentInput)),
      () => client.fetchQuery(queries.incidentGuidance(scope, true, guidanceInput)),
    ]
    for (const read of reads) await expect(read()).rejects.toThrow()
    expect(calls).toHaveLength(6)
    for (const read of reads) await expect(read()).rejects.toThrow("Socket closed")
    expect(calls).toHaveLength(6)
    lost = false
    await queries.retryIncidentReport(scope, input)
    expect(calls.slice(6)).toEqual([{ operation: "incident.report", request: { input }, scope }])
    await queries.retryIncidentRecent(scope, recentInput)
    await queries.retryIncidentGuidance(scope, guidanceInput)
    expect(calls.slice(7).map((call) => call.operation)).toEqual(["incident.recent", "incident.guidance.get"])
    expect(await client.fetchQuery(queries.incidentReport(scope, true, input))).toEqual({ status: "ready", data: report })
    expect(await client.fetchQuery(queries.incidentRecent(scope, true, recentInput))).toEqual({ status: "ready", data: recent })
    expect(await client.fetchQuery(queries.incidentGuidance(scope, true, guidanceInput))).toEqual({ status: "ready", data: note })
    expect(calls).toHaveLength(9)
  })

  test("a retry reads only its own connection generation and keeps another exhausted read parked", async () => {
    const next: QueryScope = { deviceID: "dev_1", generation: 2 }
    let lost = true
    const unknown: RemoteRequestOutcome = { status: "unknown", error: { code: "outcome_unknown", message: "Socket closed" } }
    const { calls, client, queries } = incidents(() => lost ? unknown : { status: "ok", value: { data: report } }, true)
    const input = { group: "model" } as const
    for (const current of [scope, next]) await expect(client.fetchQuery(queries.incidentReport(current, true, input))).rejects.toThrow()
    calls.length = 0
    lost = false
    await queries.retryIncidentReport(scope, input)
    expect(calls.map((call) => call.scope)).toEqual([scope])
    expect(client.getQueryState(queries.incidentReport(scope, true, input).queryKey)?.status).toBe("success")
    expect(client.getQueryState(queries.incidentReport(next, true, input).queryKey)?.status).toBe("error")
    await expect(client.fetchQuery(queries.incidentReport(next, true, input))).rejects.toThrow("Socket closed")
    expect(calls).toHaveLength(1)
  })

  test("retrying a read never replays an unconfirmed clear", async () => {
    const { calls, client, queries } = incidents((operation) => operation === "incident.guidance.clear"
      ? { status: "unknown", error: { code: "outcome_unknown", message: "Socket closed" } }
      : { status: "ok", value: { data: note } })
    const model = { provider: "p", model: "m" }
    await client.fetchQuery(queries.incidentGuidance(scope, true, model))
    await expect(queries.clearIncidentGuidance(scope, model)).rejects.toThrow("Socket closed")
    await queries.retryIncidentGuidance(scope, model)
    expect(calls.map((call) => call.operation)).toEqual(["incident.guidance.get", "incident.guidance.clear", "incident.guidance.get"])
  })

  test("a replaced connection reads under its own generation and a late clear never invalidates the new one", async () => {
    const next: QueryScope = { deviceID: "dev_1", generation: 2 }
    const { client, queries } = incidents()
    const model = { provider: "p", model: "m" }
    await client.fetchQuery(queries.incidentGuidance(scope, true, model))
    await client.fetchQuery(queries.incidentGuidance(next, true, model))
    await queries.clearIncidentGuidance(scope, model)
    expect(client.getQueryState(queries.incidentGuidance(scope, true, model).queryKey)?.isInvalidated).toBe(true)
    expect(client.getQueryState(queries.incidentGuidance(next, true, model).queryKey)?.isInvalidated).toBe(false)
    expect(queries.incidentGuidance(scope, true, model).queryKey).not.toEqual(queries.incidentGuidance(next, true, model).queryKey)
  })
})

describe("Projects reads and changes", () => {
  const participant = (id: string, state = "idle") => ({ sessionID: id, title: id, location: { directory: "/repo" }, state, lastActivity: 5, pending: [] })
  const summary = { id: "cgrp_1", name: "Release", revision: 4, active: true, masterSessionID: "ses_lead", memberCount: 1, settings: { concurrency: 2 }, time: { created: 1, updated: 9 } }
  const detail = { id: "cgrp_1", name: "Release", revision: 4, active: true, settings: { concurrency: 2 }, time: { created: 1, updated: 9 }, master: participant("ses_lead", "running"), members: [participant("ses_w1")] }
  const central = { enabled: true, categories: ["question", "permission", "review"] as const }
  const answers = (overrides: Record<string, RemoteRequestOutcome> = {}) => (operation: string): RemoteRequestOutcome => overrides[operation] ?? ({
    "coordination.list": { status: "ok", value: { data: [summary] } },
    "coordination.get": { status: "ok", value: { data: detail } },
    "coordination.settings": { status: "ok", value: { data: central } },
    "session.list": { status: "ok", value: { data: { data: [{ id: "ses_x", title: "Triage", location: { directory: "/work/web" }, time: { updated: 1, active: 2 } }], cursor: {} } } },
  } as Record<string, RemoteRequestOutcome>)[operation] ?? { status: "ok", value: { data: {} } }

  test("the overview reads each project's detail and the central policy once, with no lifecycle, capacity or receipt reads", async () => {
    const { calls, client, queries } = incidents(answers())
    const overview = await client.fetchQuery(queries.coordination(scope, true))
    expect(overview.groups.map((group) => [group.summary.id, group.detail.master.sessionID, group.detail.members.length])).toEqual([["cgrp_1", "ses_lead", 1]])
    expect(overview.central).toEqual(central)
    expect(calls.map((call) => call.operation).sort()).toEqual(["coordination.get", "coordination.list", "coordination.settings"])
    expect(calls.find((call) => call.operation === "coordination.get")?.request?.input).toEqual({ groupID: "cgrp_1" })
  })

  test("a paused Project child is readable but cannot turn Stop or removal into a partial success", async () => {
    const child = (sessionID: string, state: string) => ({ sessionID, parentID: "ses_lead", description: "Audit", state, revision: 1, time: { created: 1, updated: 2 } })
    const { queries, calls, client } = incidents((operation, request) => {
      if (operation === "coordination.get" && request?.input?.groupID === detail.id) return { status: "ok", value: { data: detail } }
      if (operation === "session.team.shell.list") return { status: "ok", value: { data: [] } }
      if (operation !== "session.subagent.list") throw new Error(`Unexpected ${operation}`)
      const data = request?.sessionID === "ses_lead" ? [child("ses_held", "paused"), child("ses_live", "running")] : []
      return { status: "ok", value: { data: { data, cursor: {} } } }
    })
    try {
      const project = readProject({ data: detail })!
      const work = await client.fetchQuery(queries.projectWork(scope, project, true))
      expect(work.families[0]?.tasks.map(row => row.state)).toEqual(["paused", "running"])
      for (const action of ["stop", "remove"] as const) {
        expect(await queries.controlProjectTasks(scope, detail.id, 4, action)).toMatchObject({ status: "failed", message: expect.stringContaining("paused") })
      }
      expect(new Set(calls.map(call => call.operation))).toEqual(new Set(["coordination.get", "session.subagent.list", "session.team.shell.list"]))
    } finally { client.clear() }
  })

  test("Stop and Restart use the Project roster, not the selected family or unrelated stopped history", async () => {
    const status = new Map([["sh_master", "running"], ["sh_member", "running"], ["sh_old", "killed"]])
    const changed: string[] = []
    const { queries } = incidents((operation, request) => {
      if (operation === "coordination.get" && request?.input?.groupID === detail.id) return { status: "ok", value: { data: detail } }
      const root = request?.sessionID
      if (root !== "ses_lead" && root !== "ses_w1") throw new Error("Not a Project root")
      if (operation === "session.subagent.list") return { status: "ok", value: { data: { data: [], cursor: {} } } }
      const ids = root === "ses_lead" ? ["sh_master", "sh_old"] : ["sh_member"]
      if (operation === "session.team.shell.list") return { status: "ok", value: { data: ids.map(id => ({
        ownerID: root, id, projectID: "prj_repository", startedAt: 80, status: status.get(id), command: "bun test",
      })) } }
      const id = request?.input?.shellID
      const action = request?.input?.action
      if (operation !== "session.team.shell.control" || typeof id !== "string" || !ids.includes(id) || (action !== "stop" && action !== "restart")) throw new Error("Unexpected action")
      changed.push(`${root}:${action}:${id}`)
      status.set(id, "killed")
      return { status: "ok", value: action === "restart" ? { shellID: id + "_new" } : {} }
    })
    expect(await queries.controlProjectTasks(scope, detail.id, 4, "stop")).toEqual({ status: "ok" })
    expect(await queries.controlProjectTasks(scope, detail.id, 4, "restart")).toEqual({ status: "ok" })
    expect(changed.sort()).toEqual(["ses_lead:restart:sh_master", "ses_lead:stop:sh_master", "ses_w1:restart:sh_member", "ses_w1:stop:sh_member"])
    expect((await queries.controlProjectTasks(scope, detail.id, 4, "restart")).status).toBe("failed")
    expect(changed).toHaveLength(4)
  })

  test("Restart retries only the Project subagent that did not start, with the same message", async () => {
    const state = new Map([["ses_a1", "running"], ["ses_b1", "running"]])
    let answer = false
    const sent: (Record<string, unknown> | undefined)[] = []
    const task = (id: string) => ({ sessionID: id, parentID: "ses_lead", description: "Audit", state: state.get(id), revision: 3, time: { created: 10, updated: 11 } })
    const { queries } = incidents((operation, request) => {
      if (operation === "coordination.get") return { status: "ok", value: { data: detail } }
      if (operation === "session.subagent.list") return { status: "ok", value: { data: { data: request?.sessionID === "ses_lead" ? [task("ses_a1"), task("ses_b1")] : [], cursor: {} } } }
      if (operation === "session.team.shell.list") return { status: "ok", value: { data: [] } }
      const id = String(request?.input?.childID)
      if (operation === "session.subagent.cancel") {
        state.set(id, "cancelled")
        return { status: "ok", value: { data: task(id) } }
      }
      sent.push(request?.input)
      if (!answer && id === "ses_a1") {
        state.set(id, "running")
        return { status: "unknown", error: { code: "outcome_unknown", message: "Socket closed" } }
      }
      if (!answer) return { status: "failed", error: { code: "invalid_message", message: "Busy" } }
      return { status: "ok", value: { data: task(id) } }
    })
    expect(await queries.controlProjectTasks(scope, detail.id, 4, "stop")).toEqual({ status: "ok" })
    expect((await queries.controlProjectTasks(scope, detail.id, 4, "restart")).status).toBe("failed")
    answer = true
    expect(await queries.controlProjectTasks(scope, detail.id, 4, "restart")).toEqual({ status: "ok" })
    expect(sent.map(input => input?.childID)).toEqual(["ses_a1", "ses_b1", "ses_b1"])
    expect(sent[2]).toEqual(sent[1])
  })

  test("slow subagent reads do not block shell discovery, and a repeated Stop cannot execute twice", async () => {
    const reading = Promise.withResolvers<void>()
    const pending = Promise.withResolvers<RemoteRequestOutcome>()
    const inspected: string[] = []
    const mutations: string[] = []
    const { client, queries } = incidents((operation, request) => {
      if (operation === "coordination.get" && request?.input?.groupID === detail.id) return { status: "ok", value: { data: detail } }
      const root = request?.sessionID
      if (root !== "ses_lead" && root !== "ses_w1") throw new Error("Unexpected root")
      if (operation === "session.subagent.list") { reading.resolve(); return pending.promise }
      if (operation === "session.team.shell.list") {
        inspected.push(root)
        return { status: "ok", value: { data: root === "ses_lead" ? [] : [{ ownerID: root, id: "sh_job", startedAt: 100, status: "running", command: "bun test" }] } }
      }
      if (operation !== "session.team.shell.control" || request?.input?.shellID !== "sh_job" || request.input.action !== "stop") throw new Error("Unexpected mutation")
      mutations.push(root)
      return { status: "ok", value: {} }
    })
    const stopping = queries.controlProjectTasks(scope, detail.id, 4, "stop")
    expect((await queries.controlProjectTasks(scope, detail.id, 4, "stop")).status).toBe("failed")
    await reading.promise
    const early = [...inspected]
    expect(mutations).toEqual([])
    pending.resolve({ status: "ok", value: { data: { data: [], cursor: {} } } })
    expect(await stopping).toEqual({ status: "ok" })
    expect(mutations).toEqual(["ses_w1"])
    expect(early).toEqual(["ses_lead", "ses_w1"])
    client.clear()
  })

  test("stopping a member process refreshes its execution without repeating unrelated roster reads", async () => {
    const afterStop: string[] = []
    let stopped = false
    const { queries, client } = incidents((operation, request) => {
      const root = request?.sessionID
      if (operation === "coordination.get" && request?.input?.groupID === detail.id) return { status: "ok", value: { data: detail } }
      if (root !== "ses_lead" && root !== "ses_w1") throw new Error("Unexpected root")
      if (stopped) afterStop.push(`${root}:${operation}`)
      if (operation === "session.subagent.list") return { status: "ok", value: { data: { data: [], cursor: {} } } }
      if (operation === "session.team.shell.list") return { status: "ok", value: { data: root === "ses_lead" ? [] : [
        { id: "sh_member", ownerID: root, startedAt: 100, command: "bun test", status: stopped ? "killed" : "running" },
      ] } }
      if (operation !== "session.team.shell.control" || root !== "ses_w1" || request?.input?.shellID !== "sh_member" || request.input.action !== "stop") throw new Error("Unexpected mutation")
      stopped = true
      return { status: "ok", value: {} }
    })
    const observer = new QueryObserver(client, queries.projectWork(scope, readProject({ data: detail })!, true))
    const updated = Promise.withResolvers<void>()
    const close = observer.subscribe(result => {
      if (result.data?.families[1]?.shells[0]?.status === "killed" && result.data.restartable) updated.resolve()
    })
    try {
      await observer.refetch()
      expect(await queries.controlProjectTasks(scope, detail.id, 4, "stop")).toEqual({ status: "ok" })
      await updated.promise
      expect(afterStop).toEqual(["ses_w1:session.team.shell.list"])
    } finally { close(); client.clear() }
  })

  test("a confirmed removal leaves no abandoned reads and restore rechecks the stopped family without starting it", async () => {
    const shells = () => ({ id: "sh_member", ownerID: "ses_w1", startedAt: 100, command: "bun test", status: stopped ? "killed" : "running" })
    let stopped = false
    const { queries, client, calls } = incidents((operation, request) => {
      if (operation === "session.subagent.list") return { status: "ok", value: { data: { data: [], cursor: {} } } }
      if (operation === "session.team.shell.list") return { status: "ok", value: { data: request?.sessionID === "ses_w1" ? [shells()] : [] } }
      if (operation === "session.team.shell.control") {
        expect(request).toMatchObject({ sessionID: "ses_w1", input: { shellID: "sh_member", action: "stop" } })
        stopped = true
        return { status: "ok", value: {} }
      }
      return answers()(operation)
    })
    const overview = await client.fetchQuery(queries.coordination(scope, true))
    const work = queries.projectWork(scope, overview.groups[0]!.detail, true)
    const observer = new QueryObserver(client, work)
    const close = observer.subscribe(() => {})
    try {
      await observer.refetch()
      expect(await queries.controlProjectTasks(scope, detail.id, 4, "remove")).toEqual({ status: "ok" })
      expect(observer.getCurrentResult().isFetching).toBe(false)
    } finally { close() }
    const restored = await client.fetchQuery(work)
    expect(restored.families[1]?.shells[0]?.status).toBe("killed")
    expect(calls.filter(call => call.operation === "session.team.shell.control")).toHaveLength(1)
    client.clear()
  })

  test("changed Project revision or incomplete shell inventory prevents dispatch to every family", async () => {
    const { queries, calls } = incidents(answers({
      "session.subagent.list": { status: "ok", value: { data: { data: [], cursor: {} } } },
      "session.team.shell.list": { status: "ok", value: { data: [], truncated: true } },
    }))
    for (const revision of [3, 4]) expect((await queries.controlProjectTasks(scope, detail.id, revision, "stop")).status).toBe("failed")
    expect(calls.some(call => call.operation === "session.team.shell.control" || call.operation === "session.subagent.cancel")).toBe(false)
  })

  test("coordination overview never polls", () => {
    const { queries } = incidents(answers())
    expect(queries.coordination(scope, true).refetchInterval).toBeUndefined()
  })

  test("a failed project list read fails and an unreadable central policy stays unavailable", async () => {
    const unknown: RemoteRequestOutcome = { status: "failed", error: { code: "invalid_message", message: "unknown" } }
    const older = incidents(answers({ "coordination.list": unknown }))
    await expect(older.client.fetchQuery(older.queries.coordination(scope, true))).rejects.toThrow("Projects: unknown")
    const noSettings = incidents(answers({ "coordination.settings": unknown }))
    expect(await noSettings.client.fetchQuery(noSettings.queries.coordination(scope, true))).toMatchObject({ central: undefined })
    const garbled = incidents(answers({ "coordination.settings": { status: "ok", value: { data: { enabled: "maybe" } } } }))
    expect(await garbled.client.fetchQuery(garbled.queries.coordination(scope, true))).toMatchObject({ central: undefined })
  })

  test("an unreadable project answer fails the read instead of showing a partial project", async () => {
    const { client, queries } = incidents(answers({ "coordination.get": { status: "ok", value: { data: { name: "x" } } } }))
    await expect(client.fetchQuery(queries.coordination(scope, true))).rejects.toThrow("The device returned an unreadable project answer.")
  })

  test("an empty list is ready with no projects and reads no detail", async () => {
    const { calls, client, queries } = incidents(answers({ "coordination.list": { status: "ok", value: { data: [] } } }))
    expect(await client.fetchQuery(queries.coordination(scope, true))).toMatchObject({ groups: [] })
    expect(calls.some((call) => call.operation === "coordination.get")).toBe(false)
  })

  test("each change sends once with its operation name, keeps a refusal reason, and rereads the overview", async () => {
    const { calls, client, queries } = incidents(answers({ "coordination.create": { status: "ok", value: { data: detail } } }))
    await client.fetchQuery(queries.coordination(scope, true))
    const createdDetail = readProject({ data: detail })!
    expect(createdDetail).toBeDefined()
    expect(await queries.changeCoordination(scope, "coordination.create", { name: detail.name, masterSessionID: detail.master.sessionID, memberSessionIDs: [] }))
      .toEqual({ reached: true, project: createdDetail })
    expect(calls.filter((call) => call.operation === "coordination.create")).toHaveLength(1)
    for (const operation of ["coordination.update", "coordination.delete", "coordination.attach", "coordination.detach"] as const) {
      expect(await queries.changeCoordination(scope, operation, { groupID: "cgrp_1", revision: 4 })).toEqual({ reached: true })
      expect(calls.filter((call) => call.operation === operation)).toHaveLength(1)
    }
    expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(6)
    const refused = incidents(answers({ "coordination.update": { status: "failed", error: { code: "invalid_message", message: "Project revision changed" } } }))
    await refused.client.fetchQuery(refused.queries.coordination(scope, true))
    expect(await refused.queries.changeCoordination(scope, "coordination.update", { groupID: "cgrp_1", revision: 3 })).toEqual({ reached: false, message: "Projects: Project revision changed" })
    expect(refused.calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
  })

  test("coordination.create uses its authoritative result to publish into scope even when the follow-up reread is stale", async () => {
    const created = {
      id: "cgrp_created",
      name: "Parity Launch",
      outcome: "Ship verified project home routing",
      revision: 0,
      active: false,
      settings: { concurrency: null },
      time: { created: 10, updated: 10 },
      master: participant("ses_new_master", "idle"),
      members: [],
    }
    const { calls, client, queries } = incidents(answers({
      "coordination.list": { status: "ok", value: { data: [] } },
      "coordination.create": { status: "ok", value: { data: created } },
    }))
    const key = queries.coordination(scope, true).queryKey
    await client.fetchQuery(queries.coordination(scope, true))
    expect(client.getQueryData<CoordinationOverview>(remoteKeys.coordination(scope))).toEqual({ groups: [], central })
    const result = await queries.changeCoordination(scope, "coordination.create", {
      name: created.name,
      masterSessionID: "ses_new_master",
      memberSessionIDs: [],
      outcome: created.outcome,
    })
    const expected = readProject({ data: created })!
    expect(expected).toBeDefined()
    expect(result).toEqual({ reached: true, project: expected })
    expect(calls.filter((call) => call.operation === "coordination.create")).toHaveLength(1)
    expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
    expect(client.getQueryData(key)).toMatchObject({
      central,
      groups: [{ summary: { id: "cgrp_created", masterSessionID: "ses_new_master" }, detail: expected }],
    })
  })

  test("coordination.create retains follow-up refresh errors while keeping the created project on transient failure", async () => {
    const created = {
      id: "cgrp_created",
      name: "Transient Check",
      outcome: "Keep outcome across timeout",
      revision: 0,
      active: false,
      settings: { concurrency: null },
      time: { created: 11, updated: 11 },
      master: participant("ses_new_master", "idle"),
      members: [],
    }
    const expected = readProject({ data: created })!
    expect(expected).toBeDefined()
    let listCalls = 0
    const transient = incidents((operation): RemoteRequestOutcome => {
      if (operation === "coordination.list") {
        listCalls += 1
        return listCalls === 1
          ? { status: "ok", value: { data: [] } }
          : { status: "failed", error: { code: "timeout", message: "List timed out" } }
      }
      if (operation === "coordination.create") return { status: "ok", value: { data: created } }
      return answers()(operation)
    })
    await transient.client.fetchQuery(transient.queries.coordination(scope, true))
    const result = await transient.queries.changeCoordination(scope, "coordination.create", {
      name: created.name,
      masterSessionID: "ses_new_master",
      memberSessionIDs: [],
      outcome: created.outcome,
    })
    expect(result).toEqual({ reached: true, project: expected })
    const state = transient.client.getQueryState(transient.queries.coordination(scope, true).queryKey)
    expect(state?.status).toBe("error")
    expect(state?.error?.message).toBe("Projects: List timed out")
    expect(state?.data).toMatchObject({ groups: [{ detail: { id: "cgrp_created", outcome: "Keep outcome across timeout" } }] })

    let hardListCalls = 0
    const denied = incidents((operation): RemoteRequestOutcome => {
      if (operation === "coordination.list") {
        hardListCalls += 1
        return hardListCalls === 1
          ? { status: "ok", value: { data: [] } }
          : { status: "failed", error: { code: "unauthorized", message: "Access denied" } }
      }
      if (operation === "coordination.create") return { status: "ok", value: { data: created } }
      return answers()(operation)
    })
    await denied.client.fetchQuery(denied.queries.coordination(scope, true))
    expect(await denied.queries.changeCoordination(scope, "coordination.create", {
      name: created.name,
      masterSessionID: "ses_new_master",
      memberSessionIDs: [],
    })).toEqual({ reached: true, project: expected })
    const deniedState = denied.client.getQueryState(denied.queries.coordination(scope, true).queryKey)
    expect(deniedState?.status).toBe("error")
    expect(deniedState?.error).toMatchObject({ clearsPublication: true, message: "Projects: Access denied" })
  })

  test("coordination.create rejects unreadable or mismatched-master replies without publishing", async () => {
    const wrongMaster = { ...detail, id: "cgrp_wrong", master: participant("ses_other", "idle") }
    const replies: readonly RemoteRequestOutcome[] = [
      { status: "ok", value: { data: { id: "bad" } } },
      { status: "ok", value: { data: wrongMaster } },
    ]
    for (const reply of replies) {
      const { calls, client, queries } = incidents(answers({
        "coordination.list": { status: "ok", value: { data: [] } },
        "coordination.create": reply,
      }))
      await client.fetchQuery(queries.coordination(scope, true))
      const result = await queries.changeCoordination(scope, "coordination.create", {
        name: "Checked",
        masterSessionID: "ses_expected",
        memberSessionIDs: [],
      })
      expect(result).toEqual({ reached: false, message: "The device returned an unreadable or mismatched Project. Check Projects before trying again." })
      expect(calls.filter((call) => call.operation === "coordination.create")).toHaveLength(1)
      expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
      expect(client.getQueryData<CoordinationOverview>(remoteKeys.coordination(scope))).toEqual({ groups: [], central })
    }
  })

  test("coordination.create never publishes or rereads into a changed scope or workspace", async () => {
    const created = {
      id: "cgrp_late",
      name: "Late Project",
      revision: 0,
      active: false,
      settings: { concurrency: null },
      time: { created: 12, updated: 12 },
      master: participant("ses_late_master", "idle"),
      members: [],
    }
    const expected = readProject({ data: created })!
    expect(expected).toBeDefined()
    const nextScope: QueryScope = { deviceID: "dev_2", generation: 1 }
    const pendingCreate = Promise.withResolvers<RemoteRequestOutcome>()
    const { calls, client, queries } = incidents((operation): RemoteRequestOutcome | Promise<RemoteRequestOutcome> => {
      if (operation === "coordination.create") return pendingCreate.promise
      if (operation === "coordination.list") return { status: "ok", value: { data: [] } }
      return answers()(operation)
    })
    const nextKey = queries.coordination(nextScope, true).queryKey
    await client.fetchQuery(queries.coordination(scope, true))
    await client.fetchQuery(queries.coordination(nextScope, true))
    let current = true
    const creating = queries.changeCoordination(
      scope,
      "coordination.create",
      { name: created.name, masterSessionID: "ses_late_master", memberSessionIDs: [] },
      () => current,
    )
    current = false
    pendingCreate.resolve({ status: "ok", value: { data: created } })
    expect(await creating).toEqual({ reached: true, project: expected })
    expect(client.getQueryData<CoordinationOverview>(remoteKeys.coordination(scope))).toEqual({ groups: [], central })
    expect(client.getQueryData<CoordinationOverview>(remoteKeys.coordination(nextScope))).toEqual({ groups: [], central })
    expect(client.getQueryState(nextKey)?.isInvalidated).toBe(false)
    expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
  })

  test("an unconfirmed change is never sent again and says so after rereading", async () => {
    const { calls, client, queries } = incidents(answers({ "coordination.create": { status: "unknown", error: { code: "outcome_unknown", message: "Request timed out" } } }))
    await client.fetchQuery(queries.coordination(scope, true))
    const result = await queries.changeCoordination(scope, "coordination.create", { name: "x" })
    expect(result).toEqual({ reached: false, unconfirmed: true, message: "Projects: Request timed out. The result is unconfirmed and was not sent again; the list below shows what the machine reports now." })
    expect(calls.filter((call) => call.operation === "coordination.create")).toHaveLength(1)
    expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
  })

  test("a failed project change reports the device answer after rereading", async () => {
    const { client, queries } = incidents(answers({ "coordination.delete": { status: "failed", error: { code: "invalid_message", message: "unknown" } } }))
    await client.fetchQuery(queries.coordination(scope, true))
    expect(await queries.changeCoordination(scope, "coordination.delete", { groupID: "cgrp_1" })).toEqual({ reached: false, message: "Projects: unknown" })
  })

  test("deleting a Session sends the Session delete for that Session alone and rereads the projects", async () => {
    const { calls, client, queries } = incidents(answers())
    await client.fetchQuery(queries.coordination(scope, true))
    expect(await queries.deleteProjectSession(scope, "ses_w1")).toEqual({ reached: true })
    const sent = calls.filter((call) => call.operation === "session.remove")
    expect(sent).toHaveLength(1)
    expect(sent[0]?.request?.sessionID).toBe("ses_w1")
    expect(sent[0]?.request?.input).toEqual({ commandID: expect.stringMatching(/^.{1,128}$/) })
    expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
  })

  test("a Session delete lost to an offline connection is not sent again and the reread settles it", async () => {
    const { calls, client, queries } = incidents(answers({ "session.remove": { status: "unknown", error: { code: "outcome_unknown", message: "Request timed out" } } }))
    await client.fetchQuery(queries.coordination(scope, true))
    expect(await queries.deleteProjectSession(scope, "ses_w1")).toEqual({ reached: false, unconfirmed: true, message: "Projects: Request timed out. The result is unconfirmed and was not sent again; the list below shows what the machine reports now." })
    expect(calls.filter((call) => call.operation === "session.remove")).toHaveLength(1)
    expect(calls.filter((call) => call.operation === "coordination.list")).toHaveLength(2)
  })

  const removing = (reply: RemoteRequestOutcome) => {
    let removed = false
    return (operation: string): RemoteRequestOutcome => {
      if (operation === "session.remove") {
        removed = true
        return reply
      }
      if (operation === "coordination.get") return { status: "ok", value: { data: { ...detail, members: removed ? [] : detail.members } } }
      return answers()(operation)
    }
  }
  const members = (overview: { readonly groups: readonly { readonly detail: { readonly members: readonly { readonly sessionID: string }[] } }[] }) =>
    overview.groups.flatMap((group) => group.detail.members.map((member) => member.sessionID))

  test("an accepted Session delete does not reappear after the connection is replaced", async () => {
    const { calls, client, queries } = incidents(removing({ status: "ok", value: { data: {} } }))
    expect(members(await client.fetchQuery(queries.coordination(scope, true)))).toEqual(["ses_w1"])
    expect(await queries.deleteProjectSession(scope, "ses_w1")).toEqual({ reached: true })
    expect(members(await client.fetchQuery(queries.coordination(scope, true)))).toEqual([])
    const next: QueryScope = { deviceID: "dev_1", generation: 2 }
    expect(members(await client.fetchQuery(queries.coordination(next, true)))).toEqual([])
    expect(calls.filter((call) => call.operation === "session.remove")).toHaveLength(1)
  })

  test("a delete whose reply was lost reconciles to the removed Session without sending it again", async () => {
    const { calls, client, queries } = incidents(removing({ status: "unknown", error: { code: "outcome_unknown", message: "Request timed out" } }))
    await client.fetchQuery(queries.coordination(scope, true))
    expect(await queries.deleteProjectSession(scope, "ses_w1")).toMatchObject({ reached: false, unconfirmed: true })
    expect(members(await client.fetchQuery(queries.coordination(scope, true)))).toEqual([])
    const next: QueryScope = { deviceID: "dev_1", generation: 2 }
    expect(members(await client.fetchQuery(queries.coordination(next, true)))).toEqual([])
    expect(calls.filter((call) => call.operation === "session.remove")).toHaveLength(1)
  })

  test("opening a folder updates the active machine inventory without a second relay read or duplicate rows", async () => {
    const existing = { id: "wsp_prior", projectID: "prj_prior", directory: "/work/prior" }
    const opened = { id: "wsp_screen", projectID: "prj_screen", directory: "/work/screen" }
    const { calls, client, queries } = incidents(answers({
      "workspace.list": { status: "ok", value: { data: [existing] } },
      "workspace.open": { status: "ok", value: { data: { workspace: opened } } },
    }))
    const list = queries.workspaces(scope, true)
    await client.fetchQuery(list)
    const observer = new QueryObserver(client, list)
    const close = observer.subscribe(() => {})
    try {
      for (const input of [{ parent: "/work", name: "screen" }, { directory: opened.directory }]) {
        expect(await queries.openWorkspace(scope, input)).toEqual({ reached: true, workspace: opened })
        expect(observer.getCurrentResult().data).toEqual([existing, opened])
      }
      expect(calls.map(call => call.operation)).toEqual(["workspace.list", "workspace.open", "workspace.open"])
      expect(client.getQueryData(remoteKeys.workspaces({ ...scope, generation: scope.generation + 1 }))).toBeUndefined()
    } finally { close() }
  })

  test("a new Project Session is created once in the chosen workspace and confirmed by its echoed id", async () => {
    const created = answers({
      "workspace.open": { status: "ok", value: { data: { workspace: { id: "wsp_new", projectID: "prj_new", directory: "/Users/me/new/app", name: "app" } } } },
      "session.create": { status: "ok", value: { data: { id: "ses_new", title: "New", location: { directory: "/work/web" }, time: { created: 1, updated: 1 } } } },
    })
    const { calls, queries } = incidents(created)
    expect(await queries.createProjectSession(scope, { workspace: "wsp_web" }, "ses_new")).toEqual({ reached: true, sessionID: "ses_new" })
    expect(calls.filter((call) => call.operation === "session.create").map((call) => call.request)).toEqual([{ workspaceID: "wsp_web", input: { id: "ses_new" } }])
    expect(await queries.createProjectSession(scope, { workspace: "wsp_web" }, "ses_new", "Release train")).toEqual({ reached: true, sessionID: "ses_new" })
    expect(calls.filter((call) => call.operation === "session.create").map((call) => call.request)).toEqual([{ workspaceID: "wsp_web", input: { id: "ses_new" } }, { workspaceID: "wsp_web", input: { id: "ses_new", title: "Release train" } }])
    expect(await queries.createProjectSession(scope, { directory: "~/new/app" }, "ses_new", "Typed")).toEqual({ reached: true, sessionID: "ses_new" })
    expect(calls.filter((call) => call.operation === "workspace.open").at(-1)?.request).toEqual({ input: { directory: "~/new/app", create: true }, timeoutMs: 15_000 })
    expect(calls.filter((call) => call.operation === "session.create").at(-1)?.request).toEqual({ workspaceID: "wsp_new", input: { id: "ses_new", title: "Typed" } })
    const legacy = incidents(answers({
      "workspace.open": { status: "failed", error: { code: "unknown_operation", message: "Unknown operation" } },
      "session.create": { status: "ok", value: { data: { id: "ses_new", title: "Typed", location: { directory: "~/new/app" }, time: { created: 1, updated: 1 } } } },
    }))
    expect(await legacy.queries.createProjectSession(scope, { directory: "~/new/app" }, "ses_new", "Typed")).toEqual({ reached: true, sessionID: "ses_new" })
    expect(legacy.calls.filter((call) => call.operation === "session.create").at(-1)?.request).toEqual({ input: { id: "ses_new", location: { directory: "~/new/app" }, title: "Typed" } })
    const mismatch = incidents(answers({ "session.create": { status: "ok", value: { data: { id: "ses_other" } } } }))
    expect(await mismatch.queries.createProjectSession(scope, { workspace: "wsp_web" }, "ses_new")).toEqual({ reached: false, message: "The device returned a different Session than the one requested. Check Sessions before trying again." })
    const unknown = incidents(answers({ "session.create": { status: "unknown", error: { code: "outcome_unknown", message: "Request timed out" } } }))
    expect(await unknown.queries.createProjectSession(scope, { workspace: "wsp_web" }, "ses_new")).toEqual({ reached: false, unconfirmed: true, message: "Session creation: Request timed out. The Session may already exist; it was not created again." })
    expect(unknown.calls.filter((call) => call.operation === "session.create")).toHaveLength(1)
    const refused = incidents(answers({ "session.create": { status: "failed", error: { code: "invalid_message", message: "Workspace is unavailable" } } }))
    expect(await refused.queries.createProjectSession(scope, { workspace: "wsp_web" }, "ses_new")).toEqual({ reached: false, message: "Session creation: Workspace is unavailable" })
  })

  test("Session candidates read root Sessions across directories with the search text", async () => {
    const { calls, client, queries } = incidents(answers())
    const found = await client.fetchQuery(queries.projectCandidates(scope, true, "triage"))
    expect(found).toEqual([{ id: "ses_x", title: "Triage", directory: "/work/web", active: 2 }])
    expect(calls.find((call) => call.operation === "session.list")?.request?.input).toEqual({ limit: 25, order: "active", parentID: null, searchFields: "summary", background: "exclude", search: "triage" })
    await client.fetchQuery(queries.projectCandidates(scope, true, ""))
    expect(calls.filter((call) => call.operation === "session.list").at(-1)?.request?.input).not.toHaveProperty("search")
    expect(calls.filter((call) => call.operation === "session.list").at(-1)?.request?.input).toMatchObject({ background: "exclude" })
  })

  test("a replaced connection never reads or invalidates the new generation", async () => {
    const next: QueryScope = { deviceID: "dev_1", generation: 2 }
    const { client, queries } = incidents(answers())
    await client.fetchQuery(queries.coordination(scope, true))
    await client.fetchQuery(queries.coordination(next, true))
    await queries.changeCoordination(scope, "coordination.update", { groupID: "cgrp_1", revision: 4 })
    expect(client.getQueryState(queries.coordination(next, true).queryKey)?.isInvalidated).toBe(false)
    expect(queries.coordination(scope, true).queryKey).not.toEqual(queries.coordination(next, true).queryKey)
  })

  test("swarmBoard forwards AbortSignal so exact invalidation aborts a pending refresh and renders replacement data", async () => {
    const board = (title: string) => ({
      groupID: "cgrp_1",
      nodes: [{ sessionID: "ses_m1", role: "master" as const, title, state: "idle" as const }],
      tasks: [],
      handoffs: [],
      reviews: [],
    })
    let callCount = 0
    let refreshSignal: AbortSignal | undefined
    let refreshAborted = false
    let releaseReplacement: ((outcome: RemoteRequestOutcome) => void) | undefined
    const { calls, client, queries } = incidents((operation, request) => {
      if (operation !== "coordination.board") throw new Error(`unexpected operation: ${operation}`)
      expect(request?.input).toEqual({ groupID: "cgrp_1" })
      expect(request?.timeoutMs).toBe(10_000)
      callCount += 1
      if (callCount === 1) return { status: "ok", value: { data: board("initial") } }
      if (callCount === 2) {
        refreshSignal = request?.signal
        refreshSignal?.addEventListener("abort", () => { refreshAborted = true }, { once: true })
        return new Promise(() => {})
      }
      if (callCount === 3) return new Promise((resolve) => { releaseReplacement = resolve })
      throw new Error(`unexpected coordination.board call #${callCount}`)
    })
    const options = queries.swarmBoard(scope, true, "ses_m1", "cgrp_1")
    const observer = new QueryObserver(client, options)
    const close = observer.subscribe(() => {})
    try {
      await client.fetchQuery(options)
      expect(observer.getCurrentResult().data).toEqual(board("initial"))
      const pendingRefresh = observer.refetch()
      expect(calls).toHaveLength(2)
      expect(refreshSignal).toBeDefined()
      expect(refreshSignal?.aborted).toBe(false)
      const invalidation = client.invalidateQueries({ queryKey: options.queryKey, exact: true })
      expect(refreshAborted).toBe(true)
      expect(calls).toHaveLength(3)
      expect(calls.every((call) => call.operation === "coordination.board" && call.scope === scope)).toBe(true)
      releaseReplacement?.({ status: "ok", value: { data: board("replacement") } })
      await Promise.allSettled([pendingRefresh, invalidation])
      expect(observer.getCurrentResult().data).toEqual(board("replacement"))
    } finally {
      close()
    }
  })
})

describe("usage dashboard staging", () => {
  const tokens = { input: 1, output: 2, reasoning: 0, cache: { read: 0, write: 0 } }
  const metrics = { logical: 1, physical: 1, helpers: 0, continued: 0, fallback: 0, tokens }
  const reportOf = (group: RemoteUsageGroup) => ({ group, rows: [], total: metrics, rowCount: 0 })
  const input = { daily: { group: "day", limit: 30 }, monthly: { group: "model", limit: 200 }, breakdown: { group: "provider-model", limit: 25 } } as const
  const live = {
    asOf: 7, active: 2, streaming: 1, outputTokensPerSecond: 41.5,
    models: [{ model: { providerID: "openai", id: "gpt-6-sol", variant: "high" }, active: 2, streaming: 1, outputTokensPerSecond: 41.5 }],
    history: [{ at: 1, active: 1 }, { at: 6, active: 2, outputTokensPerSecond: 40 }],
  }
  const ready = {
    status: "ready", asOf: 5, revision: "r1", summary: metrics, live, quota: { status: "ready", providers: [], forecast: { asOf: 4, localScope: "backend" } },
    daily: reportOf("day"), monthly: reportOf("model"), breakdown: reportOf("provider-model"),
  } satisfies Extract<RemoteUsageDashboard, { readonly status: "ready" }>
  const answer = (value: unknown): RemoteRequestOutcome => ({ status: "ok", value: { data: value } })
  const dashboard = (respond: (call: number, request: RemoteTransportRequest | undefined) => RemoteRequestOutcome | Promise<RemoteRequestOutcome>) => {
    const calls: { operation: string; request: RemoteTransportRequest | undefined; scope: QueryScope }[] = []
    const client = createRemoteQueryClient()
    const queries = createRemoteQueries({ recoveries: () => 0, recovered: async () => false,
      request: async (owner, operation, request) => {
        calls.push({ operation, request, scope: owner })
        return respond(calls.length, request)
      },
    }, client)
    const snapshot = (owner: QueryScope = scope) => client.getQueryData(queries.usageStage(owner).queryKey)
    return { calls, client, queries, snapshot }
  }
  const daily = usageStageReportKey("daily", input.daily)
  const monthly = usageStageReportKey("monthly", input.monthly)
  const breakdown = usageStageReportKey("breakdown", input.breakdown)

  test("a filter replacing a cold entry also settles the still missing overview and quota", async () => {
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const { queries, snapshot, calls } = dashboard((n) => n === 1 ? held.promise : answer(ready))
    const entry = queries.loadUsageDashboard(scope, input, "entry")
    const selected = { ...input, breakdown: { ...input.breakdown, sort: "tokens" } } as const
    queries.selectUsageDashboardInput(scope, selected)
    await queries.loadUsageDashboard(scope, { breakdown: selected.breakdown }, "filter")
    held.resolve(answer({ status: "preparing" }))
    await entry
    expect(calls[1]?.request?.input).toEqual({ ...selected, refresh: false })
    expect(snapshot()).toMatchObject({ overview: { phase: "ready" }, quota: { phase: "ready" }, reports: { [daily]: { phase: "ready" } } })
  })

  test("opening, three filter changes and coming back read prepared state; only a press asks the providers", async () => {
    const { queries, calls } = dashboard(() => answer(ready))
    const checks = () => calls.filter((call) => (call.request?.input as { refresh?: boolean }).refresh === true).length
    await queries.loadUsageDashboard(scope, input, "entry")
    for (const sort of ["tokens", "cost", "key"] as const) {
      await queries.loadUsageDashboard(scope, { breakdown: { ...input.breakdown, sort } }, "filter")
    }
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "stats")
    expect(calls.length).toBeGreaterThanOrEqual(4)
    expect(checks()).toBe(0)
    await queries.loadUsageDashboard(scope, input, "refresh")
    expect(checks()).toBe(1)
    await queries.loadUsageDashboard(scope, input, "retry", "quota")
    expect(checks()).toBe(2)
  })

  test("a Retry pressed during a running reread goes through and the older answer is dropped", async () => {
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const newer = { ...ready, quota: { ...ready.quota, forecast: { ...ready.quota.forecast, asOf: 9 } } }
    const { queries, snapshot, calls } = dashboard((n) => n === 1 ? answer(ready) : n === 2 ? held.promise : answer(newer))
    await queries.loadUsageDashboard(scope, input, "entry")
    const reread = queries.loadUsageDashboard(scope, input, "reconnect", "quota")
    expect(snapshot()?.quota?.phase).toBe("ready")
    await queries.loadUsageDashboard(scope, input, "retry", "quota")
    expect(calls.map((call) => (call.request?.input as { refresh: boolean }).refresh)).toEqual([false, false, true])
    held.resolve(answer(ready))
    await reread
    expect(snapshot()?.quota?.data?.forecast.asOf).toBe(9)
  })

  test("the follow-up reread never cancels a slow Refresh", async () => {
    const client = createRemoteQueryClient()
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const signals: (AbortSignal | undefined)[] = []
    const listed = { status: "ok", value: { data: [] } } as unknown as RemoteRequestOutcome
    const queries = createRemoteQueries({
      recoveries: () => 0,
      recovered: async () => false,
      request: async (_, operation, request) => {
        if (operation !== "providerUsage.list") return listed
        signals.push(request?.signal)
        return signals.length === 2 ? held.promise : listed
      },
    }, client)
    await client.fetchQuery(queries.usageProviders(scope, true))
    const pressed = queries.refreshUsage(scope)
    await new Promise<void>((resolve) => setImmediate(resolve))
    const reread = queries.rereadUsage(scope)
    await new Promise<void>((resolve) => setImmediate(resolve))
    expect(signals.length).toBe(2)
    expect(signals[1]?.aborted).toBe(false)
    held.resolve(listed)
    await Promise.all([pressed, reread])
  })

  describe("dashboard deadline", () => {
    afterEach(() => jest.useRealTimers())

    test("a silent link after an unknown outcome gets one lookup, even without another publication", async () => {
      jest.useFakeTimers()
      const client = createRemoteQueryClient()
      const requests: unknown[] = []
      const queries = createRemoteQueries({
        recoveries: () => 0,
        recovered: () => new Promise(() => {}),
        request: async (_, operation, request) => {
          requests.push([operation, request?.input])
          return requests.length === 1 ? { status: "unknown", error: { code: "outcome_unknown", message: "Lost reply" } } : answer(ready)
        },
      }, client)
      const entry = queries.loadUsageDashboard(scope, input, "entry")
      await new Promise<void>((resolve) => setImmediate(resolve))
      jest.advanceTimersByTime(1_000)
      await new Promise<void>((resolve) => setImmediate(resolve))
      expect(requests).toEqual([["usage.dashboard", { ...input, refresh: false }], ["usage.dashboard", { ...input, refresh: false }]])
      await entry
      expect(client.getQueryData(queries.usageStage(scope).queryKey)).toMatchObject({ overview: { phase: "ready" }, quota: { phase: "ready" }, reports: { [daily]: { phase: "ready" } } })
    })

    for (const stalled of ["request", "recovery"] as const) test(`a stalled ${stalled} releases every section and a late answer cannot undo Retry`, async () => {
      jest.useFakeTimers()
      const client = createRemoteQueryClient()
      const reply = Promise.withResolvers<RemoteRequestOutcome>()
      const recovery = Promise.withResolvers<boolean>()
      const requests: RemoteTransportRequest[] = []
      const queries = createRemoteQueries({
        recoveries: () => 0,
        recovered: () => recovery.promise,
        request: async (_, operation, request) => {
          expect(operation).toBe("usage.dashboard")
          requests.push(request!)
          if (requests.length > 1) return answer(ready)
          return stalled === "request" ? reply.promise : { status: "unknown", error: { code: "outcome_unknown", message: "Lost reply" } }
        },
      }, client)
      const snapshot = () => client.getQueryData(queries.usageStage(scope).queryKey)
      const entry = queries.loadUsageDashboard(scope, input, "entry")
      await Promise.resolve()
      expect(snapshot()?.quota?.phase).toBe("loading")
      jest.advanceTimersByTime(30_000)
      await new Promise<void>((resolve) => setImmediate(resolve))
      expect(snapshot()).toMatchObject({ overview: { phase: "error" }, quota: { phase: "error" }, reports: { [daily]: { phase: "error" }, [monthly]: { phase: "error" }, [breakdown]: { phase: "error" } } })
      expect(snapshot()?.quota?.data).toBeUndefined()
      await queries.loadUsageDashboard(scope, input, "retry", "quota")
      recovery.resolve(true)
      reply.resolve(answer({ status: "error", message: "obsolete" }))
      await entry
      expect(snapshot()?.quota?.data).toEqual(ready.quota)
      expect(requests.map((request) => request.input)).toEqual([{ ...input, refresh: false }, { refresh: true }])
    })
  })

  const page = (index: number) => ({ breakdown: {
    group: "session", offset: index * 25, limit: 25, from: 1 + index % 7, to: 1000 + index % 11,
    providerID: `provider-${index % 3}`, profile: `profile-${index % 5}`, modelID: `model-${index % 4}`,
    sort: index % 2 ? "tokens" : "cost", order: index % 3 ? "asc" : "desc",
  } } as const)
  const pageKey = (index: number) => usageStageReportKey("breakdown", page(index).breakdown)
  const pageAnswer = (index: number, suffix = "") => answer({ ...ready, breakdown: {
    group: "session", total: metrics, rowCount: 12_500,
    rows: Array.from({ length: 25 }, (_, row) => ({ ...metrics, key: `${index}:${row}`, label: `Row ${index}:${row}${suffix}` })),
  } })

  test("500 varied 25-row pages bound retained reports, reuse recent pages and refetch evicted inputs", async () => {
    const { calls, queries, snapshot } = dashboard((n) => pageAnswer(n === 501 ? 0 : n - 1))
    const visit = (index: number) => {
      const selected = { ...input, ...page(index) }
      queries.selectUsageDashboardInput(scope, selected)
      return queries.loadUsageDashboard(scope, index === 0 && !snapshot() ? selected : page(index), snapshot() ? "filter" : "entry")
    }
    for (let i = 0; i < 500; i++) {
      await visit(i)
      expect(calls[i]?.request?.input).toEqual({ ...(i === 0 ? input : {}), ...page(i), refresh: false })
      expect(snapshot()?.reports[pageKey(i)]?.data?.rows[0]?.key).toBe(`${i}:0`)
    }
    const reports = snapshot()!.reports
    const rows = Object.values(reports).reduce((sum, section) => sum + (section.data?.rows.length ?? 0), 0)
    console.info(`Usage 500x25 retained: ${Object.keys(reports).length} reports, ${rows} rows, ${new TextEncoder().encode(JSON.stringify(reports)).byteLength} bytes`)
    expect(rows).toBeLessThanOrEqual(32 * 25)
    expect(Object.keys(reports).length).toBeLessThanOrEqual(32)
    expect(reports[daily]?.phase).toBe("ready")
    expect(reports[monthly]?.phase).toBe("ready")
    expect(reports[pageKey(0)]).toBeUndefined()
    await visit(498)
    expect(calls).toHaveLength(500)
    await visit(0)
    expect(calls.map((call) => call.operation).every((operation) => operation === "usage.dashboard")).toBe(true)
    expect(calls).toHaveLength(501)
    expect(calls[500]?.request?.input).toEqual({ ...page(0), refresh: false })
    expect(snapshot()?.reports[pageKey(0)]?.data?.rows[0]?.key).toBe("0:0")
  })

  test("all dashboard views share a byte budget without evicting selected or last good rows", async () => {
    const { queries, snapshot } = dashboard((n) => n === 2 ? answer({ status: "preparing" }) : pageAnswer(n - 1, "界".repeat(6000)))
    await queries.loadUsageDashboard(scope, page(0), "entry")
    queries.selectUsageDashboardInput(scope, page(1))
    await queries.loadUsageDashboard(scope, page(1), "filter")
    for (let i = 2; i < 10; i++) await queries.loadUsageDashboard(scope, page(i), "stats")
    const reports = snapshot()!.reports
    const bytes = new TextEncoder().encode(JSON.stringify(reports)).byteLength
    console.info(`Usage large labels retained: ${Object.keys(reports).length} reports, ${bytes} bytes`)
    expect(bytes).toBeLessThanOrEqual(2 * 1024 * 1024)
    expect(reports[pageKey(0)]?.phase).toBe("ready")
    expect(reports[pageKey(1)]?.phase).toBe("preparing")
    expect(reports[pageKey(2)]).toBeUndefined()
    expect(reports[pageKey(9)]?.phase).toBe("ready")
  })

  test("superseded publication and filter answers cannot replace newer reports, live or quota", async () => {
    const stale = Promise.withResolvers<RemoteRequestOutcome>()
    const { queries, snapshot } = dashboard((n) => n === 2 || n === 3 ? stale.promise : pageAnswer(n === 1 ? 0 : 2))
    queries.selectUsageDashboardInput(scope, page(0))
    await queries.loadUsageDashboard(scope, page(0), "entry")
    const publication = queries.loadUsageDashboard(scope, page(0), "publication")
    queries.selectUsageDashboardInput(scope, page(1))
    const filter = queries.loadUsageDashboard(scope, page(1), "filter")
    queries.selectUsageDashboardInput(scope, page(2))
    await queries.loadUsageDashboard(scope, page(2), "filter")
    stale.resolve(answer({ ...ready, asOf: 10, revision: "obsolete", quota: { status: "error", message: "obsolete" } }))
    await Promise.all([publication, filter])
    expect(snapshot()?.overview?.revision).toBe("r1")
    expect(snapshot()?.quota?.phase).toBe("ready")
    expect(snapshot()?.reports[pageKey(0)]?.phase).toBe("ready")
    expect(snapshot()?.reports[pageKey(1)]).toBeUndefined()
    expect(snapshot()?.reports[pageKey(2)]?.phase).toBe("ready")
  })

  test("continuous same-generation publications commit each answer and coalesce one trailing read", async () => {
    const reads = Array.from({ length: 3 }, () => Promise.withResolvers<RemoteRequestOutcome>())
    const { calls, queries, snapshot } = dashboard((n) => n === 1 ? answer(ready) : reads[n - 2]!.promise)
    await queries.loadUsageDashboard(scope, input, "entry")
    const publish = () => queries.loadUsageDashboard(scope, input, "publication")
    const readsDone = [publish()]
    for (const [index, read] of reads.entries()) {
      if (index < 2) readsDone.push(publish(), publish(), publish())
      expect(calls).toHaveLength(index + 2)
      read.resolve(answer({ ...ready, revision: `next-${index}` }))
      await Bun.sleep(0)
      expect(snapshot()?.reports[breakdown]?.revision).toBe(`next-${index}`)
    }
    await Promise.all(readsDone)
    expect(calls.slice(1).map((call) => call.request?.input)).toEqual(reads.map(() => ({ ...input, refresh: false })))
  })

  test("sorting the breakdown preserves an independent quota retry and its late successful answer", async () => {
    const retry = Promise.withResolvers<RemoteRequestOutcome>()
    const sorted = { ...input, breakdown: { ...input.breakdown, sort: "steps" } } as const
    const { queries, snapshot, calls } = dashboard((n) => n === 1 ? answer({ ...ready, quota: { status: "error", message: "Unavailable" } })
      : n === 2 ? retry.promise : answer({ ...ready, breakdown: { ...ready.breakdown, rowCount: 7 } }))
    await queries.loadUsageDashboard(scope, input, "entry")
    const quota = queries.loadUsageDashboard(scope, input, "retry", "quota")
    queries.selectUsageDashboardInput(scope, sorted)
    await queries.loadUsageDashboard(scope, { breakdown: sorted.breakdown }, "filter")
    expect(snapshot()?.quota?.phase).toBe("loading")
    retry.resolve(answer({ ...ready, quota: { ...ready.quota, forecast: { ...ready.quota.forecast, asOf: 11 } } }))
    await quota
    expect(snapshot()?.quota).toMatchObject({ phase: "ready", data: { forecast: { asOf: 11 } } })
    expect(snapshot()?.reports[usageStageReportKey("breakdown", sorted.breakdown)]?.data?.rowCount).toBe(7)
    expect(calls.map((call) => call.request?.input)).toEqual([{ ...input, refresh: false }, { refresh: true }, { breakdown: sorted.breakdown, refresh: false }])
  })

  test("a newer quota observation publishes independently of the accounting clock", async () => {
    const { queries, snapshot } = dashboard((n) => answer(n === 1 ? ready : { ...ready, asOf: 3, revision: "older", quota: { ...ready.quota, forecast: { ...ready.quota.forecast, asOf: 8 } } }))
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "publication")
    expect(snapshot()?.overview?.revision).toBe("r1")
    expect(snapshot()?.quota?.data?.forecast.asOf).toBe(8)
  })

  test("each entry reads prepared state and only main Refresh forces a check; observing and invalidating the cache alone send nothing", async () => {
    const { calls, client, queries, snapshot } = dashboard(() => answer(ready))
    const observer = new QueryObserver(client, queries.usageStage(scope))
    const stop = observer.subscribe(() => undefined)
    expect(calls).toEqual([])
    await queries.loadUsageDashboard(scope, input, "entry")
    await client.invalidateQueries({ queryKey: remoteKeys.usage(scope) })
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "refresh")
    expect(calls.map((call) => [call.operation, call.request])).toEqual(
      [false, false, true].map((refresh) => ["usage.dashboard", { input: { ...input, refresh }, signal: expect.any(AbortSignal) }]),
    )
    expect(snapshot()).toMatchObject({ overview: { phase: "ready", data: { live } }, reports: { [daily]: { data: ready.daily }, [monthly]: { data: ready.monthly }, [breakdown]: { data: ready.breakdown } } })
    stop()
  })

  test("entry, Refresh and a filter with the same pending report keys do not repeat work", async () => {
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const { calls, queries, snapshot } = dashboard(() => held.promise)
    const first = queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "refresh")
    await queries.loadUsageDashboard(scope, input, "filter")
    expect(calls).toHaveLength(1)
    expect(snapshot()?.reports[daily]?.phase).toBe("loading")
    held.resolve(answer(ready))
    await first
    expect(snapshot()?.reports[daily]?.phase).toBe("ready")
  })

  test("a rebuilding machine's words reach the overview section", async () => {
    const notice = "Usage is being rebuilt after the update. Nothing was lost."
    const { queries, snapshot } = dashboard(() => answer({ status: "preparing", notice }))
    await queries.loadUsageDashboard(scope, input, "entry")
    expect(snapshot()?.overview).toMatchObject({ phase: "preparing", message: notice })
  })

  test("settlement reads only preparing sections for the current report keys", async () => {
    const filtered = { ...input, breakdown: { ...input.breakdown, sort: "steps" } } as const
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const { calls, queries, snapshot } = dashboard((n) => n === 1 || n === 2 ? answer({ status: "preparing" }) : held.promise)
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, { breakdown: filtered.breakdown }, "filter")
    const settling = queries.loadUsageDashboard(scope, filtered, "settle")
    await queries.loadUsageDashboard(scope, filtered, "settle")
    await queries.loadUsageDashboard(scope, filtered, "filter")
    expect(calls.map((call) => call.request?.input)).toEqual([
      { ...input, refresh: false }, { breakdown: filtered.breakdown, refresh: false }, { ...filtered, refresh: false },
    ])
    held.resolve(answer(ready))
    await settling
    const filteredBreakdown = usageStageReportKey("breakdown", filtered.breakdown)
    expect(snapshot()).toMatchObject({ quota: { phase: "ready" }, reports: { [filteredBreakdown]: { phase: "ready" }, [breakdown]: { phase: "preparing" } } })
    await queries.loadUsageDashboard(scope, filtered, "settle")
    expect(calls).toHaveLength(3)
  })

  test("a quota settlement that advances accounting rereads the selected reports without demanding preparation", async () => {
    const changed = { ...ready, revision: "r2", summary: { ...metrics, logical: 2 } }
    const { calls, queries, snapshot } = dashboard((n) => {
      if (n === 1) return answer({ ...ready, quota: { status: "preparing" } })
      if (n === 2) return answer({ ...changed, daily: undefined, monthly: undefined, breakdown: undefined })
      return answer({ ...changed, breakdown: { ...ready.breakdown, total: changed.summary } })
    })
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "settle")
    expect(calls.map((call) => call.request?.input)).toEqual([
      { ...input, refresh: false }, { refresh: false }, { ...input, refresh: false },
    ])
    expect(snapshot()?.reports[breakdown]?.data?.total.logical).toBe(2)
    expect(snapshot()?.reports[daily]?.revision).toBe("r2")
  })

  test("a notice recovering a quota lookup still reconciles reports for the new accounting revision", async () => {
    const client = createRemoteQueryClient()
    const inputs: unknown[] = []
    let revision = 0
    const queries = createRemoteQueries({
      recoveries: () => 0,
      inventoryRevision: () => revision,
      recovered: async () => true,
      request: async (_, operation, request) => {
        expect(operation).toBe("usage.dashboard")
        inputs.push(request?.input)
        if (inputs.length === 1) return answer({ ...ready, quota: { status: "preparing" } })
        if (inputs.length === 2) {
          revision++
          return { status: "unknown", error: { code: "outcome_unknown", message: "Lost reply" } }
        }
        const changed = { ...ready, revision: "r2" }
        return answer(inputs.length === 3 ? { ...changed, daily: undefined, monthly: undefined, breakdown: undefined } : changed)
      },
    }, client)
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "settle")
    expect(inputs).toEqual([{ ...input, refresh: false }, { refresh: false }, { refresh: false }, { ...input, refresh: false }])
    expect(client.getQueryData(queries.usageStage(scope).queryKey)?.reports[daily]).toMatchObject({ phase: "ready", revision: "r2" })
  })

  test("an older complete batch does not settle reports behind the published summary", async () => {
    const changed = { ...ready, revision: "r2", asOf: 6 }
    const { calls, queries, snapshot } = dashboard((n) => {
      if (n === 1) return answer({ ...ready, quota: { status: "preparing" } })
      if (n === 2) return answer({ ...changed, daily: undefined, monthly: undefined, breakdown: undefined })
      return answer(n === 3 ? ready : changed)
    })
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "settle")
    expect(snapshot()?.reports[breakdown]).toMatchObject({ phase: "preparing", data: ready.breakdown, revision: "r1" })
    expect(snapshot()?.overview?.revision).toBe("r2")
    expect(calls).toHaveLength(3)
    await queries.loadUsageDashboard(scope, input, "settle")
    expect(calls[3]?.request?.input).toEqual({ ...input, refresh: false })
    expect(snapshot()?.reports[breakdown]).toMatchObject({ phase: "ready", revision: "r2" })
  })

  test("a cold report does not hide published quota and live updates at the same accounting revision", async () => {
    const { calls, queries, snapshot } = dashboard((n) => n === 3
      ? answer({ status: "error", message: "Report unavailable" })
      : answer({ ...ready, daily: undefined, live: { ...live, active: n }, quota: { ...ready.quota, forecast: { ...ready.quota.forecast, asOf: n } } }))
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "settle")
    expect(snapshot()).toMatchObject({
      quota: { phase: "ready", data: { forecast: { asOf: 2 } } },
      overview: { phase: "ready", data: { live: { active: 2 } } },
      reports: { [daily]: { phase: "preparing" } },
    })
    const published = snapshot()
    await queries.loadUsageDashboard(scope, input, "settle")
    expect(snapshot()?.quota).toEqual(published?.quota)
    expect(snapshot()?.overview).toEqual(published?.overview)
    expect(snapshot()?.reports[daily]?.phase).toBe("error")
    expect(calls.map((call) => call.request?.input)).toEqual([
      { ...input, refresh: false }, { daily: input.daily, refresh: false }, { daily: input.daily, refresh: false },
    ])
  })

  test("superseded quota-only settlements hold the request key across repeated input changes", async () => {
    const filtered = { ...input, breakdown: { ...input.breakdown, sort: "steps" } } as const
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const currentQuota = { ...ready.quota, forecast: { ...ready.quota.forecast, asOf: 6 } }
    const { calls, queries, snapshot } = dashboard((n) => n === 1 ? answer({ ...ready, quota: { status: "preparing" } })
      : n === 2 ? held.promise : answer({ ...ready, asOf: 6, quota: currentQuota }))
    queries.selectUsageDashboardInput(scope, input)
    await queries.loadUsageDashboard(scope, input, "entry")
    const first = queries.loadUsageDashboard(scope, input, "settle")
    expect(queries.selectUsageDashboardInput(scope, filtered)).toBe(true)
    const second = queries.loadUsageDashboard(scope, filtered, "settle")
    expect(queries.selectUsageDashboardInput(scope, input)).toBe(true)
    const third = queries.loadUsageDashboard(scope, input, "settle")
    expect(calls.map((call) => call.request?.input)).toEqual([{ ...input, refresh: false }, { refresh: false }])
    held.resolve(answer({ ...ready, asOf: 7 }))
    await Promise.all([first, second, third])
    expect(calls.map((call) => call.request?.input)).toEqual([{ ...input, refresh: false }, { refresh: false }, { refresh: false }])
    expect(snapshot()?.quota?.data).toEqual(currentQuota)
  })

  test("publication preserves the provider's last success but does not restore windows by profile label after an account change", async () => {
    const first = { providerID: "fixture", profile: "First", label: "Fixture", status: "available", source: "provider_api", stability: "stable", updatedAt: 3, windows: [{ id: "window", label: "Window", unit: "percent", used: 45 }] } as const
    const stale = { ...first, status: "stale", message: "Provider usage refresh failed" } as const
    const replaced = { ...first, status: "error", updatedAt: 9, windows: [] } as const
    const { calls, queries, snapshot } = dashboard((n) => answer({ ...ready, quota: { ...ready.quota, providers: [[first, stale, replaced][n - 1]] } }))
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "publication")
    expect(snapshot()?.quota?.data?.providers).toEqual([stale])
    await queries.loadUsageDashboard(scope, input, "publication")
    expect(snapshot()?.quota?.data?.providers).toEqual([replaced])
    expect(calls.map((call) => call.request?.input)).toEqual([{ ...input, refresh: false }, { ...input, refresh: false }, { ...input, refresh: false }])
  })

  test("malformed or preparing sections do not prevent valid sections from settling", async () => {
    const { queries, snapshot } = dashboard((n) => answer(n === 1 ? { ...ready, quota: { status: "preparing" }, daily: reportOf("month"), monthly: undefined }
      : { ...ready, quota: { status: "error" }, live: { ...live, active: -1 } }))
    await queries.loadUsageDashboard(scope, input, "entry")
    expect(snapshot()).toMatchObject({ quota: { phase: "preparing" }, overview: { phase: "ready" }, reports: { [daily]: { phase: "error" }, [monthly]: { phase: "preparing" }, [breakdown]: { phase: "ready" } } })
    await queries.loadUsageDashboard(scope, input, "refresh")
    expect(snapshot()).toMatchObject({ quota: { phase: "error" }, overview: { phase: "error", data: { live } }, reports: { [daily]: { phase: "ready" }, [monthly]: { phase: "ready" } } })
  })

  test("envelope, live activity, quota, and accounting checks do not accept malformed wire values", async () => {
    const invalid = [
      [{ ...ready, status: "stale" }, "all"], [{ ...ready, asOf: -1 }, "all"], [{ ...ready, revision: 1 }, "all"],
      [{ status: "error" }, "all"],
      [{ ...ready, live: undefined }, "overview"], [{ ...ready, live: { ...live, streaming: 1.5 } }, "overview"],
      [{ ...ready, live: { ...live, outputTokensPerSecond: -1 } }, "overview"],
      [{ ...ready, live: { ...live, models: Array(51).fill(live.models[0]) } }, "overview"],
      [{ ...ready, live: { ...live, history: Array(121).fill(live.history[0]) } }, "overview"],
      [{ ...ready, live: { ...live, models: [{ ...live.models[0], model: { providerID: "", id: "x" } }] } }, "overview"],
      [{ ...ready, live: { ...live, history: [{ at: 0, active: 1, outputTokensPerSecond: Number.NaN }] } }, "overview"],
      [{ ...ready, quota: undefined }, "quota"], [{ ...ready, quota: { status: "stale" } }, "quota"],
      [{ ...ready, quota: { status: "ready", providers: [] } }, "quota"],
      [{ ...ready, quota: { ...ready.quota, providers: "none" } }, "quota"],
      [{ ...ready, daily: { ...ready.daily, total: { ...metrics, outcomes: { completed: 1, failed: -1, cancelled: 0 } } } }, "daily"],
      [{ ...ready, daily: { ...ready.daily, rows: [{ ...metrics, key: "day", label: "Day", concurrency: -1 }] } }, "daily"],
    ] as const
    for (const [value, section] of invalid) {
      const { queries, snapshot } = dashboard(() => answer(value))
      await queries.loadUsageDashboard(scope, input, "entry")
      if (section !== "quota") expect(snapshot()?.quota?.phase).toBe(section === "all" ? "error" : "ready")
      if (section !== "overview") expect(snapshot()?.overview?.phase).toBe(section === "all" ? "error" : "ready")
      if (section !== "daily") expect(snapshot()?.reports[daily]?.phase).toBe(section === "all" ? "error" : "ready")
      if (section === "quota") expect(snapshot()?.quota?.phase).toBe("error")
      if (section === "overview") expect(snapshot()?.overview?.phase).toBe("error")
      if (section === "daily") expect(snapshot()?.reports[daily]?.phase).toBe("error")
    }
  })

  test("a failed read stays inline per requested section and sends no compatibility fallback", async () => {
    const { calls, queries, snapshot } = dashboard((n) => n === 1 ? answer(ready) : { status: "failed", error: { code: "internal_error", message: "Usage failed" } })
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, input, "entry")
    expect(snapshot()).toMatchObject({ quota: { phase: "error", data: ready.quota }, reports: { [daily]: { phase: "error", data: ready.daily }, [breakdown]: { phase: "error", data: ready.breakdown } } })
    await queries.loadUsageDashboard(scope, input, "retry", "breakdown")
    expect(calls.map((call) => call.request?.input)).toEqual([{ ...input, refresh: false }, { ...input, refresh: false }, { breakdown: input.breakdown, refresh: true }])
  })

  test("a publication invalidates an inactive filter even if the reporting clock did not advance", async () => {
    const { calls, queries, snapshot } = dashboard((n) => answer(n <= 2 ? ready : { ...ready, revision: "r2", breakdown: { ...ready.breakdown, rowCount: 2 } }))
    const filtered = { breakdown: { ...input.breakdown, profile: "synthetic" } }
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, filtered, "filter")
    await queries.loadUsageDashboard(scope, input, "publication")
    await queries.loadUsageDashboard(scope, filtered, "filter")
    expect(calls.map((call) => call.request?.input)).toEqual([
      { ...input, refresh: false }, { ...filtered, refresh: false }, { ...input, refresh: false }, { ...filtered, refresh: false },
    ])
    expect(snapshot()?.reports[usageStageReportKey("breakdown", filtered.breakdown)]?.data?.rowCount).toBe(2)
  })

  test("a new filter reads missing reports only, and older connectors flag the affected report", async () => {
    const { calls, queries, snapshot } = dashboard((n) => n === 1 ? answer(ready) : { status: "failed", error: { code: "invalid_message", message: "Unsupported filter" } })
    const filtered = { ...input, breakdown: { ...input.breakdown, profile: "synthetic" } }
    await queries.loadUsageDashboard(scope, input, "entry")
    await queries.loadUsageDashboard(scope, filtered, "filter")
    await queries.loadUsageDashboard(scope, input, "filter")
    expect(calls.map((call) => call.request?.input)).toEqual([{ ...input, refresh: false }, { breakdown: filtered.breakdown, refresh: false }])
    expect(snapshot()).toMatchObject({ quota: { phase: "ready" }, reports: { [usageStageReportKey("breakdown", filtered.breakdown)]: { phase: "unsupported", message: expect.stringContaining("Update YCoding") } } })
  })

  test("late scope results cannot recreate discarded data or overwrite the new machine", async () => {
    const held = Promise.withResolvers<RemoteRequestOutcome>()
    const { calls, client, queries, snapshot } = dashboard((n) => n === 1 ? held.promise : answer({ ...ready, asOf: 15 }))
    const first = queries.loadUsageDashboard(scope, input, "entry")
    client.removeQueries({ queryKey: remoteKeys.scope(scope) })
    const other = { deviceID: "dev_other", generation: scope.generation + 1 }
    await queries.loadUsageDashboard(other, input, "entry")
    held.resolve(answer(ready))
    await first
    expect(calls.map((call) => call.scope)).toEqual([scope, other])
    expect(snapshot()).toBeUndefined()
    expect(snapshot(other)?.reports[daily]?.asOf).toBe(15)
  })
})

test("monitoring preserves reported metric cohorts, absent sections, and recorded zeros", () => {
  const header = { scope: "machine", live: { state: "healthy", observedAtMs: 100 } }
  const older = readMonitoring({ ...header, historical: { availability: "unavailable" } })
  expect(older?.tasks).toBeUndefined()
  expect(older?.historical.rows).toEqual([])
  const metric = { metric: "store_snapshot_lookup", unit: "microseconds", samples: 3, failures: 0, mean: 14 }
  const rows = [{ ...metric, cohort: "warm", lastObservedAtMs: 30 }, { ...metric, cohort: "cold" }]
  const historical = { availability: "stale", rows }
  const report = readMonitoring({ ...header, historical, tasks: { availability: "fresh", samples: 0, lost: 0 } })
  expect(report?.historical.rows).toEqual(rows)
  expect(report?.tasks).toEqual({ availability: "fresh", samples: 0, lost: 0 })
  expect(readMonitoring({ ...header, historical: { ...historical, rows: [{ ...metric, lastObservedAtMs: -1 }] } })).toBeUndefined()
  expect(readMonitoring({ ...header, historical, tasks: { availability: "fresh", lost: Number.MAX_SAFE_INTEGER + 1 } })).toBeUndefined()
})

test("monitoring reads are scoped and unsupported operations settle without retry", async () => {
  const fixture = incidents(() => ({ status: "failed", error: { code: "unknown_operation", message: "Unavailable" } }))
  expect(await fixture.client.fetchQuery(fixture.queries.monitoring(scope, true))).toEqual({ status: "unsupported" })
  expect(fixture.calls).toHaveLength(1)
  expect(fixture.calls[0]?.operation).toBe("monitoring.get")
  expect(remoteKeys.monitoring(scope)).not.toEqual(remoteKeys.monitoring({ ...scope, generation: 2 }))
})

test("a read refused by the page's request budget is sent again instead of showing the limit", async () => {
  let refused = 1
  const h = incidents(() => refused-- > 0 ? { status: "unavailable", reason: "request-limit" } : { status: "ok", value: { data: note } })
  await h.client.fetchQuery(h.queries.incidentGuidance(scope, true, { provider: "p", model: "m" }))
  expect(h.calls.map((call) => call.operation)).toEqual(["incident.guidance.get", "incident.guidance.get"])
})
