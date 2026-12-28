import { expect, test } from "bun:test"
import { decodeStrict, encodeStrict, FrameSchema, WireLimit } from "@ycoding-ai/remote"
import { fillWindow, transportFixture, type BinarySocket } from "../../test/wire-peer"

const probe = { pingIntervalMs: 50, pongTimeoutMs: 10 }
const pings = (socket: BinarySocket) =>
  socket.sent.filter((frame) => frame.body.case === "control" && frame.body.value.kind.case === "ping").length

test("a quiet visible page pings the relay every five seconds", () => {
  const f = transportFixture({ productionTimers: true })
  try {
    const socket = f.sockets[0]!
    const initial = pings(socket)
    for (let second = 0; second < 60; second++) f.advance(1_000)
    expect(pings(socket) - initial).toBeGreaterThanOrEqual(11)
    expect(pings(socket) - initial).toBeLessThanOrEqual(12)
    expect(f.transport.status().kind).toBe("open")
  } finally { f.transport.close() }
})

test("a request after a quiet spell probes at once and finds a dead link within one second", () => {
  const f = transportFixture({ productionTimers: true })
  try {
    const socket = f.sockets[0]!
    f.clock.now += 2_000
    const quiet = pings(socket)
    socket.holdMessages = true
    void f.transport.request("session.list")
    expect(pings(socket)).toBe(quiet + 1)
    f.advance(1_000)
    expect(f.transport.status().kind).toBe("reconnecting")
  } finally { f.transport.close() }
})

