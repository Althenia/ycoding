import { expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import type { TodoView } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import type { RemoteTransportHandlers } from "../src/remote/transport"
import { startRelayDouble, waitFor, type RelayHandlerOutcome } from "./relay-double"
import { fixtureSnapshot } from "./wire-peer"

const first = { content: "First", status: "pending", priority: "high" } as const
const second = { content: "Second", status: "in_progress", priority: "medium" } as const

test("a connector that never answers todo.list does not hold Session hydration or raise a state notice", async () => {
  const pending = Promise.withResolvers<{ readonly status: "ok"; readonly value: unknown }>()
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: (_deviceID, handlers) => ({
    connect: () => handlers.onStatus?.({ kind: "open" }), close: () => {}, setPriority: () => {}, status: () => ({ kind: "open" }), hasMatchingContract: () => true,
    request: async (operation, request) => {
      if (operation === "event.subscribe") return { status: "ok" as const, value: { subscription_id: `sub-${request?.sessionID}` } }
      if (operation === "session.snapshot") return { status: "ok" as const, value: fixtureSnapshot("ses_a") }
      if (operation === "session.log.read") return { status: "ok" as const, value: { data: { items: [], watermark: 0 } } }
      if (operation === "session.todo.list") return pending.promise
      if (operation === "notice.subscribe") return { status: "ok" as const, value: { notices: [], total: 0, unavailable: false } }
      if (operation === "session.autonomy.get") return { status: "ok" as const, value: { data: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", effective: { permissions: "manual", guardrails: "manual", answers: "manual", inherited: {}, deferred: false, guardrailsEnabled: true } } } }
      return { status: "ok" as const, value: { data: [] } }
    },
  }) })
  try {
    store.connect("dev_1")
    const selecting = store.selectSession("ses_a")
    expect(await Promise.race([selecting.then(() => true), Bun.sleep(150).then(() => false)])).toBe(true)
    expect(store.state().view?.id).toBe("ses_a")
    expect(store.state().view?.requests).toEqual([])
    expect(store.state().view?.autonomy?.mode).toBe("normal")
    expect(store.state().notice).toBeUndefined()
    expect(store.state().todos).toBeUndefined()
  } finally { pending.resolve({ status: "ok", value: { data: [] } }); store.dispose() }
})

test("selection reads todos, live updates replace the list, and reconnect reads again", async () => {
  let listed: readonly TodoView[] = [first]
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a", "ses_b"], handler: (request) =>
    request.operation === "session.todo.list" ? { ok: true, value: { data: listed } } : "default" })
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20 }),
    batchMs: 0,
  })
  try {
    await store.load()
    await waitFor(() => store.state().sessions.length > 0)
    await store.selectSession("ses_a")
    expect(store.state().todos).toEqual([first])
    relay.pushEvent("ses_b", { type: "todo.updated", data: { sessionID: "ses_b", todos: [second] } })
    await Bun.sleep(20)
    expect(store.state().todos).toEqual([first])
    relay.pushEvent("ses_a", { type: "todo.updated", data: { sessionID: "ses_a", todos: [second] } })
    await waitFor(() => store.state().todos?.[0]?.content === "Second")
    listed = [first, second]
    relay.dropConnections(1012, "restart")
    await waitFor(() => store.state().todos?.length === 2)
    listed = []
    await store.selectSession("ses_b")
    expect(store.state().todos).toEqual([])
  } finally {
    store.dispose()
    await relay.stop()
  }
})

test("a live todo update wins over a pending older list response", async () => {
  const held = Promise.withResolvers<RelayHandlerOutcome>()
  const relay = await startRelayDouble({ handler: (request) => request.operation === "session.todo.list" ? held.promise : "default" })
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    batchMs: 0,
  })
  try {
    await store.load()
    await waitFor(() => store.state().sessions.length > 0)
    const selecting = store.selectSession("ses_a")
    await waitFor(() => relay.requests.some((request) => request.operation === "session.todo.list"))
    relay.pushEvent("ses_a", { type: "todo.updated", data: { sessionID: "ses_a", todos: [second] } })
    await waitFor(() => store.state().todos?.[0]?.content === "Second")
    held.resolve({ ok: true, value: { data: [first] } })
    await selecting
    expect(store.state().todos).toEqual([second])
  } finally {
    held.resolve("default")
    store.dispose()
    await relay.stop()
  }
})

