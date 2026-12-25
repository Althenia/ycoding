import { describe, expect, test } from "bun:test"
import type { RemoteNotice } from "@ycoding-ai/remote"
import { createRemoteHttp } from "./http"
import { NOTICE_WINDOW, createNotificationDelivery } from "./notifications"
import { normalizeNotificationPreferences } from "./preferences"
import { createRemoteStore } from "./store"
import { connectionDetail } from "./view-model"
import type {
  NoticeFrame,
  RemoteRequestOutcome,
  RemoteTransport,
  RemoteTransportHandlers,
  RemoteTransportRequest,
  RemoteTransportStatus,
} from "../../../shared/src/remote/transport"
import { VisibilitySignals } from "../../test/tracks-store"

type Deferred<T> = {
  readonly promise: Promise<T>
  readonly resolve: (value: T) => void
  readonly reject: (reason?: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((ok, fail) => {
    resolve = ok
    reject = fail
  })
  return { promise, resolve, reject }
}

type FakeRequestCall = {
  readonly deviceID: string
  readonly operation: string
  readonly request: RemoteTransportRequest
}

type FakeConnection = {
  readonly deviceID: string
  readonly handlers: RemoteTransportHandlers
  readonly transport: RemoteTransport
  readonly setStatus: (next: RemoteTransportStatus) => void
  readonly emitNotice: (frame: NoticeFrame) => void
  readonly emitEvents: (sessionID: string, events: readonly unknown[]) => void
}

type StoreHarnessOptions = {
  readonly request?: (call: FakeRequestCall, connection: FakeConnection) => Promise<RemoteRequestOutcome> | RemoteRequestOutcome | undefined
}

function createStoreHarness(options: StoreHarnessOptions = {}) {
  const clock = { now: 1_000 }
  const page = new VisibilitySignals()
  const win = new VisibilitySignals()
  const tasks: { readonly at: number; readonly callback: () => void; cancelled: boolean }[] = []
  const schedule = (callback: () => void, ms: number) => {
    const task = { at: clock.now + ms, callback, cancelled: false }
    tasks.push(task)
    return () => {
      task.cancelled = true
    }
  }
  const flushMicrotasks = async (rounds = 8) => {
    for (let index = 0; index < rounds; index += 1) await Promise.resolve()
  }
  const advance = async (ms: number, limit = Infinity) => {
    const end = clock.now + ms
    let callbacks = 0
    while (callbacks < limit) {
      const next = tasks
        .filter((task) => !task.cancelled && task.at <= end)
        .sort((left, right) => left.at - right.at)[0]
      if (!next) break
      callbacks += 1
      next.cancelled = true
      clock.now = next.at
      next.callback()
      await flushMicrotasks()
    }
    clock.now = end
    await flushMicrotasks()
    return callbacks
  }

  const connections: FakeConnection[] = []
  const calls: FakeRequestCall[] = []
  const sessionListData: { readonly id: string; readonly title: string; readonly updatedAt: number }[] = []

  const defaultAnswer = (call: FakeRequestCall): RemoteRequestOutcome => {
    if (call.operation === "notice.subscribe") return { status: "ok", value: { notices: [], total: 0, unavailable: false } }
    if (call.operation === "workspace.list") {
      return {
        status: "ok",
        value: {
          data: [{ id: "wrk_1", projectID: "prj_1", name: "Work", directory: "/work" }],
        },
      }
    }
    if (call.operation === "session.list") {
      return {
        status: "ok",
        value: {
          data: {
            data: sessionListData.map((row) => ({
              id: row.id,
              title: row.title,
              projectID: "prj_1",
              scope: "bound",
              location: { directory: "/work" },
              time: { created: 1, updated: row.updatedAt },
            })),
            cursor: {},
          },
        },
      }
    }
    if (call.operation === "session.status") return { status: "ok", value: { running: [], attention: [] } }
    if (call.operation === "telemetry.consent.get") return { status: "ok", value: { data: { noticeVersion: 1 } } }
    if (call.operation === "event.subscribe") return { status: "ok", value: { subscription_id: `sub_${call.request.sessionID ?? "x"}` } }
    if (call.operation === "event.unsubscribe") return { status: "ok", value: {} }
    if (call.operation === "session.snapshot" && call.request.sessionID) {
      return {
        status: "ok",
        value: {
          data: {
            sourceEpoch: "epoch_1",
            session: {
              id: call.request.sessionID,
              title: call.request.sessionID,
              projectID: "prj_1",
              scope: "bound",
              cost: 0,
              tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
              location: { directory: "/work" },
              time: { created: 1, updated: 1 },
            },
            messages: [],
            watermark: { seq: 0, aggregateID: call.request.sessionID },
          },
        },
      }
    }
    if (call.operation === "session.autonomy.get") {
      return {
        status: "ok",
        value: {
          data: {
            mode: "normal",
            yolo: false,
            permissions: "manual",
            guardrails: "manual",
            answers: "manual",
            effective: {
              permissions: "manual",
              guardrails: "manual",
              answers: "manual",
              execution: "sandboxed",
              inherited: {},
              deferred: false,
              guardrailsEnabled: true,
            },
          },
        },
      }
    }
    if (call.operation === "session.subagent.list" && call.request.sessionID) {
      return {
        status: "ok",
        value: {
          data: {
            data: [],
            cursor: {},
            summary: { total: 0, active: 0 },
          },
        },
      }
    }
    if (call.operation === "session.family.activity" && call.request.sessionID) {
      return { status: "ok", value: { data: [{ sessionID: call.request.sessionID, executing: false }] } }
    }
    if (call.operation === "session.compaction.list") {
      return { status: "ok", value: { data: { data: [], truncated: false, completedBefore: 0, completedCount: 0, totalSavedTokens: 0 } } }
    }
    if (
      call.operation === "session.pending.list" ||
      call.operation === "session.todo.list" ||
      call.operation === "session.capturedChanges.list" ||
      call.operation === "session.permission.list" ||
      call.operation === "session.guardrail.request.list" ||
      call.operation === "session.review.list" ||
      call.operation === "session.form.list"
    ) {
      return { status: "ok", value: { data: [] } }
    }
    return { status: "ok", value: { data: {} } }
  }

  const delivery = createNotificationDelivery({
    preferences: () => normalizeNotificationPreferences(undefined),
    desktop: { show: () => {}, dispose: () => {} },
    now: () => clock.now,
  })

  const store = createRemoteStore({
    http: createRemoteHttp(),
    batchMs: 0,
    now: () => clock.now,
    monotonicNow: () => clock.now,
    schedule,
    document: page,
    window: win,
    notificationDelivery: delivery,
    createTransport: (deviceID, handlers) => {
      let currentStatus: RemoteTransportStatus = { kind: "idle" }
      const connection: FakeConnection = {
        deviceID,
        handlers,
        setStatus: (next) => {
          currentStatus = next
          handlers.onStatus?.(next)
        },
        emitNotice: (frame) => handlers.onNotices?.(frame),
        emitEvents: (sessionID, events) => handlers.onEvents?.(sessionID, events),
        transport: {
          connect: () => {
            currentStatus = { kind: "connecting", attempt: 1 }
            handlers.onStatus?.(currentStatus)
          },
          close: () => {
            currentStatus = { kind: "closed", code: 1000, reason: "closed", retryable: false }
          },
          hasMatchingContract: () => true,
          request: async (operation, request = {}) => {
            const call: FakeRequestCall = { deviceID, operation, request }
            calls.push(call)
            const handled = options.request?.(call, connection)
            if (handled !== undefined) return handled
            return defaultAnswer(call)
          },
          status: () => currentStatus,
          setPriority: () => {},
        },
      }
      connections.push(connection)
      return connection.transport
    },
  })

  const openDevice = async (deviceID = "dev_1") => {
    store.connect(deviceID)
    const active = connections.at(-1)!
    active.setStatus({ kind: "open" })
    await flushMicrotasks()
    return active
  }

  const sessionPayload = (id: string, title: string) => ({
    status: "ok" as const,
    value: {
      data: {
        id,
        title,
        projectID: "prj_1",
        scope: "bound",
        location: { directory: "/work" },
        time: { created: 1, updated: 1 },
      },
    },
  })

  return {
    store,
    delivery,
    clock,
    page,
    win,
    connections,
    calls,
    sessionListData,
    openDevice,
    sessionPayload,
    advance,
    deadlines: () => tasks.filter((task) => !task.cancelled).map((task) => task.at),
    flushMicrotasks,
  }
}

function notice(id: string, sessionID: string, createdAt = 1_000): RemoteNotice {
  return { id, category: "agent-completed", sessionID, createdAt }
}

function holdTitleReads() {
  const reads: { id: string; signal: AbortSignal; reply: Deferred<RemoteRequestOutcome> }[] = []
  const h = createStoreHarness({
    request: (call) => {
      if (call.operation !== "session.get") return undefined
      const id = call.request.sessionID
      const signal = call.request.signal
      if (!id || !signal || call.request.timeoutMs !== 5_000) throw new Error("Unexpected title request")
      const reply = deferred<RemoteRequestOutcome>()
      reads.push({ id, signal, reply })
      return reply.promise
    },
  })
  const add = (conn: FakeConnection, index: number, count = 1) => {
    const notices = Array.from({ length: count }, (_, i) => notice(`ntc_${index + i}`, `ses_${index + i}`, index + i))
    conn.emitNotice({ type: "notice.added", notices, total: index + count })
  }
  const fail = async (index: number) => {
    reads[index]!.reply.resolve({ status: "unavailable", reason: "in-flight-limit" })
    await h.flushMicrotasks()
  }
  return { ...h, reads, add, fail }
}

test("offline notices park machine probes while hidden or disconnected and wake once on route restoration", async () => {
  const h = createStoreHarness()
  const navigator = { onLine: true, connection: new EventTarget() }
  Object.assign(h.win, { navigator })
  try {
    const conn = await h.openDevice()
    conn.emitNotice({ type: "notice.offline", at: h.clock.now })
    expect(h.deadlines()).toEqual([3_000])
    h.page.setHidden(true)
    expect(await h.advance(60_000, 10)).toBe(0)
    navigator.onLine = false
    h.win.dispatchEvent(new Event("offline"))
    h.page.setHidden(false)
    expect(h.connections).toHaveLength(1)
    expect(h.deadlines()).toEqual([])
    navigator.onLine = true
    navigator.connection.dispatchEvent(new Event("change"))
    expect(h.connections).toHaveLength(2)
    h.win.dispatchEvent(new Event("online"))
    expect(h.connections).toHaveLength(2)
  } finally { h.store.dispose() }
  navigator.connection.dispatchEvent(new Event("change"))
  expect(h.connections).toHaveLength(2)
  expect(h.deadlines()).toEqual([])
})

describe("notification title scheduler", () => {
  test("parks a due retry behind eight occupied slots and serves it before later arrivals", async () => {
    const h = holdTitleReads()
    try {
      const conn = await h.openDevice()
      h.add(conn, 0)
      await h.fail(0)
      expect(h.deadlines()).toEqual([6_000])
      h.add(conn, 1, 8)
      expect(h.reads).toHaveLength(9)
      expect(await h.advance(5_000, 100)).toBe(0)
      expect(h.deadlines()).toEqual([])
      h.add(conn, 9)
      expect(h.reads).toHaveLength(9)
      const first = h.reads[1]!
      first.reply.resolve(h.sessionPayload(first.id, "Done"))
      await h.flushMicrotasks()
      expect(h.reads.slice(9).map((read) => read.id)).toEqual(["ses_0"])
      await h.fail(9)
      expect(h.reads[10]?.id).toBe("ses_9")
      expect(h.deadlines()).toEqual([])
      conn.emitNotice({ type: "notice.removed", ids: ["ntc_9"], total: 9 })
      expect(h.deadlines()).toEqual([16_000])
      expect(await h.advance(10_000)).toBe(1)
      expect(h.reads.slice(11).map((read) => read.id)).toEqual(["ses_0"])
    } finally {
      h.store.dispose()
    }
  })

  test("hands cancelled slots to waiting sessions in arrival order and ignores stale results", async () => {
    const h = holdTitleReads()
    try {
      const conn = await h.openDevice()
      h.add(conn, 1, 8)
      h.add(conn, 9)
      h.add(conn, 10)
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_11", "ses_9", 11)], total: 11 })
      expect(h.reads).toHaveLength(8)
      const first = h.reads[0]!
      conn.emitNotice({ type: "notice.removed", ids: [`ntc_${first.id.slice(4)}`], total: 10 })
      expect(first.signal.aborted).toBe(true)
      expect(h.reads[8]?.id).toBe("ses_9")
      first.reply.reject(new Error("cancelled"))
      await h.flushMicrotasks()
      expect(h.reads).toHaveLength(9)
      h.add(conn, 12)
      h.reads[8]!.reply.resolve(h.sessionPayload("ses_9", "Shared"))
      await h.flushMicrotasks()
      expect(h.reads.slice(9).map((read) => read.id)).toEqual(["ses_10"])
      expect(h.store.state().notifications.filter((n) => n.sessionTitle === "Shared")).toHaveLength(2)
      expect(h.deadlines()).toEqual([])
    } finally {
      h.store.dispose()
    }
  })

  test("retires delayed and active reads when session.list supplies the titles", async () => {
    const h = holdTitleReads()
    try {
      const conn = await h.openDevice()
      h.add(conn, 1, 2)
      await h.fail(0)
      expect(h.deadlines()).toEqual([6_000])
      h.sessionListData.push(...h.reads.map((read) => ({ id: read.id, title: "Listed", updatedAt: 2 })))
      h.store.searchSessions("Listed")
      expect(await h.advance(250)).toBe(1)
      expect(h.store.state().notifications.map((n) => n.sessionTitle)).toEqual(["Listed", "Listed"])
      expect(h.reads[1]!.signal.aborted).toBe(true)
      expect(h.deadlines()).toEqual([])
      await h.fail(1)
      expect(await h.advance(30_000)).toBe(0)
      expect(h.reads).toHaveLength(2)
    } finally {
      h.store.dispose()
    }
  })

  test("coalesces simultaneous failures into one capped backoff and retires the last removed retry", async () => {
    const h = holdTitleReads()
    try {
      const conn = await h.openDevice()
      h.add(conn, 1, 8)
      for (const delay of [5_000, 10_000, 20_000, 30_000, 30_000]) {
        const count = h.reads.length
        for (const read of h.reads.slice(-8)) read.reply.reject(new Error("temporary"))
        await h.flushMicrotasks()
        expect(h.deadlines()).toEqual([h.clock.now + delay])
        expect(await h.advance(delay - 1)).toBe(0)
        expect(h.reads).toHaveLength(count)
        expect(await h.advance(1)).toBe(1)
        expect(h.reads).toHaveLength(count + 8)
        expect(new Set(h.reads.slice(-8).map((read) => read.id)).size).toBe(8)
      }
      await h.fail(h.reads.length - 1)
      expect(h.deadlines()).toEqual([h.clock.now + 30_000])
      conn.emitNotice({ type: "notice.cleared" })
      expect(h.deadlines()).toEqual([])
      expect(await h.advance(30_000)).toBe(0)
    } finally {
      h.store.dispose()
    }
  })

  for (const transition of ["reconnecting", "disconnect", "dispose"]) {
    test(`cancels reads and the retry timer on ${transition}`, async () => {
      const h = holdTitleReads()
      try {
        const conn = await h.openDevice()
        h.add(conn, 1, 2)
        await h.fail(0)
        expect(h.deadlines()).toEqual([6_000])
        if (transition === "reconnecting") conn.setStatus({ kind: "reconnecting", attempt: 1, delayMs: 500 })
        if (transition === "disconnect") h.store.disconnect()
        if (transition === "dispose") h.store.dispose()
        expect(h.reads[1]!.signal.aborted).toBe(true)
        expect(h.deadlines()).toEqual([])
        await h.fail(1)
        expect(await h.advance(30_000)).toBe(0)
        expect(h.reads).toHaveLength(2)
      } finally {
        h.store.dispose()
      }
    })
  }
})

describe("store notification title retention (Section 3.1)", () => {
  test("prunes notificationTitles on notice.removed, notice.cleared, replaceSynced, local dismissal, and NOTICE_WINDOW eviction", async () => {
    const getCount = new Map<string, number>()
    const titles = new Map<string, string>([
      ["ses_removed", "Removed v1"],
      ["ses_cleared", "Cleared v1"],
      ["ses_replaced", "Replaced v1"],
      ["ses_evict_0", "Evicted v1"],
    ])
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation === "session.get" && call.request.sessionID) {
          const id = call.request.sessionID
          getCount.set(id, (getCount.get(id) ?? 0) + 1)
          return h.sessionPayload(id, titles.get(id) ?? `Title ${id}`)
        }
        return undefined
      },
    })
    try {
      const conn = await h.openDevice()

      // 1. notice.removed prunes removed sessionID so a later notice fetches fresh title.
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_1", "ses_removed", 10)], total: 1 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_removed")).toBe(1)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBe("Removed v1")
      conn.emitNotice({ type: "notice.removed", ids: ["ntc_1"], total: 0 })
      await h.flushMicrotasks()
      titles.set("ses_removed", "Removed v2")
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_2", "ses_removed", 20)], total: 1 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_removed")).toBe(2)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_2")?.sessionTitle).toBe("Removed v2")

      // 2. notice.cleared prunes synced titles.
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_3", "ses_cleared", 30)], total: 2 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_cleared")).toBe(1)
      conn.emitNotice({ type: "notice.cleared" })
      await h.flushMicrotasks()
      titles.set("ses_cleared", "Cleared v2")
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_4", "ses_cleared", 40)], total: 1 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_cleared")).toBe(2)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_4")?.sessionTitle).toBe("Cleared v2")

      // 3. replaceSynced via reloadNotifications prunes titles not in the replacement page.
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_5", "ses_replaced", 50)], total: 2 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_replaced")).toBe(1)
      await h.store.reloadNotifications()
      await h.flushMicrotasks()
      titles.set("ses_replaced", "Replaced v2")
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_6", "ses_replaced", 60)], total: 1 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_replaced")).toBe(2)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_6")?.sessionTitle).toBe("Replaced v2")

      // 4. Local dismissal via readNotification prunes local notice session titles.
      h.delivery.deliver("approval-requested", { sessionID: "ses_local" })
      conn.emitNotice({ type: "notice.cleared" })
      await h.flushMicrotasks()
      const localEntry = h.store.state().notifications.find((n) => n.sessionID === "ses_local")!
      expect(localEntry).toBeDefined()
      titles.set("ses_local", "Local v1")
      await h.store.readNotification(localEntry.id)
      await h.flushMicrotasks()
      const countBefore = getCount.get("ses_local") ?? 0
      titles.set("ses_local", "Local v2")
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_7", "ses_local", 70)], total: 1 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_local")).toBe(countBefore + 1)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_7")?.sessionTitle).toBe("Local v2")

      // 5. NOTICE_WINDOW eviction prunes oldest evicted sessionIDs.
      conn.emitNotice({ type: "notice.cleared" })
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_100", "ses_evict_0", 100)], total: 1 })
      await h.flushMicrotasks()
      expect(getCount.get("ses_evict_0")).toBe(1)
      const batch: RemoteNotice[] = []
      for (let index = 1; index <= NOTICE_WINDOW + 5; index += 1) {
        batch.push(notice(`ntc_${100 + index}`, `ses_win_${index}`, 100 + index))
      }
      conn.emitNotice({ type: "notice.added", notices: batch, total: batch.length + 1 })
      await h.flushMicrotasks()
      expect(h.store.state().notifications.some((n) => n.sessionID === "ses_evict_0")).toBe(false)
      titles.set("ses_evict_0", "Evicted v2")
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_999", "ses_evict_0", 9_999)], total: batch.length + 2 })
      await new Promise<void>((resolve) => setImmediate(resolve))
      expect(h.store.state().notifications.filter((n) => n.sessionTitle !== undefined)).toHaveLength(NOTICE_WINDOW)
      expect(getCount.get("ses_evict_0")).toBe(2)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_999")?.sessionTitle).toBe("Evicted v2")
      for (let batch = 0; batch < 20; batch++) {
        const notices = Array.from({ length: 100 }, (_, offset) => {
          const index = 10_000 + batch * 100 + offset
          return notice(`ntc_${index}`, `ses_churn_${index}`, index)
        })
        conn.emitNotice({ type: "notice.added", notices, total: 100 * (batch + 1) })
        await new Promise<void>((resolve) => setImmediate(resolve))
        expect(h.store.state().notifications.length).toBeLessThanOrEqual(NOTICE_WINDOW)
        expect(h.store.state().notifications.every((n) => n.sessionTitle !== undefined)).toBe(true)
        if (batch % 5 === 4) {
          conn.emitNotice({ type: "notice.cleared" })
          expect(h.store.state().notifications).toHaveLength(0)
          const id = notices.at(-1)!.sessionID!
          const calls = getCount.get(id) ?? 0
          expect(calls).toBeGreaterThan(0)
          conn.emitNotice({ type: "notice.added", notices: [notice(`ntc_${20_000 + batch}`, id, 20_000 + batch)], total: 1 })
          await h.flushMicrotasks()
          expect(getCount.get(id)).toBe(calls + 1)
          conn.emitNotice({ type: "notice.cleared" })
        }
      }
    } finally {
      h.store.dispose()
    }
  })

  test("unconditionally clears notificationTitles and aborts in-flight reads in endAlerts(true) when retaining machine-offline", async () => {
    const held = new Map<string, { readonly reply: Deferred<RemoteRequestOutcome>; readonly signal?: AbortSignal }>()
    const getCount = new Map<string, number>()
    let titleVersion = 1
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation !== "session.get" || !call.request.sessionID) return undefined
        const id = call.request.sessionID
        getCount.set(id, (getCount.get(id) ?? 0) + 1)
        if (id === "ses_inflight" && getCount.get(id) === 1) {
          const reply = deferred<RemoteRequestOutcome>()
          held.set(id, { reply, signal: call.request.signal })
          return reply.promise
        }
        return h.sessionPayload(id, `${id}-v${titleVersion}`)
      },
    })
    try {
      const conn = await h.openDevice("dev_1")
      conn.emitNotice({
        type: "notice.added",
        notices: [notice("ntc_1", "ses_cached", 10), notice("ntc_2", "ses_inflight", 20)],
        total: 2,
      })
      await h.flushMicrotasks()
      expect(getCount.get("ses_cached")).toBe(1)
      expect(getCount.get("ses_inflight")).toBe(1)
      expect(held.get("ses_inflight")?.signal?.aborted).toBe(false)

      // Machine goes offline -> endAlerts(true) retains machine-offline notice only.
      conn.emitNotice({ type: "notice.offline", at: 5_000 })
      await h.flushMicrotasks()
      expect(h.store.state().notifications.map((n) => n.category)).toEqual(["machine-offline"])
      expect(held.get("ses_inflight")?.signal?.aborted).toBe(true)

      // Late resolution of pre-offline read must not repopulate cache.
      held.get("ses_inflight")?.reply.resolve(h.sessionPayload("ses_inflight", "Stale Offline Title"))
      await h.flushMicrotasks()

      titleVersion = 2
      const reconnected = await h.openDevice("dev_1")
      reconnected.emitNotice({
        type: "notice.added",
        notices: [notice("ntc_3", "ses_cached", 30), notice("ntc_4", "ses_inflight", 40)],
        total: 2,
      })
      await h.flushMicrotasks()
      expect(getCount.get("ses_cached")).toBe(2)
      expect(getCount.get("ses_inflight")).toBe(2)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_3")?.sessionTitle).toBe("ses_cached-v2")
      expect(h.store.state().notifications.find((n) => n.id === "ntc_4")?.sessionTitle).toBe("ses_inflight-v2")
    } finally {
      h.store.dispose()
    }
  })

  test("retries transient session.get failures after backoff, keeps not_found terminal until reconnect, and retries on reconnect", async () => {
    const counts = new Map<string, number>()
    let missingExists = false
    let transientHealthy = false
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation !== "session.get" || !call.request.sessionID) return undefined
        const id = call.request.sessionID
        counts.set(id, (counts.get(id) ?? 0) + 1)
        if (id === "ses_transient") {
          if (!transientHealthy) return { status: "unavailable", reason: "in-flight-limit" }
          return h.sessionPayload(id, "Recovered Title")
        }
        if (id === "ses_missing") {
          if (!missingExists) return { status: "failed", error: { code: "not_found", message: "No such session" } }
          return h.sessionPayload(id, "Recreated Title")
        }
        return undefined
      },
    })
    try {
      const conn = await h.openDevice()
      conn.emitNotice({
        type: "notice.added",
        notices: [notice("ntc_1", "ses_transient", 10), notice("ntc_2", "ses_missing", 20)],
        total: 2,
      })
      await h.flushMicrotasks()
      expect(counts.get("ses_transient")).toBe(1)
      expect(counts.get("ses_missing")).toBe(1)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBeUndefined()
      expect(h.store.state().notifications.find((n) => n.id === "ntc_2")?.sessionTitle).toBeUndefined()

      // Before backoff expires, no immediate retry loop.
      await h.advance(1_000)
      expect(counts.get("ses_transient")).toBe(1)
      expect(counts.get("ses_missing")).toBe(1)

      // After backoff expires, transient failure retries and resolves; not_found stays terminal.
      transientHealthy = true
      await h.advance(5_000)
      expect(counts.get("ses_transient")).toBe(2)
      expect(counts.get("ses_missing")).toBe(1)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBe("Recovered Title")

      // Reconnecting clears terminal/retry entries and re-triggers lookup once open.
      missingExists = true
      conn.setStatus({ kind: "closed", code: 1006, reason: "lost", retryable: true })
      await h.flushMicrotasks()
      conn.setStatus({ kind: "open" })
      await h.flushMicrotasks()
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_3", "ses_missing", 30)], total: 1 })
      await h.flushMicrotasks()
      expect(counts.get("ses_missing")).toBe(2)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_3")?.sessionTitle).toBe("Recreated Title")
    } finally {
      h.store.dispose()
    }
  })

  test("deduplicates concurrent lookups explicitly and blocks stale pre-clear responses from corrupting newer in-flight reads", async () => {
    const inflight: { readonly reply: Deferred<RemoteRequestOutcome>; readonly signal?: AbortSignal }[] = []
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation !== "session.get" || call.request.sessionID !== "ses_race") return undefined
        const reply = deferred<RemoteRequestOutcome>()
        inflight.push({ reply, signal: call.request.signal })
        return reply.promise
      },
    })
    try {
      const conn = await h.openDevice()
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_1", "ses_race", 10)], total: 1 })
      await h.flushMicrotasks()
      expect(inflight).toHaveLength(1)

      // A second notice for the same session while #1 is in flight must NOT dispatch a duplicate read.
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_2", "ses_race", 20)], total: 2 })
      await h.flushMicrotasks()
      expect(inflight).toHaveLength(1)

      // Clear synced notices -> advances epoch and aborts #1.
      conn.emitNotice({ type: "notice.cleared" })
      await h.flushMicrotasks()
      expect(inflight[0]!.signal?.aborted).toBe(true)

      // New notice starts read #2 on the new epoch.
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_3", "ses_race", 30)], total: 1 })
      await h.flushMicrotasks()
      expect(inflight).toHaveLength(2)
      expect(inflight[1]!.signal?.aborted).toBe(false)

      // Late completion of #1 must be ignored and MUST NOT delete #2 from activeNoticeTitleReads.
      inflight[0]!.reply.resolve(h.sessionPayload("ses_race", "Stale Title"))
      await h.flushMicrotasks()
      expect(h.store.state().notifications.find((n) => n.id === "ntc_3")?.sessionTitle).toBeUndefined()

      // Another notice while #2 is still in flight proves #2 is still tracked (no #3 dispatched).
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_4", "ses_race", 40)], total: 2 })
      await h.flushMicrotasks()
      expect(inflight).toHaveLength(2)

      // Resolving #2 updates retained notifications cleanly.
      inflight[1]!.reply.resolve(h.sessionPayload("ses_race", "Fresh Title"))
      await h.flushMicrotasks()
      expect(h.store.state().notifications.map((n) => n.sessionTitle)).toEqual(["Fresh Title", "Fresh Title"])
    } finally {
      h.store.dispose()
    }
  })

  test("syncs session renames and deletions into notificationTitles and retained notifications", async () => {
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation === "session.get" && call.request.sessionID === "ses_a") return h.sessionPayload("ses_a", "Original Name")
        return undefined
      },
    })
    try {
      const conn = await h.openDevice()
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_1", "ses_a", 10)], total: 1 })
      await h.flushMicrotasks()
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBe("Original Name")

      // Rename via live session.renamed event updates retained notification and cached title.
      await h.store.selectSession("ses_a")
      await h.flushMicrotasks()
      conn.emitEvents("ses_a", [
        { id: "evt_1", type: "session.renamed", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: { title: "Live Renamed" } },
      ])
      await h.advance(1)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBe("Live Renamed")

      // Rename via session.list refresh updates retained notifications as well.
      h.sessionListData.splice(0, h.sessionListData.length, { id: "ses_a", title: "List Renamed", updatedAt: 2 })
      h.store.refreshSessions()
      await h.flushMicrotasks()
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBe("List Renamed")
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_2", "ses_a", 20)], total: 2 })
      await h.flushMicrotasks()
      expect(h.store.state().notifications.find((n) => n.id === "ntc_2")?.sessionTitle).toBe("List Renamed")

      // Live session.deleted invalidates cached title and clears retained notification title.
      conn.emitEvents("ses_a", [
        { id: "evt_2", type: "session.deleted", durable: { aggregateID: "ses_a", seq: 2, version: 1 }, data: {} },
      ])
      await h.advance(1)
      expect(h.store.state().notifications.find((n) => n.id === "ntc_1")?.sessionTitle).toBeUndefined()
      expect(h.store.state().notifications.find((n) => n.id === "ntc_2")?.sessionTitle).toBeUndefined()
    } finally {
      h.store.dispose()
    }
  })
})