test("production timers detect a silent link, bound jitter at maximum backoff and recover without network signals", async () => {
  const f = transportFixture({ productionTimers: true, random: () => 1 })
  const first = f.sockets[0]!
  try {
    const initial = pings(first)
    first.holdMessages = true
    const mutation = f.transport.request("session.interrupt", { sessionID: "ses_1" })
    f.advance(999)
    expect(pings(first)).toBe(initial)
    f.advance(1)
    expect(pings(first)).toBe(initial + 1)
    f.advance(999)
    expect(f.transport.status().kind).toBe("open")
    f.advance(1)
    expect(f.transport.status().kind).toBe("reconnecting")
    expect((await mutation).status).toBe("unknown")
    for (const delay of [500, 1000, 2000, 2000, 2000]) {
      expect(f.transport.status()).toMatchObject({ kind: "reconnecting", delayMs: delay })
      f.advance(delay)
      const socket = f.sockets.at(-1)!
      expect(socket.readyState).toBe(0)
      socket.drop()
    }
    const restored = f.clock.now
    f.advance(2_000)
    const next = f.sockets.at(-1)!
    next.open()
    const read = f.transport.request("session.list")
    next.result(next.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect((await read).status).toBe("ok")
    expect(f.clock.now - restored).toBeLessThanOrEqual(2_000)
    expect(f.sockets.flatMap((socket) => socket.requests().map((r) => r.operation))).toEqual(["session.interrupt", "session.list"])
    expect(f.sockets.filter((socket) => socket.readyState !== 3)).toEqual([next])
  } finally { f.transport.close() }
  expect(f.tasks.filter((task) => !task.cancelled)).toHaveLength(0)
})

test("pending reads share one silence probe starting from the latest inbound frame", async () => {
  const f = transportFixture({ productionTimers: true })
  try {
    const socket = f.sockets[0]!
    const initial = pings(socket)
    const reads = [f.transport.request("session.list"), f.transport.request("session.list")]
    f.advance(750)
    socket.control({ case: "inventoryInvalidated", value: {} })
    socket.holdMessages = true
    f.advance(999)
    expect(pings(socket)).toBe(initial)
    f.advance(1)
    expect(pings(socket)).toBe(initial + 1)
    socket.releaseMessages()
    for (const item of socket.dispatches) socket.result(item, { data: { data: [], cursor: {} } })
    expect((await Promise.all(reads)).map((read) => read.status)).toEqual(["ok", "ok"])
    f.advance(4_999)
    expect(pings(socket)).toBe(initial + 1)
    f.advance(1)
    expect(pings(socket)).toBe(initial + 2)
    expect(f.sockets).toHaveLength(1)
  } finally { f.transport.close() }
})

test("a visible request that settles or goes into the background cannot force a fast Ping", async () => {
  const f = transportFixture({ productionTimers: true })
  try {
    const socket = f.sockets[0]!
    const initial = pings(socket)
    const read = f.transport.request("session.list")
    f.advance(999)
    socket.result(socket.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect((await read).status).toBe("ok")
    f.advance(1_001)
    expect(pings(socket)).toBe(initial)
    const pending = f.transport.request("session.list", { timeoutMs: 0 })
    f.document.change(true)
    const hidden = pings(socket)
    f.advance(5_000)
    expect(pings(socket)).toBe(hidden)
    expect(f.transport.status().kind).toBe("open")
    socket.result(socket.dispatches[1]!, { data: { data: [], cursor: {} } })
    expect((await pending).status).toBe("ok")
  } finally { f.transport.close() }
})

test("production timers park offline, coalesce route changes and retain a quiet hidden cadence", () => {
  const window = Object.assign(new EventTarget(), { navigator: { onLine: true, connection: new EventTarget() } })
  const f = transportFixture({ productionTimers: true, window })
  try {
    const first = f.sockets[0]!
    const initial = pings(first)
    f.document.change(true)
    f.advance(19_999)
    expect(pings(first)).toBe(initial)
    f.advance(1)
    expect(pings(first)).toBe(initial + 1)
    window.navigator.onLine = false
    window.dispatchEvent(new Event("offline"))
    f.advance(60_000)
    expect(first.readyState).toBe(3)
    expect(f.sockets).toHaveLength(1)
    expect(f.tasks.filter((task) => !task.cancelled)).toEqual([])
    f.document.change(false)
    expect(f.sockets).toHaveLength(1)
    window.navigator.onLine = true
    window.navigator.connection.dispatchEvent(new Event("change"))
    window.dispatchEvent(new Event("online"))
    window.dispatchEvent(new Event("pageshow"))
    expect(f.sockets).toHaveLength(2)
    const replacement = f.sockets[1]!
    replacement.open()
    f.advance(25)
    expect(replacement.connection.advance(f.clock.now)).toEqual([])
    replacement.flush()
    const confirmed = pings(replacement)
    f.clock.now += 60_000
    window.dispatchEvent(new Event("pageshow"))
    expect(pings(replacement)).toBe(confirmed + 1)
    expect(f.transport.status().kind).toBe("open")
  } finally { f.transport.close() }
  expect(f.tasks.filter((task) => !task.cancelled)).toEqual([])
})

test("a suspended browser with uncredited traffic retires the stale owner and restores exactly once", () => {
  const f = transportFixture({ productionTimers: true, random: () => 1 })
  try {
    const first = f.sockets[0]!
    f.clock.now += 60_000
    f.window.dispatchEvent(new Event("pageshow"))
    expect(first.readyState).toBe(3)
    expect(f.transport.status()).toMatchObject({ kind: "reconnecting", delayMs: 500 })
    f.advance(500)
    f.sockets[1]!.open()
    expect(f.transport.status().kind).toBe("open")
    expect(f.sockets).toHaveLength(2)
    expect(first.listeners.size).toBe(0)
  } finally { f.transport.close() }
})

test("production heartbeat cannot be postponed indefinitely by unrelated normal traffic", () => {
  const f = transportFixture({ productionTimers: true })
  try {
    const socket = f.sockets[0]!
    socket.holdMessages = true
    f.advance(5_000)
    socket.holdMessages = false
    for (let i = 0; i < 4 && socket.readyState === 1; i++) {
      f.advance(450)
      if (socket.readyState === 1) socket.control({ case: "inventoryInvalidated", value: {} })
    }
    expect(socket.closes).toEqual([{ code: 4000, reason: "Relay heartbeat timed out" }])
  } finally { f.transport.close() }
})

test("production conflict backoff cannot be bypassed by a network wake or normal retry cap", () => {
  const f = transportFixture({ productionTimers: true })
  try {
    f.sockets[0]!.drop(4409, "conflict")
    f.window.dispatchEvent(new Event("online"))
    f.document.change(false)
    f.advance(59_999)
    expect(f.sockets).toHaveLength(1)
    f.advance(1)
    expect(f.sockets).toHaveLength(2)
  } finally { f.transport.close() }
})

test("a mismatched Ready revision reports both versions and does not open the browser connection", () => {
  const f = transportFixture({ open: false })
  try {
    const socket = f.sockets[0]!
    const deliver = socket.deliver.bind(socket)
    socket.deliver = (bytes) => {
      const frame = decodeStrict(FrameSchema, bytes)
      if (frame.body.case !== "ready") throw new Error("Expected Ready")
      frame.body.value.revision = 6
      deliver(encodeStrict(FrameSchema, frame))
    }
    socket.open()
    expect(f.statuses.some((status) => status.kind === "open")).toBe(false)
    const reason = "Contract version mismatch: local v5, peer v6"
    expect(socket.moqClose).toEqual({ code: 1008, reason })
    expect(socket.closes).toEqual([{ code: 1000, reason }])
    expect(f.transport.status()).toEqual({ kind: "closed", code: 1008, reason, retryable: false })
  } finally { f.transport.close() }
})

test("an unresponsive browser upgrade expires and reconnects without a close event", () => {
  const f = transportFixture({ open: false })
  try {
    const first = f.sockets[0]!
    first.close = (code, reason) => { first.closes.push({ code, reason }) }
    f.advance(WireLimit.HANDSHAKE_TIMEOUT_MS - 1)
    expect(f.transport.status().kind).toBe("connecting")
    f.advance(1)
    expect(f.transport.status().kind).toBe("reconnecting")
    expect(f.statuses).toContainEqual({ kind: "closed", code: 1008, reason: "INCOMPATIBLE", retryable: true })
    expect(first.closes).toEqual([{ code: 1000, reason: "INCOMPATIBLE" }])
    f.advance(1)
    f.sockets[1]!.open()
    expect(f.transport.status().kind).toBe("open")
    first.open()
    expect(f.transport.status().kind).toBe("open")
  } finally { f.transport.close() }
})

test("a silent OPEN socket recovers without awaiting close or replaying sent and queued mutations", async () => {
  const f = transportFixture(probe)
  try {
    const first = f.sockets[0]!
    const reads = WireLimit.CLIENT_RATE - 5
    await fillWindow(f, reads)
    const beforeProbe = pings(first)
    first.holdMessages = true
    first.close = (code, reason) => { first.closes.push({ code, reason }) }
    f.advance(probe.pingIntervalMs)
    expect(pings(first)).toBe(beforeProbe + 1)
    const mutations = Array.from({ length: 2 }, () => f.transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 0 }))
    expect(first.requests().slice(reads)).toEqual([expect.objectContaining({ operation: "session.interrupt", sessionID: "ses_a" })])
    f.advance(probe.pongTimeoutMs)
    expect(first.closes).toEqual([{ code: 4000, reason: "Relay heartbeat timed out" }])
    expect(f.transport.status().kind).toBe("reconnecting")
    expect(await mutations[0]).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    f.advance(1)
    f.sockets[1]!.open()
    expect(f.transport.status().kind).toBe("open")
    expect(await mutations[1]).toEqual({ status: "unavailable", reason: "connection-changed" })
    expect(f.sockets[1]!.requests()).toEqual([])
  } finally { f.transport.close() }
})

