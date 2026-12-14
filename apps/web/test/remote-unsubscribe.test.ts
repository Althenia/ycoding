import { expect, test } from "bun:test"
import { remotePayloadCodecs, WireLimit } from "@ycoding-ai/remote"
import { writeWireMessage } from "../src/remote/wire"
import { fixtureSnapshot, fixtureSourceEpoch, transportFixture } from "./wire-peer"

function legacyFixture(maxInFlight = 32) {
  return transportFixture({
    mode: "legacy", maxInFlight,
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: `live-${dispatch.requestID}` })
    },
  })
}

async function openStream(f: ReturnType<typeof legacyFixture>, sessionID = "ses_late") {
  const result = await f.transport.request("event.subscribe", { sessionID })
  expect(result.status).toBe("ok")
  const subscription_id = `live-${f.sockets.at(-1)!.dispatches.at(-1)!.requestID}`
  expect(result).toEqual({ status: "ok", value: { subscription_id } })
  return { sessionID, input: { subscription_id } }
}

test("a 101 ms result before the overdue timer returns the final slot and a duplicate cannot disown the replacement", async () => {
  const f = legacyFixture()
  const socket = f.sockets[0]!
  try {
    for (let i = WireLimit.SUBSCRIPTIONS - 1; i > 0; i--) await openStream(f, `ses_${i}`)
    const target = await openStream(f)
    const pending = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 100 })
    const withdrawal = socket.dispatches.at(-1)!
    f.clock.now += 101
    socket.result(withdrawal, { data: {} })
    expect(await pending).toMatchObject({ status: "failed", error: { code: "timeout" } })
    await openStream(f)
    const codec = remotePayloadCodecs.get("event.unsubscribe")!.result
    socket.malformedResult(withdrawal, codec.encode(writeWireMessage(codec.schema, { data: {} })))
    expect(await f.transport.request("event.subscribe", { sessionID: "ses_extra" })).toEqual({ status: "unavailable", reason: "request-limit" })
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test.each(["deadline", "abort"] as const)("1000 withdrawal cycles with %s racing the acknowledgement restore full capacity", async (reason) => {
  const f = legacyFixture()
  const socket = f.sockets[0]!
  try {
    for (let i = 0; i < 1000; i++) {
      const target = await openStream(f)
      const controller = new AbortController()
      const pending = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 100, signal: controller.signal })
      const dispatch = socket.dispatches.at(-1)!
      expect(dispatch.operation.diagnosticName).toBe("event.unsubscribe")
      socket.holdMessages = true
      socket.result(dispatch, { data: {} })
      const elapsed = [99, 100, 101, 102][i % 4]!
      if (reason === "abort") controller.abort()
      if (reason === "deadline" && elapsed === 102) f.advance(elapsed)
      if (reason === "deadline" && elapsed !== 102) f.clock.now += elapsed
      socket.releaseMessages()
      if (reason === "abort") expect((await pending).status).toBe("unknown")
      if (reason === "deadline" && elapsed < 100) expect((await pending).status).toBe("ok")
      if (reason === "deadline" && elapsed >= 100) expect(await pending).toMatchObject({ status: "failed", error: { code: "timeout" } })
      f.advance(Math.ceil(3 * WireLimit.RATE_WINDOW_MS / WireLimit.CLIENT_RATE))
      expect(f.tasks.filter((task) => !task.cancelled)).toHaveLength(1)
    }
    expect(socket.dispatches).toHaveLength(2000)
    f.advance(15_001)
    for (let i = WireLimit.SUBSCRIPTIONS - 1; i >= 0; i--) await openStream(f, `ses_${i}`)
    expect(await f.transport.request("event.subscribe", { sessionID: "ses_extra" })).toEqual({ status: "unavailable", reason: "request-limit" })
    expect(f.sockets).toHaveLength(1)
    expect(socket.closes).toEqual([])
    expect(socket.failures).toEqual([])
  } finally { f.transport.close() }
  expect(f.tasks.filter((task) => !task.cancelled)).toHaveLength(0)
}, 60_000)

test("queued cancellation accepts a supervised not_found and never replays the withdrawal", async () => {
  const f = legacyFixture(1)
  const socket = f.sockets[0]!
  try {
    const target = await openStream(f)
    const blocker = f.transport.request("session.list")
    const controller = new AbortController()
    const pending = f.transport.request("event.unsubscribe", { ...target, signal: controller.signal })
    controller.abort()
    expect(await pending).toEqual({ status: "unavailable", reason: "cancelled" })
    socket.result(socket.dispatches[1]!, { data: { data: [], cursor: {} } })
    expect((await blocker).status).toBe("ok")
    expect(socket.requests().at(-1)).toMatchObject({ operation: "event.unsubscribe", ...target })
    socket.connection.releaseSubscription(target.input.subscription_id, f.clock.now, "send")
    socket.error(socket.dispatches[2]!, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "not_found", message: "already ended" })
    f.advance(15_001)
    expect(socket.closes).toEqual([])
    expect(socket.dispatches).toHaveLength(3)
    for (let i = WireLimit.SUBSCRIPTIONS - 1; i >= 0; i--) await openStream(f, `ses_${i}`)
  } finally { f.transport.close() }
})

