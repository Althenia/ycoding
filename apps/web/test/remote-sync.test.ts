import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore, readSessionInfo, type RemoteStore } from "../src/remote/store"
import { createRemoteTransport, type RemoteRequestTiming } from "../src/remote/transport"
import { createSessionView, readMessageList, readSnapshot, visibleTranscriptMessages, type SessionView } from "../src/remote/projection"
import { applySessionEvent } from "../src/remote/projection"
import { recallReading } from "../src/remote/presentation/cue-recall"
import { startRelayDouble, waitFor, type RelayDouble, type RelayHandlerOutcome, type RelayHandlerResult } from "./relay-double"

/** `Model.Ref` from packages/schema: `{ id, providerID, variant? }`, never a plain string. */
const model = { id: "gpt-6", providerID: "openai" } as const
const variantModel = { id: "gpt-6", providerID: "openai", variant: "high" } as const

/** Reads a snapshot or fails the test when the body is not a projection. */
function snapshotOf(payload: unknown) {
  const snapshot = readSnapshot(payload)
  if (snapshot === undefined) throw new Error("expected a session projection")
  return snapshot
}

const textOf = (view: SessionView | undefined) =>
  (view?.messages ?? []).flatMap((message) =>
    message.kind === "assistant" ? message.parts.filter((part) => part.kind === "text").map((part) => part.text) : [],
  )

type Harness = {
  readonly store: RemoteStore
  readonly relay: RelayDouble
  readonly flush: () => Promise<void>
  readonly runUntil: (predicate: () => boolean, attempts?: number) => Promise<void>
  readonly stop: () => Promise<void>
}

async function harness(options: {
  mode?: "legacy" | "tracks"
  sessions?: readonly string[]
  snapshot?: (sessionID: string) => unknown
  handler?: (request: { operation: string; input?: Readonly<Record<string, unknown>>; sessionID?: string }) => RelayHandlerResult
  messages?: Record<string, readonly unknown[]>
  activeSessions?: Record<string, { type: "running" }>
  fetch?: (relay: RelayDouble, input: string, init?: RequestInit) => Promise<Response>
  onRequestTiming?: (timing: RemoteRequestTiming) => void
} = {}): Promise<Harness> {
  const relay = await startRelayDouble({
    mode: options.mode,
    advertisedSessions: options.sessions ?? ["ses_a"],
    activeSessions: options.activeSessions,
    snapshot: options.snapshot,
    handler: options.handler,
    messages: options.messages,
  })
  const timers: (() => void)[] = []
  const schedule = (callback: () => void, ms = 0) => {
    if (ms >= 1_000) return () => {}
    timers.push(callback)
    return () => {
      const index = timers.indexOf(callback)
      if (index >= 0) timers.splice(index, 1)
    }
  }
  const flush = async () => {
    await relay.delivered()
    await Bun.sleep(15)
    for (const callback of timers.splice(0)) callback()
  }
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID),
      handlers: options.onRequestTiming === undefined ? handlers : { ...handlers, onRequestTiming: (timing) => {
        handlers.onRequestTiming?.(timing)
        options.onRequestTiming?.(timing)
      } }, resetDelayMs: 10, maxDelayMs: 20, schedule }),
    schedule,
    batchMs: 20,
    now: () => 1_000,
    createMessageID: () => "msg_local_1",
    fetch: (input, init) => options.fetch?.(relay, input, init) ?? Promise.resolve(relay.readHttp(input)),
  })
  const runUntil = async (predicate: () => boolean, attempts = 100) => {
    for (let index = 0; index < attempts && !predicate(); index += 1) {
      await flush()
      await Bun.sleep(5)
    }
    if (!predicate()) throw new Error("runUntil did not settle")
  }
  return { store, relay, flush, runUntil, stop: async () => { store.dispose(); await relay.stop() } }
}

