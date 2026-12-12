import { expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { startRelayDouble } from "./relay-double"

const review = {
  itemID: "rvw_recovery", sessionID: "ses_a", rootSessionID: "ses_a", sessionTitle: "Alpha", created: 1,
  reason: "restart", kind: "recovery", origin: { messageID: "msg_1", callID: "call_1" },
  payload: { type: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] },
}
const permission = { id: "per_1", sessionID: "ses_a", action: "edit", resources: ["src/**"] }

async function harness(reviewRead?: () => Promise<void>) {
  let items: unknown[] = []
  let permissions: unknown[] = []
  let events: unknown[] = []
  const relay = await startRelayDouble({
    advertisedSessions: ["ses_a"], watermark: 1,
    handler: async (request) => {
      if (request.operation === "session.review.list") {
        await reviewRead?.()
        return { ok: true, value: { data: items } }
      }
      if (request.operation === "session.permission.list") return { ok: true, value: { data: permissions } }
      if (request.operation === "session.log.read") return { ok: true, value: { data: events } }
      return "default"
    },
  })
  const timers: (() => void)[] = []
  const schedule = (callback: () => void, ms = 0) => {
    if (ms >= 1_000) return () => {}
    timers.push(callback)
    return () => { const index = timers.indexOf(callback); if (index >= 0) timers.splice(index, 1) }
  }
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({
      ...fence, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20, schedule, createSocket: relay.createSocket,
    }),
    schedule, batchMs: 20, now: () => 1_000, createMessageID: () => "msg_local",
    fetch: (input) => Promise.resolve(relay.readHttp(input)),
  })
  const until = async (predicate: () => boolean) => {
    for (let i = 0; i < 100 && !predicate(); i++) {
      await Bun.sleep(15)
      for (const callback of timers.splice(0)) callback()
    }
    expect(predicate()).toBe(true)
  }
  const count = (operation: string) => relay.requests.filter((request) => request.operation === operation).length
  await store.load()
  await until(() => store.state().sessions.length > 0)
  await store.selectSession("ses_a")
  await until(() => store.state().view?.review?.status === "ready")
  return {
    store, relay, until, count,
    setItems: (value: unknown[]) => { items = value },
    setPermissions: (value: unknown[]) => { permissions = value },
    setEvents: (value: unknown[]) => { events = value },
    reconnect: async (duringDisconnect?: () => void) => {
      const connections = relay.connections
      const snapshots = count("session.snapshot")
      relay.dropConnections(1006, "")
      duringDisconnect?.()
      await until(() => relay.connections > connections && count("session.snapshot") > snapshots)
      await until(() => store.state().transport.kind === "open" && store.state().notice?.startsWith("Reconnected.") === true)
    },
    stop: async () => { store.dispose(); await relay.stop() },
  }
}

test("an interrupted review refresh keeps the last confirmed items without showing a load error", async () => {
  let blocked: Promise<void> | undefined
  const h = await harness(async () => { await blocked })
  const release = Promise.withResolvers<void>()
  try {
    h.setItems([review])
    await h.store.reloadReview()
    const before = h.count("session.review.list")
    blocked = release.promise
    const interrupted = h.store.reloadReview()
    await h.until(() => h.count("session.review.list") > before)
    h.relay.dropConnections(1006, "")
    await interrupted
    expect(h.store.state().view?.review).toMatchObject({
      status: "ready",
      items: [{ itemID: "rvw_recovery" }],
    })
    blocked = undefined
    release.resolve()
    await h.until(() => h.store.state().notice?.startsWith("Reconnected.") === true)
  } finally { release.resolve(); await h.stop() }
})

test("case a: reconnect reads a newly added review once", async () => {
  const h = await harness()
  try {
    expect(h.store.state().view?.review?.items).toEqual([])
    const before = h.count("session.review.list")
    await h.reconnect(() => h.setItems([review]))
    await h.until(() => h.store.state().view?.review?.items.length === 1)
    expect(h.store.state().view?.review?.items.map((item) => item.itemID)).toEqual(["rvw_recovery"])
    expect(h.count("session.review.list") - before).toBe(1)
  } finally { await h.stop() }
})

test("case b: reconnect restores review and permission changes missed before the newest execution event", async () => {
  const h = await harness()
  try {
    expect(h.store.state().view?.requests).toEqual([])
    await h.reconnect(() => {
      h.setItems([review])
      h.setPermissions([permission])
      h.setEvents([
        { id: "evt_review", type: "session.review.deferred", data: { sessionID: "ses_a", itemID: review.itemID, kind: review.kind, reason: review.reason, origin: review.origin, payload: review.payload }, created: 2, durable: { aggregateID: "ses_a", seq: 2, version: 1 } },
        { id: "evt_execution", type: "session.execution.succeeded", data: { sessionID: "ses_a" }, created: 3, durable: { aggregateID: "ses_a", seq: 3, version: 1 } },
      ])
    })
    await h.until(() => h.store.state().view?.review?.items.length === 1)
    expect(h.store.state().view?.review?.items.map((item) => item.itemID)).toEqual(["rvw_recovery"])
    expect(h.store.state().view?.requests.map((request) => request.id)).toEqual(["per_1"])
    expect(h.relay.requests.some((request) => request.operation === "session.log.read" && request.input?.after === 1)).toBe(true)
  } finally { await h.stop() }
})

test("case c: repeated reconnects do not duplicate restored entries", async () => {
  const h = await harness()
  try {
    await h.reconnect(() => { h.setItems([review]); h.setPermissions([permission]) })
    await h.until(() => h.store.state().view?.review?.items.length === 1)
    const before = h.count("session.review.list")
    await h.reconnect()
    await h.until(() => h.count("session.review.list") > before)
    expect(h.store.state().view?.review?.items.map((item) => item.itemID)).toEqual(["rvw_recovery"])
    expect(h.store.state().view?.requests.map((request) => request.id)).toEqual(["per_1"])
  } finally { await h.stop() }
})

test("live gap reloads a missed review alongside pending permissions", async () => {
  const h = await harness()
  try {
    expect(h.store.state().view?.watermark).toBe(1)
    expect(h.store.state().view?.review?.items).toEqual([])
    const snapshots = h.count("session.snapshot")
    const permissionReads = h.count("session.permission.list")
    h.setItems([review])
    h.setPermissions([permission])
    h.relay.pushEvent("ses_a", { id: "evt_execution", type: "session.execution.succeeded", data: { sessionID: "ses_a" }, created: 3, durable: { aggregateID: "ses_a", seq: 3, version: 1 } })
    await h.until(() => h.count("session.snapshot") > snapshots && h.count("session.permission.list") > permissionReads)
    await h.until(() => h.store.state().view?.requests.some((request) => request.id === "per_1") === true)
    expect(h.store.state().view?.review?.items.map((item) => item.itemID)).toEqual(["rvw_recovery"])
  } finally { await h.stop() }
})