test("StreamEnd before hydration and a late ack retire only the withdrawing owner", async () => {
  const f = legacyFixture()
  const socket = f.sockets[0]!
  try {
    const target = await openStream(f)
    const pending = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 10 })
    const withdrawal = socket.dispatches.at(-1)!
    socket.endEvents(target.sessionID)
    expect(socket.closes).toEqual([])
    await openStream(f)
    f.clock.now += 11
    socket.result(withdrawal, { data: {} })
    expect(await pending).toMatchObject({ status: "failed", error: { code: "timeout" } })
    f.advance(15_001)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("StreamEnd retires queued cleanup before a request slot becomes available", async () => {
  const f = legacyFixture(1)
  const socket = f.sockets[0]!
  try {
    const target = await openStream(f)
    const snapshot = f.transport.request("session.snapshot", { sessionID: target.sessionID })
    socket.result(socket.dispatches[1]!, fixtureSnapshot(target.sessionID))
    expect((await snapshot).status).toBe("ok")
    const blocker = f.transport.request("session.list")
    const pending = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 10 })
    f.advance(10)
    expect(await pending).toMatchObject({ status: "failed", error: { code: "timeout" } })
    socket.endEvents(target.sessionID)
    socket.result(socket.dispatches[2]!, { data: { data: [], cursor: {} } })
    expect((await blocker).status).toBe("ok")
    expect(socket.dispatches).toHaveLength(3)
    f.advance(15_001)
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("a retired connection's cleanup cannot withdraw a reused subscription ID after reconnect or disposal", async () => {
  const f = legacyFixture()
  const prior = f.sockets[0]!
  const target = await openStream(f)
  const pending = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 10 })
  f.advance(10)
  expect(await pending).toMatchObject({ status: "failed", error: { code: "timeout" } })
  const stale = f.tasks.find((task) => !task.cancelled && task.at === 15_010)!
  prior.drop(1006, "restart")
  f.transport.connect()
  const current = f.sockets.at(-1)!
  current.open()
  try {
    expect(await openStream(f)).toEqual(target)
    stale.callback()
    prior.callbacks.get("message")!(new MessageEvent("message", { data: "late" }))
    f.advance(15_001)
    expect(current.dispatches).toHaveLength(1)
    expect(current.closes).toEqual([])
    const release = f.transport.request("event.unsubscribe", { ...target, timeoutMs: 10 })
    f.advance(10)
    expect(await release).toMatchObject({ status: "failed", error: { code: "timeout" } })
  } finally { f.transport.close() }
  expect(f.tasks.filter((task) => !task.cancelled)).toHaveLength(0)
})

test("an event already in flight during unsubscribe preserves the socket and pending command", async () => {
  const sessionID = "ses_a"
  let generation = 0
  const lost: string[] = []
  const f = transportFixture({
    mode: "legacy",
    handlers: { onSubscriptionLost: (_, id) => lost.push(id) },
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: "sub-" + ++generation })
      if (request.operation === "session.snapshot") {
        const { data } = fixtureSnapshot(sessionID)
        socket.result(dispatch, { data: { ...data, session: { ...data.session, scope: "bound" } } })
      }
      if (request.operation === "event.unsubscribe" || request.operation === "session.interrupt") socket.result(dispatch, { data: {} })
    },
  })
  const socket = f.sockets[0]!
  const subscribe = async () => {
    expect((await f.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
    expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
  }
  const event = (id: string) => {
    socket.events(sessionID, [{ id, created: 1, sourceEpoch: fixtureSourceEpoch, type: "session.status", data: { sessionID, status: { type: "busy" } } }])
    f.advance(100)
  }
  try {
    await subscribe()
    socket.holdMessages = true
    event("before")
    socket.body({ case: "streamEnd", value: { $typeName: "ycoding.v5.StreamEnd", subscriptionId: "sub-1" } })
    const command = f.transport.request("session.interrupt", { sessionID })
    const retiring = f.transport.request("event.unsubscribe", { sessionID, input: { subscription_id: "sub-1" } })
    socket.releaseMessages()
    expect(socket.closes).toEqual([])
    expect((await command).status).toBe("ok")
    expect((await retiring).status).toBe("ok")
    expect(lost).toEqual([])
    await subscribe()
    event("after")
    expect(f.batches.flatMap(batch => batch.events.map(event => (event as { id: string }).id))).toEqual(["before", "after"])
    expect(socket.dispatches.filter(frame => frame.operation.diagnosticName === "session.interrupt")).toHaveLength(1)
  } finally { f.transport.close() }
})