describe("browser-side memory & listener bounds (Section 3.4)", () => {
  test("officeVisibility binds to injected pageDocument and cleans up on dispose", async () => {
    const h = createStoreHarness()
    try {
      await h.openDevice()
      await h.store.selectSession("ses_team")
      await h.flushMicrotasks()
      h.store.watchTeam(true)
      await h.flushMicrotasks()
      h.store.watchFamilyActivity(true)
      await h.flushMicrotasks()

      expect(h.page.listeners.get("visibilitychange")).toBe(1)
      const activityBefore = h.calls.filter((call) => call.operation === "session.family.activity").length
      h.page.setHidden(true)
      await h.flushMicrotasks()
      h.page.setHidden(false)
      await h.flushMicrotasks()
      expect(h.calls.filter((call) => call.operation === "session.family.activity").length).toBeGreaterThan(activityBefore)

      h.store.dispose()
      expect(h.page.listeners.get("visibilitychange")).toBeUndefined()
    } finally {
      h.store.dispose()
    }
  })

  test("caps confirmedModelSwitches to 64 LRU entries and resets on device switch, disconnect, and dispose", async () => {
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation === "session.switchModel" || call.operation === "session.prompt") return { status: "ok", value: { data: {} } }
        return undefined
      },
    })
    try {
      await h.openDevice("dev_1")
      for (let index = 0; index < 70; index += 1) {
        const sessionID = `ses_m_${index}`
        await h.store.selectSession(sessionID)
        await h.flushMicrotasks()
        await h.store.sendPrompt({
          text: `msg ${index}`,
          delivery: "steer",
          model: { providerID: "prov", id: `model_${index}` },
          forceModelSwitch: true,
        })
        await h.flushMicrotasks()
      }
      const switches = h.store.state().confirmedModelSwitches ?? {}
      expect(Object.keys(switches)).toHaveLength(64)
      expect(switches.ses_m_0).toBeUndefined()
      expect(switches.ses_m_5).toBeUndefined()
      expect(switches.ses_m_6).toBeDefined()
      expect(switches.ses_m_69).toBeDefined()

      // Device switch clears confirmedModelSwitches.
      await h.openDevice("dev_2")
      expect(h.store.state().confirmedModelSwitches).toEqual({})

      await h.store.selectSession("ses_d2")
      await h.flushMicrotasks()
      await h.store.sendPrompt({
        text: "hello",
        delivery: "steer",
        model: { providerID: "prov", id: "model_x" },
        forceModelSwitch: true,
      })
      await h.flushMicrotasks()
      expect(h.store.state().confirmedModelSwitches?.ses_d2).toBeDefined()

      // Disconnect clears confirmedModelSwitches.
      h.store.disconnect()
      expect(h.store.state().confirmedModelSwitches).toEqual({})
    } finally {
      h.store.dispose()
    }
  })

  test("a compacted Session keeps its newest replies readable, bounds the loaded rows and starts no second row for late text of an unloaded reply", async () => {
    const coveredMessages = [
      ...Array.from({ length: 600 }, (_, index) => ({
        type: "assistant",
        id: `msg_old_${index}`,
        time: { created: index + 1, completed: index + 1 },
        parts: [],
      })),
      {
        type: "compaction",
        id: "cmp_1",
        status: "completed",
        boundary: { messageID: "msg_old_599" },
        summary: "Compacted history",
        time: { created: 1000, completed: 1000 },
      },
    ]
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation === "session.snapshot" && call.request.sessionID === "ses_seal") {
          return {
            status: "ok",
            value: {
              data: {
                sourceEpoch: "epoch_1",
                session: {
                  id: "ses_seal",
                  title: "Seal",
                  projectID: "prj_1",
                  scope: "bound",
                  cost: 0,
                  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
                  location: { directory: "/work" },
                  time: { created: 1, updated: 1 },
                },
                messages: coveredMessages,
                watermark: { seq: 1, aggregateID: "ses_seal" },
              },
            },
          }
        }
        return undefined
      },
    })
    try {
      const conn = await h.openDevice()
      await h.store.selectSession("ses_seal")
      await h.flushMicrotasks()

      const loaded = () => h.store.state().view?.messages.map((message) => message.id) ?? []
      expect(loaded()).toContain("msg_old_599")
      expect(loaded()).not.toContain("msg_old_0")
      expect(loaded().length).toBeLessThanOrEqual(200)
      const before = loaded()
      conn.emitEvents("ses_seal", [
        { type: "session.text.delta", data: { assistantMessageID: "msg_old_300", ordinal: 0, delta: "late" } },
      ])
      await h.advance(50)
      expect(loaded()).toEqual(before)
      conn.emitEvents("ses_seal", [
        { type: "session.text.delta", data: { assistantMessageID: "msg_new", ordinal: 0, delta: "accepted" } },
      ])
      await h.advance(50)
      expect(loaded()).toContain("msg_new")
    } finally {
      h.store.dispose()
    }
  })

  test("maps agent_unavailable notice and consent reads to offline reconnect state without a notice banner while keeping genuine notice errors visible", async () => {
    const offline = createStoreHarness({
      request: (call) => {
        if (
          call.operation === "notice.subscribe" ||
          call.operation === "notice.list" ||
          call.operation === "notice.read" ||
          call.operation === "workspace.list" ||
          call.operation === "telemetry.consent.get"
        ) {
          return { status: "failed", error: { code: "agent_unavailable", message: "No local agent is connected" } }
        }
        return undefined
      },
    })
    try {
      await offline.openDevice("dev_1")
      await offline.flushMicrotasks()

      expect(offline.store.state().connection.kind).toBe("offline")
      const detail = connectionDetail(offline.store.state().connection)
      expect(detail?.showReconnect).toBe(true)
      expect(detail?.title).toContain("is not reachable")
      expect(detail?.body).toContain("Reconnect after it is back online.")
      expect(offline.store.state().notice).toBeUndefined()
      expect(offline.store.state().telemetryConsent.error).toBeUndefined()
      expect(offline.store.state().noticeSync.status).toBe("idle")

      await offline.store.readNotification("ntc_1")
      await offline.flushMicrotasks()
      expect(offline.store.state().connection.kind).toBe("offline")
      expect(offline.store.state().notice).toBeUndefined()
    } finally {
      offline.store.dispose()
    }

    let failListOffline = false
    const pagination = createStoreHarness({
      request: (call) => {
        if (call.operation === "notice.subscribe") {
          return {
            status: "ok",
            value: {
              notices: [{ id: "ntc_10", category: "agent-completed", createdAt: 1000, sessionID: "ses_1" }],
              total: 2,
              unavailable: false,
            },
          }
        }
        if (call.operation === "notice.list" && failListOffline) {
          return { status: "failed", error: { code: "agent_unavailable", message: "No local agent is connected" } }
        }
        return undefined
      },
    })
    try {
      await pagination.openDevice("dev_1")
      await pagination.flushMicrotasks()
      failListOffline = true
      await pagination.store.loadMoreNotifications()
      await pagination.flushMicrotasks()

      expect(pagination.store.state().connection.kind).toBe("offline")
      expect(connectionDetail(pagination.store.state().connection)?.showReconnect).toBe(true)
      expect(pagination.store.state().notice).toBeUndefined()
      expect(pagination.store.state().noticeSync.loadingMore).toBe(false)
    } finally {
      pagination.store.dispose()
    }

    const genuine = createStoreHarness({
      request: (call) => {
        if (call.operation === "notice.subscribe") {
          return { status: "failed", error: { code: "internal_error", message: "Notice store down" } }
        }
        if (call.operation === "notice.read") {
          return { status: "failed", error: { code: "forbidden", message: "Notice denied" } }
        }
        return undefined
      },
    })
    try {
      await genuine.openDevice("dev_1")
      await genuine.flushMicrotasks()

      expect(genuine.store.state().connection.kind).toBe("connected")
      expect(genuine.store.state().notice).toContain("Notice store down")
      expect(genuine.store.state().noticeSync.status).toBe("error")
      expect(genuine.store.state().noticeSync.message).toContain("Notice store down")

      await genuine.store.readNotification("ntc_1")
      await genuine.flushMicrotasks()
      expect(genuine.store.state().notice).toContain("Notice denied")
    } finally {
      genuine.store.dispose()
    }
  })

  test("preserves active deviceID on subscribe, loadMore, and live notices without adding it to offline notices", async () => {
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation === "notice.subscribe") {
          return {
            status: "ok",
            value: { notices: [notice("ntc_2", "ses_a", 20)], total: 2, unavailable: false },
          }
        }
        if (call.operation === "notice.list") {
          return {
            status: "ok",
            value: { notices: [notice("ntc_1", "ses_a", 10)], total: 2, unavailable: false },
          }
        }
        return undefined
      },
    })
    try {
      const conn = await h.openDevice("dev_1")
      await h.store.loadMoreNotifications()
      await h.flushMicrotasks()
      conn.emitNotice({ type: "notice.added", notices: [notice("ntc_3", "ses_a", 30)], total: 3 })
      await h.flushMicrotasks()
      const synced = h.store.state().notifications
      expect(synced.find((entry) => entry.id === "ntc_2")?.deviceID).toBe("dev_1")
      expect(synced.find((entry) => entry.id === "ntc_1")?.deviceID).toBe("dev_1")
      expect(synced.find((entry) => entry.id === "ntc_3")?.deviceID).toBe("dev_1")
      conn.emitNotice({ type: "notice.offline", at: 40 })
      await h.flushMicrotasks()
      const offlineEntries = h.store.state().notifications
      expect(offlineEntries.find((entry) => entry.category === "machine-offline")?.deviceID).toBeUndefined()
    } finally {
      h.store.dispose()
    }
  })

  test("ignores a pending guardrail status read from a superseded session selection after switching to a valid session", async () => {
    const statusReplyA = deferred<RemoteRequestOutcome>()
    const guardrailStatus = (rootSessionID: string, requestID: string, created: number, reply: "once" | "reject"): RemoteRequestOutcome => ({
      status: "ok",
      value: {
        data: {
          rootSessionID,
          customRules: 0,
          approvals: 0,
          blocked: 0,
          counters: [],
          invalidFiles: [],
          decisions: [{ sessionID: rootSessionID, requestID, created, reply }],
        },
      },
    })
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation === "session.guardrail.status" && call.request.sessionID === "ses_a") {
          return statusReplyA.promise
        }
        if (call.operation === "session.guardrail.status" && call.request.sessionID === "ses_b") {
          return guardrailStatus("ses_b", "grq_b", 2, "once")
        }
        return undefined
      },
    })
    const openingA: { promise?: Promise<void> } = {}
    try {
      await h.openDevice("dev_1")
      openingA.promise = h.store.selectSession("ses_a")
      await h.flushMicrotasks()
      expect(h.store.state().activeSessionID).toBe("ses_a")
      expect(h.store.state().view?.id).toBe("ses_a")
      expect(h.calls.some((call) => call.operation === "session.guardrail.status" && call.request.sessionID === "ses_a")).toBe(true)

      await h.store.selectSession("ses_b")
      await h.flushMicrotasks()
      expect(h.store.state().activeSessionID).toBe("ses_b")
      expect(h.store.state().view?.id).toBe("ses_b")
      expect(h.store.state().view?.guardrailDecisions?.map((entry) => ({ sessionID: entry.sessionID, requestID: entry.requestID, reply: entry.reply }))).toEqual([
        { sessionID: "ses_b", requestID: "grq_b", reply: "once" },
      ])

      statusReplyA.resolve(guardrailStatus("ses_a", "grq_a", 1, "reject"))
      await openingA.promise
      await h.flushMicrotasks()

      expect(h.store.state().activeSessionID).toBe("ses_b")
      expect(h.store.state().view?.id).toBe("ses_b")
      expect(h.store.state().view?.guardrailDecisions?.map((entry) => ({ sessionID: entry.sessionID, requestID: entry.requestID, reply: entry.reply }))).toEqual([
        { sessionID: "ses_b", requestID: "grq_b", reply: "once" },
      ])
    } finally {
      statusReplyA.resolve(guardrailStatus("ses_a", "grq_a", 1, "reject"))
      await openingA.promise?.catch(() => undefined)
      h.store.dispose()
    }
  })
})

