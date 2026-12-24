import { QueryObserver } from "@tanstack/solid-query"
import { createRemoteQueries } from "../src/remote/queries"
import { expect, test } from "bun:test"
import type { RemoteWorkspaceInfo } from "@ycoding-ai/remote"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore, type RemoteStoreOptions } from "../src/remote/store"
import { createRemoteStoreClock } from "./remote-store-clock"
import type { RemoteTransportHandlers } from "../src/remote/transport"
import { fixtureSession, fixtureSnapshot } from "./wire-peer"

function connectedStore(
  onCompact?: (input: Readonly<Record<string, unknown>> | undefined) => Promise<never>,
  timing: Pick<RemoteStoreOptions, "schedule" | "window" | "document" | "batchMs"> = { batchMs: 0 },
  inventory?: {
    readonly groups: () => Promise<readonly RemoteWorkspaceInfo[]>
    readonly list?: (workspace: string) => Promise<readonly ReturnType<typeof fixtureSession>[]>
  },
) {
  const handlers = new Map<string, RemoteTransportHandlers>()
  const requests: string[] = []
  const store = createRemoteStore({
    http: createRemoteHttp(),
    ...timing,
    createTransport: (deviceID, callbacks) => {
      handlers.set(deviceID, callbacks)
      return {
        connect: () => callbacks.onStatus?.({ kind: "open" }),
        close: () => {},
        setPriority: () => {},
        status: () => ({ kind: "open" }),
        hasMatchingContract: () => true,
        request: async (operation, request) => {
          requests.push(operation)
          if (operation === "workspace.list" && request?.input?.sessionsOnly && inventory)
            return { status: "ok", value: { data: await inventory.groups() } }
          if (operation === "session.list" && typeof request?.input?.workspace === "string" && inventory?.list)
            return { status: "ok", value: { data: { data: await inventory.list(request.input.workspace), cursor: {} } } }
          if (operation === "session.compact" && onCompact) return onCompact(request?.input)
          if (operation === "event.subscribe") return { status: "ok" as const, value: { subscription_id: `sub-${request?.sessionID}` } }
          if (operation === "session.snapshot")
            return { status: "ok" as const, value: fixtureSnapshot("ses_a") }
          if (operation === "session.log.read") return { status: "ok" as const, value: { data: { items: [], watermark: 0 } } }
          if (operation === "notice.subscribe") return { status: "ok" as const, value: { notices: [], total: 0, unavailable: false } }
          if (operation === "session.autonomy.get") return { status: "ok" as const, value: { data: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", effective: { permissions: "manual", guardrails: "manual", answers: "manual", inherited: {}, deferred: false, guardrailsEnabled: true } } } }
          return { status: "ok" as const, value: { data: [] } }
        },
      }
    },
  })
  return { store, handlers, requests }
}

const recallsRead = (store: ReturnType<typeof connectedStore>["store"]) => new Promise<void>((resolve) => {
  if (store.state().view?.recall?.whole) return resolve()
  const stop = store.subscribe(() => {
    if (!store.state().view?.recall?.whole) return
    stop()
    resolve()
  })
})

async function openSession(store: ReturnType<typeof connectedStore>["store"]) {
  await store.selectSession("ses_a")
  await recallsRead(store)
}

const todo = (content: string) => ({ type: "todo.updated", data: { sessionID: "ses_a", todos: [{ content, status: "pending", priority: "high" }] } })

test("a connected workspace coalesces project reads with inventory bursts and retains the trailing refresh", async () => {
  const clock = createRemoteStoreClock()
  const { store, handlers, requests } = connectedStore(undefined, { schedule: clock.schedule }, { groups: async () => [] })
  store.connect("dev_1")
  const queries = createRemoteQueries(store.link, store.queryClient)
  const observer = new QueryObserver(store.queryClient, queries.coordination({ deviceID: "dev_1", generation: store.state().generation }, true))
  const close = observer.subscribe(() => {})
  const reads = () => requests.filter(request => request === "coordination.list").length
  try {
    await observer.refetch()
    expect(reads()).toBe(1)
    for (let n = 0; n < 64; n++) handlers.get("dev_1")?.onSessions?.()
    await Bun.sleep(0)
    expect(reads()).toBe(2)
    await clock.advanceBy(750)
    await Bun.sleep(0)
    expect(reads()).toBe(3)
    expect(observer.getCurrentResult().isSuccess).toBe(true)
  } finally { close(); store.dispose() }
})

test("ongoing inventory invalidations publish each current workspace read and queue just one successor", async () => {
  const clock = createRemoteStoreClock()
  const reads = Array.from({ length: 3 }, () => Promise.withResolvers<string>())
  let count = 0
  const { store, handlers } = connectedStore(undefined, { schedule: clock.schedule }, {
    groups: async () => [{ id: "wsp_a", directory: "/fixture", projectID: "prj_a", name: await reads[count++]!.promise }],
  })
  try {
    store.connect("dev_1")
    await Bun.sleep(0)
    for (const [index, read] of reads.entries()) {
      expect(count).toBe(index + 1)
      if (index < 2) {
        for (let n = 0; n < 3; n++) handlers.get("dev_1")?.onSessions?.()
        await clock.advanceBy(750)
      }
      expect(count).toBe(index + 1)
      read.resolve(`Workspace ${index}`)
      await Bun.sleep(0)
      expect(store.state().sessionGroups[0]?.name).toBe(`Workspace ${index}`)
    }
    expect(count).toBe(3)
  } finally { store.dispose() }
})

test("removing a workspace during its standalone list read loads the replacement before the old reply", async () => {
  const clock = createRemoteStoreClock()
  const a = { id: "wsp_a", directory: "/a", projectID: "prj_a" }
  const b = { id: "wsp_b", directory: "/work", projectID: "prj_fixture" }
  const pending = Promise.withResolvers<ReturnType<typeof fixtureSession>[]>()
  const workspaces: string[] = []
  let groups = [b, a]
  const { store, handlers } = connectedStore(undefined, { schedule: clock.schedule }, {
    groups: async () => groups,
    list: async (workspace) => {
      workspaces.push(workspace)
      if (workspace === a.id) return pending.promise
      return [fixtureSession(workspaces.length === 1 ? "ses_initial" : "ses_b")]
    },
  })
  try {
    store.connect("dev_1")
    await Bun.sleep(0)
    expect(store.state().sessions.map((row) => row.id)).toEqual(["ses_initial"])
    store.selectWorkspace(a.id)
    expect(workspaces).toEqual([b.id, a.id])
    groups = [b]
    handlers.get("dev_1")?.onSessions?.()
    await Bun.sleep(0)
    expect(store.state().selectedWorkspaceID).toBe(b.id)
    expect(workspaces).toEqual([b.id, a.id, b.id])
    expect(store.state().sessionListStatus).toBe("ready")
    expect(store.state().sessions.map((row) => row.id)).toEqual(["ses_b"])
    pending.resolve([fixtureSession("ses_a")])
    await Bun.sleep(0)
    expect(store.state().sessions.map((row) => row.id)).toEqual(["ses_b"])
    expect(store.state().sessionPageLoading).toBe(false)
    expect(store.state().sessionPaginationLoading).toBe(false)
  } finally { pending.resolve([]); store.dispose() }
})

test("visible events share the next frame, suspended frames drain once and hidden batches stay ordered", async () => {
  const clock = createRemoteStoreClock()
  const page = Object.assign(new EventTarget(), { hidden: false })
  const frames = new Map<number, FrameRequestCallback>()
  let frame = 0
  const window = Object.assign(new EventTarget(), {
    requestAnimationFrame: (callback: FrameRequestCallback) => { frames.set(++frame, callback); return frame },
    cancelAnimationFrame: (id: number) => { frames.delete(id) },
  })
  const { store, handlers } = connectedStore(undefined, { schedule: clock.schedule, document: page, window })
  try {
    store.connect("dev_1")
    await openSession(store)
    const send = (label: string) => handlers.get("dev_1")?.onEvents?.("ses_a", [todo(label)])
    const seen: string[] = []
    store.subscribe(() => {
      const text = store.state().todos?.[0]?.content
      if (text) seen.push(text)
    })
    send("first")
    send("frame")
    expect(frames.size).toBe(1)
    expect(seen).toEqual([])
    frames.get(frame)!(8)
    frames.delete(frame)
    expect(seen).toEqual(["frame"])
    send("suspended")
    const delayed = frames.get(frame)!
    page.hidden = true
    await clock.advanceBy(100)
    expect(frames.size).toBe(0)
    expect(seen).toEqual(["frame", "suspended"])
    send("hidden")
    delayed(120)
    expect(frames.size).toBe(0)
    expect(seen).toEqual(["frame", "suspended"])
    await clock.advanceBy(24)
    expect(seen.at(-1)).toBe("hidden")
    page.hidden = false
    for (let i = 0; i < 64; i++) send(`batch-${i}`)
    expect(seen).toEqual(["frame", "suspended", "hidden", "batch-63"])
    expect(frames.size).toBe(0)
    send("retired")
    store.connect("dev_2")
    expect(frames.size).toBe(0)
    await clock.advanceBy(100)
    expect(seen).not.toContain("retired")
  } finally { store.dispose() }
})

test("a synthetic streaming burst preserves delta order with one publication and no extra reads", async () => {
  const { store, handlers, requests } = connectedStore()
  try {
    store.connect("dev_1")
    await openSession(store)
    const before = requests.length
    let publications = 0
    const unsubscribe = store.subscribe(() => { publications += 1 })
    const chunks = Array.from({ length: 128 }, (_, index) => `${index},`)
    handlers.get("dev_1")?.onEvents?.("ses_a", [
      { type: "session.text.started", data: { assistantMessageID: "msg_stream", ordinal: 0 } },
      ...chunks.map((delta) => ({ type: "session.text.delta", data: { assistantMessageID: "msg_stream", ordinal: 0, delta } })),
    ])
    await Bun.sleep(20)
    const message = store.state().view?.messages.find((entry) => entry.id === "msg_stream")
    expect(message?.kind).toBe("assistant")
    expect(message?.kind === "assistant" ? message.parts.filter((part) => part.kind === "text").map((part) => part.text).join("") : undefined).toBe(chunks.join(""))
    expect(publications).toBe(1)
    expect(requests.length).toBe(before)
    unsubscribe()
  } finally { store.dispose() }
})

test("replaced device callbacks cannot publish streamed content into the selected device", async () => {
  const { store, handlers } = connectedStore()
  try {
    store.connect("dev_1")
    await openSession(store)
    const retired = handlers.get("dev_1")
    store.connect("dev_2")
    await openSession(store)
    let publications = 0
    const unsubscribe = store.subscribe(() => { publications += 1 })
    retired?.onEvents?.("ses_a", [todo("Retired device")])
    await Bun.sleep(20)
    expect(store.state().activeDeviceID).toBe("dev_2")
    expect(store.state().todos?.[0]?.content).not.toBe("Retired device")
    expect(publications).toBe(0)
    handlers.get("dev_2")?.onEvents?.("ses_a", [todo("Current device")])
    await Bun.sleep(20)
    expect(store.state().todos?.[0]?.content).toBe("Current device")
    expect(publications).toBe(1)
    unsubscribe()
  } finally { store.dispose() }
})

test("one relay events batch yields one store notification", async () => {
  const { store, handlers } = connectedStore()
  try {
    store.connect("dev_1")
    await openSession(store)
    let notifications = 0
    const unsubscribe = store.subscribe(() => { notifications += 1 })
    handlers.get("dev_1")?.onEvents?.("ses_a", [todo("First"), todo("Second"), todo("Third")])
    await Bun.sleep(20)
    expect(store.state().todos?.[0]?.content).toBe("Third")
    expect(notifications).toBe(1)
    unsubscribe()
  } finally { store.dispose() }
})

test("the exposed container is the single state authority and a disposed store stops notifying", async () => {
  const { store } = connectedStore()
  store.connect("dev_1")
  await store.selectSession("ses_a")
  expect(store.container.state).toBe(store.state())
  let notifications = 0
  store.subscribe(() => { notifications += 1 })
  store.dispose()
  const afterDispose = notifications
  store.container.setState((previous) => ({ ...previous, notice: "late" }))
  expect(notifications).toBe(afterDispose)
})

test("a compaction settled by an events batch publishes with that batch, never before it", async () => {
  const requested = Promise.withResolvers<Readonly<Record<string, unknown>> | undefined>()
  const { store, handlers } = connectedStore((input) => {
    requested.resolve(input)
    return new Promise<never>(() => {})
  })
  try {
    store.connect("dev_1")
    await store.selectSession("ses_a")
    const compacting = store.compactSession()
    const jobID = (await requested.promise)?.id
    const published: { readonly todo: string | undefined; readonly pending: number }[] = []
    const unsubscribe = store.subscribe(() => { published.push({ todo: store.state().todos?.[0]?.content, pending: store.state().mutations.length }) })
    handlers.get("dev_1")?.onEvents?.("ses_a", [todo("First"), { type: "session.compaction.ended", data: { jobID } }])
    expect(await compacting).toBe(true)
    expect(published[0]).toEqual({ todo: "First", pending: 0 })
    unsubscribe()
  } finally { store.dispose() }
})

test("opening a Session publishes once more, only to mark its recalls read", async () => {
  const { store } = connectedStore()
  try {
    store.connect("dev_1")
    await store.selectSession("ses_a")
    const opened = store.state().view!
    expect(opened.recall).toBeUndefined()
    let publications = 0
    const unsubscribe = store.subscribe(() => { publications += 1 })
    await recallsRead(store)
    for (let turn = 0; turn < 8; turn++) await new Promise((resolve) => setImmediate(resolve))
    expect(publications).toBe(1)
    expect(store.state().view).toEqual({ ...opened, recall: { whole: true, cues: {}, entries: [] } })
    unsubscribe()
  } finally { store.dispose() }
})