test("a superseded same-Session read cannot overwrite reconnect's newer todo list", async () => {
  const held = Promise.withResolvers<{ readonly status: "ok"; readonly value: unknown }>()
  let handlers: RemoteTransportHandlers | undefined
  let reads = 0
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: (_deviceID, callbacks) => {
      handlers = callbacks
      return {
        connect: () => callbacks.onStatus?.({ kind: "open" }),
        close: () => {},
        setPriority: () => {},
        status: () => ({ kind: "open" }),
        hasMatchingContract: () => true,
        request: async (operation, request) => {
          if (operation === "event.subscribe") return { status: "ok" as const, value: { subscription_id: `sub-${request?.sessionID}-${reads}` } }
          if (operation === "session.snapshot") return { status: "ok" as const, value: fixtureSnapshot("ses_a") }
          if (operation === "session.log.read") return { status: "ok" as const, value: { data: { items: [], watermark: 0 } } }
          if (operation === "session.todo.list") return ++reads === 1 ? held.promise : { status: "ok" as const, value: { data: [second] } }
          return { status: "ok" as const, value: { data: [] } }
        },
      }
    },
  })
  try {
    store.connect("dev_1")
    const selecting = store.selectSession("ses_a")
    await waitFor(() => reads === 1)
    handlers?.onReconnect?.()
    await waitFor(() => reads === 2 && store.state().todos?.[0]?.content === "Second")
    held.resolve({ status: "ok", value: { data: [first] } })
    await selecting
    expect(store.state().todos).toEqual([second])
  } finally {
    held.resolve({ status: "ok", value: { data: [first] } })
    store.dispose()
  }
})

test("a background resync keeps the loaded todos visible and reuses unchanged items", async () => {
  let gate: ReturnType<typeof Promise.withResolvers<RelayHandlerOutcome>> | undefined
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: (request) =>
    request.operation === "session.todo.list" ? gate?.promise ?? { ok: true, value: { data: [{ ...first }, { ...second }] } } : "default" })
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    batchMs: 0,
  })
  const observed: (readonly TodoView[] | undefined)[] = []
  try {
    await store.load()
    await waitFor(() => store.state().sessions.length > 0)
    await store.selectSession("ses_a")
    const loaded = store.state().todos
    expect(loaded).toHaveLength(2)
    store.subscribe(() => observed.push(store.state().todos))

    gate = Promise.withResolvers<RelayHandlerOutcome>()
    const resync = store.reloadMessages()
    await waitFor(() => relay.requests.filter((request) => request.operation === "session.todo.list").length === 2)
    expect(store.state().todos).toBe(loaded)
    gate.resolve({ ok: true, value: { data: [{ ...first }, { ...second, status: "completed" }] } })
    await resync
    await waitFor(() => store.state().todos?.[1]?.status === "completed")
    const refreshed = store.state().todos
    expect(refreshed?.[0]).toBe(loaded?.[0])
    expect(observed.every((todos) => todos !== undefined)).toBe(true)

    relay.pushEvent("ses_a", { type: "todo.updated", data: { sessionID: "ses_a", todos: [{ ...first }, { ...second, status: "completed" }] } })
    await Bun.sleep(30)
    expect(store.state().todos).toBe(refreshed)

  } finally {
    gate?.resolve("default")
    store.dispose()
    await relay.stop()
  }
})

test("an unreadable background todo answer keeps the todos already shown", async () => {
  let readable = true
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: (request) =>
    request.operation !== "session.todo.list" ? "default" : readable ? { ok: true, value: { data: [{ ...first }] } }
      : { wire: (peer, dispatch) => peer.malformedResult(dispatch, Uint8Array.of(255)) } })
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    batchMs: 0,
  })
  try {
    await store.load()
    await waitFor(() => store.state().sessions.length > 0)
    await store.selectSession("ses_a")
    const loaded = store.state().todos
    expect(loaded).toEqual([first])
    readable = false
    await store.reloadMessages()
    await waitFor(() => relay.requests.filter((request) => request.operation === "session.todo.list").length === 2)
    await waitFor(() => relay.closeEvents.some((event) => event.reason === "MALFORMED"))
    expect(store.state().todos).toBe(loaded)
  } finally {
    store.dispose()
    await relay.stop()
  }
})
