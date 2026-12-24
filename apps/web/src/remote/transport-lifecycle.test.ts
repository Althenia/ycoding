import { expect, test } from "bun:test"
import { Connection, create, decodeStrict, encodeStrict, EventBatchSchema, EventRecordSchema, FrameSchema, LedgerClass, PeerRole, remoteDescriptors, remoteEventTypes, ScopeSchema, WireLimit } from "@ycoding-ai/remote"
import { IndexNoticeKind, IndexNoticeSchema } from "../../../shared/src/protocol/v5/index"
import {
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
  MOQ_PUBLISH_DONE_UNAUTHORIZED,
  MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
  MOQ_REQUEST_ERROR_NOT_SUPPORTED,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
} from "../../../shared/src/protocol/v5/moq"
import {
  fillWindow,
  fixtureSnapshot,
  fixtureSourceEpoch,
  transportFixture,
  type BinarySocket,
} from "../../test/wire-peer"
import type { RemoteTransport } from "./transport"

type Fixture = ReturnType<typeof transportFixture>
const activeTimers = (f: Fixture) => f.tasks.filter((task) => !task.cancelled)
const log = (f: Fixture, sessionID: string) =>
  f.transport.request("session.log", { sessionID, input: { after: 3, follow: false }, timeoutMs: 500 })

async function subscribe(f: Fixture, sessionID: string) {
  const result = await f.transport.request("event.subscribe", { sessionID })
  if (result.status !== "ok" || !result.value || typeof result.value !== "object")
    throw new Error("Subscription failed")
  const id: unknown = Reflect.get(result.value, "subscription_id")
  if (typeof id !== "string") throw new Error("Missing subscription")
  return { sessionID, input: { subscription_id: id } }
}