test("an unrelated frame extends the liveness window without disarming a pending probe", () => {
  const f = transportFixture(probe)
  try {
    const first = f.sockets[0]!
    const beforeProbe = pings(first)
    first.holdMessages = true
    f.advance(probe.pingIntervalMs)
    expect(pings(first)).toBe(beforeProbe + 1)
    f.window.dispatchEvent(new Event("online"))
    f.document.change(false)
    expect(pings(first)).toBe(beforeProbe + 1)
    f.advance(9)
    first.holdMessages = false
    first.control({ case: "inventoryInvalidated", value: {} })
    f.advance(1)
    expect(first.closes).toEqual([])
    expect(f.transport.status().kind).toBe("open")
    f.advance(9)
    expect(first.closes).toEqual([{ code: 4000, reason: "Relay heartbeat timed out" }])
    expect(f.transport.status().kind).toBe("reconnecting")
  } finally { f.transport.close() }
})

test("a hidden page gets a fresh response window on foreground and network return", () => {
  const f = transportFixture(probe)
  try {
    const first = f.sockets[0]!
    const beforeProbe = pings(first)
    first.holdMessages = true
    f.advance(probe.pingIntervalMs)
    expect(pings(first)).toBe(beforeProbe + 1)
    f.document.change(true)
    f.advance(1000)
    expect(first.closes).toEqual([])
    f.document.change(false)
    f.advance(9)
    expect(first.closes).toEqual([])
    f.window.dispatchEvent(new Event("online"))
    expect(pings(first)).toBe(beforeProbe + 1)
    f.advance(9)
    expect(first.closes).toEqual([])
    f.advance(1)
    expect(first.closes).toEqual([{ code: 4000, reason: "Relay heartbeat timed out" }])
  } finally { f.transport.close() }
})

