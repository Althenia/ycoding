import { expect, test } from "bun:test"
import {
  ConnectorNoticePageSchema,
  ResultSchema,
  TypedPayloadSchema,
  create,
  encodeStrict,
} from "@ycoding-ai/remote"
import {
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
} from "../../../shared/src/protocol/v5/moq"
import { createRemoteHttp } from "./http"
import { createRemoteStore } from "./store"
import { createRemoteTransport } from "./transport"
import { BinarySocket, fixtureSession, fixtureSnapshot, fixtureSourceEpoch } from "../../test/wire-peer"

class VisibilitySignals extends EventTarget {
  hidden = false
  readonly listeners = new Map<string, number>()

  override addEventListener(
    type: string,
    callback: EventListenerOrEventListenerObject | null,
    options?: boolean | AddEventListenerOptions,
  ) {
    this.listeners.set(type, (this.listeners.get(type) ?? 0) + 1)
    super.addEventListener(type, callback, options)
  }

  override removeEventListener(
    type: string,
    callback: EventListenerOrEventListenerObject | null,
    options?: boolean | AddEventListenerOptions,
  ) {
    const next = Math.max(0, (this.listeners.get(type) ?? 0) - 1)
    if (next === 0) this.listeners.delete(type)
    if (next > 0) this.listeners.set(type, next)
    super.removeEventListener(type, callback, options)
  }

  setHidden(hidden: boolean) {
    this.hidden = hidden
    this.dispatchEvent(new Event("visibilitychange"))
  }
}

function storeTracksFixture() {
  const page = new VisibilitySignals()
  const net = new VisibilitySignals()
  const sockets: BinarySocket[] = []
  const clock = { now: 1_000 }
  const tasks: { readonly at: number; readonly callback: () => void; cancelled: boolean }[] = []
  const schedule = (callback: () => void, ms: number) => {
    const task = { at: clock.now + ms, callback, cancelled: false }
    tasks.push(task)
    return () => {
      task.cancelled = true
    }
  }
  const flushMicrotasks = async (rounds = 8) => {
    for (let index = 0; index < rounds; index++) await Promise.resolve()
  }
  const advance = async (ms: number) => {
    const end = clock.now + ms
    for (;;) {
      const next = tasks
        .filter((task) => !task.cancelled && task.at <= end)
        .sort((left, right) => left.at - right.at)[0]
      if (!next) break
      next.cancelled = true
      clock.now = next.at
      next.callback()
      sockets.forEach((socket) => socket.flush())
      await flushMicrotasks()
    }
    clock.now = end
    sockets.forEach((socket) => socket.flush())
    await flushMicrotasks()
  }
  const snapshotCounts = new Map<string, number>()
  const store = createRemoteStore({
    http: createRemoteHttp(),
    batchMs: 0,
    now: () => clock.now,
    monotonicNow: () => clock.now,
    schedule,
    document: page,
    window: net,
    createTransport: (_deviceID, handlers, fence) =>
      createRemoteTransport({
        url: "wss://fixture.invalid/moq/v5/client",
        ...fence,
        handlers,
        document: page,
        window: net,
        now: () => clock.now,
        schedule,
        resetDelayMs: 50,
        random: () => 0,
        pingIntervalMs: 600_000,
        createSocket: () => {
          const socket = new BinarySocket(
            () => clock.now,
            (request, dispatch, peer) => {
              if (request.operation === "workspace.list") {
                peer.result(dispatch, { data: [] })
                return
              }
              if (request.operation === "session.list") {
                peer.result(dispatch, {
                  data: { data: [fixtureSession("ses_a"), fixtureSession("ses_b")], cursor: {} },
                })
                return
              }
              if (request.operation === "session.status") {
                peer.result(dispatch, { running: [], attention: [] })
                return
              }
              if (request.operation === "session.get" && request.sessionID) {
                peer.result(dispatch, { data: fixtureSession(request.sessionID) })
                return
              }
              if (request.operation === "session.snapshot" && request.sessionID) {
                snapshotCounts.set(request.sessionID, (snapshotCounts.get(request.sessionID) ?? 0) + 1)
                peer.result(dispatch, fixtureSnapshot(request.sessionID))
                return
              }
              if (request.operation === "session.log" && request.sessionID) {
                const sub = `log_${dispatch.requestID}`
                peer.result(dispatch, { subscription_id: sub })
                peer.log(request.sessionID, sub, [], 0)
                return
              }
              if (request.operation === "session.autonomy.get") {
                peer.result(dispatch, {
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
                })
                return
              }
              if (request.operation === "session.compaction.list") {
                peer.result(dispatch, {
                  data: { data: [], truncated: false, completedBefore: 0, completedCount: 0, totalSavedTokens: 0 },
                })
                return
              }
              if (request.operation === "telemetry.consent.get") {
                peer.result(dispatch, { data: { noticeVersion: 1 } })
                return
              }
              if (request.operation === "notice.subscribe") {
                peer.body({
                  case: "result",
                  value: create(ResultSchema, {
                    requestId: dispatch.requestID,
                    operationId: dispatch.operation.operationId,
                    settlement: dispatch.operation.settlement,
                    outcome: {
                      case: "success",
                      value: create(TypedPayloadSchema, {
                        typeName: ConnectorNoticePageSchema.typeName,
                        payload: encodeStrict(
                          ConnectorNoticePageSchema,
                          create(ConnectorNoticePageSchema, {
                            notice: { kind: { case: "added", value: { notices: [], total: 0n } } },
                            unavailable: false,
                          }),
                        ),
                      }),
                    },
                  }),
                })
                return
              }
              if (request.operation === "session.guardrail.status" && request.sessionID) {
                peer.result(dispatch, {
                  data: {
                    rootSessionID: request.sessionID,
                    profile: "standard",
                    customRules: 0,
                    approvals: 0,
                    blocked: 0,
                    counters: [],
                    invalidFiles: [],
                    decisions: [],
                  },
                })
                return
              }
              if (
                request.operation === "session.pending.list" ||
                request.operation === "session.todo.list" ||
                request.operation === "session.capturedChanges.list" ||
                request.operation === "session.permission.list" ||
                request.operation === "session.guardrail.request.list" ||
                request.operation === "session.review.list" ||
                request.operation === "session.form.list"
              ) {
                peer.result(dispatch, { data: [] })
                return
              }
              peer.result(dispatch, { data: {} })
            },
            fixtureSourceEpoch,
            undefined,
            { mode: "tracks" },
          )
          sockets.push(socket)
          return socket as unknown as WebSocket
        },
      }),
  })
  store.connect("dev_tracks")
  sockets[0]!.open()
  const subscribes = (socket: BinarySocket, track: string) =>
    socket.trackEvents.filter((event) => event.type === "subscribe" && event.track === track)
  const notices: (string | undefined)[] = []
  const transportKinds: string[] = []
  const connectionKinds: string[] = []
  const unsubscribe = store.subscribe(() => {
    const state = store.state()
    notices.push(state.notice)
    transportKinds.push(state.transport.kind)
    connectionKinds.push(state.connection.kind)
  })
  return {
    store,
    sockets,
    page,
    net,
    clock,
    advance,
    flushMicrotasks,
    snapshotCounts,
    subscribes,
    notices,
    transportKinds,
    connectionKinds,
    cleanup: () => {
      unsubscribe()
      store.dispose()
    },
  }
}

