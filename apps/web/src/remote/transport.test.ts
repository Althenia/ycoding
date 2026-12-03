import { expect, test } from "bun:test"
import { decodeStrict, encodeStrict, FrameSchema, PriorityMode, WireLimit } from "@ycoding-ai/remote"
import { fillWindow, fixtureSession, fixtureSnapshot, fixtureSourceEpoch, transportFixture, type BinarySocket } from "../../test/wire-peer"

const requestCapacity = WireLimit.CLIENT_RATE - 4 // The initial priority frame occupies one paced slot.
const listResult = (id: string) => ({ data: { data: [fixtureSession(id)], cursor: {} } })
const priorities = (socket: BinarySocket) => socket.sent.flatMap(({ body }) =>
  body.case === "control" && body.value.kind.case === "priority" ? [body.value.kind.value.mode] : [])

for (const count of [1, 3]) {
  test(`publishes one ordered batch of ${count} Session ${count === 1 ? "event" : "events"}`, async () => {
    const sessionID = "ses_a"
    const f = transportFixture({ handler(request, dispatch, peer) {
      if (request.operation === "event.subscribe") peer.result(dispatch, { subscription_id: "sub-a" })
      if (request.operation === "session.snapshot") peer.result(dispatch, fixtureSnapshot(sessionID))
    } })
    try {
      expect((await f.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
      expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
      const events = Array.from({ length: count }, (_, i) => ({
        id: `evt_${i}`, type: "session.status", created: i + 1, sourceEpoch: fixtureSourceEpoch,
        data: { sessionID, status: { type: "busy" } },
      }))
      f.sockets[0]!.events(sessionID, events)
      f.advance(100)
      expect(f.batches).toMatchObject([{ sessionID, events }])
    } finally { f.transport.close() }
  })
}

test("aborting a request still queued removes it without sending and resolves cancelled", async () => {
  const f = transportFixture()
  try {
    const controller = new AbortController()
    await fillWindow(f, requestCapacity)
    const queued = f.transport.request("session.list", { timeoutMs: 0, signal: controller.signal })
    expect(f.sockets[0]!.requests()).toHaveLength(requestCapacity)
    controller.abort()
    expect(await queued).toEqual({ status: "unavailable", reason: "cancelled" })
    f.advance(WireLimit.RATE_WINDOW_MS)
    expect(f.sockets[0]!.requests()).toHaveLength(requestCapacity)
  } finally { f.transport.close() }
})

test("reports paced queue time separately from the completed request round trip without retaining payloads", async () => {
  const timings: unknown[] = []
  const f = transportFixture({ handlers: { onRequestTiming: (sample) => timings.push(sample) } })
  try {
    await fillWindow(f, requestCapacity)
    timings.length = 0
    f.advance(25)
    const outcome = f.transport.request("session.list", { input: { search: "private query" }, timeoutMs: 0 })
    f.advance(WireLimit.RATE_WINDOW_MS - 25)
    const dispatch = f.sockets[0]!.dispatches.at(-1)!
    f.advance(17)
    f.sockets[0]!.result(dispatch, listResult("ses_private"))
    expect(await outcome).toMatchObject({ status: "ok", value: listResult("ses_private") })
    expect(timings).toEqual([{ operation: "session.list", outcome: "ok", queueMs: 9_975, settlementMs: 17, totalMs: 9_992 }])
    expect(JSON.stringify(timings)).not.toMatch(/private|query|response"/)
  } finally { f.transport.close() }
})

test("records a queued cancellation without inventing response time or sending a request", async () => {
  const timings: unknown[] = []
  const f = transportFixture({ handlers: { onRequestTiming: (sample) => timings.push(sample) } })
  try {
    await fillWindow(f, requestCapacity)
    timings.length = 0
    const controller = new AbortController()
    const outcome = f.transport.request("session.list", { timeoutMs: 0, signal: controller.signal })
    f.advance(7)
    controller.abort()
    expect(await outcome).toEqual({ status: "unavailable", reason: "cancelled" })
    expect(timings).toEqual([{ operation: "session.list", outcome: "unavailable", reason: "cancelled", queueMs: 7, totalMs: 7 }])
    f.advance(WireLimit.RATE_WINDOW_MS)
    expect(timings).toHaveLength(1)
  } finally { f.transport.close() }
})

test("records sent timeout once and a rejected preflight with no wire time", async () => {
  const timings: unknown[] = []
  const f = transportFixture({ handlers: { onRequestTiming: (sample) => timings.push(sample) } })
  try {
    const outcome = f.transport.request("session.snapshot", { sessionID: "ses_a", timeoutMs: 35 })
    const socket = f.sockets[0]!
    const id = socket.dispatches[0]!.requestID
    expect(socket.requests()).toEqual([expect.objectContaining({ operation: "session.snapshot", sessionID: "ses_a" })])
    f.advance(35)
    expect((await outcome).status).toBe("unknown")
    expect(socket.cancelled.has(id)).toBe(true)
    expect(timings).toEqual([{ operation: "session.snapshot", outcome: "unknown", queueMs: 0, settlementMs: 35, totalMs: 35 }])
    f.transport.close()
    expect(timings).toHaveLength(1)
    expect((await f.transport.request("session.list")).status).toBe("unavailable")
    expect(timings.at(-1)).toEqual({ operation: "session.list", outcome: "unavailable", reason: "not-connected", queueMs: 0, totalMs: 0 })
  } finally { f.transport.close() }
})

test("a timed-out mutation cancels relay work without replaying or reporting a definite failure", async () => {
  const f = transportFixture()
  try {
    const outcome = f.transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 15 })
    const first = f.sockets[0]!
    const requestID = first.dispatches[0]!.requestID
    f.advance(15)
    expect(await outcome).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    expect(first.cancelled.has(requestID)).toBe(true)
    first.drop()
    f.advance(2)
    f.sockets[1]!.open()
    expect(f.sockets[1]!.requests()).toEqual([])
  } finally { f.transport.close() }
})

test("keeps sent and unsent close outcomes distinct in the timing record", async () => {
  const timings: unknown[] = []
  const f = transportFixture({ handlers: { onRequestTiming: (sample) => timings.push(sample) } })
  try {
    await fillWindow(f, WireLimit.CLIENT_RATE - 5)
    timings.length = 0
    const sent = f.transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 0 })
    const queued = f.transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 0 })
    f.advance(9)
    f.sockets[0]!.drop()
    expect((await sent).status).toBe("unknown")
    f.advance(1)
    f.sockets[1]!.open()
    expect(await queued).toEqual({ status: "unavailable", reason: "connection-changed" })
    expect(timings).toEqual([
      { operation: "session.interrupt", outcome: "unknown", queueMs: 0, settlementMs: 9, totalMs: 9 },
      { operation: "session.interrupt", outcome: "unavailable", reason: "not-connected", queueMs: 9, totalMs: 9 },
    ])
  } finally { f.transport.close() }
})
test("a failed local timing observer cannot change a request outcome", async () => {
  const f = transportFixture({ handlers: { onRequestTiming: () => { throw new Error("observer failed") } } })
  try {
    const result = f.transport.request("session.list", { timeoutMs: 0 })
    f.sockets[0]!.result(f.sockets[0]!.dispatches[0]!, listResult("ses_result"))
    expect(await result).toMatchObject({ status: "ok", value: listResult("ses_result") })
    f.transport.close()
    expect(await f.transport.request("session.list")).toEqual({ status: "unavailable", reason: "not-connected" })
  } finally { f.transport.close() }
})