describe("windowed history", () => {
  const message = (id: string) => ({ id, type: "user", text: id, time: { created: Number(id.slice(-1)) || 1 } })
  const page = (sessionID: string, messages: readonly unknown[], before?: string, seq = 8) => ({
    sourceEpoch: "epoch_1", session: { id: sessionID, title: "Window" }, messages,
    watermark: { type: "log.synced", aggregateID: sessionID, seq },
    ...(before === undefined ? {} : { before }),
  })

  const projectNotice = (id: string, event: string, seq: number, memberSequence = seq) => {
    const metadata = { source: "project_notification", groupID: "cgrp_sample", memberSessionID: "ses_member", title: "Fixture worker", event, memberSequence }
    return { id, type: "synthetic", text: `Project notification:\n${JSON.stringify(metadata)}`, description: "Project notification", metadata, time: { created: seq } }
  }

  test("Project lifecycle notices are ordinary live rows through admission and promotion", async () => {
    const progress = projectNotice("msg_project_progress", "progress", 2, 4)
    const done = projectNotice("msg_project_done", "completed", 3)
    const started = projectNotice("msg_project_started", "started", 4, 2)
    const test = await harness({ snapshot: (sessionID) => page(sessionID, [message("msg_user_1")], undefined, 1) })
    const rows = () => test.store.state().view?.messages ?? []
    const emit = (seq: number, type: string, data: Record<string, unknown>, id = `evt_fixture_${seq}`) => test.relay.pushEvent("ses_a", {
      id, type, data: { sessionID: "ses_a", ...data }, created: seq, durable: { aggregateID: "ses_a", seq, version: 1 },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      for (const notice of [progress, done]) {
        emit(notice.time.created, "session.input.admitted", { inputID: notice.id, input: { type: "synthetic", delivery: "steer", data: { text: notice.text, description: notice.description, metadata: notice.metadata } } })
      }
      emit(4, "session.synthetic", { text: started.text, description: started.description, metadata: started.metadata }, "evt_project_started")
      await test.runUntil(() => test.store.state().view?.watermark === 4)
      expect(rows().map((row) => row.id)).toEqual(["msg_user_1", progress.id, done.id, "evt_project_started"])
      expect(rows().slice(1)).toMatchObject([{ pending: true, text: progress.text, description: progress.description, metadata: progress.metadata }, { pending: true, metadata: done.metadata }, { text: started.text, description: started.description, metadata: started.metadata }])
      const pendingVisible = visibleTranscriptMessages(rows()).map((row) => row.id)

      emit(5, "session.input.promoted", { inputID: progress.id })
      emit(6, "session.input.promoted", { inputID: done.id })
      await test.runUntil(() => test.store.state().view?.watermark === 6)
      expect(rows().map((row) => row.id)).toEqual(["msg_user_1", progress.id, done.id, "evt_project_started"])
      expect(rows().slice(1, 3)).toMatchObject([{ pending: false, metadata: progress.metadata }, { pending: false, metadata: done.metadata }])
      expect([pendingVisible, visibleTranscriptMessages(rows()).map((row) => row.id)]).toEqual([
        ["msg_user_1", "evt_project_started", progress.id, done.id], ["msg_user_1", progress.id, done.id, "evt_project_started"],
      ])
    } finally { await test.stop() }
  })

  test("Project lifecycle notices survive snapshot hydration and replay as distinct transcript rows", async () => {
    const progress = projectNotice("msg_project_progress", "progress", 2, 4)
    const completed = projectNotice("msg_project_completed", "completed", 3)
    const legacy = { ...progress, id: "msg_legacy", metadata: { event: "progress" } }
    const noMetadata = { ...progress, id: "msg_generic", metadata: undefined }
    const started = projectNotice("msg_project_started", "started", 4, 2)
    const unknown = projectNotice("msg_unknown", "unknown", 4)
    const escalationMetadata = { source: "project_escalation", groupID: "cgrp_sample", memberSessionID: "ses_member", event: "escalated", reason: "Needs coordinator input" }
    const escalation = { id: "msg_escalation", type: "synthetic", text: `Project escalation:\n${JSON.stringify(escalationMetadata)}`, description: "Project escalation", metadata: escalationMetadata, time: { created: 5 } }
    const history = [message("msg_user_1"), progress, completed, legacy, noMetadata, started, unknown, escalation,
      { id: "msg_reply", type: "assistant", content: [{ type: "text", text: "The fixture is ready." }], time: { created: 6 } }]
    const failed = projectNotice("msg_project_failed", "failed", 11)
    const replayed = projectNotice("msg_project_replayed", "progress", 12)
    const test = await harness({ snapshot: (sessionID) => page(sessionID, history, undefined, 10) })
    try {
      expect(readMessageList({ data: history }).map((row) => row.id)).toEqual(history.map((row) => row.id))
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      for (const notice of [progress, failed, replayed]) {
        const seq = notice.time.created
        test.relay.pushEvent("ses_a", { id: `evt_fixture_${seq}`, type: "session.input.admitted", created: seq,
          data: { sessionID: "ses_a", inputID: notice.id, input: { type: "synthetic", delivery: "steer", data: { text: notice.text, description: notice.description, metadata: notice.metadata } } },
          durable: { aggregateID: "ses_a", seq, version: 1 } })
      }
      await test.runUntil(() => test.store.state().view?.watermark === 12)
      const view = test.store.state().view!
      expect(view.watermark).toBe(12)
      expect(view.messages.map((row) => row.id)).toEqual([...history.map((row) => row.id), failed.id, replayed.id])
      expect(view.messages.filter((row) => [progress.id, started.id, replayed.id].includes(row.id))).toMatchObject(
        [progress, started, replayed].map(({ id, description, text, metadata }) => ({ id, description, text, metadata })),
      )
      expect(visibleTranscriptMessages(view.messages).map((row) => row.id)).toEqual([
        "msg_user_1", progress.id, completed.id, legacy.id, noMetadata.id, started.id, unknown.id, escalation.id, "msg_reply", failed.id, replayed.id,
      ])
    } finally { await test.stop() }
  })

  test("reads the newest window and prepends older pages without changing the live watermark", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: request.input?.before === "older" ? page("ses_a", [message("msg_1")], undefined, 3)
        : page("ses_a", [message("msg_2"), message("msg_3")], "older") }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.relay.requests.find((request) => request.operation === "session.snapshot")?.input).toEqual({ limit: 100, knownHead: "", maxBytes: 4_194_304, maxRowBytes: 2_097_152, transcript: { rows: [], segments: [] } })
      expect(test.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_2", "msg_3"])
      expect(test.store.state().history).toEqual({ status: "idle", before: "older" })
      await test.store.loadOlderMessages()
      expect(test.relay.requests.findLast((request) => request.operation === "session.snapshot")?.input).toEqual({ limit: 100, before: "older", maxBytes: 4_194_304, maxRowBytes: 2_097_152, transcript: { rows: [], segments: [] } })
      expect(test.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_1", "msg_2", "msg_3"])
      expect(test.store.state().view?.watermark).toBe(8)
      expect(test.store.state().history).toEqual({ status: "idle" })
      await test.store.loadOlderMessages()
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot")).toHaveLength(2)
    } finally { await test.stop() }
  })

  test("hydrates a durable queued prompt and replaces it once after promotion", async () => {
    const pending = { id: "msg_queued", sessionID: "ses_a", admittedSeq: 2, timeCreated: 2,
      type: "user", data: { text: "Continue after this", files: [] }, delivery: "queue" }
    let admitted = true
    let promoted = false
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.snapshot") return { ok: true, value: page("ses_a", promoted ? [message("msg_queued")] : [], undefined, promoted ? 3 : 2) }
      if (request.operation === "session.pending.list") return { ok: true, value: { data: admitted ? [pending] : [] } }
      return "default"
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.messages).toMatchObject([{ kind: "user", id: pending.id, text: pending.data.text, state: "pending", delivery: "queue" }])
      admitted = false
      promoted = true
      test.relay.pushEvent("ses_a", { type: "session.input.promoted", data: { sessionID: "ses_a", inputID: pending.id }, durable: { aggregateID: "ses_a", seq: 3, version: 1 } })
      await test.runUntil(() => { const message = test.store.state().view?.messages[0]; return message?.kind === "user" && message.state === "promoted" })
      await test.store.reloadMessages()
      expect(test.store.state().view?.messages.filter((entry) => entry.id === pending.id)).toHaveLength(1)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "user", state: "promoted" })
    } finally { await test.stop() }
  })

  test("a sent message whose admission never reached the page is read again and shown once it is promoted", async () => {
    let promoted = false
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: page("ses_a", promoted ? [message("msg_user_1"), message("msg_missed_2")] : [message("msg_user_1")], undefined, promoted ? 4 : 2) }
      : "default" })
    const reads = () => test.relay.requests.filter((request) => request.operation === "session.snapshot").length
    const promote = (inputID: string, seq: number) => test.relay.pushEvent("ses_a", { type: "session.input.promoted", data: { sessionID: "ses_a", inputID }, durable: { aggregateID: "ses_a", seq, version: 1 } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const shown = reads()
      promote("msg_user_1", 3)
      await test.runUntil(() => test.store.state().view?.watermark === 3)
      await test.flush()
      expect(reads()).toBe(shown)
      promoted = true
      promote("msg_missed_2", 4)
      await test.runUntil(() => test.store.state().view?.messages.some((entry) => entry.id === "msg_missed_2" && entry.kind === "user") === true)
      expect(test.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_user_1", "msg_missed_2"])
    } finally { await test.stop() }
  })

  test("a message promoted while the transcript is being read is shown by one more read", async () => {
    const gate = Promise.withResolvers<void>()
    let held = false
    let promoted = false
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.snapshot") return "default" as const
      const answer = { ok: true as const, value: page("ses_a", promoted ? [message("msg_user_1"), message("msg_missed_2")] : [message("msg_user_1")], undefined, promoted ? 3 : 2) }
      if (held) await gate.promise
      return answer
    } })
    const reads = () => test.relay.requests.filter((request) => request.operation === "session.snapshot").length
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      held = true
      const before = reads()
      const reading = test.store.reloadMessages()
      await waitFor(() => reads() > before)
      promoted = true
      test.relay.pushEvent("ses_a", { type: "session.input.promoted", data: { sessionID: "ses_a", inputID: "msg_missed_2" }, durable: { aggregateID: "ses_a", seq: 3, version: 1 } })
      await test.runUntil(() => test.store.state().view?.watermark === 3)
      held = false
      gate.resolve()
      await reading
      await test.runUntil(() => test.store.state().view?.messages.some((entry) => entry.id === "msg_missed_2") === true)
      expect(test.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_user_1", "msg_missed_2"])
    } finally { gate.resolve(); await test.stop() }
  })

  test("a pending read started before promotion cannot resurrect its consumed row", async () => {
    const gate = Promise.withResolvers<void>()
    const pending = { id: "msg_wait", sessionID: "ses_a", admittedSeq: 2, timeCreated: 2,
      type: "user", data: { text: "Wait here" }, delivery: "steer" }
    const test = await harness({ handler: async (request) => {
      if (request.operation === "session.snapshot") return { ok: true, value: page("ses_a", [], undefined, 2) }
      if (request.operation === "session.pending.list") { await gate.promise; return { ok: true, value: { data: [pending] } } }
      return "default" as const
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      const selecting = test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.pending.list"))
      test.relay.pushEvent("ses_a", { type: "session.input.promoted", data: { sessionID: "ses_a", inputID: pending.id }, durable: { aggregateID: "ses_a", seq: 3, version: 1 } })
      await test.runUntil(() => test.store.state().view?.watermark === 3)
      gate.resolve()
      await selecting
      expect(test.store.state().view?.messages.some((entry) => entry.id === pending.id && entry.kind === "user" && entry.state === "pending")).toBe(false)
    } finally { gate.resolve(); await test.stop() }
  })

  test("refuses a pending row attributed to another Session", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.pending.list"
      ? { ok: true, value: { data: [{ id: "msg_foreign", sessionID: "ses_b", admittedSeq: 1, timeCreated: 2,
        type: "user", data: { text: "Private work" }, delivery: "steer" }] } }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.messages.some((entry) => entry.id === "msg_foreign")).toBe(false)
    } finally { await test.stop() }
  })

  test("asks for a connector update when durable pending reads are unsupported", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.pending.list"
      ? { ok: false, code: "unknown_operation", message: "Unknown operation" } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().notice).toContain("Update the connected device")
    } finally { await test.stop() }
  })

  test("a machine inventory invalidation rehydrates missed promoted history and pending inputs", async () => {
    let promoted = false
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.snapshot") return { ok: true, value: page("ses_a", promoted ? [message("msg_9")] : [], undefined, promoted ? 4 : 1) }
      if (request.operation === "session.pending.list") return { ok: true, value: { data: promoted ? [] : [{ id: "msg_8", sessionID: "ses_a", admittedSeq: 2, timeCreated: 2, type: "user", data: { text: "Queued" }, delivery: "queue" }] } }
      if (request.operation === "session.log.read") return { ok: true, value: { data: promoted ? [{ type: "session.input.promoted", data: { sessionID: "ses_a", inputID: "msg_9" }, durable: { aggregateID: "ses_a", seq: 4, version: 1 } }] : [] } }
      return "default"
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      promoted = true
      test.relay.pushSessions(["ses_a"])
      await test.runUntil(() => test.store.state().view?.messages.some((entry) => entry.id === "msg_9") === true)
      expect(test.store.state().view?.messages.some((entry) => entry.id === "msg_8")).toBe(false)
      expect(test.relay.requests.filter((request) => request.operation === "session.pending.list").length).toBeGreaterThanOrEqual(2)
      expect(test.relay.requests.filter((request) => request.operation === "session.todo.list").length).toBeGreaterThanOrEqual(2)
    } finally { await test.stop() }
  })

  test("an explicit loss signal during a machine resync schedules a second authoritative window", async () => {
    const gate = Promise.withResolvers<void>()
    let snapshots = 0
    let advanced = false
    const test = await harness({ handler: async (request) => {
      if (request.operation === "session.log.read") return { ok: true, value: { data: advanced ? [{ type: "session.input.promoted", data: { sessionID: "ses_a", inputID: "msg_9" }, durable: { aggregateID: "ses_a", seq: 4, version: 1 } }] : [] } }
      if (request.operation === "session.snapshot") {
        snapshots += 1
        if (snapshots === 2) await gate.promise
        return { ok: true, value: page("ses_a", snapshots >= 3 ? [message("msg_9")] : [], undefined, snapshots >= 3 ? 4 : 1) }
      }
      if (request.operation === "session.pending.list") return { ok: true, value: { data: [] } }
      return "default" as const
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      advanced = true
      test.relay.pushSessions(["ses_a"])
      await waitFor(() => snapshots === 2)
      test.relay.pushEvent("ses_a", { type: "session.execution.started", data: { sessionID: "ses_a" }, durable: { aggregateID: "ses_a", seq: 4, version: 1 } })
      await test.flush()
      test.relay.pushResync("ses_a")
      await test.flush()
      gate.resolve()
      await test.runUntil(() => test.store.state().view?.messages.some((entry) => entry.id === "msg_9") === true)
      expect(snapshots).toBeGreaterThanOrEqual(3)
    } finally { gate.resolve(); await test.stop() }
  })

  test.each(["legacy", "tracks"] as const)("a %s gap while pending inputs settle repairs the same live selection", async (mode) => {
    const gate = Promise.withResolvers<void>()
    let pendingReads = 0
    let snapshots = 0
    const h = await harness({ mode, handler: async (request) => {
      if (request.operation === "session.snapshot") {
        expect(request.sessionID).toBe("ses_a")
        snapshots += 1
        return { ok: true, value: page("ses_a", snapshots >= 3 ? [message("msg_9")] : [], undefined, snapshots >= 3 ? 9 : 1) }
      }
      if (request.operation === "session.pending.list") {
        expect(request.sessionID).toBe("ses_a")
        pendingReads += 1
        if (pendingReads === 2) await gate.promise
        return { ok: true, value: { data: [] } }
      }
      return "default" as const
    } })
    try {
      await h.store.load()
      await h.runUntil(() => h.store.state().sessions.length > 0)
      await h.store.selectSession("ses_a")
      const connections = h.relay.connections
      expect(h.relay.requests.filter((request) => request.operation === "event.subscribe")).toHaveLength(mode === "legacy" ? 1 : 0)
      const reload = h.store.reloadMessages()
      await waitFor(() => pendingReads === 2)
      expect(snapshots).toBe(2)
      h.relay.pushResync("ses_a")
      h.relay.pushResync("ses_a")
      h.relay.pushStatus(["ses_barrier"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_barrier") === true)
      gate.resolve()
      await reload
      expect(snapshots).toBe(3)
      expect(h.store.state().view?.watermark).toBe(9)
      expect(h.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_9"])
      expect(h.relay.connections).toBe(connections)
    } finally { gate.resolve(); await h.stop() }
  })

  test("switching selection cancels obsolete state reads on the wire after the head arrives", async () => {
    const held = new Map<string, () => boolean>()
    const operations = ["session.permission.list", "session.guardrail.request.list", "session.pending.list", "session.todo.list"]
    const h = await harness({ mode: "tracks", handler: (request) => {
      if (request.sessionID !== "ses_a" || !operations.includes(request.operation)) return "default"
      return { wire: (peer, dispatch) => {
        held.set(request.operation, () => peer.cancelled.has(dispatch.requestID))
      } }
    } })
    try {
      await h.store.load()
      await h.runUntil(() => h.store.state().sessions.length > 0)
      const previous = h.store.selectSession("ses_a")
      await waitFor(() => held.size === operations.length && h.store.state().live?.verified === true)
      const connections = h.relay.connections
      await h.store.selectSession("ses_b")
      expect(h.store.state().view?.id).toBe("ses_b")
      expect(h.store.state().live?.verified).toBe(true)
      expect(operations.filter((operation) => !held.get(operation)?.())).toEqual([])
      await previous
      expect(h.relay.connections).toBe(connections)
    } finally { await h.stop() }
  })

  test("refuses a first window without a durable watermark", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: { sourceEpoch: "epoch_1", session: { id: "ses_a" }, messages: [message("msg_1")], watermark: { type: "log.synced", aggregateID: "ses_a" } } }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.messages).toEqual([])
      expect(test.store.state().notice).toContain("not readable")
    } finally { await test.stop() }
  })

  test("merges a confirmed refresh by ID while retaining loaded older messages", async () => {
    let latest = message("msg_3")
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: request.input?.before === "older" ? page("ses_a", [message("msg_1")], undefined, 3)
        : page("ses_a", [message("msg_2"), latest], "older", latest.text === "changed" ? 12 : 8) }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.loadOlderMessages()
      latest = { ...latest, text: "changed" }
      test.relay.pushResync("ses_a")
      await test.runUntil(() => test.store.state().view?.messages.some((entry) => entry.id === "msg_3" && entry.kind === "user" && entry.text === "changed") === true)
      expect(test.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_1", "msg_2", "msg_3"])
      expect(test.store.state().view?.watermark).toBe(12)
    } finally { await test.stop() }
  })

  test("a compaction seen on reload keeps an older loaded assistant and its text", async () => {
    let compacted = false
    const old = { id: "msg_old", type: "assistant", agent: "god", content: [{ type: "text", text: "Old answer" }], time: { created: 1 } }
    const fresh = { id: "msg_fresh", type: "assistant", agent: "god", content: [{ type: "text", text: "Current answer" }], time: { created: 3 } }
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: page("ses_a", request.input?.before === "older" ? [old] : compacted
        ? [{ id: "cmp_1", type: "compaction", jobID: "job_1", trigger: "manual", status: "completed", revision: 1,
          boundary: { messageID: "msg_old", seq: 1 }, metrics: { excludedMessages: 1, excludedParts: 1, inputTokens: 10, retainedTokens: 4 }, time: { created: 2 } }, fresh]
        : [fresh], request.input?.before === "older" ? undefined : "older", compacted ? 9 : 5) }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.loadOlderMessages()
      expect(test.store.state().view?.messages.some((message) => message.id === "msg_old")).toBe(true)
      compacted = true
      await test.store.reloadMessages()
      expect(test.store.state().view?.messages.some((message) => message.id === "msg_old")).toBe(true)
      test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_old", ordinal: 0, delta: "LATE" } })
      await test.flush()
      expect(textOf(test.store.state().view)).toEqual(["Old answer", "Current answer"])
    } finally { await test.stop() }
  })

  test("reports a failed older page and a connector that rejects window fields without retrying the old shape", async () => {
    let failure: "internal_error" | "invalid_message" = "internal_error"
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? request.input?.before === "older" || failure === "invalid_message"
        ? { ok: false, code: failure, message: "Window unsupported" }
        : { ok: true, value: page("ses_a", [message("msg_2")], "older") }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.loadOlderMessages()
      expect(test.store.state().history).toMatchObject({ status: "error", before: "older", error: "Session history: Window unsupported" })
      expect(test.store.state().view?.messages.map((entry) => entry.id)).toEqual(["msg_2"])
      failure = "invalid_message"
      await test.store.reloadMessages()
      expect(test.store.state().notice).toContain("Update")
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot").every((request) => request.input?.limit === 100)).toBe(true)
    } finally { await test.stop() }
  })
})