test("PUBLISH_DONE(INTERNAL_ERROR) ends only the session track and resumes on the same connection without Reconnecting", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const socket = f.sockets[0]!
    expect(socket.carrier.mode).toBe("tracks")
    const firstReqID = socket.trackRequestID("ses_a")
    expect(firstReqID).toBeDefined()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)

    f.notices.length = 0
    f.transportKinds.length = 0
    f.connectionKinds.length = 0

    socket.publishDone(firstReqID!, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "encoder_fault")
    await f.flushMicrotasks()

    expect(f.sockets).toHaveLength(1)
    expect(socket.closes).toEqual([])
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().connection.kind).toBe("connected")
    expect(f.transportKinds.every((kind) => kind === "open")).toBe(true)
    expect(f.connectionKinds.every((kind) => kind === "connected")).toBe(true)
    expect(f.notices.some((notice) => notice?.includes("Reconnecting") === true)).toBe(false)
    expect(f.store.state().notice).toContain("interrupted")
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)

    const resumedReqID = socket.trackRequestID("ses_a")
    expect(resumedReqID).toBeDefined()
    expect(resumedReqID).not.toBe(firstReqID)
    socket.events("ses_a", [
      {
        id: "evt_after",
        type: "session.status",
        created: f.clock.now,
        sourceEpoch: fixtureSourceEpoch,
        data: { sessionID: "ses_a", status: { type: "busy" } },
      },
    ])
    await f.advance(10)
    expect(f.store.state().view?.status).toBe("running")
  } finally {
    f.cleanup()
  }
})