test("aborting a sent request cancels it on the peer, reports uncertainty, and drops the late response", async () => {
  const f = transportFixture()
  try {
    const controller = new AbortController()
    const outcome = f.transport.request("session.list", { timeoutMs: 0, signal: controller.signal })
    const socket = f.sockets[0]!
    const request = socket.dispatches[0]!
    socket.holdMessages = true
    socket.result(request, listResult("ses_late"))
    controller.abort()
    expect(await outcome).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    const targets = socket.sent.flatMap(({ body }) =>
      body.case === "control" && body.value.kind.case === "cancel" ? [body.value.kind.value.target.value] : [])
    expect(targets).toEqual([request.requestID])
    socket.releaseMessages()
    expect(f.transport.status().kind).toBe("open")
    const next = f.transport.request("session.list", { timeoutMs: 0 })
    socket.result(socket.dispatches.at(-1)!, listResult("ses_fresh"))
    expect(await next).toMatchObject({ status: "ok", value: listResult("ses_fresh") })
  } finally { f.transport.close() }
})

test("cancellation uses the control budget when the ordinary request window is full", async () => {
  const f = transportFixture()
  try {
    const controller = new AbortController()
    const outcome = f.transport.request("session.list", { timeoutMs: 0, signal: controller.signal })
    await fillWindow(f, requestCapacity - 1)
    const socket = f.sockets[0]!
    const target = socket.dispatches[0]!.requestID
    const queued = f.transport.request("session.list", { timeoutMs: 0 })
    expect(socket.dispatches).toHaveLength(requestCapacity)
    controller.abort()
    expect(await outcome).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    expect([...socket.cancelled]).toEqual([target])
    expect(socket.dispatches).toHaveLength(requestCapacity)
    f.advance(WireLimit.RATE_WINDOW_MS)
    expect(socket.dispatches).toHaveLength(requestCapacity + 1)
    socket.result(socket.dispatches.at(-1)!, listResult("ses_next"))
    expect((await queued).status).toBe("ok")
  } finally { f.transport.close() }
})

test("an already aborted signal resolves cancelled without sending", async () => {
  const f = transportFixture()
  try {
    expect(await f.transport.request("session.list", { signal: AbortSignal.abort() })).toEqual({ status: "unavailable", reason: "cancelled" })
    expect(f.sockets[0]!.requests()).toEqual([])
  } finally { f.transport.close() }
})