describe("oversized live invalidations", () => {
  const projected = (id: string, text: string) => ({ id, type: "user", text, time: { created: 1 } })
  const missing = { ok: false, code: "not_found", message: "Message not found" } as const
  const body = (id: string, text: string): RelayHandlerOutcome => ({ wire: (peer, request) => peer.httpResult(request, { data: projected(id, text) }) })

  test("surfaces an update-required notice when an older connector rejects the streamed read", async () => {
    const test = await harness({ messages: { ses_a: [{ id: "msg_1", type: "user", text: "Projected", time: { created: 1 } }] },
      handler: (request) => request.operation === "session.message" ? { ok: false, code: "invalid_message", message: "Unsupported operation" } : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushResync("ses_a", "msg_1")
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "oversized" && message.state === "error") === true)
      expect(test.store.state().notice).toContain("Update the connected device")
    } finally { await test.stop() }
  })

  test("treats 404 for an already projected message as a retryable error", async () => {
    const test = await harness({ messages: { ses_a: [{ id: "msg_1", type: "user", text: "Projected", time: { created: 1 } }] },
      handler: (request) => request.operation === "session.message" ? missing : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushResync("ses_a", "msg_1")
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "oversized" && message.state === "error") === true)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "oversized", projected: true, state: "error" })
    } finally { await test.stop() }
  })

  test("retains an admitted-input placeholder after 404 and resolves it when promotion projects the same ID", async () => {
    let reads = 0
    const test = await harness({ handler: (request) => request.operation !== "session.message" ? "default"
      : ++reads === 1 ? missing : { ok: true, value: projected("msg_new", "Promoted content") } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushResync("ses_a", "msg_new")
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "oversized" && message.state === "pending") === true)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "oversized", id: "msg_new", state: "pending" })
      expect(reads).toBe(1)
      test.relay.pushEvent("ses_a", { type: "session.input.promoted", data: { sessionID: "ses_a", inputID: "msg_new" }, durable: { aggregateID: "ses_a", seq: 1, version: 1 } })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "user" && message.id === "msg_new") === true)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "user", text: "Promoted content" })
      expect(test.store.state().view?.watermark).toBe(1)
      expect(reads).toBe(2)
    } finally { await test.stop() }
  })

  test("retries pending content when the newest window is reconciled", async () => {
    let reads = 0
    let watermark = 0
    const test = await harness({ handler: (request) => request.operation === "session.snapshot" ? { ok: true, value: {
      sourceEpoch: "epoch_1", session: { id: "ses_a" }, messages: [], watermark: { aggregateID: "ses_a", seq: watermark },
    } } : request.operation !== "session.message" ? "default"
      : ++reads === 1 ? missing : { ok: true, value: projected("msg_new", "After refresh") } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushResync("ses_a", "msg_new")
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "oversized" && message.state === "pending") === true)
      watermark = 1
      await test.store.reloadMessages()
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "user" && message.id === "msg_new") === true)
      expect(reads).toBe(2)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "user", text: "After refresh" })
    } finally { await test.stop() }
  })

  test("cancels an in-flight full-message read when another Session takes ownership", async () => {
    let aborted = false
    let started = false
    const test = await harness({ messages: { ses_a: [{ id: "msg_1", type: "user", text: "private", time: { created: 1 } }] },
      handler: (request) => request.operation === "session.message" ? body("msg_1", "private") : "default",
      fetch: (_relay, _url, init) => new Promise<Response>((_resolve, reject) => {
        started = true
        init?.signal?.addEventListener("abort", () => { aborted = true; reject(new Error("aborted")) }, { once: true })
      }),
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushResync("ses_a", "msg_1")
      await test.runUntil(() => started)
      await test.store.selectSession("ses_b")
      expect(aborted).toBe(true)
      expect(test.store.state().view?.id).toBe("ses_b")
      expect(test.store.state().view?.messages.some((message) => message.id === "msg_1")).toBe(false)
    } finally { await test.stop() }
  })

  test("advances the durable watermark and replaces only the indexed message after its streamed HTTP read", async () => {
    const permit = Promise.withResolvers<void>()
    const calls: { readonly path: string; readonly credentials?: RequestCredentials }[] = []
    const output = "After: 日本語 🌍".repeat(7500)
    let watermark = 0
    const test = await harness({ snapshot: () => ({ session: { id: "ses_a" }, sourceEpoch: "epoch_1", messages: [projected("msg_1", "before"), projected("msg_other", "unchanged")], watermark: { seq: watermark } }),
      handler: (request) => request.operation === "session.message" ? body("msg_1", output) : "default",
      fetch: async (relay, url, init) => { calls.push({ path: url, credentials: init?.credentials }); await permit.promise; return relay.readHttp(url) },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      watermark = 1
      test.relay.pushResync("ses_a", "msg_1")
      await test.runUntil(() => calls.length === 1)
      expect(test.store.state().view?.watermark).toBe(1)
      expect(test.store.state().view?.unhandledEvents).toBe(0)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "oversized", id: "msg_1", state: "loading" })
      expect(test.relay.requests).toContainEqual(expect.objectContaining({ operation: "session.message", sessionID: "ses_a", input: { messageID: "msg_1", maxBytes: 2_097_152, limit: 49_152 } }))
      expect(calls).toHaveLength(1)
      const url = new URL(calls[0]!.path, test.relay.httpURL)
      expect(url.pathname).toBe("/api/remote/devices/dev_1/sessions/ses_a/messages/msg_1")
      expect([...url.searchParams.keys()]).toEqual(["connectionEpoch", "requestID", "transferID"])
      for (const value of url.searchParams.values()) expect(value).not.toBe("")
      expect(calls[0]!.credentials).toBe("same-origin")
      permit.resolve()
      await test.runUntil(() => test.store.state().view?.messages[0]?.kind === "user")
      expect(test.store.state().view?.messages).toMatchObject([{ kind: "user", id: "msg_1", text: output }, { id: "msg_other", text: "unchanged" }])
    } finally { await test.stop() }
  })

  test("shows a retryable unavailable message and refreshes the newest window for a marker without an ID", async () => {
    let reads = 0
    let newest = "before"
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: { sourceEpoch: "epoch_1", session: { id: "ses_a" }, messages: [{ id: "msg_1", type: "user", text: newest, time: { created: 1 } }], watermark: { seq: newest === "after" ? 3 : 0 } } }
      : request.operation === "session.message" ? body("msg_1", "recovered") : "default",
      fetch: async (relay, url) => ++reads === 1 ? new Response(null, { status: 503 }) : relay.readHttp(url) })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushResync("ses_a", "msg_1")
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "oversized" && message.state === "error") === true)
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "oversized", id: "msg_1", state: "error" })
      const retry = test.store.loadOversizedMessage("msg_1")
      await test.runUntil(() => test.store.state().view?.messages[0]?.kind === "user")
      await retry
      expect(test.store.state().view?.messages[0]).toMatchObject({ kind: "user", text: "recovered" })
      newest = "after"
      test.relay.pushResync("ses_a")
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "user" && message.text === "after") === true)
      expect(test.store.state().view?.watermark).toBe(3)
    } finally { await test.stop() }
  })
})