describe("a reply being written stays complete for a browser that connects in the middle of it", () => {
  const live = (text: string, extra: Record<string, unknown> = {}) => ({
    type: "assistant",
    id: "msg_live",
    time: { created: 1 },
    content: [
      { type: "reasoning", text: "" },
      { type: "text", text: "" },
      { type: "tool", id: "call_input", name: "write", state: { status: "streaming", input: "" } },
      { type: "tool", id: "call_run", name: "shell", state: { status: "running", input: { command: "ls" }, content: [], structured: {} } },
    ],
    metadata: { "ycoding.live": { text: { "0": text }, ...extra } },
  })
  const delta = (kind: "text" | "reasoning", offset: number | undefined, value: string) => ({
    type: `session.${kind}.delta`,
    ...(offset === undefined ? {} : { metadata: { "ycoding.offset": offset } }),
    data: { assistantMessageID: "msg_live", ordinal: 0, delta: value },
  })

  async function open(rows: () => unknown) {
    let reads = 0
    const h = createStoreHarness({
      request: (call) => {
        if (call.operation !== "session.snapshot" || call.request.sessionID !== "ses_live") return undefined
        reads += 1
        return {
          status: "ok",
          value: {
            data: {
              sourceEpoch: "epoch_1",
              session: {
                id: "ses_live", title: "Live", projectID: "prj_1", scope: "bound", cost: 0,
                tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
                location: { directory: "/work" }, time: { created: 1, updated: 1 },
              },
              messages: [rows()],
              watermark: { seq: 1, aggregateID: "ses_live" },
            },
          },
        }
      },
    })
    const connection = await h.openDevice()
    await h.store.selectSession("ses_live")
    await h.flushMicrotasks()
    const part = (kind: string, callID?: string) => {
      const message = h.store.state().view?.messages.find((item) => item.id === "msg_live")
      const found = message?.kind === "assistant"
        ? message.parts.find((item) => item.kind === kind && (callID === undefined || item.kind === "tool" && item.callID === callID))
        : undefined
      return found as { text?: string; inputText?: string; content?: readonly unknown[] } | undefined
    }
    const send = async (...events: unknown[]) => {
      connection.emitEvents("ses_live", events)
      await h.advance(50)
    }
    return { h, send, part, reads: () => reads }
  }

  test("opening it shows everything written so far, and later words continue it without repeating any", async () => {
    const { h, send, part } = await open(() => live("one two ", {
      reasoning: { "0": "think " },
      tool: { call_input: { input: '{"path":' }, call_run: { content: [{ type: "text", text: "line 1\n" }], structured: {} } },
    }))
    try {
      expect(part("text")?.text).toBe("one two ")
      expect(part("reasoning")?.text).toBe("think ")
      expect(part("tool", "call_input")?.inputText).toBe('{"path":')
      expect(JSON.stringify(part("tool", "call_run")?.content)).toContain("line 1")
      await send(delta("text", 4, "two "), delta("text", 4, "two three "), delta("text", 14, "four "), delta("reasoning", 6, "more"), {
        type: "session.tool.input.delta",
        metadata: { "ycoding.offset": 8 },
        data: { assistantMessageID: "msg_live", callID: "call_input", delta: '"a"}' },
      })
      expect(part("text")?.text).toBe("one two three four ")
      expect(part("reasoning")?.text).toBe("think more")
      expect(part("tool", "call_input")?.inputText).toBe('{"path":"a"}')
      await send({ type: "session.text.ended", durable: { seq: 2, aggregateID: "ses_live" }, data: { assistantMessageID: "msg_live", ordinal: 0, text: "one two three four five" } })
      expect(part("text")?.text).toBe("one two three four five")
    } finally {
      h.store.dispose()
    }
  })

  test("a delta that starts past the end is not shown, the Session is read again and nothing is lost", async () => {
    let written = "one "
    const { h, send, part, reads } = await open(() => live(written))
    try {
      const opened = reads()
      written = "one two three "
      await send(delta("text", 8, "three "))
      await h.advance(2_500)
      await h.flushMicrotasks()
      expect(reads()).toBe(opened + 1)
      expect(part("text")?.text).toBe("one two three ")
      await send(delta("text", 14, "four"))
      expect(part("text")?.text).toBe("one two three four")
      expect(reads()).toBe(opened + 1)
    } finally {
      h.store.dispose()
    }
  })

  test("an older service, which sends no positions and no written text, is followed as before", async () => {
    const { h, send, part, reads } = await open(() => ({ type: "assistant", id: "msg_live", time: { created: 1 }, content: [
      { type: "text", text: "" },
      { type: "tool", id: "call_run", name: "shell", state: { status: "running", input: { command: "ls" }, content: [], structured: {} } },
    ] }))
    try {
      const opened = reads()
      await send(delta("text", undefined, "new "), delta("text", undefined, "new "))
      expect(part("text")?.text).toBe("new new ")
      expect(reads()).toBe(opened)
      await send({ type: "session.tool.progress", data: { assistantMessageID: "msg_live", callID: "call_run", content: [{ type: "text", text: "line 2" }], structured: {} } })
      expect(JSON.stringify(part("tool", "call_run")?.content)).toContain("line 2")
    } finally {
      h.store.dispose()
    }
  })

  test("reading the Session again keeps the longer of what is shown and what was read", async () => {
    let written = "one two "
    const { h, send, part } = await open(() => live(written))
    try {
      await send(delta("text", 8, "three "))
      written = "one two "
      await h.store.reloadMessages()
      await h.flushMicrotasks()
      expect(part("text")?.text).toBe("one two three ")
      written = "one two three four "
      await h.store.reloadMessages()
      await h.flushMicrotasks()
      expect(part("text")?.text).toBe("one two three four ")
    } finally {
      h.store.dispose()
    }
  })
})