test("priority follows visibility, sends only on change, and is resent after reopen while hidden", () => {
  const f = transportFixture()
  try {
    f.document.change(false)
    expect(priorities(f.sockets[0]!)).toEqual([PriorityMode.INTERACTIVE])
    f.document.change(true)
    f.document.change(true)
    expect(priorities(f.sockets[0]!)).toEqual([PriorityMode.INTERACTIVE, PriorityMode.BACKGROUND])
    f.transport.setPriority("background")
    expect(priorities(f.sockets[0]!)).toHaveLength(2)
    f.document.change(false)
    expect(priorities(f.sockets[0]!).at(-1)).toBe(PriorityMode.INTERACTIVE)
    f.document.change(true)
    f.sockets[0]!.drop()
    f.advance(2)
    f.sockets[1]!.open()
    expect(priorities(f.sockets[1]!)).toEqual([PriorityMode.BACKGROUND])
  } finally { f.transport.close() }
})

test("an explicit priority call shares the visibility dedupe", () => {
  const f = transportFixture()
  try {
    f.transport.setPriority("background")
    f.transport.setPriority("background")
    f.transport.setPriority("interactive")
    expect(priorities(f.sockets[0]!)).toEqual([PriorityMode.INTERACTIVE, PriorityMode.BACKGROUND, PriorityMode.INTERACTIVE])
  } finally { f.transport.close() }
})

test("only a matching pong contributes to the smoothed round trip", () => {
  const f = transportFixture({ pingIntervalMs: 1_000 })
  const socket = f.sockets[0]!
  try {
    expect(f.transport.status()).toEqual({ kind: "open", rttMs: 0 })
    for (const [at, delay, expected] of [[1_000, 100, 30], [2_000, 200, 81]] as const) {
      socket.holdMessages = true
      f.advance(at - f.clock.now)
      const latest = socket.sent.at(-1)!.body
      expect(latest.case === "control" && latest.value.kind.case).toBe("ping")
      f.advance(delay)
      socket.releaseMessages()
      expect(f.transport.status()).toEqual({ kind: "open", rttMs: expected })
    }
    const deliver = socket.deliver.bind(socket)
    socket.deliver = (bytes) => {
      const frame = decodeStrict(FrameSchema, bytes)
      if (frame.body.case === "control" && frame.body.value.kind.case === "pong") frame.body.value.kind.value.id += 1n
      deliver(encodeStrict(FrameSchema, frame))
    }
    f.advance(1_000)
    expect(f.transport.status()).toEqual({ kind: "open", rttMs: 81 })
  } finally { f.transport.close() }
})

test("a relay that does not select the MoQ subprotocol is closed before any message is sent", () => {
  const f = transportFixture({ open: false })
  const socket = f.sockets[0]!
  const messages: Uint8Array[] = []
  socket.send = (data: Uint8Array) => { messages.push(data) }
  socket.protocol = ""
  try {
    socket.open()
    expect(messages).toEqual([])
    expect(f.statuses).toContainEqual({ kind: "closed", code: 1002, reason: "The relay did not select the MoQ subprotocol", retryable: true })
  } finally { f.transport.close() }
})

test("v5 Hello waits for the MoQ session to be ready", () => {
  const f = transportFixture({ open: false })
  const socket = f.sockets[0]!
  try {
    const held: (string | ArrayBuffer)[] = []
    const message = socket.message.bind(socket)
    socket.message = (data) => { held.push(data) }
    socket.open()
    expect(held.length).toBeGreaterThan(0)
    expect(socket.sent).toEqual([])
    expect(f.transport.status().kind).toBe("connecting")
    socket.message = message
    held.splice(0).forEach(message)
    expect(socket.sent[0]?.body.case).toBe("hello")
    expect(f.transport.status()).toMatchObject({ kind: "open" })
  } finally { f.transport.close() }
})

test("a coded MoQ close is the relay's close code and a bare WebSocket close carries none", () => {
  const coded = transportFixture()
  const bare = transportFixture()
  try {
    coded.sockets[0]!.drop(4401, "credential refused")
    expect(coded.transport.status()).toEqual({ kind: "closed", code: 4401, reason: "credential refused", retryable: false })
    bare.sockets[0]!.close(4401, "credential refused")
    expect(bare.statuses).toContainEqual({ kind: "closed", code: 1006, reason: "The relay connection dropped.", retryable: true })
  } finally {
    coded.transport.close()
    bare.transport.close()
  }
})

test("a reconnect opens a fresh MoQ session and never replays sent work", async () => {
  const f = transportFixture()
  try {
    const sent = f.transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 0 })
    expect(f.sockets[0]!.requests().map((request) => request.operation)).toEqual(["session.interrupt"])
    f.sockets[0]!.drop()
    expect(await sent).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    f.advance(2)
    const replacement = f.sockets[1]!
    replacement.open()
    expect(f.transport.status()).toMatchObject({ kind: "open" })
    expect(replacement.failures).toEqual([])
    expect(replacement.sent[0]?.body.case).toBe("hello")
    expect(replacement.requests()).toEqual([])
    const read = f.transport.request("session.list", { timeoutMs: 0 })
    replacement.result(replacement.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect(await read).toMatchObject({ status: "ok" })
  } finally { f.transport.close() }
})