describe("model references", () => {
  test("reads Model.Ref from a snapshot instead of dropping it", () => {
    const snapshot = snapshotOf({
      sourceEpoch: "epoch_1",
      session: { id: "ses_a", title: "t", agent: "god", model: variantModel, time: { created: 1, updated: 2 } },
      messages: [],
      watermark: { type: "log.synced", aggregateID: "ses_a", seq: 3 },
    })
    expect(snapshot.model).toEqual({ id: "gpt-6", providerID: "openai", variant: "high" })
  })

  test("reads Model.Ref from the session list", () => {
    const info = readSessionInfo({ id: "ses_a", title: "t", model, time: { created: 1, updated: 2 } })
    expect(info?.model).toEqual({ id: "gpt-6", providerID: "openai" })
  })

  test("applies Model.Ref from model selection and step start", () => {
    let view = createSessionView("ses_a")
    view = applySessionEvent(view, { type: "session.model.selected", data: { model } }, 1)
    expect(view.model).toEqual({ id: "gpt-6", providerID: "openai" })

    view = applySessionEvent(
      view,
      { type: "session.step.started", data: { assistantMessageID: "msg_a", agent: "god", model: variantModel } },
      2,
    )
    const assistant = view.messages.find((message) => message.kind === "assistant")
    expect(assistant).toMatchObject({ kind: "assistant", agent: "god", model: { id: "gpt-6", providerID: "openai", variant: "high" } })
  })

  test("keeps the assistant model from a snapshot message", () => {
    const snapshot = snapshotOf({
      sourceEpoch: "epoch_1",
      session: { title: "t" },
      messages: [{ id: "msg_a", type: "assistant", agent: "god", model, content: [{ type: "text", text: "hi" }], time: { created: 1 } }],
      watermark: { type: "log.synced", aggregateID: "ses_a", seq: 1 },
    })
    expect(snapshot.messages[0]).toMatchObject({ kind: "assistant", model: { id: "gpt-6", providerID: "openai" } })
  })

  test("never accepts a plain string model reference", () => {
    const snapshot = snapshotOf({
      session: { title: "t", model: "openai/gpt-6" },
      messages: [],
      watermark: { type: "log.synced", aggregateID: "ses_a", seq: 1 },
    })
    expect(snapshot.model).toBeUndefined()
    expect(readSessionInfo({ id: "ses_a", title: "t", model: "openai/gpt-6" })?.model).toBeUndefined()
  })
})