test.each(["abort", "timeout"])("late finite log completion after %s leaves command and live event delivery intact", async (reason) => {
  const f = transportFixture({
    handler(request, dispatch, socket) {
      if (request.operation === "event.unsubscribe") socket.result(dispatch, { data: {} })
    },
  })
  const socket = f.sockets[0]!
  try {
    const sessionID = "ses_a"
    const controller = new AbortController()
    const log = f.transport.request("session.log", {
      sessionID, input: { after: 3, follow: false }, signal: controller.signal, timeoutMs: 10,
    })
    socket.result(socket.dispatches.at(-1)!, { subscription_id: "finite-log" })
    socket.holdMessages = true
    socket.log(sessionID, "finite-log", [], 3)
    if (reason === "abort") controller.abort()
    else f.advance(10)
    expect((await log).status).toBe("unknown")
    socket.releaseMessages()
    expect(socket.closes).toEqual([])
    expect(f.batches).toEqual([])
    expect(socket.dispatches.map(d => d.operation.diagnosticName)).toEqual(["session.log", "event.unsubscribe"])
  } finally { f.transport.close() }
})

test("live loss names only the ended owner while sibling delivery, finite log and command continue", async () => {
  const lost: string[][] = []
  let admitted = 0
  const f = transportFixture({
    mode: "legacy",
    handlers: { onSubscriptionLost: (sessionID, id) => lost.push([sessionID, id]) },
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: "live-" + ++admitted })
      if (request.operation === "session.snapshot") socket.result(dispatch, fixtureSnapshot(request.sessionID!))
      if (request.operation === "session.log") socket.result(dispatch, { subscription_id: "finite" })
    },
  })
  const socket = f.sockets[0]!
  try {
    for (const sessionID of ["ses_a", "ses_a", "ses_b"]) {
      expect((await f.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
      expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
    }
    const log = f.transport.request("session.log", { sessionID: "ses_a", input: { after: 4, follow: false } })
    const command = f.transport.request("session.interrupt", { sessionID: "ses_b" })
    const interrupted = socket.dispatches.at(-1)!
    socket.body({ case: "streamEnd", value: { $typeName: "ycoding.v5.StreamEnd", subscriptionId: "live-1" } })
    socket.log("ses_a", "finite", [], 4)
    for (const sessionID of ["ses_a", "ses_b"])
      socket.events(sessionID, [{ id: "sibling-" + sessionID, created: 1, sourceEpoch: fixtureSourceEpoch, type: "session.status", data: { sessionID, status: { type: "busy" } } }])
    f.advance(100)
    socket.result(interrupted, { data: {} })
    expect(lost).toEqual([["ses_a", "live-1"]])
    expect(await log).toEqual({ status: "ok", value: { watermark: 4 } })
    expect((await command).status).toBe("ok")
    for (const sessionID of ["ses_a", "ses_b"])
      expect(f.batches.filter(batch => batch.sessionID === sessionID).flatMap(batch => batch.events.map(event => (event as { id: string }).id)))
        .toEqual(["sibling-" + sessionID])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test.each(["before send", "after send"])("a cancelled unsubscribe %s preserves the stream's withdrawal intent", async when => {
  const sessionID = "ses_a"
  const lost: string[] = []
  const f = transportFixture({
    mode: "legacy",
    handlers: { onSubscriptionLost: (_, id) => lost.push(id) },
    handler(request, dispatch, socket) {
      if (request.operation === "event.subscribe") socket.result(dispatch, { subscription_id: "live" })
      if (request.operation === "session.snapshot") socket.result(dispatch, fixtureSnapshot(sessionID))
    },
  })
  const socket = f.sockets[0]!
  try {
    await f.transport.request("event.subscribe", { sessionID })
    await f.transport.request("session.snapshot", { sessionID })
    const controller = new AbortController()
    if (when === "before send") controller.abort()
    const release = f.transport.request("event.unsubscribe", { sessionID, input: { subscription_id: "live" }, signal: controller.signal })
    socket.endEvents(sessionID)
    controller.abort()
    expect((await release).status).toBe(when === "before send" ? "unavailable" : "unknown")
    expect(lost).toEqual(when === "before send" ? ["live"] : [])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})