test("PUBLISH_DONE(TOO_FAR_BEHIND) backs off boundedly on repeated losses without flashing Reconnecting and resets after live events", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const socket = f.sockets[0]!
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)

    f.notices.length = 0
    f.transportKinds.length = 0
    f.connectionKinds.length = 0

    // 1st TOO_FAR_BEHIND: immediate catch-up.
    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().connection.kind).toBe("connected")
    expect(f.notices.some((notice) => notice?.includes("Reconnecting") === true)).toBe(false)
    expect(f.notices.some((notice) => notice?.toLowerCase().includes("catching up") === true)).toBe(true)

    // Repeated TOO_FAR_BEHIND losses apply bounded backoff: 500ms -> 1s -> 2s -> 5s -> 5s cap.
    const expectedDelays = [500, 1_000, 2_000, 5_000, 5_000]
    let expectedSubscribes = 2
    for (const delayMs of expectedDelays) {
      const currentID = socket.trackRequestID("ses_a")!
      socket.publishDone(currentID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
      await f.flushMicrotasks()
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes)
      await f.advance(delayMs - 1)
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes)
      await f.advance(1)
      expectedSubscribes += 1
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes)
      expect(f.snapshotCounts.get("ses_a")).toBe(expectedSubscribes)
    }

    expect(f.sockets).toHaveLength(1)
    expect(socket.closes).toEqual([])
    expect(f.transportKinds.every((kind) => kind === "open")).toBe(true)
    expect(f.connectionKinds.every((kind) => kind === "connected")).toBe(true)
    expect(f.notices.some((notice) => notice?.includes("Reconnecting") === true)).toBe(false)

    // Live events reset consecutive retries so the next TOO_FAR_BEHIND recovers immediately.
    socket.events("ses_a", [
      {
        id: "evt_reset",
        type: "session.status",
        created: f.clock.now,
        sourceEpoch: fixtureSourceEpoch,
        data: { sessionID: "ses_a", status: { type: "busy" } },
      },
    ])
    await f.flushMicrotasks()

    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes + 1)
    expect(f.snapshotCounts.get("ses_a")).toBe(expectedSubscribes + 1)
  } finally {
    f.cleanup()
  }
})

test("PUBLISH_DONE(TOO_FAR_BEHIND) defers resubscribe while hidden and cleans up listeners on visibility restore, switch, disconnect, and dispose", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const socket = f.sockets[0]!
    const baselineListeners = f.page.listeners.get("visibilitychange") ?? 0

    // Hide tab before TOO_FAR_BEHIND arrives.
    f.page.setHidden(true)
    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.advance(10_000)

    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().notice).not.toContain("Reconnecting")
    expect(f.page.listeners.get("visibilitychange")).toBe(baselineListeners + 1)

    // Restoring visibility resumes catch-up and removes the deferred listener.
    f.page.setHidden(false)
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(baselineListeners)

    // Switching sessions while deferred cancels the visibility listener and prevents stale ses_a resubscribe.
    f.page.setHidden(true)
    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.page.listeners.get("visibilitychange")).toBe(baselineListeners + 1)

    await f.store.selectSession("ses_b")
    await f.flushMicrotasks()
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(baselineListeners)
    f.page.setHidden(false)
    await f.advance(1_000)
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)

    // Disconnecting while waiting on a TOO_FAR_BEHIND backoff timer cancels the pending resubscribe.
    socket.publishDone(socket.trackRequestID("ses_b")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_b/live")).toHaveLength(2)
    socket.publishDone(socket.trackRequestID("ses_b")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    f.store.disconnect()
    await f.advance(5_000)
    expect(f.subscribes(socket, "session/ses_b/live")).toHaveLength(2)
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(0)
  } finally {
    f.cleanup()
  }
})

test("dispose cleans up a deferred visibility listener and reconnect resets TOO_FAR_BEHIND backoff", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const firstSocket = f.sockets[0]!

    // 1st loss immediate, then drop and reconnect to reset consecutive retries.
    firstSocket.publishDone(firstSocket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(firstSocket, "session/ses_a/live")).toHaveLength(2)

    firstSocket.drop()
    await f.advance(50)
    const secondSocket = f.sockets[1]!
    secondSocket.open()
    await f.flushMicrotasks()
    expect(f.subscribes(secondSocket, "session/ses_a/live")).toHaveLength(1)

    // After reconnect, 1st TOO_FAR_BEHIND is immediate again (not 500ms).
    secondSocket.publishDone(secondSocket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(secondSocket, "session/ses_a/live")).toHaveLength(2)

    // Defer on hidden tab, then dispose and confirm listener removal and zero further subscribes.
    f.page.setHidden(true)
    secondSocket.publishDone(secondSocket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    f.store.dispose()
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(0)
    f.page.setHidden(false)
    await f.advance(5_000)
    expect(f.subscribes(secondSocket, "session/ses_a/live")).toHaveLength(2)
  } finally {
    f.cleanup()
  }
})