describe("selection log confirmation", () => {
  const sessionID = "ses_a"
  const sourceEpoch = "epoch_1"
  const marker = (seq: number) => ({ type: "log.synced", aggregateID: sessionID, seq, sourceEpoch })
  const ended = { id: "evt_11", created: 11, type: "session.text.ended", sourceEpoch,
    durable: { aggregateID: sessionID, seq: 11, version: 1 }, data: { sessionID, assistantMessageID: "msg_reply", ordinal: 0, text: "Final reply", breaks: [] } }
  const log = (data: readonly unknown[]) => ({ ok: true as const, value: { data } })

  test.each([
    { name: "keeps one snapshot for a marker at the applied watermark", response: log([marker(10)]), snapshots: 1, live: false },
    { name: "keeps one snapshot when live delivery applies the log entries before the reply", response: log([ended, marker(11)]), snapshots: 1, live: true },
    { name: "repairs from a newer marker even when the filtered log carries no events", response: log([marker(11)]), snapshots: 2, live: false },
    { name: "repairs when the log proves a public event was missed", response: log([ended, marker(11)]), snapshots: 2, live: false },
    { name: "repairs when the log read fails", response: { ok: false, code: "internal_error", message: "boom" } satisfies RelayHandlerOutcome, snapshots: 2, live: false },
    { name: "does not retry an explicitly unsupported log operation", response: { ok: false, code: "unknown_operation", message: "Unknown operation" } satisfies RelayHandlerOutcome, snapshots: 1, live: false },
  ])("$name", async ({ response, snapshots, live }) => {
    const reply = Promise.withResolvers<RelayHandlerOutcome>()
    const settled: RemoteRequestTiming[] = []
    let snapshotReads = 0
    const test = await harness({
      onRequestTiming: (timing) => settled.push(timing),
      handler: (request) => {
        if (request.operation === "session.log.read") return reply.promise
        if (request.operation !== "session.snapshot") return "default"
        snapshotReads += 1
        const first = snapshotReads === 1
        return { ok: true, value: { sourceEpoch, session: { id: sessionID }, watermark: marker(first ? 10 : 11),
          messages: [{ id: "msg_reply", type: "assistant", agent: "god", time: { created: 1 },
            content: [{ type: "text", text: first ? "Initial reply" : "Final reply" }] }] } }
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession(sessionID)
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.log.read"))
      expect(test.store.state().view?.watermark).toBe(10)
      expect(textOf(test.store.state().view)).toEqual(["Initial reply"])
      if (live) {
        test.relay.pushEvent(sessionID, ended)
        await test.runUntil(() => test.store.state().view?.watermark === 11)
        expect(textOf(test.store.state().view)).toEqual(["Final reply"])
      }
      reply.resolve(response)
      await test.runUntil(() => settled.some((timing) => timing.operation === "session.log.read"))
      await test.flush()
      const logRequests = test.relay.requests.filter((request) => request.operation === "session.log.read")
      const snapshotRequests = test.relay.requests.filter((request) => request.operation === "session.snapshot")
      expect(logRequests.map(({ sessionID, input }) => ({ sessionID, input }))).toEqual([
        { sessionID, input: { execution: true, after: 10 } },
        ...((response.ok || snapshots > 1) ? [{ sessionID, input: { recall: true, lifecycle: true } }] : []),
      ])
      expect(snapshotRequests.map(({ sessionID, input }) => ({ sessionID, input }))).toEqual(
        Array.from({ length: snapshots }, () => ({ sessionID, input: { limit: 100, knownHead: "", maxBytes: 4_194_304, maxRowBytes: 2_097_152, transcript: { rows: [], segments: [] } } })),
      )
      expect(new Set([...logRequests, ...snapshotRequests].map((request) => request.id)).size).toBe(logRequests.length + snapshots)
      const advanced = live || snapshots > 1
      await test.runUntil(() => settled.filter((timing) => timing.operation === "session.snapshot").length === snapshots)
      expect(test.store.state().view?.watermark).toBe(advanced ? 11 : 10)
      expect(textOf(test.store.state().view)).toEqual([advanced ? "Final reply" : "Initial reply"])
    } finally {
      reply.resolve("default")
      await test.stop()
    }
  })
})

test("opening a saved Session loads paged Recall and lifecycle rows without replaying the full log", async () => {
  const sessionID = "ses_a"
  const receipt = {
    id: "evt_recall_1", type: "session.recall.recorded", created: 2, sourceEpoch: "epoch_1",
    durable: { aggregateID: sessionID, seq: 2, version: 1 },
    data: { sessionID, key: "fixture", trigger: "prompt", methods: ["bm25"], outcome: "injected", elapsedMs: 3, injectedTokens: 40,
      items: [{ kind: "memory", id: "workspace/sidebar", stage: "injected", method: "bm25", reason: "matched", source: { id: "memory:repository/workspace/sidebar", revision: "sha256:aa" } }] },
  }
  const lifecycle = {
    id: "evt_lifecycle_2", type: "session.lifecycle.recorded", created: 3, sourceEpoch: "epoch_1",
    durable: { aggregateID: sessionID, seq: 3, version: 1 },
    data: { sessionID, step: 1, decision: "recover", basis: "silent", recovery: true, recalled: false },
  }
  const second = Promise.withResolvers<RelayHandlerOutcome>()
  const test = await harness({
    snapshot: () => ({ sourceEpoch: "epoch_1", session: { id: sessionID }, messages: [], watermark: { seq: 10 } }),
    handler: ({ operation, input }) => {
      if (operation !== "session.log.read" || input?.recall !== true) return "default"
      if (input.after === undefined) return { ok: true, value: { data: { items: [receipt], next: 2, watermark: 10 } } }
      expect(input).toEqual({ recall: true, lifecycle: true, after: 2 })
      return second.promise
    },
  })
  try {
    await test.store.load()
    await test.runUntil(() => test.store.state().sessions.length > 0)
    await test.store.selectSession(sessionID)
    await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.log.read" && request.input?.after === 2))
    expect(test.store.state().view?.messages).toEqual([])
    second.resolve({ ok: true, value: { data: { items: [lifecycle], watermark: 10 } } })
    await test.runUntil(() => test.store.state().view?.messages.length === 2)
    expect(test.store.state().view?.messages.map(({ id }) => id)).toEqual([receipt.id, lifecycle.id])
    expect(test.store.state().view?.watermark).toBe(10)
    expect(test.relay.requests.filter(({ operation }) => operation === "session.log")).toEqual([])
    expect(test.relay.requests.filter(({ operation }) => operation === "session.snapshot")).toHaveLength(1)
  } finally {
    second.resolve("default")
    await test.stop()
  }
})

for (const mode of ["tracks", "legacy"] as const) test(`Recall v1 and v2 survive live delivery, repeated history and reconnection on ${mode}`, async () => {
  const sessionID = "ses_a"
  const scores = { bm25: 0, semantic: 0.9, rrf: 0.01, rank: 0, bm25Rank: 6, semanticRank: 1, exactRank: 5,
    startByte: 0, endByte: 7, chunk: "de".repeat(32), digest: "40".repeat(32), decision: "fused" } as const
  const receipt = (seq: number, version: 1 | 2) => ({
    type: "session.recall.recorded", id: `evt_${seq}`, sourceEpoch: "epoch_1", created: seq,
    durable: { aggregateID: sessionID, seq, version },
    data: { sessionID, key: `key_${seq}`, trigger: "prompt", methods: ["bm25", "semantic", "rrf"], outcome: "injected", elapsedMs: 2, injectedTokens: 7,
      items: [{ kind: "memory", id: `evidence/${seq}`, stage: "injected", method: "rrf", reason: "matched", source: { id: "memory:repository", revision: "1" },
        scores: version === 2 ? scores : { bm25: 3, rank: 0 } }] },
  })
  const history = [receipt(1, 1), receipt(2, 2)]
  const h = await harness({
    mode, sessions: [sessionID, "ses_b"],
    snapshot: id => ({ sourceEpoch: "epoch_1", session: { id }, messages: [], watermark: { seq: history.length } }),
    handler: request => request.operation === "session.log.read" && request.input?.recall === true
      ? { ok: true, value: { data: request.sessionID === sessionID ? history : [] } } : "default",
  })
  const view = () => h.store.state().view
  const check = () => {
    expect(view()?.messages.map(message => message.id)).toEqual(history.map(event => event.id))
    expect(view()?.recall?.entries.map(entry => entry.items[0]?.scores)).toEqual(history.map(event => event.data.items[0]!.scores))
  }
  try {
    await h.store.load()
    await h.runUntil(() => h.store.state().sessions.length === 2)
    await h.store.selectSession(sessionID)
    await h.runUntil(() => view()?.recall?.whole === true)
    check()
    for (const version of [2, 1] as const) {
      const event = receipt(history.length + 1, version)
      history.push(event)
      h.relay.pushEvent(sessionID, event)
      await h.runUntil(() => view()?.watermark === event.durable.seq)
      check()
    }
    const reads = () => h.relay.requests.filter(request => request.operation === "session.log.read" && request.input?.recall === true).length
    const initial = reads()
    h.relay.dropConnections(1012, "restart")
    await h.runUntil(() => reads() > initial && view()?.recall?.whole === true, 500)
    check()
    await h.store.selectSession("ses_b")
    await h.runUntil(() => view()?.id === "ses_b" && view()?.recall?.whole === true)
    expect(view()?.recall?.entries).toEqual([])
    await h.store.selectSession(sessionID)
    await h.runUntil(() => view()?.id === sessionID && view()?.recall?.whole === true)
    check()
    expect(h.relay.rejectedFrames).toEqual([])
  } finally { await h.stop() }
})

test("Recall history says when it could not be read, is read again after a reconnect and belongs to its Session", async () => {
  const receipt = {
    id: "evt_recall_1", type: "session.recall.recorded", created: 2, sourceEpoch: "epoch_1",
    durable: { aggregateID: "ses_a", seq: 2, version: 1 },
    data: { sessionID: "ses_a", key: "fixture", trigger: "prompt", methods: ["bm25"], outcome: "injected", elapsedMs: 3, injectedTokens: 40,
      items: [{ kind: "memory", id: "workspace/sidebar", stage: "injected", method: "bm25", reason: "matched", source: { id: "memory:repository/workspace/sidebar", revision: "sha256:aa" } }] },
  }
  const reads = { refused: true }
  const test = await harness({
    sessions: ["ses_a", "ses_b"],
    snapshot: (sessionID) => ({ sourceEpoch: "epoch_1", session: { id: sessionID }, messages: [{ id: `msg_${sessionID}`, type: "user", text: "kept", time: { created: 1 } }], watermark: { seq: 10 } }),
    handler: ({ operation, input, sessionID }) => {
      if (operation !== "session.log.read" || input?.recall !== true) return "default"
      if (reads.refused) return { ok: false, code: "invalid_message", message: "result exceeds the typed message bound" }
      return { ok: true, value: { data: { items: sessionID === "ses_a" ? [receipt] : [], watermark: 10 } } }
    },
  })
  const recall = () => test.store.state().view?.recall
  const reading = () => {
    const state = recall()
    return state === undefined ? "no view" : recallReading(state)
  }
  const ids = () => test.store.state().view?.messages.map(({ id }) => id)
  try {
    await test.store.load()
    await test.runUntil(() => test.store.state().sessions.length > 0)
    await test.store.selectSession("ses_a")
    await test.runUntil(() => recall()?.olderMissing === true)
    expect(reading()).toBe("Recalls could not be read")
    expect(test.store.state().notice).toBeUndefined()
    expect(ids()).toEqual(["msg_ses_a"])
    reads.refused = false
    test.relay.dropConnections(1012, "restart")
    await test.runUntil(() => recall()?.entries.length === 1 && reading() === undefined, 500)
    expect(ids()).toEqual(["msg_ses_a", receipt.id])
    await test.store.selectSession("ses_b")
    await test.runUntil(() => test.store.state().view?.id === "ses_b" && recall()?.whole === true)
    expect(recall()?.entries).toEqual([])
    expect(reading()).toBeUndefined()
    expect(ids()).toEqual(["msg_ses_b"])
  } finally { await test.stop() }
})

test("selected history beyond the client bound keeps the newest rows and the transcript", async () => {
  const sessionID = "ses_a"
  const watermark = 20_500
  const test = await harness({
    snapshot: () => ({ sourceEpoch: "epoch_1", session: { id: sessionID }, messages: [{ id: "msg_kept", type: "user", text: "kept", time: { created: 1 } }], watermark: { seq: watermark } }),
    handler: ({ operation, input }) => {
      if (operation !== "session.log.read" || input?.recall !== true) return "default"
      const after = typeof input.after === "number" ? input.after : 0
      const count = Math.min(500, 20_001 - after)
      const items = Array.from({ length: count }, (_, index) => {
        const seq = after + index + 1
        return { id: `evt_lifecycle_${seq}`, type: "session.lifecycle.recorded", created: seq, sourceEpoch: "epoch_1",
          durable: { aggregateID: sessionID, seq, version: 1 },
          data: { sessionID, step: 1, decision: "recover", basis: "silent", recovery: true, recalled: false } }
      })
      return { ok: true, value: { data: { items, ...(after + count < 20_001 ? { next: after + count } : {}), watermark } } }
    },
  })
  try {
    await test.store.load()
    await test.runUntil(() => test.store.state().sessions.length > 0)
    await test.store.selectSession(sessionID)
    await test.runUntil(() => test.store.state().view?.messages.length === 20_001, 500)
    expect(test.store.state().notice).toBeUndefined()
    expect(test.store.state().view?.messages.slice(0, 2).map(({ id }) => id)).toEqual(["msg_kept", "evt_lifecycle_2"])
    expect(test.store.state().view?.messages).toHaveLength(20_001)
    expect(test.store.state().view?.watermark).toBe(watermark)
  } finally { await test.stop() }
}, 30_000)

describe("snapshot synchronization", () => {
  test("selected Session speed and context hydrate from the snapshot and are replaced by live diagnostics without another read", async () => {
    const speed = { model: { id: "gpt-5", providerID: "openai" }, tokens: 12, durationNs: 2_000_000, tokensPerSecond: 6_000 }
    const test = await harness({ snapshot: (sessionID) => ({
      sourceEpoch: "epoch_1", session: { id: sessionID, model: speed.model },
      messages: [{ id: "msg_answer", type: "assistant", agent: "build", model: speed.model, content: [],
        tokens: { input: 60_000, output: 10_000, reasoning: 2_000, cache: { read: 2_000, write: 0 } },
        diagnostics: { contextLimit: 258_000 }, time: { created: 1, completed: 2 } }],
      generationSpeed: { latest: speed, recent: [speed] },
      watermark: { type: "log.synced", aggregateID: sessionID, seq: 1 },
    }) })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.generationSpeed?.latest?.tokensPerSecond).toBe(6_000)
      expect(test.store.state().view?.contextWindow).toMatchObject({ used: 74_000, limit: 258_000 })
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.log.read"))
      const requestCount = test.relay.requests.length
      const updated = { ...speed, tokens: 15, durationNs: 3_000_000, tokensPerSecond: 5_000 }
      test.relay.pushEvent("ses_a", { type: "session.diagnostics.updated", data: { sessionID: "ses_a", diagnostics: {
        model: speed.model, context: { total: 80_000, limit: 258_000, remaining: 178_000, percent: 31 },
        tokens: { uncachedInput: 60_000, output: 15_000, reasoning: 3_000, cacheRead: 2_000, cacheWrite: 0 },
        cache: { eligible: 62_000, mechanism: "openai-prefix-cache", readReported: true, writeReported: false },
        generationSpeed: { latest: updated, recent: [speed, updated] },
      } } })
      await test.runUntil(() => test.store.state().view?.generationSpeed?.latest?.tokensPerSecond === 5_000)
      expect(test.store.state().view?.contextWindow?.used).toBe(80_000)
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot")).toHaveLength(1)
      expect(test.relay.requests).toHaveLength(requestCount)
    } finally { await test.stop() }
  })

  test("a failed and a completed live compaction leave every loaded row and its text alone", async () => {
    const messages = [
      { id: "msg_old", type: "assistant", agent: "god", content: [{ type: "text", text: "old" }], time: { created: 1 } },
      { id: "msg_boundary", type: "assistant", content: [{ type: "text", text: "covered" }], time: { created: 2 } },
      { id: "msg_new", type: "user", text: "new", time: { created: 3 } },
    ]
    let completed = false
    const test = await harness({ snapshot: (sessionID) => ({
      sourceEpoch: "epoch_1", session: { id: sessionID },
      messages: completed ? [...messages.slice(0, 2), { id: "msg_compaction", type: "compaction", jobID: "cmp_done", trigger: "manual", status: "completed", revision: 1, boundary: { messageID: "msg_boundary", seq: 2 }, metrics: { excludedMessages: 2, excludedParts: 1, inputTokens: 10, retainedTokens: 4 }, time: { created: 3 } }, messages[2]] : messages,
      watermark: { type: "log.synced", aggregateID: sessionID, seq: completed ? 4 : 1 },
    }) })
    const chat = () => visibleTranscriptMessages(test.store.state().view?.messages ?? []).map((message) => message.id)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.compaction.failed", data: { sessionID: "ses_a", jobID: "cmp_fail", code: "provider_failed", error: { type: "compaction.failed", message: "failed" } } })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.id === "cmp_fail") === true)
      expect(chat()).toEqual(["msg_old", "msg_boundary", "msg_new"])
      test.relay.pushEvent("ses_a", { type: "session.compaction.ended", data: { sessionID: "ses_a", jobID: "cmp_done", boundary: { messageID: "msg_boundary", seq: 2 }, revision: 1, metrics: { excludedMessages: 2, excludedParts: 1, inputTokens: 10, retainedTokens: 4 } } })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.id === "cmp_done") === true)
      expect(chat()).toEqual(["msg_old", "msg_boundary", "msg_new"])
      test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_old", ordinal: 0, delta: "late" }, sourceEpoch: "epoch_1" })
      await test.flush()
      expect(chat()).toEqual(["msg_old", "msg_boundary", "msg_new"])
      completed = true
      await test.store.reloadMessages()
      expect(chat()).toEqual(["msg_old", "msg_boundary", "msg_new"])
      expect(textOf(test.store.state().view)).toEqual(["old", "covered"])
    } finally {
      await test.stop()
    }
  })
  test("rejects a body that is not a session projection", () => {
    expect(readSnapshot({ data: [{ id: "msg_1", type: "user", text: "hi", time: { created: 1 } }] })).toBeUndefined()
    expect(readSnapshot(undefined)).toBeUndefined()
    expect(readSnapshot({ messages: [], session: {}, watermark: { type: "log.synced", aggregateID: "ses_a", seq: 4 } })).toMatchObject({
      messages: [],
      watermark: 4,
    })
  })

  test("keeps the projection and reports when the snapshot read fails", async () => {
    let fail = false
    const test = await harness({
      messages: { ses_a: [{ id: "msg_1", type: "user", text: "before", time: { created: 1 } }] },
      handler: (request) => (request.operation === "session.snapshot" && fail ? { ok: false, code: "internal_error", message: "boom" } : "default"),
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])
      fail = true
      await test.store.reloadMessages()
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])
      expect(test.store.state().notice).toContain("boom")
    } finally {
      await test.stop()
    }
  })

  test("silently ignores a stale background snapshot below the applied watermark", async () => {
    let watermark = 10
    const test = await harness({
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1",
        session: { title: "t", time: { created: 1, updated: 1 } },
        messages: [{ id: "msg_live", type: "assistant", agent: "god", content: [{ type: "text", text: "LIVE" }], time: { created: 1 } }],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: watermark },
      }),
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.watermark).toBe(10)

      watermark = 4
      test.relay.pushEvent("ses_a", {
        type: "session.text.ended",
        data: { assistantMessageID: "msg_live", ordinal: 0, text: "LIVE!" },
        durable: { aggregateID: "ses_a", seq: 11, version: 1 },
        sourceEpoch: "epoch_1",
      })
      await test.flush()
      await test.store.reloadMessages()
      expect(test.store.state().view?.watermark).toBe(11)
      expect(textOf(test.store.state().view)).toEqual(["LIVE!"])
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("fences durable sequence per session aggregate and ignores other aggregates", async () => {
    let snapshotWatermark = 10
    let sourceEpoch = "epoch_1"
    const replacement = Promise.withResolvers<void>()
    const test = await harness({
      handler: async (request) => {
        if (request.operation !== "session.snapshot") return "default"
        const first = sourceEpoch === "epoch_1"
        if (!first) await replacement.promise
        return { ok: true, value: {
          sourceEpoch, session: { id: request.sessionID, title: "t", time: { created: 1, updated: 1 } },
          messages: [{ id: "msg_live", type: "assistant", agent: "god", content: [{ type: "text", text: first ? "BASE" : "NEW BASE" }], time: { created: 1 } }],
          watermark: { type: "log.synced", aggregateID: request.sessionID, seq: snapshotWatermark },
        } }
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      // Another session's aggregate must not advance or pollute this projection.
      test.relay.pushEvent("ses_a", {
        type: "session.text.ended",
        data: { assistantMessageID: "msg_other", ordinal: 0, text: "FOREIGN" },
        durable: { aggregateID: "ses_other", seq: 99, version: 1 },
        sourceEpoch: "epoch_1",
      })
      test.relay.pushEvent("ses_a", {
        type: "session.text.ended",
        data: { assistantMessageID: "msg_dup", ordinal: 0, text: "DUPLICATE" },
        durable: { aggregateID: "ses_a", seq: 10, version: 1 },
        sourceEpoch: "epoch_1",
      })
      await test.flush()
      expect(textOf(test.store.state().view)).toEqual(["BASE"])
      expect(test.store.state().view?.watermark).toBe(10)

      sourceEpoch = "epoch_2"
      snapshotWatermark = 11
      const reads = () => test.relay.requests.filter((request) => request.operation === "session.snapshot").length
      test.relay.pushEvent("ses_a", {
        type: "session.text.ended",
        data: { assistantMessageID: "msg_new", ordinal: 0, text: "NEXT-EPOCH" },
        durable: { aggregateID: "ses_a", seq: 11, version: 1 },
        sourceEpoch: "epoch_2",
      })
      await test.flush()
      test.relay.pushResync("ses_a")
      await test.runUntil(() => reads() === 2)
      expect(textOf(test.store.state().view)).toEqual(["BASE"])
      expect(test.store.state().view?.watermark).toBe(10)
      replacement.resolve()
      await test.runUntil(() => test.store.state().view?.sourceEpoch === "epoch_2")
      expect(textOf(test.store.state().view)).toEqual(["NEW BASE"])
      expect(test.store.state().view?.watermark).toBe(11)
    } finally {
      replacement.resolve()
      await test.stop()
    }
  })

  test("drops an ephemeral delta that the snapshot already covers", async () => {
    const test = await harness({
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1",
        session: { title: "t", time: { created: 1, updated: 1 } },
        messages: [{ id: "msg_a", type: "assistant", agent: "god", content: [{ type: "text", text: "HELLO" }], time: { created: 1 } }],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: 10 },
      }),
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(textOf(test.store.state().view)).toEqual(["HELLO"])

      test.relay.pushEvent("ses_a", {
        type: "session.text.delta",
        data: { assistantMessageID: "msg_a", ordinal: 0, delta: " WORLD" },
        sourceEpoch: "epoch_1",
      })
      await test.flush()
      expect(textOf(test.store.state().view)).toEqual(["HELLO"])

      // A durable text boundary opens the next stream, so later deltas append again.
      test.relay.pushEvent("ses_a", {
        type: "session.text.started",
        data: { assistantMessageID: "msg_b", ordinal: 0 },
        durable: { aggregateID: "ses_a", seq: 11, version: 1 },
        sourceEpoch: "epoch_1",
      })
      await test.flush()
      test.relay.pushEvent("ses_a", {
        type: "session.text.delta",
        data: { assistantMessageID: "msg_b", ordinal: 0, delta: "STREAMED" },
        sourceEpoch: "epoch_1",
      })
      await test.flush()
      expect(textOf(test.store.state().view)).toContain("STREAMED")
    } finally {
      await test.stop()
    }
  })

  test("independently delivered deltas cannot extend finalized text before or after Step end, reopen or compaction", async () => {
    const part = { assistantMessageID: "msg_a", ordinal: 0 }
    const ended = { id: "msg_a", type: "assistant", agent: "god", content: [{ type: "text", text: "OK" }], time: { created: 1, completed: 4 } }
    const checkpoint = { jobID: "cmp_done", revision: 1, boundary: { messageID: "msg_a", seq: 4 }, metrics: { excludedMessages: 1, excludedParts: 1, inputTokens: 10, retainedTokens: 4 } }
    let watermark = 0
    const h = await harness({ mode: "tracks", snapshot: sessionID => ({
      sourceEpoch: "epoch_1", session: { id: sessionID },
      messages: watermark === 0 ? [] : watermark === 4 ? [ended] : [ended, { ...checkpoint, id: "msg_checkpoint", type: "compaction", trigger: "manual", status: "completed", time: { created: 5 } }],
      watermark: { type: "log.synced", aggregateID: sessionID, seq: watermark },
    }) })
    const send = async (type: string, data: Record<string, unknown>, seq?: number) => {
      h.relay.pushEvent("ses_a", { type, data, ...(seq === undefined ? {} : { durable: { aggregateID: "ses_a", seq, version: 1 } }) })
      await h.flush()
      if (seq !== undefined) await h.runUntil(() => h.store.state().view?.watermark === seq)
    }
    const late = () => send("session.text.delta", { ...part, delta: "K" })
    const text = () => textOf(h.store.state().view)
    try {
      await h.store.load()
      await h.runUntil(() => h.store.state().sessions.length > 0)
      await h.store.selectSession("ses_a")
      await send("session.step.started", { assistantMessageID: "msg_a", agent: "god", model }, 1)
      await send("session.text.started", part, 2)
      await send("session.text.delta", { ...part, delta: "O" })
      expect(text()).toEqual(["O"])
      await send("session.text.ended", { ...part, text: "OK" }, 3)
      expect(text()).toEqual(["OK"])
      await late()
      const beforeStepEnd = text()
      await send("session.step.ended", { assistantMessageID: "msg_a" }, 4)
      await late()
      expect([beforeStepEnd, text()]).toEqual([["OK"], ["OK"]])
      watermark = 4
      await h.store.reloadMessages()
      await late()
      expect(text()).toEqual(["OK"])
      await send("session.compaction.ended", checkpoint, 5)
      await late()
      expect(text()).toEqual(["OK"])
      watermark = 5
      await h.store.reloadMessages()
      await late()
      expect(text()).toEqual(["OK"])
      const next = { assistantMessageID: "msg_b", ordinal: 0 }
      await send("session.text.started", next, 6)
      await send("session.text.delta", { ...next, delta: "K" })
      expect(text()).toEqual(["OK", "K"])
      expect(h.relay.requests.filter(request => request.operation === "session.prompt")).toHaveLength(0)
    } finally { await h.stop() }
  })

  test("a resync keeps the streamed text of an open part and appends later deltas once", async () => {
    let watermark = 10
    const content: readonly unknown[] = [{ type: "text", text: "" }]
    const test = await harness({
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1",
        session: { title: "t", time: { created: 1, updated: 1 } },
        messages: [{ id: "msg_a", type: "assistant", agent: "god", content, time: { created: 1 } }],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: watermark },
      }),
    })
    const delta = (text: string) => test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_a", ordinal: 0, delta: text }, sourceEpoch: "epoch_1" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      delta("Hel")
      delta("lo")
      await test.runUntil(() => textOf(test.store.state().view).join("") === "Hello")

      watermark = 11
      await test.store.reloadMessages()
      expect(textOf(test.store.state().view)).toEqual(["Hello"])
      delta(" world")
      await test.runUntil(() => textOf(test.store.state().view).join("") === "Hello world")

      test.relay.pushEvent("ses_a", { type: "session.text.ended", data: { assistantMessageID: "msg_a", ordinal: 0, text: "Hello world!" },
        durable: { aggregateID: "ses_a", seq: 12, version: 1 }, sourceEpoch: "epoch_1" })
      await test.runUntil(() => textOf(test.store.state().view).join("") === "Hello world!")
    } finally {
      await test.stop()
    }
  }, 30_000)

  test("a retry during resync does not carry abandoned text into a reopened ordinal", async () => {
    let release!: () => void
    const gate = new Promise<void>((resolve) => { release = resolve })
    let reads = 0
    const snapshot = (sessionID: string, seq: number) => ({
      sourceEpoch: "epoch_1", session: { id: sessionID, title: "t", time: { created: 1, updated: 1 } },
      messages: [{ id: "msg_a", type: "assistant", agent: "god", content: [{ type: "text", text: "" }], time: { created: 1 } }],
      watermark: { type: "log.synced", aggregateID: sessionID, seq },
    })
    const test = await harness({
      snapshot: (id) => snapshot(id, 10),
      handler: async (request) => {
        if (request.operation !== "session.snapshot" || ++reads === 1) return "default"
        await gate
        return { ok: true, value: snapshot("ses_a", 12) }
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_a", ordinal: 0, delta: "abandoned" }, sourceEpoch: "epoch_1" })
      await test.runUntil(() => textOf(test.store.state().view).includes("abandoned"))
      const reload = test.store.reloadMessages()
      await test.runUntil(() => reads === 2)
      test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_a", ordinal: 0, delta: " more" }, sourceEpoch: "epoch_1" })
      await test.runUntil(() => textOf(test.store.state().view).includes("abandoned more"))
      test.relay.pushEvent("ses_a", { type: "session.retry.scheduled", data: { sessionID: "ses_a", assistantMessageID: "msg_a", attempt: 2, at: 20, error: { type: "provider.transport", message: "disconnected" } }, durable: { aggregateID: "ses_a", seq: 11, version: 1 }, sourceEpoch: "epoch_1" })
      await test.runUntil(() => test.store.state().view?.watermark === 11)
      release()
      await reload
      expect(textOf(test.store.state().view)).toEqual([""])
    } finally {
      release()
      await test.stop()
    }
  }, 30_000)

  test("a resync keeps an open thought and an open tool input, and never carries text into another part", async () => {
    let watermark = 10
    const messages: readonly unknown[] = [{ id: "msg_a", type: "assistant", agent: "god", time: { created: 1 }, content: [
      { type: "reasoning", text: "", time: { created: 1 } },
      { type: "tool", id: "call_1", name: "shell", time: { created: 2 }, state: { status: "streaming", input: "" } },
      { type: "reasoning", text: "", time: { created: 3 } },
    ] }]
    const test = await harness({
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1",
        session: { id: sessionID, title: "t", time: { created: 1, updated: 1 } },
        messages,
        watermark: { type: "log.synced", aggregateID: sessionID, seq: watermark },
      }),
    })
    const thought = (text: string) => test.relay.pushEvent("ses_a", { type: "session.reasoning.delta", data: { assistantMessageID: "msg_a", ordinal: 0, delta: text }, sourceEpoch: "epoch_1" })
    const input = (text: string) => test.relay.pushEvent("ses_a", { type: "session.tool.input.delta", data: { assistantMessageID: "msg_a", callID: "call_1", delta: text }, sourceEpoch: "epoch_1" })
    const part = (kind: "reasoning" | "tool") => {
      const message = test.store.state().view?.messages.find((item) => item.id === "msg_a")
      return message?.kind === "assistant" ? message.parts.find((item) => item.kind === kind) : undefined
    }
    const thoughtText = () => { const found = part("reasoning"); return found?.kind === "reasoning" ? found.text : undefined }
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      thought("Consider")
      input("{\"command\":")
      await test.runUntil(() => thoughtText() === "Consider")

      watermark = 11
      await test.store.reloadMessages()
      expect(part("reasoning")).toMatchObject({ text: "Consider" })
      expect(test.store.state().view?.messages.flatMap((item) => item.kind === "assistant" ? item.parts.flatMap((entry) => entry.kind === "reasoning" ? [entry.text] : []) : [])).toEqual(["Consider", ""])
      expect(part("tool")).toMatchObject({ status: "streaming", inputText: "{\"command\":" })
      thought(" more")
      input("\"ls\"}")
      await test.runUntil(() => thoughtText() === "Consider more")
      expect(part("tool")).toMatchObject({ inputText: "{\"command\":\"ls\"}" })
      test.relay.pushEvent("ses_a", { type: "session.reasoning.delta", data: { assistantMessageID: "msg_a", ordinal: 1, delta: "Fresh" }, sourceEpoch: "epoch_1" })
      await test.runUntil(() => test.store.state().view?.messages.some((item) => item.kind === "assistant" && item.parts.some((entry) => entry.kind === "reasoning" && entry.text === "Fresh")) === true)
      const texts = test.store.state().view?.messages.flatMap((item) => item.kind === "assistant" ? item.parts.flatMap((entry) => entry.kind === "reasoning" ? [entry.text] : []) : [])
      expect(texts).toEqual(["Consider more", "Fresh"])
    } finally {
      await test.stop()
    }
  }, 30_000)

  test("late ephemeral frames cannot change text from before a compaction after snapshot or reconnect", async () => {
    const test = await harness({
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1",
        session: { id: sessionID },
        messages: [
          { id: "msg_old", type: "assistant", agent: "god", content: [
            { type: "reasoning", text: "Old thought" }, { type: "text", text: "Old answer" },
          ], time: { created: 1 } },
          { id: "msg_boundary", type: "user", text: "Covered", time: { created: 2 } },
          { id: "msg_compact", type: "compaction", jobID: "cmp_1", trigger: "manual", status: "completed", revision: 1,
            boundary: { messageID: "msg_boundary", seq: 2 }, metrics: { excludedMessages: 2, excludedParts: 2, inputTokens: 100, retainedTokens: 40 }, time: { created: 3 } },
          { id: "msg_new", type: "assistant", agent: "god", content: [{ type: "text", text: "Visible" }], time: { created: 4 } },
        ],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: 10 },
      }),
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_old", "msg_boundary", "msg_compact", "msg_new"])

      const late = () => {
        test.relay.pushEvent("ses_a", { type: "session.reasoning.delta", data: { assistantMessageID: "msg_old", ordinal: 0, delta: "LATE THOUGHT" }, sourceEpoch: "epoch_1" })
        test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_old", ordinal: 0, delta: "LATE ANSWER" }, sourceEpoch: "epoch_1" })
        test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_old", ordinal: 1, delta: "UNKNOWN OLD PART" }, sourceEpoch: "epoch_1" })
      }
      late()
      await test.flush()
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_old", "msg_boundary", "msg_compact", "msg_new"])
      await test.store.reloadMessages()
      late()
      await test.flush()
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_old", "msg_boundary", "msg_compact", "msg_new"])
      expect(textOf(test.store.state().view)).toEqual(["Old answer", "Visible"])
    } finally {
      await test.stop()
    }
  })

  test("does not replay a covered delta received while a compacted snapshot is in flight", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.snapshot") await gate
        return "default" as const
      },
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1", session: { id: sessionID },
        messages: [
          { id: "msg_old", type: "assistant", agent: "god", content: [{ type: "text", text: "old" }], time: { created: 1 } },
          { id: "msg_boundary", type: "user", text: "covered", time: { created: 2 } },
          { id: "msg_compact", type: "compaction", jobID: "cmp_1", trigger: "manual", status: "completed", revision: 1,
            boundary: { messageID: "msg_boundary", seq: 2 }, metrics: { excludedMessages: 2, excludedParts: 1, inputTokens: 100, retainedTokens: 40 }, time: { created: 3 } },
        ],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: 10 },
      }),
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      const selection = test.store.selectSession("ses_a")
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.snapshot"))
      test.relay.pushEvent("ses_a", { type: "session.text.delta", data: { assistantMessageID: "msg_old", ordinal: 0, delta: "LATE" }, sourceEpoch: "epoch_1" })
      await test.flush()
      release?.()
      await selection
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_old", "msg_boundary", "msg_compact"])
      expect(textOf(test.store.state().view)).toEqual(["old"])
    } finally {
      release?.()
      await test.stop()
    }
  })

  test("initial snapshot does not replay buffered text it covers but retains an uncovered fragment", async () => {
    const reply = Promise.withResolvers<void>()
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.snapshot") await reply.promise
        return "default" as const
      },
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1", session: { id: sessionID },
        messages: [{ id: "msg_reply", type: "assistant", agent: "god", time: { created: 1 },
          content: [{ type: "text", text: "Hello" }, { type: "text", text: "" }] }],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: 11 },
      }),
    })
    const delta = (ordinal: number, delta: string) => test.relay.pushEvent("ses_a", {
      type: "session.text.delta", sourceEpoch: "epoch_1", data: { sessionID: "ses_a", assistantMessageID: "msg_reply", ordinal, delta },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      const selection = test.store.selectSession("ses_a")
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.snapshot"))
      delta(0, "lo")
      delta(1, "Next")
      await test.relay.delivered()
      // The binary subscription buffers these frames until snapshot hydration completes.
      expect(textOf(test.store.state().view)).not.toContain("Next")
      reply.resolve()
      await selection
      await test.runUntil(() => textOf(test.store.state().view).includes("Next"))
      expect(test.store.state().view?.watermark).toBe(11)
      expect(textOf(test.store.state().view)).toEqual(["Hello", "Next"])
      delta(0, " stale")
      delta(1, " part")
      await test.runUntil(() => textOf(test.store.state().view).includes("Next part"))
      expect(textOf(test.store.state().view)).toEqual(["Hello", "Next part"])
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot")).toHaveLength(1)
    } finally {
      reply.resolve()
      await test.stop()
    }
  })

  test("keeps deltas received while a snapshot is in flight", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.snapshot") await gate
        return "default" as const
      },
      snapshot: (sessionID) => ({
        sourceEpoch: "epoch_1",
        session: { title: "t", time: { created: 1, updated: 1 } },
        messages: [{ id: "msg_a", type: "assistant", agent: "god", content: [], time: { created: 1 } }],
        watermark: { type: "log.synced", aggregateID: sessionID, seq: 11 },
      }),
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      const selection = test.store.selectSession("ses_a")
      await Bun.sleep(5)
      test.relay.pushEvent("ses_a", {
        type: "session.text.delta",
        data: { assistantMessageID: "msg_a", ordinal: 0, delta: "STREAMED" },
        sourceEpoch: "epoch_1",
      })
      await test.flush()
      expect(textOf(test.store.state().view)).toEqual([])
      release?.()
      await selection
      await test.flush()
      expect(textOf(test.store.state().view)).toEqual(["STREAMED"])
    } finally {
      await test.stop()
    }
  })
})