test("retired socket callbacks cannot settle replacement requests or disturb its recovery", async () => {
  const f = transportFixture()
  try {
    const first = f.sockets[0]!
    const old = f.transport.request("session.list", { timeoutMs: 0 })
    let late: string | ArrayBuffer | undefined
    first.message = (data) => { late = data }
    first.result(first.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect(late).toBeInstanceOf(ArrayBuffer)
    first.drop()
    expect(await old).toMatchObject({ status: "unknown" })
    f.advance(1)
    const replacement = f.sockets[1]!
    replacement.open()
    const result = f.transport.request("session.list", { timeoutMs: 0 })
    const statuses = [...f.statuses]
    first.callbacks.get("message")!(new MessageEvent("message", { data: late }))
    first.callbacks.get("close")!(Object.assign(new Event("close"), { code: 4401, reason: "old" }))
    first.callbacks.get("error")!(new Event("error"))
    first.callbacks.get("open")!(new Event("open"))
    expect(f.statuses).toEqual(statuses)
    expect(f.transport.status().kind).toBe("open")
    replacement.result(replacement.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect(await result).toMatchObject({ status: "ok", value: { data: { data: [] } } })
  } finally { f.transport.close() }
})

test("close and terminal authorization stop liveness timers and return listeners", () => {
  for (const code of [1000, 4401, 4403]) {
    const f = transportFixture(probe)
    if (code === 1000) f.transport.close()
    else f.sockets[0]!.drop(code, "credential refused")
    const sent = f.sockets[0]!.sent.length
    f.window.dispatchEvent(new Event("online"))
    f.document.change(false)
    f.advance(1000)
    expect(f.sockets).toHaveLength(1)
    expect(f.sockets[0]!.sent).toHaveLength(sent)
    expect(f.tasks.filter((task) => !task.cancelled)).toEqual([])
    expect(f.document.listeners.size).toBe(0)
    expect(f.window.listeners.size).toBe(0)
    expect(f.transport.status()).toMatchObject({ kind: "closed", retryable: false })
    f.transport.close()
  }
})

test("foreground and network return coalesce an immediate retry while backing off", () => {
  const f = transportFixture()
  try {
    f.sockets[0]!.drop(1006, "network lost")
    expect(f.transport.status().kind).toBe("reconnecting")
    f.window.dispatchEvent(new Event("online"))
    f.document.change(false)
    expect(f.sockets).toHaveLength(2)
    expect(f.transport.status().kind).toBe("connecting")
    f.advance(1)
    expect(f.sockets).toHaveLength(2)
    f.sockets[1]!.open()
    expect(f.transport.status().kind).toBe("open")
  } finally { f.transport.close() }
})