test.each(["tracks", "legacy"] as const)("%s repeated Project roster refreshes leave room to stop a shell and open a sibling Session", async mode => {
  const f = transportFixture({ mode, handler(request, dispatch, peer) {
    if (request.operation === "event.subscribe") peer.result(dispatch, { subscription_id: `sub-${dispatch.requestID}` })
    if (request.operation === "event.unsubscribe") peer.result(dispatch, { data: {} })
    if (request.operation === "session.team.shell.control" && request.sessionID === "ses_project" && request.input?.action === "stop" && request.input.shellID === "sh_work")
      peer.result(dispatch, {})
    if (request.operation === "session.snapshot" && request.sessionID) peer.result(dispatch, fixtureSnapshot(request.sessionID))
    if (request.operation === "session.team.shell.list") peer.result(dispatch, { data: [], truncated: false })
    if (request.operation === "session.subagent.list") peer.result(dispatch, { data: { data: [], cursor: {}, summary: { total: 0, active: 0, running: 0, waiting: 0 } } })
    if (request.operation === "session.scenario.list") peer.result(dispatch, { data: { blocks: [], truncated: false } })
  } })
  const socket = f.sockets[0]!
  const background = new AbortController()
  const roster = ["session.team.shell.list", "session.subagent.list"]
  try {
    const active = await subscribe(f, "ses_current")
    expect((await f.transport.request("session.snapshot", { sessionID: active.sessionID })).status).toBe("ok")
    await fillWindow(f, WireLimit.CLIENT_RATE - WireLimit.PENDING_REQUESTS)
    const refreshes = Array.from({ length: 12 }, (_, index) => roster.map(operation =>
      f.transport.request(operation, { sessionID: `ses_member_${index}`, signal: background.signal }))).flat()
    f.advance(1_000)
    const verify = f.transport.request("session.team.shell.list", { sessionID: "ses_project" })
    expect(socket.requests().at(-1)).toMatchObject({ operation: "session.team.shell.list", sessionID: "ses_project" })
    expect((await verify).status).toBe("ok")
    const stop = f.transport.request("session.team.shell.control", { sessionID: "ses_project", input: { shellID: "sh_work", action: "stop" } })
    expect(socket.requests().filter(row => row.operation === "session.team.shell.control")).toHaveLength(1)
    expect((await stop).status).toBe("ok")
    const sessionID = "ses_sibling"
    const subscription = subscribe(f, sessionID)
    const release = f.transport.request("event.unsubscribe", active)
    const selected = ["session.snapshot", "session.scenario.list", ...roster]
    const selection = new AbortController()
    const reads = selected.map(operation => f.transport.request(operation, { sessionID, signal: selection.signal, timeoutMs: 5_000 }))
    expect(socket.requests().filter(row => row.sessionID === sessionID && row.operation !== "event.subscribe").map(row => row.operation)).toEqual(selected)
    background.abort()
    f.advance(5_000)
    expect((await Promise.all(reads)).map(result => result.status)).toEqual(selected.map(() => "ok"))
    expect((await subscription).sessionID).toBe(sessionID)
    expect((await release).status).toBe("ok")
    const sent = socket.requests().filter(row => row.sessionID?.startsWith("ses_member_") && roster.includes(row.operation))
    const results = await Promise.all(refreshes)
    expect(results.filter(result => result.status === "ok")).toHaveLength(sent.length)
    expect(results.filter(result => result.status === "unavailable" && result.reason === "cancelled")).toHaveLength(refreshes.length - sent.length)
    expect(socket.sent.filter(frame => frame.ledger === LedgerClass.NORMAL).length).toBeLessThanOrEqual(WireLimit.CLIENT_RATE - 3)
    const count = socket.requests().length
    f.advance(15_000)
    expect(socket.requests()).toHaveLength(count)
    expect(socket.failures).toEqual([])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("under rate pressure a fresh off-screen roster still reaches the peer, while an obsolete read costs no handoff", async () => {
  const f = transportFixture({ mode: "tracks" })
  const socket = f.sockets[0]!
  const obsolete = new AbortController()
  try {
    await subscribe(f, "ses_active")
    await fillWindow(f, 96)
    const start = socket.dispatches.length
    const stale = f.transport.request("session.subagent.list", { sessionID: "ses_old", signal: obsolete.signal })
    const fresh = f.transport.request("session.team.shell.list", { sessionID: "ses_new", signal: new AbortController().signal, timeoutMs: 5_000 })
    obsolete.abort()
    expect(await stale).toEqual({ status: "unavailable", reason: "cancelled" })
    expect(socket.cancelled.size).toBe(0)
    f.advance(4_999)
    expect(socket.requests().slice(start)).toEqual([expect.objectContaining({ operation: "session.team.shell.list", sessionID: "ses_new" })])
    socket.result(socket.dispatches[start]!, { data: [], truncated: false })
    expect((await fresh).status).toBe("ok")
    f.advance(10_000)
    expect(socket.dispatches.length).toBe(start + 1)
  } finally { f.transport.close() }
})

test("a paced Project read spends its own deadline without taking the final RPC slot or cancelling a sibling", async () => {
  const timings: unknown[] = []
  const f = transportFixture({ mode: "tracks", maxInFlight: 1, handlers: { onRequestTiming: sample => timings.push(sample) } })
  const socket = f.sockets[0]!
  const stop = new AbortController()
  try {
    await fillWindow(f, WireLimit.CLIENT_RATE - 5)
    const before = socket.dispatches.length
    timings.length = 0
    const roster = f.transport.request("session.team.shell.list", { sessionID: "ses_other", signal: new AbortController().signal, timeoutMs: 40 })
    const interrupt = f.transport.request("session.interrupt", { sessionID: "ses_active", signal: stop.signal })
    expect(socket.requests().slice(before)).toEqual([expect.objectContaining({ operation: "session.interrupt", sessionID: "ses_active" })])
    f.advance(40)
    expect(await roster).toMatchObject({ status: "failed", error: { code: "timeout" } })
    expect(timings).toEqual([expect.objectContaining({ operation: "session.team.shell.list", outcome: "failed", queueMs: 40, totalMs: 40 })])
    expect(socket.cancelled.size).toBe(0)
    stop.abort()
    expect((await interrupt).status).toBe("unknown")
    expect([...socket.cancelled]).toEqual([socket.dispatches[before]!.requestID])
    f.advance(WireLimit.RATE_WINDOW_MS - 40)
    const read = f.transport.request("session.team.shell.list", { sessionID: "ses_active" })
    expect(socket.requests().slice(before + 1)).toEqual([expect.objectContaining({ operation: "session.team.shell.list", sessionID: "ses_active" })])
    socket.result(socket.dispatches.at(-1)!, { data: [], truncated: false })
    expect((await read).status).toBe("ok")
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test.each(["tracks", "legacy"] as const)("%s a bounded inventory waiter keeps its deadline and releases cancelled work before slot handoff", async mode => {
  const f = transportFixture({ mode, maxInFlight: 1 })
  const peer = f.sockets[0]!
  const inventory = { input: { order: "active", status: "running", limit: 10 } } as const
  const result = { data: { data: [], cursor: {} } }
  try {
    const blocker = f.transport.request("session.list")
    const old = new AbortController()
    const stale = f.transport.request("session.list", { ...inventory, signal: old.signal })
    expect(await f.transport.request("session.list", inventory)).toEqual({ status: "unavailable", reason: "in-flight-limit" })
    old.abort()
    expect(await stale).toEqual({ status: "unavailable", reason: "cancelled" })
    const expired = f.transport.request("session.list", { ...inventory, timeoutMs: 40 })
    f.advance(40)
    expect(await expired).toMatchObject({ status: "failed", error: { code: "timeout" } })
    const current = f.transport.request("session.list", inventory)
    expect(peer.dispatches).toHaveLength(1)
    expect(peer.cancelled.size).toBe(0)
    peer.result(peer.dispatches[0]!, result)
    expect((await blocker).status).toBe("ok")
    expect(peer.requests().slice(1)).toEqual([expect.objectContaining({ operation: "session.list", input: expect.objectContaining(inventory.input) })])
    peer.result(peer.dispatches[1]!, result)
    expect((await current).status).toBe("ok")
    expect(peer.failures).toEqual([])
  } finally { f.transport.close() }
})

test.each([32, 1])("accepted log leaves the last of %i RPC slots available for withdrawal and sibling traffic", async (slots) => {
  const f = transportFixture({
    mode: "legacy", ...(slots === 1 ? { maxInFlight: 1 } : {}),
    handler(request, dispatch, peer) {
      if (request.operation === "event.subscribe") peer.result(dispatch, { subscription_id: `sub-${dispatch.requestID}` })
      if (request.operation === "session.snapshot") peer.result(dispatch, fixtureSnapshot(request.sessionID!))
      if (request.operation === "event.unsubscribe") peer.result(dispatch, { data: {} })
    },
  })
  const socket = f.sockets[0]!
  try {
    const target = await subscribe(f, "ses_a")
    const sibling = await subscribe(f, "ses_c")
    expect((await f.transport.request("session.snapshot", { sessionID: sibling.sessionID })).status).toBe("ok")
    const pending = log(f, "ses_b")
    socket.result(socket.dispatches.at(-1)!, { subscription_id: "finite-b" })
    const offset = socket.dispatches.length
    const reserve = Math.floor(slots / 8)
    const ordinary = Math.max(0, slots - 1 - Math.max(0, reserve * 2 - 1))
    const intents = reserve
    const decisions = Math.max(0, reserve - 1)
    const fillers = [
      ...Array.from({ length: ordinary }, () => f.transport.request("session.list")),
      ...Array.from({ length: intents }, (_, index) => f.transport.request("session.switchModel", {
        sessionID: `ses_intent_${index}`,
        input: { model: { providerID: "fixture", id: "small", variant: "high" } },
      })),
      ...Array.from({ length: decisions }, (_, index) => f.transport.request("session.interrupt", {
        sessionID: `ses_decision_${index}`,
      })),
    ]
    const expectedOps = [
      ...Array.from({ length: ordinary }, () => "session.list"),
      ...Array.from({ length: intents }, () => "session.switchModel"),
      ...Array.from({ length: decisions }, () => "session.interrupt"),
    ]
    expect(socket.dispatches.slice(offset).map((d) => d.operation.diagnosticName)).toEqual(expectedOps)
    const withdrawal = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 100 })
    expect(socket.dispatches.at(-1)?.operation.diagnosticName).toBe("event.unsubscribe")
    expect((await withdrawal).status).toBe("ok")
    const command = f.transport.request("session.interrupt", { sessionID: sibling.sessionID })
    expect(socket.dispatches.at(-1)?.operation.diagnosticName).toBe("session.interrupt")
    const stopWaiting = new AbortController()
    const dispatched = socket.dispatches.length
    const waiting = f.transport.request("session.list", { signal: stopWaiting.signal })
    expect(socket.dispatches).toHaveLength(dispatched)
    stopWaiting.abort()
    expect(await waiting).toEqual({ status: "unavailable", reason: "cancelled" })
    socket.events(sibling.sessionID, [{ id: "still-live", type: "session.status", created: 1, sourceEpoch: fixtureSourceEpoch,
      data: { sessionID: sibling.sessionID, status: { type: "busy" } } }])
    f.advance(101)
    expect(f.batches).toMatchObject([{ sessionID: "ses_c", events: [{ id: "still-live" }] }])
    socket.result(socket.dispatches.at(-1)!, { data: {} })
    expect((await command).status).toBe("ok")
    for (const filler of socket.dispatches.slice(offset, offset + fillers.length)) {
      socket.result(filler, filler.operation.diagnosticName === "session.list" ? { data: { data: [], cursor: {} } } : { data: {} })
    }
    expect((await Promise.all(fillers)).map((outcome) => outcome.status)).toEqual(fillers.map(() => "ok"))
    socket.log("ses_b", "finite-b", [], 3)
    expect(await pending).toEqual({ status: "ok", value: { watermark: 3 } })
    f.advance(15_001)
    expect(f.sockets).toHaveLength(1)
    expect(socket.closes).toEqual([])
    expect(socket.failures).toEqual([])
    expect(f.transport.status().kind).toBe("open")
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("one slot alternates queued withdrawals and ordinary work without bypassing cancellation or queue limits", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  const list = { data: { data: [], cursor: {} } }
  try {
    const blocker = f.transport.request("session.list")
    const withdrawals = [1, 2].map((n) => f.transport.request("event.unsubscribe", {
      sessionID: `ses_${n}`, input: { subscription_id: `sub_${n}` }, timeoutMs: 100,
    }))
    const abort = new AbortController()
    const unsent = f.transport.request("session.interrupt", { sessionID: "ses_cancel", signal: abort.signal })
    abort.abort()
    expect(await unsent).toEqual({ status: "unavailable", reason: "cancelled" })
    const read = f.transport.request("session.list")
    expect(await f.transport.request("session.list")).toEqual({ status: "unavailable", reason: "in-flight-limit" })
    expect(socket.dispatches).toHaveLength(1)
    socket.result(socket.dispatches[0]!, list)
    expect((await blocker).status).toBe("ok")
    expect(socket.requests().at(-1)).toMatchObject({ operation: "event.unsubscribe", sessionID: "ses_1" })
    socket.result(socket.dispatches[1]!, { data: {} })
    expect(socket.requests().at(-1)?.operation).toBe("session.list")
    socket.result(socket.dispatches[2]!, list)
    expect((await read).status).toBe("ok")
    expect(socket.requests().at(-1)).toMatchObject({ operation: "event.unsubscribe", sessionID: "ses_2" })
    socket.result(socket.dispatches[3]!, { data: {} })
    expect((await Promise.all(withdrawals)).map((outcome) => outcome.status)).toEqual(["ok", "ok"])
    expect(socket.cancelled.size).toBe(0)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a full waiting byte budget cannot disconnect a healthy peer when an accepted log is cancelled", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 2 })
  const socket = f.sockets[0]!
  try {
    const controller = new AbortController()
    const pending = f.transport.request("session.log", { sessionID: "ses_log", input: { after: 3, follow: false }, signal: controller.signal })
    socket.result(socket.dispatches[0]!, { subscription_id: "finite" })
    const blocker = f.transport.request("session.list")
    const withdrawal = f.transport.request("event.unsubscribe", { sessionID: "ses_other", input: { subscription_id: "other" } })
    const queued = new AbortController()
    const prompts = Array.from({ length: 2 }, () => f.transport.request("session.prompt", {
      sessionID: "ses_bulk", input: { text: "x".repeat(64_900) }, signal: queued.signal,
    }))
    expect(await f.transport.request("event.unsubscribe", { sessionID: "ses_extra", input: { subscription_id: "extra" } }))
      .toEqual({ status: "unavailable", reason: "in-flight-limit" })
    controller.abort()
    expect((await pending).status).toBe("unknown")
    expect(socket.closes).toEqual([])
    socket.result(socket.dispatches[1]!, { data: { data: [], cursor: {} } })
    expect((await blocker).status).toBe("ok")
    expect(socket.requests().at(-1)).toMatchObject({ operation: "event.unsubscribe", sessionID: "ses_log", input: { subscription_id: "finite" } })
    queued.abort()
    expect(await Promise.all(prompts)).toEqual(Array.from({ length: 2 }, () => ({ status: "unavailable", reason: "cancelled" })))
    socket.result(socket.dispatches[3]!, { data: {} })
    socket.result(socket.dispatches[2]!, { data: {} })
    expect((await withdrawal).status).toBe("ok")
    f.advance(15_001)
    expect(socket.requests()).toHaveLength(4)
    expect(socket.closes).toEqual([])
    expect(f.sockets).toHaveLength(1)
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a pending MoQ subscription does not borrow the sole RPC slot", async () => {
  const f = transportFixture({ mode: "tracks", maxInFlight: 1, trackSubscribe: () => {} })
  const socket = f.sockets[0]!
  try {
    const abort = new AbortController()
    const pending = f.transport.request("event.subscribe", { sessionID: "ses_track", signal: abort.signal })
    const read = f.transport.request("session.list")
    expect(socket.requests().map((r) => r.operation)).toEqual(["session.list"])
    abort.abort()
    expect(await pending).toEqual({ status: "unavailable", reason: "cancelled" })
    socket.result(socket.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect((await read).status).toBe("ok")
    expect(socket.trackEvents.map((event) => [event.type, event.track])).toEqual([
      ["subscribe", "index"],
      ["subscribe", "session/ses_track/live"],
      ["unsubscribe", "session/ses_track/live"],
    ])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test.each(["restored", "withheld"])("negotiated NORMAL credit gates cleanup with a free RPC slot: credit %s", async (progress) => {
  const window = 560
  const f = transportFixture({
    mode: "legacy", maxInFlight: 1,
    peerConnection: () => new Connection({ role: PeerRole.RELAY, peer: PeerRole.REMOTE_CLIENT, operations: remoteDescriptors,
      eventTypes: remoteEventTypes, now: 0, epoch: crypto.randomUUID(), sourceEpoch: fixtureSourceEpoch,
      budgets: { normalWindowBytes: window } }),
  })
  const socket = f.sockets[0]!
  const credit = () => {
    f.advance(25)
    expect(socket.connection.advance(f.clock.now).some((decision) => decision.type === "closed")).toBe(false)
    socket.flush()
  }
  try {
    credit()
    const live = f.transport.request("event.subscribe", { sessionID: "ses_a" })
    socket.result(socket.dispatches[0]!, { subscription_id: "owned" })
    expect((await live).status).toBe("ok")
    const release = f.transport.request("event.unsubscribe", { sessionID: "ses_a", input: { subscription_id: "owned" }, timeoutMs: 20 })
    expect(socket.requests().map((r) => r.operation)).toEqual(["event.subscribe"])
    f.advance(20)
    expect(await release).toMatchObject({ status: "failed", error: { code: "timeout" } })
    expect(socket.dispatches).toHaveLength(1)
    expect(socket.cancelled.size).toBe(0)
    if (progress === "withheld") {
      socket.holdMessages = true
      f.advance(14_999)
      expect(socket.closes).toEqual([])
      f.advance(1)
      expect(socket.dispatches).toHaveLength(1)
      expect(socket.closes).toEqual([{ code: 4000, reason: "CLEANUP_TIMEOUT" }])
      expect(f.transport.status().kind).toBe("reconnecting")
      f.transport.close()
      expect(activeTimers(f)).toHaveLength(0)
      return
    }
    credit()
    expect(socket.requests().map((r) => r.operation)).toEqual(["event.subscribe", "event.unsubscribe"])
    socket.result(socket.dispatches[1]!, { data: {} })
    credit()
    f.advance(15_001)
    expect(socket.failures).toEqual([])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a request larger than the negotiated NORMAL window fails alone and never queues ahead of cleanup", async () => {
  const f = transportFixture({
    mode: "legacy",
    peerConnection: () => new Connection({ role: PeerRole.RELAY, peer: PeerRole.REMOTE_CLIENT, operations: remoteDescriptors,
      eventTypes: remoteEventTypes, now: 0, epoch: crypto.randomUUID(), sourceEpoch: fixtureSourceEpoch,
      budgets: { normalWindowBytes: 640 } }),
    handler(request, dispatch, peer) {
      if (request.operation === "event.subscribe") peer.result(dispatch, { subscription_id: "owned" })
      if (request.operation === "event.unsubscribe") peer.result(dispatch, { data: {} })
    },
  })
  const socket = f.sockets[0]!
  try {
    const sessionID = "ses_small"
    expect((await f.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
    const oversized = await f.transport.request("session.prompt", { sessionID, input: { text: "x".repeat(256) } })
    expect(oversized).toEqual({ status: "unavailable", reason: "request-limit" })
    f.advance(25)
    expect(socket.connection.advance(f.clock.now)).toEqual([])
    socket.flush()
    expect((await f.transport.request("event.unsubscribe", { sessionID, input: { subscription_id: "owned" } })).status).toBe("ok")
    expect(socket.requests().map((entry) => entry.operation)).toEqual(["event.subscribe", "event.unsubscribe"])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("a finite log rejects a second sync marker instead of advancing a retired cursor", async () => {
  const f = transportFixture({ mode: "legacy" })
  const socket = f.sockets[0]!
  try {
    const pending = log(f, "ses_log")
    socket.result(socket.dispatches[0]!, { subscription_id: "finite" })
    socket.log("ses_log", "finite", [], 3, false)
    socket.log("ses_log", "finite", [], 4)
    expect(await pending).toMatchObject({ status: "failed", error: { code: "invalid_message" } })
    const read = f.transport.request("session.list")
    socket.result(socket.dispatches.at(-1)!, { data: { data: [], cursor: {} } })
    expect((await read).status).toBe("ok")
    f.advance(15_001)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("a replay over the retained item budget retires only that log and restores capacity", async () => {
  const f = transportFixture({ mode: "legacy" })
  const socket = f.sockets[0]!
  const sessionID = "ses_replay"
  const item = (seq: number) => ({
    id: `evt_${seq}`, type: "session.lifecycle.recorded", durable: { aggregateID: sessionID, seq, version: 1 },
    data: { sessionID, step: seq, decision: "recover", basis: "silent", recovery: true, recalled: false },
  })
  try {
    const pending = f.transport.request("session.log", { sessionID, input: { after: 0, follow: false } })
    socket.result(socket.dispatches[0]!, { subscription_id: "overflow" })
    socket.log(sessionID, "overflow", Array.from({ length: WireLimit.EVENT_QUEUE_COUNT + 1 }, (_, i) => item(i + 1)), 0)
    f.advance(100)
    expect(await pending).toMatchObject({ status: "failed", error: { code: "message_too_large" } })
    const next = log(f, sessionID)
    socket.result(socket.dispatches.at(-1)!, { subscription_id: "replacement" })
    socket.log(sessionID, "replacement", [item(4)], 3)
    expect(await next).toMatchObject({ status: "ok", value: { watermark: 4, lifecycle: [item(4)] } })
    f.advance(15_001)
    expect(socket.failures).toEqual([])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("500 open/close cycles leave no live sockets, observers or callbacks, including handshake cancellation", () => {
  const f = transportFixture({ open: false })
  for (let i = 0; i < 500; i++) {
    f.transport.connect()
    const socket = f.sockets[i]!
    socket.open()
    expect(f.transport.status().kind).toBe("open")
    expect(f.sockets).toHaveLength(i + 1)
    expect(socket.listeners.size).toBe(4)
    expect(activeTimers(f)).toHaveLength(1)
    f.transport.close()
    expect(socket.readyState).toBe(socket.CLOSED)
    expect(socket.closes).toHaveLength(1)
    expect(socket.listeners.size).toBe(0)
    expect(socket.moqClose?.code).toBe(1000)
    expect(activeTimers(f)).toHaveLength(0)
    expect(f.document.listeners.size + f.window.listeners.size).toBe(0)
  }
  f.transport.connect()
  const pending = f.sockets.at(-1)!
  f.transport.close()
  pending.callbacks.get("open")!(new Event("open"))
  expect(pending.readyState).toBe(pending.CLOSED)
  expect(pending.listeners.size).toBe(0)
  expect(pending.sent).toHaveLength(0)
  expect(activeTimers(f)).toHaveLength(0)
})

test("500 live track lifetimes with 200 overlapping Session switches retain only the selected hydration", async () => {
  const f = transportFixture({
    mode: "tracks",
    handler(request, dispatch, socket) {
      if (request.operation !== "session.snapshot" || !request.sessionID) throw new Error("Unexpected request")
      socket.result(dispatch, fixtureSnapshot(request.sessionID))
    },
  })
  const socket = f.sockets[0]!
  let previous: Awaited<ReturnType<typeof subscribe>> | undefined
  try {
    for (let i = 0; i < 500; i++) {
      const sessionID = `ses_switch_${i}`
      const selected = await subscribe(f, sessionID)
      expect(socket.activeTracks.size).toBe(previous ? 3 : 2)
      if (previous) expect((await f.transport.request("event.unsubscribe", previous)).status).toBe("ok")
      const event = {
        id: `evt_${i}`,
        type: "session.status",
        created: i + 1,
        sourceEpoch: fixtureSourceEpoch,
        data: { sessionID, status: { type: "busy" } },
      }
      socket.events(sessionID, [event])
      expect(f.batches).toHaveLength(i)
      expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
      expect(f.batches.at(-1)).toMatchObject({ sessionID, events: [event] })
      previous = i < 200 ? selected : undefined
      if (!previous) expect((await f.transport.request("event.unsubscribe", selected)).status).toBe("ok")
      expect(socket.activeTracks.size).toBe(previous ? 2 : 1)
      f.advance(150)
    }
    expect(f.batches).toHaveLength(500)
    expect(socket.trackEvents.filter((item) => item.type === "unsubscribe")).toHaveLength(500)
    expect(socket.failures).toEqual([])
    expect(f.sockets).toHaveLength(1)
    expect(f.transport.status().kind).toBe("open")
  } finally {
    f.transport.close()
  }
  expect(activeTimers(f)).toHaveLength(0)
})

test.each(["legacy", "tracks"] as const)(
  "%s drops retired snapshot epochs on stream loss and withdrawal",
  async (mode) => {
    const f = transportFixture({
      mode,
      handler(request, dispatch, socket) {
        if (request.operation === "event.subscribe")
          socket.result(dispatch, { subscription_id: `live-${dispatch.requestID}` })
        if (request.operation === "event.unsubscribe") socket.result(dispatch, { data: {} })
        if (request.operation === "session.snapshot") {
          const head = fixtureSnapshot(request.sessionID!)
          socket.result(dispatch, { data: { ...head.data, sourceEpoch: "retired-source" } })
        }
      },
    })
    const socket = f.sockets[0]!
    try {
      for (const sessionID of ["ses_withdrawn", "ses_lost"]) {
        const selected = await subscribe(f, sessionID)
        expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
        if (sessionID === "ses_lost") socket.endEvents(sessionID)
        if (sessionID === "ses_withdrawn")
          expect((await f.transport.request("event.unsubscribe", selected)).status).toBe("ok")
        const result = log(f, sessionID)
        socket.result(socket.dispatches.at(-1)!, { subscription_id: sessionID })
        socket.log(sessionID, sessionID, [], 3)
        f.advance(100)
        expect(await result).toEqual({ status: "ok", value: { watermark: 3 } })
      }
    } finally {
      f.transport.close()
    }
  },
)

test.each(["legacy", "tracks"] as const)(
  "%s preserves a pending head epoch through admission and in-flight replay",
  async (mode) => {
    const f = transportFixture({ open: false, mode, trackSubscribe: () => {} })
    const socket = f.sockets[0]!
    const deliver = socket.deliver.bind(socket)
    socket.deliver = (bytes) => {
      const frame = decodeStrict(FrameSchema, bytes)
      if (frame.body.case === "ready") frame.body.value.sourceEpoch = "relay-source"
      deliver(encodeStrict(FrameSchema, frame))
    }
    const sessionID = "ses_active"
    try {
      socket.open()
      const pending = subscribe(f, sessionID)
      const snapshot = f.transport.request("session.snapshot", { sessionID })
      socket.result(socket.dispatches.at(-1)!, fixtureSnapshot(sessionID))
      expect((await snapshot).status).toBe("ok")
      if (mode === "legacy") socket.result(socket.dispatches[0]!, { subscription_id: "live" })
      const track = socket.trackEvents.find((item) => item.type === "subscribe" && item.track === `session/${sessionID}/live`)
      if (track) socket.acceptTrackSubscribe(track.requestID, track.track)
      await pending
      const result = log(f, sessionID)
      socket.endEvents(sessionID)
      socket.result(socket.dispatches.at(-1)!, { subscription_id: "log" })
      socket.log(sessionID, "log", [], 3)
      f.advance(100)
      expect(await result).toEqual({ status: "ok", value: { watermark: 3 } })
    } finally {
      f.transport.close()
    }
  },
)

test("a finite log owns one timer through acceptance and releases both stages after synchronization", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const pending = log(f, "ses_log")
    f.advance(5)
    socket.result(socket.dispatches[0]!, { subscription_id: "log" })
    const deadlines = activeTimers(f).map((task) => task.at)
    socket.log("ses_log", "log", [], 3)
    f.advance(100)
    expect(await pending).toEqual({ status: "ok", value: { watermark: 3 } })
    expect(deadlines).toContain(500)
    expect(deadlines).not.toContain(505)
    expect(activeTimers(f).some((task) => task.at === 500 || task.at === 505)).toBe(false)
  } finally {
    f.transport.close()
  }
  expect(activeTimers(f)).toHaveLength(0)
})

test.each(["legacy", "tracks"] as const)("%s charges one slot for a log from admission through withdrawal", async (mode) => {
  const f = transportFixture({
    mode,
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: `live-${dispatch.requestID}` })
    },
  })
  const socket = f.sockets[0]!
  const overflow = () => f.transport.request("event.subscribe", { sessionID: "ses_overflow" })
  try {
    const reserved = mode === "tracks" ? 1 : 0
    for (let i = 0; i < WireLimit.SUBSCRIPTIONS - 2 - reserved; i++) await subscribe(f, `ses_${i}`)
    const controller = new AbortController()
    const pending = f.transport.request("session.log", {
      sessionID: "ses_log", input: { after: 3, follow: false }, signal: controller.signal,
    })
    const dispatch = socket.dispatches.at(-1)!
    const last = log(f, "ses_last")
    expect(await overflow()).toEqual({ status: "unavailable", reason: "request-limit" })
    socket.error(socket.dispatches.at(-1)!, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "invalid", message: "invalid" })
    expect((await last).status).toBe("failed")
    socket.result(dispatch, { subscription_id: "log" })
    socket.log("ses_log", "log", [], 3, false)
    await subscribe(f, "ses_final")
    expect(await overflow()).toEqual({ status: "unavailable", reason: "request-limit" })
    controller.abort()
    expect((await pending).status).toBe("unknown")
    expect(await overflow()).toEqual({ status: "unavailable", reason: "request-limit" })
    expect(socket.requests().at(-1)).toMatchObject({ operation: "event.unsubscribe", sessionID: "ses_log", input: { subscription_id: "log" } })
    socket.result(socket.dispatches.at(-1)!, { data: {} })
    await subscribe(f, "ses_reused")
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test.each(["abort", "timeout"] as const)("a log %s cannot strand cleanup behind a saturated request window", async (reason) => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  try {
    const controller = new AbortController()
    const pending = f.transport.request("session.log", {
      sessionID: "ses_log", input: { after: 3, follow: false }, timeoutMs: 100, signal: controller.signal,
    })
    f.advance(40)
    socket.result(socket.dispatches[0]!, { subscription_id: "log" })
    const blocker = f.transport.request("event.unsubscribe", { sessionID: "ses_other", input: { subscription_id: "other" }, timeoutMs: 0 })
    if (reason === "abort") controller.abort()
    if (reason === "timeout") f.advance(60)
    expect(activeTimers(f).map((timer) => timer.at)).toContain(f.clock.now + 15_000)
    expect((await pending).status).toBe("unknown")
    f.advance(15_000)
    expect(socket.closes).toEqual([{ code: 4000, reason: "CLEANUP_TIMEOUT" }])
    expect((await blocker).status).not.toBe("ok")
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test.each(["event.subscribe", "session.log"] as const)("a cancelled transmitted %s retires a late successful admission", async (operation) => {
  const f = transportFixture({ mode: "legacy" })
  const socket = f.sockets[0]!
  try {
    const controller = new AbortController()
    const pending = f.transport.request(operation, {
      sessionID: "ses_late", signal: controller.signal, ...(operation === "session.log" ? { input: { after: 3, follow: false } } : {}),
    })
    socket.holdMessages = true
    socket.result(socket.dispatches[0]!, { subscription_id: "late" })
    controller.abort()
    expect((await pending).status).toBe("unknown")
    socket.releaseMessages()
    expect(socket.requests().slice(1)).toMatchObject([{ operation: "event.unsubscribe", sessionID: "ses_late", input: { subscription_id: "late" } }])
    socket.result(socket.dispatches[1]!, { data: {} })
    f.advance(15_001)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a delayed track acceptance cannot outrun its expired caller", async () => {
  const f = transportFixture({ mode: "tracks", trackSubscribe: () => {} })
  const socket = f.sockets[0]!
  try {
    const pending = f.transport.request("event.subscribe", { sessionID: "ses_late", timeoutMs: 100 })
    const track = socket.trackEvents.find((event) => event.type === "subscribe" && event.track === "session/ses_late/live")!
    f.clock.now = 101
    socket.acceptTrackSubscribe(track.requestID, track.track)
    expect((await pending).status).toBe("unknown")
    expect(socket.activeTracks.size).toBe(0)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("500 completed logs retire their subscription and request timers on one socket", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  const baseline = activeTimers(f).length
  try {
    for (let index = 0; index < 500; index++) {
      const session = `ses_log_${index}`
      const subscription = `log_${index}`
      const row = {
        id: `evt_${index}`, created: 1, sourceEpoch: fixtureSourceEpoch, type: "session.lifecycle.recorded", durable: { aggregateID: session, seq: 4, version: 1 },
        data: { sessionID: session, step: index, decision: "recover", basis: "silent", recovery: true, recalled: false },
      }
      const sent = socket.dispatches.length
      const pending = log(f, session)
      f.advance(50)
      socket.result(socket.dispatches.at(-1)!, { subscription_id: subscription })
      socket.log(session, subscription, [row], 3)
      f.advance(100)
      expect(await pending).toEqual({ status: "ok", value: { watermark: 4, lifecycle: [row] } })
      expect(socket.dispatches).toHaveLength(sent + 1)
      expect(activeTimers(f).length).toBeLessThanOrEqual(baseline + 1)
    }
    expect(f.sockets).toHaveLength(1)
  } finally {
    f.transport.close()
  }
  expect(activeTimers(f)).toHaveLength(0)
}, 60_000)

test("100 forced reconnects retire the old owner once and reject obsolete socket and retry callbacks", async () => {
  let recovered = 0
  const f = transportFixture({ handlers: { onReconnect: () => recovered++ } })
  try {
    for (let i = 0; i < 100; i++) {
      const prior = f.sockets[i]!
      const interrupted = f.transport.request("session.list")
      prior.drop(i % 2 ? 1012 : 1006, "restart")
      expect((await interrupted).status).toBe("unknown")
      expect(activeTimers(f)).toHaveLength(1)
      const retry = activeTimers(f)[0]!
      f.window.dispatchEvent(new Event("online"))
      f.window.dispatchEvent(new Event("online"))
      f.document.change(false)
      f.transport.connect()
      expect(f.sockets).toHaveLength(i + 2)
      expect(prior.readyState).toBe(prior.CLOSED)
      expect(prior.listeners.size).toBe(0)
      const next = f.sockets[i + 1]!
      next.open()
      retry.callback()
      prior.callbacks.get("error")!(new Event("error"))
      prior.callbacks.get("message")!(new MessageEvent("message", { data: "late" }))
      expect(next.requests()).toHaveLength(0)
      expect(f.transport.status().kind).toBe("open")
      expect(activeTimers(f)).toHaveLength(1)
      const read = f.transport.request("session.list")
      next.result(next.dispatches[0]!, { data: { data: [], cursor: {} } })
      expect((await read).status).toBe("ok")
    }
    expect(recovered).toBe(100)
  } finally {
    f.transport.close()
  }
  expect(activeTimers(f)).toHaveLength(0)
  expect(f.window.listeners.size + f.document.listeners.size).toBe(0)
})

test("synchronous reconnect and close during connecting do not create an abandoned socket", () => {
  let transport: RemoteTransport | undefined
  const f = transportFixture({
    handlers: {
      onStatus(status) {
        if (status.kind !== "connecting" || !transport) return
        const active = transport
        transport = undefined
        active.connect()
        active.close()
      },
    },
  })
  transport = f.transport
  try {
    f.sockets[0]!.drop()
    f.advance(1)
    expect(f.sockets.filter((socket) => socket.readyState !== socket.CLOSED)).toEqual([])
    expect(activeTimers(f)).toHaveLength(0)
    expect(f.transport.status()).toMatchObject({ kind: "closed", retryable: false })
  } finally {
    f.transport.close()
  }
})

test("a cancelled retry cannot resurrect a disposed transport", () => {
  const f = transportFixture()
  f.sockets[0]!.drop()
  const retry = activeTimers(f)[0]!
  f.transport.close()
  retry.callback()
  expect(f.sockets).toHaveLength(1)
  expect(activeTimers(f)).toHaveLength(0)
})

test("a terminal close releases a queued mutation before it can register a new reconnect waiter", async () => {
  const f = transportFixture()
  await fillWindow(f, WireLimit.CLIENT_RATE - 4)
  const queued = f.transport.request("session.interrupt", { sessionID: "ses_queued" })
  f.transport.close()
  await Promise.resolve()
  expect(activeTimers(f)).toHaveLength(0)
  expect((await queued).status).toBe("unavailable")
})

test("a synchronous status handler can retire a recovered owner before its reconnect callback", () => {
  let recovered = 0
  let transport: RemoteTransport | undefined
  const f = transportFixture({
    handlers: {
      onStatus(status) {
        if (status.kind === "open") transport?.close()
      },
      onReconnect: () => recovered++,
    },
  })
  transport = f.transport
  f.sockets[0]!.drop()
  f.advance(1)
  f.sockets[1]!.open()
  expect(recovered).toBe(0)
  expect(activeTimers(f)).toHaveLength(0)
  expect(f.transport.status().kind).toBe("closed")
})

test.each(["session.list", "session.interrupt"])("retirement releases a stalled %s resend fence", async (operation) => {
  const started = Promise.withResolvers<void>()
  const permission = Promise.withResolvers<boolean>()
  const f = transportFixture({
    admit() {
      started.resolve()
      return permission.promise
    },
  })
  try {
    await fillWindow(f, WireLimit.CLIENT_RATE - 4)
    const pending = f.transport.request(operation, operation === "session.list" ? {} : { sessionID: "ses_fence" })
    f.sockets[0]!.drop()
    f.advance(1)
    f.sockets[1]!.open()
    await started.promise
    f.transport.close()
    const outcome = await Promise.race([pending, new Promise((resolve) => setImmediate(() => resolve("stalled")))])
    expect(outcome).toEqual({ status: "unavailable", reason: "connection-changed" })
    expect(activeTimers(f)).toHaveLength(0)
    expect(f.sockets[1]!.requests()).toEqual([])
  } finally {
    permission.resolve(true)
    f.transport.close()
  }
})

test("the live subscription budget rejects excess tracks without breaking existing owners", async () => {
  const f = transportFixture({ mode: "tracks" })
  try {
    const first = await subscribe(f, "ses_0")
    for (let i = WireLimit.SUBSCRIPTIONS - 2; i > 0; i--) await subscribe(f, `ses_${i}`)
    const overflow = await f.transport.request("event.subscribe", { sessionID: "ses_overflow" })
    expect(overflow).toEqual({ status: "unavailable", reason: "request-limit" })
    expect(f.sockets[0]!.activeTracks.size).toBe(WireLimit.SUBSCRIPTIONS)
    expect((await f.transport.request("event.unsubscribe", first)).status).toBe("ok")
    await subscribe(f, "ses_retry")
    expect(f.transport.status().kind).toBe("open")
  } finally {
    f.transport.close()
  }
})

test("a late upgrade cannot turn the elapsed handshake deadline into a terminal protocol error", () => {
  const f = transportFixture({ open: false })
  try {
    f.clock.now = WireLimit.HANDSHAKE_TIMEOUT_MS
    f.sockets[0]!.open()
    expect(f.transport.status().kind).toBe("reconnecting")
    expect(f.sockets[0]!.readyState).toBe(f.sockets[0]!.CLOSED)
    expect(activeTimers(f)).toHaveLength(1)
  } finally {
    f.transport.close()
  }
})

test("resuming after a suspended handshake reaches its deadline retires exactly that owner", () => {
  let online: EventListener | undefined
  const f = transportFixture({
    open: false,
    window: {
      addEventListener(type, callback) {
        if (type === "online" && typeof callback === "function") online = callback
      },
      removeEventListener() {},
    },
  })
  try {
    f.clock.now = WireLimit.HANDSHAKE_TIMEOUT_MS
    expect(() => online!(new Event("online"))).not.toThrow()
    expect(f.transport.status().kind).toBe("reconnecting")
    expect(activeTimers(f)).toHaveLength(1)
    f.advance(1)
    f.sockets[1]!.open()
    expect(f.transport.status().kind).toBe("open")
  } finally {
    f.transport.close()
  }
})

test("a network switch wakes a backed-off connection without starting competing attempts", () => {
  const connection = new EventTarget()
  const window = Object.assign(new EventTarget(), { navigator: { connection } })
  const f = transportFixture({ window, resetDelayMs: 1000 })
  try {
    f.sockets[0]!.drop()
    connection.dispatchEvent(new Event("change"))
    connection.dispatchEvent(new Event("change"))
    window.dispatchEvent(new Event("online"))
    expect(f.sockets).toHaveLength(2)
    expect(activeTimers(f)).toHaveLength(1)
    f.sockets[1]!.open()
    f.sockets[1]!.drop()
    connection.dispatchEvent(new Event("change"))
    expect(f.sockets).toHaveLength(3)
    expect(f.transport.status().kind).toBe("connecting")
  } finally {
    f.transport.close()
  }
  connection.dispatchEvent(new Event("change"))
  expect(f.sockets).toHaveLength(3)
})

test("duplicate restoration notifications cannot extend an outstanding heartbeat indefinitely", () => {
  const f = transportFixture({ pingIntervalMs: 50, pongTimeoutMs: 10 })
  try {
    f.sockets[0]!.holdMessages = true
    f.advance(50)
    f.window.dispatchEvent(new Event("online"))
    f.advance(9)
    f.window.dispatchEvent(new Event("online"))
    f.document.change(false)
    f.advance(1)
    expect(f.transport.status().kind).toBe("reconnecting")
  } finally {
    f.transport.close()
  }
})

test("waking after a suspended peer exceeded its delivery deadline remains retryable", () => {
  const f = transportFixture({ pingIntervalMs: 50 })
  try {
    f.sockets[0]!.holdMessages = true
    f.document.change(true)
    f.advance(50)
    f.clock.now += WireLimit.DELIVERY_TIMEOUT_MS
    f.document.change(false)
    expect(f.transport.status().kind).toBe("reconnecting")
    expect(activeTimers(f)).toHaveLength(1)
  } finally {
    f.transport.close()
  }
})

function browserClose(socket: BinarySocket) {
  const close = socket.close.bind(socket)
  socket.close = (code, reason) => {
    if (code !== undefined && code !== 1000 && (code < 3000 || code > 4999))
      throw new DOMException("Invalid code", "InvalidAccessError")
    if (new TextEncoder().encode(reason).length > 123) throw new DOMException("Long reason", "SyntaxError")
    close(code, reason)
  }
}

test.each([1002, 1008, 1012, 4403])(
  "carrier close %d preserves semantics with a browser-valid socket close",
  (code) => {
    const f = transportFixture()
    const socket = f.sockets[0]!
    browserClose(socket)
    expect(() => f.transport.close(code, "protocol")).not.toThrow()
    expect(socket.moqClose).toEqual({ code, reason: "protocol" })
    expect(socket.closes).toEqual([{ code: code === 4403 ? code : 1000, reason: "protocol" }])
    expect(socket.readyState).toBe(socket.CLOSED)
    expect(activeTimers(f)).toHaveLength(0)
  },
)

test.each(["encode", "write", "long reason"])(
  "socket retirement survives a failed carrier or native close: %s",
  (fault) => {
    const f = transportFixture()
    const socket = f.sockets[0]!
    browserClose(socket)
    if (fault === "write")
      socket.send = () => {
        throw new Error("send failed")
      }
    expect(() =>
      f.transport.close(fault === "encode" ? -1 : 4000, fault === "long reason" ? "界".repeat(50) : "test"),
    ).not.toThrow()
    expect(socket.readyState).toBe(socket.CLOSED)
    expect(activeTimers(f)).toHaveLength(0)
  },
)

test("failed application writes close the socket and settle sent work without replay", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    socket.send = () => {
      throw new Error("link failed")
    }
    expect((await f.transport.request("session.interrupt", { sessionID: "ses_write" })).status).toBe("unknown")
    expect(socket.readyState).toBe(socket.CLOSED)
    expect(f.transport.status().kind).toBe("reconnecting")
    f.advance(1)
    f.sockets[1]!.open()
    expect(f.sockets[1]!.requests()).toEqual([])
  } finally {
    f.transport.close()
  }
})

test.each([1002, 1008, 4401, 4403])("relay protocol or authorization close %d stops retries and observers", (code) => {
  const f = transportFixture()
  try {
    f.sockets[0]!.drop(code, "refused")
    f.window.dispatchEvent(new Event("online"))
    f.document.change(false)
    expect(f.transport.status()).toMatchObject({ kind: "closed", code, retryable: false })
    expect(f.sockets).toHaveLength(1)
    expect(activeTimers(f)).toHaveLength(0)
    expect(f.window.listeners.size + f.document.listeners.size).toBe(0)
  } finally {
    f.transport.close()
  }
})

test.each([
  [1008, "Contract version mismatch: local v5, peer v6"],
  [1008, "INCOMPATIBLE:connection"],
  [1002, "LIMIT:connection"],
  [1002, "MALFORMED:carrier"],
  [1008, "LIMIT:delivery-timeout"],
  [4401, "INCOMPATIBLE:handshake-timeout"],
  [4403, "LIMIT:heartbeat-timeout"],
] as const)("a terminal relay close %i %s cannot borrow a deadline retry", (code, reason) => {
  const f = transportFixture()
  f.sockets[0]!.drop(code, reason)
  expect(f.transport.status()).toEqual({ kind: "closed", code, reason, retryable: false })
  expect(activeTimers(f)).toHaveLength(0)
})

test("a relay heartbeat timeout recovers the selected session once without replaying sent work", async () => {
  const sessionID = "ses_retry"
  const heads: Promise<unknown>[] = []
  const f = transportFixture({
    mode: "tracks",
    handlers: {
      onReconnect: () => heads.push(hydrate()),
    },
    handler(request, dispatch, socket) {
      if (request.operation === "session.snapshot") socket.result(dispatch, fixtureSnapshot(sessionID))
    },
  })
  async function hydrate() {
    await subscribe(f, sessionID)
    return f.transport.request("session.snapshot", { sessionID })
  }
  try {
    expect(await hydrate()).toMatchObject({ status: "ok" })
    const mutation = f.transport.request("session.interrupt", { sessionID })
    f.sockets[0]!.drop(1002, "LIMIT:heartbeat-timeout")
    expect((await mutation).status).toBe("unknown")
    expect(f.transport.status().kind).toBe("reconnecting")
    f.advance(1)
    const next = f.sockets[1]!
    next.open()
    expect(heads).toHaveLength(1)
    expect(await heads[0]).toMatchObject({ status: "ok" })
    expect(next.requests().map((request) => request.operation)).toEqual(["session.snapshot"])
    expect(next.activeTracks.size).toBe(2)
    next.events(sessionID, [
      {
        id: "evt_recovered",
        type: "session.status",
        created: 1,
        sourceEpoch: fixtureSourceEpoch,
        data: { sessionID, status: { type: "busy" } },
      },
    ])
    f.advance(100)
    expect(f.batches).toMatchObject([{ sessionID, events: [{ id: "evt_recovered" }] }])
    expect(f.sockets).toHaveLength(2)
  } finally {
    f.transport.close()
  }
})

test("idle transport sleeps to the heartbeat and a new receipt advances only the next credit wake", () => {
  const f = transportFixture({ pingIntervalMs: 20_000 })
  const socket = f.sockets[0]!
  try {
    f.advance(25)
    const baseline = f.clock.wakeups
    f.advance(19_974)
    expect(f.clock.wakeups - baseline).toBe(0)
    expect(activeTimers(f).map((task) => task.at)).toEqual([20_000])
    f.advance(1)
    expect(f.clock.wakeups - baseline).toBe(1)
    const credits = () =>
      socket.sent.filter(
        (frame) =>
          frame.body.case === "control" &&
          frame.body.value.kind.case === "credit" &&
          frame.body.value.kind.value.ledger === LedgerClass.NORMAL,
      ).length
    const before = credits()
    socket.control({ case: "inventoryInvalidated", value: {} })
    f.advance(24)
    expect(credits()).toBe(before)
    f.advance(1)
    expect(credits()).toBe(before + 1)
    expect(activeTimers(f).map((task) => task.at)).toEqual([40_000])
  } finally {
    f.transport.close()
  }
})

test("queued event.unsubscribe in legacy and tracks session.log settles at timeoutMs without leaking frames for unowned subscriptions", async () => {
  for (const mode of ["legacy", "tracks"] as const) {
    const f = transportFixture({ mode, maxInFlight: 1 })
    const socket = f.sockets[0]!
    try {
      const occupier = f.transport.request("session.list", { timeoutMs: 0 })
      const unowned = f.transport.request("event.unsubscribe", {
        sessionID: "ses_unowned",
        input: { subscription_id: "sub_unowned" },
        timeoutMs: 25,
      })
      const controller = new AbortController()
      const aborted = f.transport.request("event.unsubscribe", {
        sessionID: "ses_aborted",
        input: { subscription_id: "sub_aborted" },
        timeoutMs: 100,
        signal: controller.signal,
      })
      f.advance(10)
      controller.abort()
      expect(await aborted).toEqual({ status: "unavailable", reason: "cancelled" })
      f.advance(15)
      expect(await unowned).toMatchObject({ status: "failed", error: { code: "timeout" } })

      socket.result(socket.dispatches[0]!, { data: { data: [], cursor: {} } })
      expect((await occupier).status).toBe("ok")
      f.advance(50)
      expect(socket.requests().filter((req) => req.operation === "event.unsubscribe")).toEqual([])
    } finally {
      f.transport.close()
    }
  }
})

test("queued event.unsubscribe total elapsed time across queue and wire never exceeds timeoutMs", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  try {
    const occupier = f.transport.request("session.list", { timeoutMs: 0 })
    const unsub = f.transport.request("event.unsubscribe", {
      sessionID: "ses_budget",
      input: { subscription_id: "sub_budget" },
      timeoutMs: 50,
    })
    f.advance(30)
    socket.result(socket.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect((await occupier).status).toBe("ok")
    expect(socket.requests().map((r) => r.operation)).toEqual(["session.list", "event.unsubscribe"])
    f.advance(20)
    expect(await unsub).toMatchObject({ status: "failed", error: { code: "timeout" } })
  } finally {
    f.transport.close()
  }
})

test("aborted or timed-out queued unsubscribe for an owned subscription runs deduped supervised cleanup and closes 4000 if wedged", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  try {
    const subReq = f.transport.request("event.subscribe", { sessionID: "ses_owned" })
    socket.result(socket.dispatches[0]!, { subscription_id: "sub_owned" })
    expect((await subReq).status).toBe("ok")

    const occupier = f.transport.request("session.list", { timeoutMs: 0 })
    const first = f.transport.request("event.unsubscribe", {
      sessionID: "ses_owned",
      input: { subscription_id: "sub_owned" },
      timeoutMs: 25,
    })
    const second = f.transport.request("event.unsubscribe", {
      sessionID: "ses_owned",
      input: { subscription_id: "sub_owned" },
      timeoutMs: 25,
    })
    f.advance(25)
    expect(await first).toMatchObject({ status: "failed", error: { code: "timeout" } })
    expect(await second).toMatchObject({ status: "failed", error: { code: "timeout" } })

    socket.result(socket.dispatches[1]!, { data: { data: [], cursor: {} } })
    expect((await occupier).status).toBe("ok")
    const unsubs = socket.dispatches.filter((d) => d.operation.diagnosticName === "event.unsubscribe")
    expect(unsubs).toHaveLength(1)
    socket.result(unsubs[0]!, { data: {} })
    expect(f.transport.status().kind).toBe("open")
  } finally {
    f.transport.close()
  }

  const wedged = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const wedgedSocket = wedged.sockets[0]!
  try {
    const subReq = wedged.transport.request("event.subscribe", { sessionID: "ses_wedged" })
    wedgedSocket.result(wedgedSocket.dispatches[0]!, { subscription_id: "sub_wedged" })
    expect((await subReq).status).toBe("ok")
    wedged.transport.request("session.list", { timeoutMs: 0 })
    const timedOut = wedged.transport.request("event.unsubscribe", {
      sessionID: "ses_wedged",
      input: { subscription_id: "sub_wedged" },
      timeoutMs: 20,
    })
    wedged.advance(20)
    expect(await timedOut).toMatchObject({ status: "failed", error: { code: "timeout" } })
    wedged.advance(15_000)
    expect(wedged.statuses).toContainEqual(expect.objectContaining({ kind: "closed", code: 4000, retryable: true }))
  } finally {
    wedged.transport.close()
  }
})

test("a queued caller and an expired caller share one withdrawal after two slots open", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 2 })
  const socket = f.sockets[0]!
  try {
    const live = f.transport.request("event.subscribe", { sessionID: "ses_shared" })
    socket.result(socket.dispatches[0]!, { subscription_id: "shared" })
    expect((await live).status).toBe("ok")
    const blockers = [f.transport.request("session.list"), f.transport.request("session.list")]
    const target = { sessionID: "ses_shared", input: { subscription_id: "shared" } }
    const expired = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 100 })
    const waiting = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 200 })
    f.advance(100)
    expect(await expired).toMatchObject({ status: "failed", error: { code: "timeout" } })
    for (const request of socket.dispatches.slice(1, 3)) socket.result(request, { data: { data: [], cursor: {} } })
    expect((await Promise.all(blockers)).map((result) => result.status)).toEqual(["ok", "ok"])
    expect(socket.requests().slice(3).map((request) => request.operation)).toEqual(["event.unsubscribe"])
    socket.result(socket.dispatches[3]!, { data: {} })
    expect((await waiting).status).toBe("ok")
    f.advance(15_001)
    expect(socket.closes).toEqual([])
    expect(socket.dispatches).toHaveLength(4)
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a transmitted unsubscribe with no settlement retains a cleanup deadline without replay", async () => {
  const f = transportFixture({ mode: "legacy" })
  const socket = f.sockets[0]!
  try {
    const pending = f.transport.request("event.subscribe", { sessionID: "ses_stranded" })
    socket.result(socket.dispatches[0]!, { subscription_id: "sub_stranded" })
    expect((await pending).status).toBe("ok")
    const withdrawal = f.transport.request("event.unsubscribe", {
      sessionID: "ses_stranded",
      input: { subscription_id: "sub_stranded" },
      timeoutMs: 25,
    })
    f.advance(25)
    expect(await withdrawal).toMatchObject({ status: "failed", error: { code: "timeout" } })
    f.advance(15_000)
    expect(socket.dispatches.filter((request) => request.operation.diagnosticName === "event.unsubscribe")).toHaveLength(1)
    expect(f.statuses).toContainEqual(expect.objectContaining({ kind: "closed", code: 4000, retryable: true }))
  } finally {
    f.transport.close()
  }
})

test("unsent event.unsubscribe on socket drop returns connection-changed without resending on same sourceEpoch", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  try {
    const first = f.sockets[0]!
    const occupier = f.transport.request("session.list", { timeoutMs: 0 })
    const withdrawal = f.transport.request("event.unsubscribe", {
      sessionID: "ses_drop",
      input: { subscription_id: "sub_old_socket" },
      timeoutMs: 0,
    })
    first.drop(1012, "EPOCH:relay-restarted")
    expect((await occupier).status).toBe("unknown")
    expect(await withdrawal).toEqual({ status: "unavailable", reason: "connection-changed" })
    f.advance(1)
    const next = f.sockets[1]!
    next.open()
    expect(next.requests()).toEqual([])
  } finally {
    f.transport.close()
  }
})

test("multiple queued withdrawals drain iteratively when slots open", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 3 })
  const socket = f.sockets[0]!
  try {
    const occupiers = [0, 1, 2].map(() => f.transport.request("session.list", { timeoutMs: 0 }))
    const withdrawals = [0, 1, 2].map((i) =>
      f.transport.request("event.unsubscribe", {
        sessionID: `ses_${i}`,
        input: { subscription_id: `sub_${i}` },
        timeoutMs: 5_000,
      }),
    )
    for (let i = 0; i < 3; i++) socket.result(socket.dispatches[i]!, { data: { data: [], cursor: {} } })
    for (const op of occupiers) expect((await op).status).toBe("ok")
    const unsubDispatches = socket.dispatches.slice(3)
    expect(unsubDispatches).toHaveLength(3)
    for (const d of unsubDispatches) socket.result(d, { data: {} })
    for (const w of withdrawals) expect((await w).status).toBe("ok")
  } finally {
    f.transport.close()
  }
})

test("transient 1013 close from relay is retryable with backoff", () => {
  const f = transportFixture()
  try {
    f.sockets[0]!.drop(1013, "LIMIT:slow-recipient")
    expect(f.statuses).toContainEqual({
      kind: "closed",
      code: 1013,
      reason: "LIMIT:slow-recipient",
      retryable: true,
    })
    expect(f.transport.status().kind).toBe("reconnecting")
    f.advance(1)
    f.sockets[1]!.open()
    expect(f.transport.status().kind).toBe("open")
  } finally {
    f.transport.close()
  }
})

test("resume triggers a single-flight wake probe when idle without an in-flight ping", () => {
  const f = transportFixture({ pingIntervalMs: 20_000, pongTimeoutMs: 50 })
  try {
    const socket = f.sockets[0]!
    const baseline = socket.sent.filter((frame) => frame.body.case === "control" && frame.body.value.kind.case === "ping").length
    socket.holdMessages = true
    f.advance(5_000)
    f.window.dispatchEvent(new Event("online"))
    f.window.dispatchEvent(new Event("pageshow"))
    f.document.change(false)
    const afterWake = socket.sent.filter((frame) => frame.body.case === "control" && frame.body.value.kind.case === "ping").length
    expect(afterWake).toBe(baseline + 1)
    f.advance(50)
    expect(socket.closes).toEqual([{ code: 4000, reason: "Relay heartbeat timed out" }])
    expect(f.transport.status().kind).toBe("reconnecting")
  } finally {
    f.transport.close()
  }
})


test("interrupt bypasses a held model selection on the same session", async () => {
  const f = transportFixture({ mode: "legacy" })
  const socket = f.sockets[0]!
  const sessionID = "ses_control"
  try {
    const model = f.transport.request("session.switchModel", {
      sessionID,
      input: { model: { providerID: "fixture", id: "small" } },
    })
    const interrupt = f.transport.request("session.interrupt", { sessionID })
    expect(socket.dispatches.map((item) => item.operation.diagnosticName)).toEqual(["session.switchModel", "session.interrupt"])
    socket.result(socket.dispatches[1]!, { data: {} })
    expect((await interrupt).status).toBe("ok")
    f.transport.close()
    await model
  } finally { f.transport.close() }
})

test.each([1, 32])("%i slots honor one withdrawal deadline in both callback orders", async (slots) => {
  for (const elapsed of [99, 100, 101]) for (const timerFirst of [true, false]) {
    const f = transportFixture({ mode: "legacy", maxInFlight: slots })
    const socket = f.sockets[0]!
    try {
      const subscribing = subscribe(f, "ses_test")
      socket.result(socket.dispatches[0]!, { subscription_id: "sub_test" })
      const target = await subscribing
      const pending = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 100 })
      expect(socket.dispatches).toHaveLength(2)
      socket.holdMessages = true
      socket.result(socket.dispatches[1]!, { data: {} })
      if (timerFirst) f.advance(elapsed)
      if (!timerFirst) f.clock.now = elapsed
      socket.releaseMessages()
      f.advance(1)
      expect(await pending).toMatchObject(elapsed < 100 ? { status: "ok" } : { status: "failed", error: { code: "timeout" } })
      expect(socket.dispatches).toHaveLength(2)
      expect(socket.closes).toEqual([])
      expect(socket.failures).toEqual([])
    } finally { f.transport.close() }
    expect(activeTimers(f)).toHaveLength(0)
  }
})

test.each([1, 32])("%i slots return to full capacity after 1000 log and withdrawal cycles", async (slots) => {
  const f = transportFixture({ mode: "legacy", maxInFlight: slots })
  const socket = f.sockets[0]!
  try {
    for (let i = 0; i < 1000; i++) {
      const sessionID = `ses_log_${i}`
      const subscription = `sub_${i}`
      f.advance(Math.ceil(WireLimit.RATE_WINDOW_MS * 2 / (WireLimit.CLIENT_RATE - 4)))
      expect(socket.connection.advance(f.clock.now).some((d) => d.type === "closed")).toBe(false)
      socket.flush()
      const pending = log(f, sessionID)
      expect(socket.dispatches.at(-1)!.operation.diagnosticName).toBe("session.log")
      socket.result(socket.dispatches.at(-1)!, { subscription_id: subscription })
      const withdrawal = f.transport.request("event.unsubscribe", {
        sessionID: "ses_other", input: { subscription_id: `other_${i}` }, timeoutMs: 100,
      })
      const sent = socket.dispatches.at(-1)!
      expect(sent.operation.diagnosticName).toBe("event.unsubscribe")
      if (i % 2 === 0) socket.result(sent, { data: {} })
      socket.log(sessionID, subscription, [], 3)
      if (i % 2 !== 0) socket.result(sent, { data: {} })
      f.advance(50)
      expect((await withdrawal).status).toBe("ok")
      expect(await pending).toEqual({ status: "ok", value: { watermark: 3 } })
    }
    f.advance(WireLimit.RATE_WINDOW_MS)
    const start = socket.dispatches.length
    const requests = Array.from({ length: slots }, (_, i) => f.transport.request("session.interrupt", { sessionID: `ses_capacity_${i}` }))
    expect(socket.dispatches.length - start).toBe(slots)
    for (const sent of socket.dispatches.slice(start)) socket.result(sent, { data: {} })
    expect((await Promise.all(requests)).every((result) => result.status === "ok")).toBe(true)
    expect(socket.failures).toEqual([])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

function indexBatchFrame(
  socket: BinarySocket,
  ordinal: bigint,
  payload: Uint8Array,
  typeName = IndexNoticeSchema.typeName,
) {
  return encodeStrict(FrameSchema, create(FrameSchema, {
    revision: WireLimit.REVISION,
    connectionEpoch: socket.connection.connectionEpoch,
    ledger: LedgerClass.EVENT,
    deliveryOrdinal: ordinal,
    body: {
      case: "eventBatch",
      value: create(EventBatchSchema, {
        subscriptionId: "track:index",
        sourceEpoch: fixtureSourceEpoch,
        scope: create(ScopeSchema, { target: { case: "machine", value: {} } }),
        events: [create(EventRecordSchema, {
          eventId: `idx-${ordinal}`,
          createdMs: 1n,
          event: { typeName, payload },
        })],
      }),
    },
  }))
}

function lifecycleNoticePayload(sessionId: string) {
  return encodeStrict(IndexNoticeSchema, create(IndexNoticeSchema, {
    kind: IndexNoticeKind.INDEX_NOTICE_SESSION_LIFECYCLE,
    sessionId,
    eventType: "session.archived.2",
  }))
}

test("tracks mode delivers index lifecycle notices to consumer while legacy mode never subscribes", async () => {
  const received: unknown[][] = []
  const tracks = transportFixture({
    mode: "tracks",
    handlers: { onIndexNotices: (notices) => received.push([...notices]) },
  })
  try {
    const socket = tracks.sockets[0]!
    const subs = socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")
    expect(subs).toHaveLength(1)
    socket.sendOnTrack(subs[0]!.requestID, indexBatchFrame(socket, 1n, lifecycleNoticePayload("ses_archived")))
    expect(received).toHaveLength(1)
    expect(received[0]).toEqual([expect.objectContaining({
      kind: "INDEX_NOTICE_SESSION_LIFECYCLE",
      session_id: "ses_archived",
      event_type: "session.archived.2",
    })])
    expect(socket.closes).toEqual([])
  } finally { tracks.transport.close() }

  const legacy = transportFixture({ mode: "legacy" })
  try {
    const socket = legacy.sockets[0]!
    expect(socket.trackEvents).toEqual([])
    expect(socket.closes).toEqual([])
  } finally { legacy.transport.close() }
})

test("index track faults resubscribe boundedly, reject stale IDs, and keep sibling tracks delivering", async () => {
  const received: unknown[][] = []
  let sessionResyncs = 0
  const f = transportFixture({
    mode: "tracks",
    handlers: {
      onIndexNotices: (notices) => received.push([...notices]),
      onSessions: () => { sessionResyncs += 1 },
    },
    handler(request, dispatch, peer) {
      if (request.operation === "session.snapshot" && request.sessionID) peer.result(dispatch, fixtureSnapshot(request.sessionID))
    },
  })
  try {
    const socket = f.sockets[0]!
    const indexSub = (n: number) => socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")[n]!
    const firstID = indexSub(0).requestID
    const sibling = await subscribe(f, "ses_sibling")
    expect((await f.transport.request("session.snapshot", { sessionID: sibling.sessionID })).status).toBe("ok")
    expect(sessionResyncs).toBe(0)

    socket.publishDone(firstID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "lag")
    f.advance(20)
    const secondID = indexSub(1).requestID
    expect(secondID).not.toBe(firstID)
    expect(sessionResyncs).toBe(1)

    socket.sendOnTrack(firstID, indexBatchFrame(socket, 1n, lifecycleNoticePayload("ses_stale")))
    socket.publishDone(firstID, MOQ_PUBLISH_DONE_UNAUTHORIZED, "stale-denied")
    expect(received).toEqual([])
    expect(sessionResyncs).toBe(1)

    socket.sendOnTrack(secondID, indexBatchFrame(socket, 1n, new Uint8Array([0xff, 0xff, 0xff])))
    f.advance(20)
    const thirdID = indexSub(2).requestID
    expect(thirdID).not.toBe(secondID)
    expect(sessionResyncs).toBe(2)

    socket.sendOnTrack(thirdID, indexBatchFrame(socket, 1n, lifecycleNoticePayload("ses_recovered")))
    expect(received).toHaveLength(1)
    expect(received[0]).toEqual([expect.objectContaining({
      kind: "INDEX_NOTICE_SESSION_LIFECYCLE",
      session_id: "ses_recovered",
      event_type: "session.archived.2",
    })])
    expect(sessionResyncs).toBe(2)

    socket.events(sibling.sessionID, [{
      id: "evt_sibling_recovered",
      type: "session.status",
      created: 1,
      sourceEpoch: fixtureSourceEpoch,
      data: { sessionID: sibling.sessionID, status: { type: "busy" } },
    }])
    f.advance(50)
    expect(f.batches.some((batch) => batch.sessionID === sibling.sessionID)).toBe(true)
    expect(socket.closes).toEqual([])

    socket.resetSubgroup(thirdID, 0)
    f.advance(50)
    expect(socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(4)
    expect(sessionResyncs).toBe(3)
    socket.publishDone(indexSub(3).requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "lag")
    f.advance(100)
    expect(socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(5)
    expect(sessionResyncs).toBe(4)
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("single index fault across a retryable subscribeError triggers one resync on recovery and ignores stale IDs", async () => {
  const received: unknown[][] = []
  let sessionResyncs = 0
  const f = transportFixture({
    mode: "tracks",
    trackSubscribe: () => {},
    handlers: {
      onIndexNotices: (notices) => received.push([...notices]),
      onSessions: () => { sessionResyncs += 1 },
    },
    handler(request, dispatch, peer) {
      if (request.operation === "session.snapshot" && request.sessionID) peer.result(dispatch, fixtureSnapshot(request.sessionID))
    },
  })
  try {
    const socket = f.sockets[0]!
    const indexSub = (n: number) => socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")[n]!
    const siblingReq = f.transport.request("event.subscribe", { sessionID: "ses_sibling" })
    const siblingSub = socket.trackEvents.find((event) => event.type === "subscribe" && event.track === "session/ses_sibling/live")!
    socket.acceptTrackSubscribe(siblingSub.requestID, siblingSub.track)
    expect((await siblingReq).status).toBe("ok")
    expect((await f.transport.request("session.snapshot", { sessionID: "ses_sibling" })).status).toBe("ok")

    const firstID = indexSub(0).requestID
    socket.acceptTrackSubscribe(firstID, "index")
    expect(sessionResyncs).toBe(0)

    socket.publishDone(firstID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "lag")
    f.advance(20)
    const secondID = indexSub(1).requestID
    expect(secondID).not.toBe(firstID)
    expect(sessionResyncs).toBe(0)

    socket.rejectTrackSubscribe(secondID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "agent-unavailable")
    f.advance(50)
    const thirdID = indexSub(2).requestID
    expect(thirdID).not.toBe(secondID)
    expect(sessionResyncs).toBe(0)

    socket.acceptTrackSubscribe(thirdID, "index")
    expect(sessionResyncs).toBe(1)

    socket.sendOnTrack(firstID, indexBatchFrame(socket, 1n, lifecycleNoticePayload("ses_stale")))
    socket.publishDone(secondID, MOQ_PUBLISH_DONE_UNAUTHORIZED, "stale-denied")
    expect(received).toEqual([])
    expect(sessionResyncs).toBe(1)

    socket.sendOnTrack(thirdID, indexBatchFrame(socket, 1n, lifecycleNoticePayload("ses_single_recovery")))
    expect(received).toHaveLength(1)
    expect(received[0]).toEqual([expect.objectContaining({
      kind: "INDEX_NOTICE_SESSION_LIFECYCLE",
      session_id: "ses_single_recovery",
      event_type: "session.archived.2",
    })])
    expect(sessionResyncs).toBe(1)

    socket.events("ses_sibling", [{
      id: "evt_sibling_single_fault",
      type: "session.status",
      created: 1,
      sourceEpoch: fixtureSourceEpoch,
      data: { sessionID: "ses_sibling", status: { type: "busy" } },
    }])
    f.advance(50)
    expect(f.batches.some((batch) => batch.sessionID === "ses_sibling")).toBe(true)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("repeated subscribeOk followed by immediate publishDone or malformed frame still hits retry cap and resyncs without dropping sibling", async () => {
  let sessionResyncs = 0
  const f = transportFixture({
    mode: "tracks",
    trackSubscribe: () => {},
    handlers: { onSessions: () => { sessionResyncs += 1 } },
    handler(request, dispatch, peer) {
      if (request.operation === "session.snapshot" && request.sessionID) peer.result(dispatch, fixtureSnapshot(request.sessionID))
    },
  })
  try {
    const socket = f.sockets[0]!
    const indexSub = (n: number) => socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")[n]!
    const siblingReq = f.transport.request("event.subscribe", { sessionID: "ses_sibling" })
    const siblingSub = socket.trackEvents.find((event) => event.type === "subscribe" && event.track === "session/ses_sibling/live")!
    socket.acceptTrackSubscribe(siblingSub.requestID, siblingSub.track)
    expect((await siblingReq).status).toBe("ok")
    expect((await f.transport.request("session.snapshot", { sessionID: "ses_sibling" })).status).toBe("ok")

    socket.acceptTrackSubscribe(indexSub(0).requestID, "index")
    expect(sessionResyncs).toBe(0)
    socket.publishDone(indexSub(0).requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "lag")
    f.advance(20)
    expect(socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(2)

    socket.acceptTrackSubscribe(indexSub(1).requestID, "index")
    expect(sessionResyncs).toBe(1)
    socket.sendOnTrack(indexSub(1).requestID, indexBatchFrame(socket, 1n, new Uint8Array([0xff, 0xff, 0xff])))
    f.advance(20)
    expect(socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(3)

    socket.acceptTrackSubscribe(indexSub(2).requestID, "index")
    expect(sessionResyncs).toBe(2)
    socket.publishDone(indexSub(2).requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "lag")
    f.advance(20)
    expect(socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(4)

    socket.acceptTrackSubscribe(indexSub(3).requestID, "index")
    expect(sessionResyncs).toBe(3)
    socket.publishDone(indexSub(3).requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "lag")
    f.advance(200)
    expect(socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(4)

    socket.events("ses_sibling", [{
      id: "evt_sibling_capped",
      type: "session.status",
      created: 1,
      sourceEpoch: fixtureSourceEpoch,
      data: { sessionID: "ses_sibling", status: { type: "busy" } },
    }])
    f.advance(50)
    expect(f.batches.some((batch) => batch.sessionID === "ses_sibling")).toBe(true)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("index track stops without retrying on permanent rejection and reconnects without duplicate subscribe", () => {
  const f = transportFixture({ mode: "tracks", trackSubscribe: () => {} })
  try {
    const first = f.sockets[0]!
    const firstSub = first.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")
    expect(firstSub).toHaveLength(1)
    first.rejectTrackSubscribe(firstSub[0]!.requestID, MOQ_REQUEST_ERROR_UNAUTHORIZED, "unauthorized")
    f.advance(1_000)
    expect(first.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(1)

    first.close(1006, "network")
    f.advance(1_000)
    const second = f.sockets[1]!
    second.open()
    const secondSub = second.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")
    expect(secondSub).toHaveLength(1)
    second.rejectTrackSubscribe(secondSub[0]!.requestID, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "unsupported")
    f.advance(1_000)
    expect(second.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(1)

    second.close(1006, "network")
    f.advance(1_000)
    const third = f.sockets[2]!
    third.open()
    const thirdSub = third.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")
    expect(thirdSub).toHaveLength(1)
    third.rejectTrackSubscribe(thirdSub[0]!.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
    f.advance(1_000)
    expect(third.trackEvents.filter((event) => event.type === "subscribe" && event.track === "index")).toHaveLength(1)
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

const sessionPage = { data: { data: [], cursor: {} } }

test("a burst over the request budget waits its turn, completes, and sends each request once", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 4 })
  const socket = f.sockets[0]!
  try {
    const burst = Array.from({ length: 8 }, () => f.transport.request("session.list"))
    expect(socket.dispatches).toHaveLength(4)
    for (let index = 0; index < 8; index++) socket.result(socket.dispatches[index]!, sessionPage)
    expect((await Promise.all(burst)).map((outcome) => outcome.status)).toEqual(burst.map(() => "ok"))
    expect(socket.dispatches).toHaveLength(8)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a request waiting for a full budget can be cancelled and is never sent", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  try {
    const blocker = f.transport.request("session.list")
    const abort = new AbortController()
    const waiting = f.transport.request("session.prompt", { sessionID: "ses_wait", input: { text: "Later" }, signal: abort.signal })
    abort.abort()
    expect(await waiting).toEqual({ status: "unavailable", reason: "cancelled" })
    socket.result(socket.dispatches[0]!, sessionPage)
    expect((await blocker).status).toBe("ok")
    expect(socket.dispatches).toHaveLength(1)
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("the request limit is reported only when the waiting line itself is full", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  try {
    const blocker = f.transport.request("session.list", { timeoutMs: 0 })
    let outcome: unknown = "waiting"
    const waiting = f.transport.request("session.interrupt", { sessionID: "ses_wait", timeoutMs: 100 }).then((value) => { outcome = value })
    expect(await f.transport.request("session.interrupt", { sessionID: "ses_over" })).toEqual({ status: "unavailable", reason: "in-flight-limit" })
    f.advance(99)
    await Bun.sleep(5)
    expect(outcome).toBe("waiting")
    f.advance(1)
    await waiting
    expect(outcome).toMatchObject({ status: "failed", error: { code: "timeout" } })
    socket.result(socket.dispatches[0]!, sessionPage)
    expect((await blocker).status).toBe("ok")
    expect(socket.dispatches).toHaveLength(1)
  } finally { f.transport.close() }
  expect(activeTimers(f)).toHaveLength(0)
})

test("a dropped connection is reported as the connection state, never as a request limit", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1, handler() {} })
  try {
    void f.transport.request("session.list", { timeoutMs: 0 })
    f.clock.now += 31_000
    expect(await f.transport.request("session.list", { timeoutMs: 0 })).toEqual({ status: "unavailable", reason: "not-connected" })
  } finally { f.transport.close() }
})

test("a connection with no open Session reads and clears a model's incident guidance", async () => {
  const f = transportFixture({ mode: "legacy", handler(request, dispatch, peer) {
    peer.result(dispatch, { data: { enabled: true } })
  } })
  try {
    const input = { provider: "fixture", model: "scripted" }
    expect(await f.transport.request("incident.guidance.get", { input })).toMatchObject({ status: "ok" })
    expect((await f.transport.request("incident.guidance.clear", { input })).status).toBe("ok")
    expect(f.sockets[0]!.requests().map((entry) => entry.operation)).toEqual(["incident.guidance.get", "incident.guidance.clear"])
  } finally { f.transport.close() }
})