describe("session state reads", () => {
  test("derives consumed user state from the projected timestamp", () => {
    const snapshot = snapshotOf({
      session: { title: "t" },
      messages: [
        { id: "msg_1", type: "user", text: "sent", time: { created: 1 } },
        { id: "msg_2", type: "user", text: "answered", time: { created: 2, consumed: 3 } },
      ],
      watermark: { type: "log.synced", aggregateID: "ses_a", seq: 2 },
    })
    expect(snapshot.messages[0]).toMatchObject({ kind: "user", state: "promoted" })
    expect(snapshot.messages[1]).toMatchObject({ kind: "user", state: "consumed" })
    // The projection carries no delivery mode, so none is invented.
    expect((snapshot.messages[0] as { delivery?: string }).delivery).toBeUndefined()
  })

  test("reports family-running roots from the authoritative status read", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.status"
      ? { ok: true, value: { running: ["ses_a"], attention: [] } } : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      expect(test.relay.requests.some((request) => request.operation === "session.status")).toBe(true)
      expect(test.store.state().sessions[0]?.running).toBe(true)
    } finally {
      await test.stop()
    }
  })

  test("leaves running unknown when the relay does not report it", async () => {
    const test = await harness({
      handler: (request) =>
        request.operation === "session.status" ? { ok: false, code: "unknown_operation", message: "unsupported" } : "default",
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.status"))
      expect(test.store.state().sessions[0]?.running).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("applies live status events and ignores todo updates without noise", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      test.relay.pushEvent("ses_a", { type: "session.status", data: { sessionID: "ses_a", status: { type: "busy" } } })
      await test.runUntil(() => test.store.state().view?.status === "running")
      expect(test.store.state().view?.status).toBe("running")

      test.relay.pushEvent("ses_a", { type: "session.step.started", data: { sessionID: "ses_a", assistantMessageID: "msg_retry", agent: "god", model } })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.id === "msg_retry") === true)

      test.relay.pushEvent("ses_a", {
        type: "session.status",
        data: { sessionID: "ses_a", status: { type: "retry", attempt: 2, message: "rate limited", next: 5_000 } },
      })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "assistant" && message.id === "msg_retry" && message.retry?.attempt === 2) === true)
      expect(test.store.state().view?.messages.find((message) => message.id === "msg_retry")).toMatchObject({ retry: { attempt: 2, code: "rate limited" } })

      test.relay.pushEvent("ses_a", { type: "session.idle", data: { sessionID: "ses_a" } })
      await test.runUntil(() => test.store.state().view?.status === "idle")
      expect(test.store.state().view?.status).toBe("idle")

      test.relay.pushEvent("ses_a", {
        type: "todo.updated",
        data: { sessionID: "ses_a", todos: [{ content: "ship it", status: "pending", priority: "high" }] },
      })
      await test.flush()
      expect(test.store.state().unhandledEvents).toBe(0)
      expect(test.store.state().view?.unhandledEvents).toBe(0)
    } finally {
      await test.stop()
    }
  })
})
