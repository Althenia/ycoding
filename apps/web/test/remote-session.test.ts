import { describe, expect, test } from "bun:test"
import { RemoteLimits, isRemoteLatencySample, type RemoteNoticeFrame } from "@ycoding-ai/remote"
import { canReplyToRequest, contextWindowDisplay, sessionExecutionLabel, visibleTranscriptMessages } from "../src/remote/projection"
import { createRemoteHttp } from "../src/remote/http"
import { latestPromptProcessing, pendingTrayItems, promptReceipt } from "../src/remote/view-model"
import { createRemoteStore, readSessionInfo, type RemoteStore } from "../src/remote/store"
import { createRemoteTransport, type RemoteRequestTiming, type RemoteTransport, type RemoteTransportStatus } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { startRelayDouble, waitFor, type RelayDouble, type RelayHandlerOutcome, type RelayHandlerResult } from "./relay-double"
import { Connector_ErrorSchema, create, encodeLossless, encodeStrict, ResultSchema, TypedPayloadSchema } from "@ycoding-ai/remote"

test("daily usage table provides a fallback for unreported spend", async () => {
  const usage = await Bun.file(new URL("../src/remote/ui/usage.tsx", import.meta.url)).text()
  expect(usage).toContain('<td>{spendCostText(entry) || "—"}</td>')
})

const manualModes = { permissions: "manual", guardrails: "manual", answers: "manual" } as const

const setsGoal = (request: { operation: string; input?: Readonly<Record<string, unknown>> }) =>
  request.operation === "session.autonomy.set" && typeof request.input?.goal === "string"

const autonomyData = (state: Record<string, unknown>) => ({
  ...state,
  effective: {
    permissions: state.permissions ?? "manual",
    guardrails: state.guardrails ?? "manual",
    answers: state.answers ?? "manual",
    inherited: {},
    deferred: state.defer !== undefined,
    guardrailsEnabled: true,
    execution: state.execution ?? "sandboxed",
  },
})

type Harness = {
  readonly store: RemoteStore
  readonly relay: RelayDouble
  readonly flush: () => Promise<void>
  readonly runUntil: (predicate: () => boolean, attempts?: number) => Promise<void>
  readonly stop: () => Promise<void>
  readonly expireRequest: (beforeExpire?: () => void) => Promise<void>
  readonly probes: { readonly delays: () => number[]; readonly fireNext: () => Promise<number | undefined> }
  readonly page: { readonly hide: () => void; readonly show: () => void; readonly online: () => void }
}

const probeDelays = new Set([2_000, 4_000, 8_000, 16_000, 32_000, 60_000])

const noAgent = (atMs: number): RelayHandlerOutcome => ({
  wire: (peer) => {
    peer.control({ case: "notice", value: { kind: { case: "offline", value: { atMs: BigInt(atMs) } } } })
    peer.close(1012, "EPOCH")
  },
})

const flushUntilQuiet = async (test: Harness, turns = 6) => {
  for (let turn = 0; turn < turns; turn += 1) { await test.flush(); await Bun.sleep(5) }
}

async function harness(options: {
  createAttachmentSocket?: (url: string, protocol: string) => WebSocket
  handler?: (request: { operation: string; input?: Readonly<Record<string, unknown>>; sessionID?: string }) => RelayHandlerResult
  messages?: Record<string, readonly unknown[]>
  watermark?: number
  autonomy?: unknown
  permissions?: readonly unknown[]
  guardrailRequests?: readonly unknown[]
  forms?: readonly unknown[]
  now?: () => number
  clock?: { now: number }
  heldDeadlineMs?: number
  paceLongTimers?: boolean
  requestTimeoutMs?: number
  latencyUploadIntervalMs?: number
} = {}): Promise<Harness> {
  const relay = await startRelayDouble({
    handler: options.handler,
    messages: options.messages,
    watermark: options.watermark,
    autonomy: options.autonomy,
    permissions: options.permissions,
    guardrailRequests: options.guardrailRequests,
    forms: options.forms,
    advertisedSessions: ["ses_a", "ses_b"],
  })
  const timers: (() => void)[] = []
  const longTimers = new Set<ReturnType<typeof setTimeout>>()
  const probes: { ms: number; callback: () => void }[] = []
  const listeners = { visibilitychange: new Set<EventListener>(), online: new Set<EventListener>() }
  const page = { hidden: false }
  const listen = (type: string, listener: EventListenerOrEventListenerObject) => { if (typeof listener === "function") listeners[type as keyof typeof listeners]?.add(listener) }
  const unlisten = (type: string, listener: EventListenerOrEventListenerObject) => { if (typeof listener === "function") listeners[type as keyof typeof listeners]?.delete(listener) }
  const clock = options.clock
  const scheduled = new Set<{ at: number; callback: () => void }>()
  const requestDeadlines = new Set<() => void>()
  const schedule = (callback: () => void, ms = 0) => {
    if (clock) {
      const timer = { at: clock.now + ms, callback }
      scheduled.add(timer)
      return () => { scheduled.delete(timer) }
    }
    if (options.heldDeadlineMs !== undefined && ms <= options.heldDeadlineMs && ms > options.heldDeadlineMs - 1_000) {
      requestDeadlines.add(callback)
      return () => { requestDeadlines.delete(callback) }
    }
    if (ms >= 1_000) {
      if (probeDelays.has(ms)) {
        const entry = { ms, callback }
        probes.push(entry)
        return () => { const index = probes.indexOf(entry); if (index >= 0) probes.splice(index, 1) }
      }
      if (!options.paceLongTimers || ms > 10_000) return () => {}
      const timer = setTimeout(() => { longTimers.delete(timer); callback() }, ms)
      longTimers.add(timer)
      return () => { clearTimeout(timer); longTimers.delete(timer) }
    }
    timers.push(callback)
    return () => {
      const index = timers.indexOf(callback)
      if (index >= 0) timers.splice(index, 1)
    }
  }
  const flush = async () => {
    await relay.delivered()
    await Bun.sleep(15)
    if (clock) {
      clock.now += 100
      for (const timer of [...scheduled]) {
        if (timer.at <= clock.now && scheduled.delete(timer)) timer.callback()
      }
    }
    const pending = timers.splice(0)
    for (const callback of pending) callback()
  }
  let nextMessage = 0
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers) =>
      createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20, schedule, createSocket: relay.createSocket,
        createAttachmentSocket: options.createAttachmentSocket,
        ...(options.requestTimeoutMs === undefined ? {} : { requestTimeoutMs: options.requestTimeoutMs }) }),
    schedule,
    document: { get hidden() { return page.hidden }, addEventListener: listen, removeEventListener: unlisten },
    window: { addEventListener: listen, removeEventListener: unlisten },
    batchMs: 20,
    now: options.now ?? (() => 1_000),
    ...(clock === undefined ? {} : { monotonicNow: () => clock.now }),
    createMessageID: () => `msg_local_${++nextMessage}`,
    ...(options.latencyUploadIntervalMs === undefined ? {} : { latencyUploadIntervalMs: options.latencyUploadIntervalMs }),
  })
  const runUntil = async (predicate: () => boolean, attempts = 100) => {
    for (let index = 0; index < attempts && !predicate(); index += 1) {
      await flush()
      await Bun.sleep(5)
    }
    if (!predicate()) throw new Error("runUntil did not settle")
  }
  return {
    store,
    relay,
    flush,
    runUntil,
    stop: async () => {
      store.dispose()
      longTimers.forEach(clearTimeout)
      await relay.stop()
    },
    expireRequest: async (beforeExpire) => {
      await waitFor(() => requestDeadlines.size === 1)
      expect(requestDeadlines.size).toBe(1)
      const [expire] = requestDeadlines
      requestDeadlines.delete(expire!)
      beforeExpire?.()
      expire!()
    },
    probes: {
      delays: () => probes.map((entry) => entry.ms),
      fireNext: async () => {
        const next = probes.shift()
        if (next === undefined) return undefined
        next.callback()
        return next.ms
      },
    },
    page: {
      hide: () => { page.hidden = true; listeners.visibilitychange.forEach((listener) => listener(new Event("visibilitychange"))) },
      show: () => { page.hidden = false; listeners.visibilitychange.forEach((listener) => listener(new Event("visibilitychange"))) },
      online: () => listeners.online.forEach((listener) => listener(new Event("online"))),
    },
  }
}

type FakeSocket = {
  readonly publish: (status: RemoteTransportStatus) => void
  readonly sessions: (sessionIDs: readonly string[]) => void
  readonly event: (sessionID: string, event: unknown) => void
  readonly statusFrame: (running: readonly string[], attention: readonly string[]) => void
  readonly notices: (frame: RemoteNoticeFrame) => void
  readonly reconnect: () => void
  readonly timing: (sample: RemoteRequestTiming) => void
  readonly unsubscribes: string[]
  readonly requests: string[]
}

/**
 * Drives the store through injected transports so a replaced socket's callbacks are
 * delivered by hand, in any order. A real socket cannot be asked to publish a frame
 * after the connection that replaced it is already live.
 */
async function fakeConnectionHarness(options: {
  readonly latencyUploadIntervalMs?: number
  readonly autonomy?: unknown
  readonly snapshot?: (sessionID: string) => Promise<unknown>
} = {}) {
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a", "ses_b"] })
  const sockets: FakeSocket[] = []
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
    await Bun.sleep(15)
    const pending = timers.splice(0)
    for (const callback of pending) callback()
  }
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (_deviceID, handlers) => {
      const socket: FakeSocket = {
        publish: (status) => handlers.onStatus?.(status),
        sessions: (_sessionIDs) => handlers.onSessions?.(),
        event: (sessionID, event) => handlers.onEvents?.(sessionID, [event]),
        statusFrame: (running, attention) => handlers.onSessionStatus?.({ running, attention }),
        notices: (frame) => handlers.onNotices?.(frame),
        reconnect: () => handlers.onReconnect?.(),
        timing: (sample) => handlers.onRequestTiming?.(sample),
        unsubscribes: [],
        requests: [],
      }
      sockets.push(socket)
      const transport: RemoteTransport = {
        connect: () => {
          handlers.onStatus?.({ kind: "open" })
          handlers.onSessionStatus?.({ running: [], attention: [] })
        },
        // The replaced socket reports nothing; these cases publish its late frames by hand.
        close: () => {},
        setPriority: () => {},
        status: () => ({ kind: "open" }),
        hasMatchingContract: () => true,
        request: async (operation, input) => {
          socket.requests.push(operation)
          if (operation === "session.autonomy.get" && options.autonomy !== undefined) return { status: "ok", value: { data: options.autonomy } }
          if (operation === "event.subscribe") return { status: "ok", value: { subscription_id: `sub_${input?.sessionID}` } }
          if (operation === "event.unsubscribe") socket.unsubscribes.push(String(input?.sessionID))
          if (operation === "session.snapshot") {
            if (options.snapshot) return { status: "ok", value: await options.snapshot(String(input?.sessionID)) }
            return {
              status: "ok",
              value: { data: {
                sourceEpoch: "epoch_1",
                session: { title: "t" },
                messages: [],
                watermark: { type: "log.synced", aggregateID: input?.sessionID, seq: 0 },
              } },
            }
          }
          if (operation === "notice.subscribe") return { status: "ok", value: { notices: [], total: 0, unavailable: false } }
          if (operation === "session.log.read") return { status: "ok", value: { data: { items: [], watermark: 0 } } }
          if (operation === "workspace.list") return { status: "ok", value: { data: [] } }
          if (operation === "session.list") return { status: "ok", value: { data: { data: [], cursor: {} } } }
          if (operation === "session.status") return { status: "ok", value: { running: [], attention: [] } }
          return { status: "ok", value: { data: {} } }
        },
      }
      return transport
    },
    schedule,
    batchMs: 20,
    ...(options.latencyUploadIntervalMs === undefined ? {} : { latencyUploadIntervalMs: options.latencyUploadIntervalMs }),
    now: () => 1_000,
  })
  return {
    relay,
    store,
    sockets,
    flush,
    stop: async () => {
      store.dispose()
      await relay.stop()
    },
  }
}

const unknownOperation = (message: string): RelayHandlerOutcome => ({
  wire: (peer, dispatch) => peer.body({
    case: "result",
    value: create(ResultSchema, {
      requestId: dispatch.requestID,
      operationId: dispatch.operation.operationId,
      settlement: dispatch.operation.settlement,
      outcome: {
        case: "error",
        value: create(TypedPayloadSchema, {
          typeName: Connector_ErrorSchema.typeName,
          payload: encodeStrict(Connector_ErrorSchema, create(Connector_ErrorSchema, { code: 3, message: encodeLossless(message) })),
        }),
      },
    }),
  }),
})

describe("remote store integration", () => {
  test("undecided consent shows the consent state and holds telemetry uploads", async () => {
    const test = await harness({ latencyUploadIntervalMs: 20, handler: (request) => request.operation === "telemetry.consent.get"
      ? { ok: true, value: { data: { noticeVersion: 1 } } } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "undecided")
      test.store.latency.recordClient("prompt.admit", 9)
      await test.flush()
      expect(test.store.state().telemetryConsent.status).toBe("undecided")
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.append")).toEqual([])
    } finally { await test.stop() }
  })

  test("telemetry consent writes are one-shot and reflect confirmed decisions", async () => {
    let attempts = 0
    const test = await harness({ handler: (request) => {
      if (request.operation !== "telemetry.consent.set") return "default"
      attempts += 1
      return { ok: false, code: "forbidden", message: "failed" }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "enabled")
      expect(await test.store.setTelemetryConsent(false)).toEqual({ status: "failed" })
      expect(attempts).toBe(1)
      expect(test.store.state().telemetryConsent.error).toContain("could not be saved")
    } finally { await test.stop() }
  })

  test("confirmed Agree and Not now choices save their explicit machine-wide decisions", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "enabled")
      expect(await test.store.setTelemetryConsent(false)).toMatchObject({ status: "ok", consent: { enabled: false, noticeVersion: 1 } })
      expect(test.store.state().telemetryConsent.status).toBe("disabled")
      expect(await test.store.setTelemetryConsent(true)).toMatchObject({ status: "ok", consent: { enabled: true, noticeVersion: 1 } })
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.consent.set").map((request) => request.input)).toEqual([
        { enabled: false, noticeVersion: 1 }, { enabled: true, noticeVersion: 1 },
      ])
    } finally { await test.stop() }
  })

  test("old connector consent operations stay unsupported and telemetry remains unuploaded", async () => {
    const test = await harness({ latencyUploadIntervalMs: 20, handler: (request) => request.operation === "telemetry.consent.get"
      ? { ok: false, code: "unknown_operation", message: "unsupported" } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "unsupported")
      test.store.latency.recordClient("transcript.load", 8)
      await test.flush()
      expect(test.store.state().telemetryConsent.status).toBe("unsupported")
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.append")).toEqual([])
    } finally { await test.stop() }
  })

  test("a TelemetryDisabled append halts the upload and refreshes machine consent", async () => {
    let consentReads = 0
    let appendAttempted = false
    const test = await harness({ latencyUploadIntervalMs: 20, handler: (request) => {
      if (request.operation === "telemetry.consent.get") {
        consentReads += 1
        return { ok: true, value: { data: { noticeVersion: 1, consent: { enabled: !appendAttempted, noticeVersion: 1, decidedAt: 1 } } } }
      }
      if (request.operation === "telemetry.append") { appendAttempted = true; return { ok: false, code: "telemetry_disabled", message: "disabled" } }
      return "default"
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "disabled")
      expect(consentReads).toBeGreaterThanOrEqual(2)
      const attempts = test.relay.requests.filter((request) => request.operation === "telemetry.append").length
      await test.flush()
      expect(attempts).toBe(1)
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.append")).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("records the server timestamp of a subscribed session event", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "enabled")
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { id: "evt_timed", type: "session.status", created: 500, data: { sessionID: "ses_a", status: { type: "busy" } } })
      await test.runUntil(() => test.store.latency.snapshot().samples.some((sample) => sample.kind === "client" && sample.metric === "stream.delay"))
      expect(test.store.latency.snapshot().samples).toContainEqual(expect.objectContaining({ kind: "client", surface: "web", metric: "stream.delay", durationMs: 500 }))
    } finally { await test.stop() }
  })

  test("a store callback without a server timestamp contributes no stream delay", async () => {
    const test = await fakeConnectionHarness()
    try {
      await test.store.load()
      await test.store.selectSession("ses_a")
      const socket = test.sockets.at(-1)!
      const event = { id: "evt_timed", type: "session.status", data: { sessionID: "ses_a", status: { type: "busy" } } }
      socket.event("ses_a", { ...event, created: 500 })
      socket.event("ses_a", { ...event, id: "evt_untimed" })
      expect(test.store.latency.snapshot().samples.filter(sample => sample.kind === "client" && sample.metric === "stream.delay"))
        .toMatchObject([{ durationMs: 500 }])
    } finally { await test.stop() }
  })

  test("reports an old machine as unsupported without repeatedly uploading the same samples", async () => {
    const test = await harness({ latencyUploadIntervalMs: 20, handler: (request) => request.operation === "telemetry.append"
      ? unknownOperation("Update YCoding") : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().telemetryConsent.status === "enabled")
      test.store.latency.recordClient("transcript.load", 8)
      await test.runUntil(() => test.store.state().latencySync === "unsupported")
      const attempts = test.relay.requests.filter((request) => request.operation === "telemetry.append").length
      expect(attempts).toBe(1)
      await test.flush()
      await test.flush()
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.append")).toHaveLength(attempts)
    } finally { await test.stop() }
  })

  test("clearing the tab drops queued unsent machine telemetry", async () => {
    const test = await fakeConnectionHarness({ latencyUploadIntervalMs: 20 })
    try {
      await test.store.load()
      await waitFor(() => test.sockets.length > 0)
      const socket = test.sockets[0]!
      socket.timing({ operation: "session.list", outcome: "ok", queueMs: 0, settlementMs: 8, totalMs: 8 })
      test.store.latency.clear()
      await test.flush()
      expect(socket.requests.filter((operation) => operation === "telemetry.append")).toEqual([])
      expect(test.store.latency.snapshot().samples).toEqual([])
    } finally { await test.stop() }
  })

  test("reads only bounded machine-stored samples and fences a replaced device", async () => {
    const sample = { kind: "request", at: "2026-10-04T12:00:00.000Z", operation: "session.list", outcome: "ok", queueMs: 0, settlementMs: 8, totalMs: 8 } as const
    const row = { receivedAt: Date.UTC(2026, 9, 4, 12), sample }
    let release = (_value: unknown) => {}
    const gate = new Promise<unknown>((resolve) => { release = resolve })
    let lists = 0
    const test = await harness({ handler: (request) => {
      if (request.operation !== "telemetry.list") return "default"
      lists += 1
      return lists <= 2 ? { ok: true, value: { data: [row], cursor: { next: "opaque_1" } } } : gate.then((value) => ({ ok: true, value }))
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      expect(await test.store.readStoredLatency()).toEqual({ status: "ok", data: [row], next: "opaque_1" })
      expect(await test.store.readStoredLatency("opaque_1")).toEqual({ status: "failed" })
      const pending = test.store.readStoredLatency("opaque_1")
      await test.runUntil(() => lists === 3)
      test.store.connect("dev_2")
      release({ data: [row], cursor: {} })
      expect((await pending).status).toBe("unavailable")
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.list").map((request) => request.input)).toEqual([undefined, { before: "opaque_1" }, { before: "opaque_1" }])
    } finally { await test.stop() }
  })

  test("reports a machine that cannot read stored samples as unsupported", async () => {
    const test = await harness({ handler: (request) => request.operation === "telemetry.list" ? unknownOperation("Update YCoding") : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      expect(await test.store.readStoredLatency()).toEqual({ status: "unsupported" })
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.list")).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("automatically batches only sanitized selected-machine timings and never records its own upload", async () => {
    const test = await harness({ latencyUploadIntervalMs: 20, handler: (request) =>
      request.operation === "telemetry.append" ? { ok: true, value: { accepted: Array.isArray(request.input?.samples) ? request.input.samples.length : 0 } } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "telemetry.append"))
      const uploads = test.relay.requests.filter((request) => request.operation === "telemetry.append")
      const samples = uploads.flatMap((request) => Array.isArray(request.input?.samples) ? request.input.samples : [])
      expect(samples.length).toBeGreaterThan(0)
      expect(samples.length).toBeLessThanOrEqual(20)
      expect(samples.every(isRemoteLatencySample)).toBe(true)
      expect(samples.some((sample) => typeof sample === "object" && sample !== null && "operation" in sample && sample.operation === "account.read")).toBe(false)
      expect(samples.some((sample) => typeof sample === "object" && sample !== null && "operation" in sample && sample.operation === "telemetry.append")).toBe(false)
      expect(JSON.stringify(samples)).not.toMatch(/ses_a|dev_1|user_1|"(?:text|input|value|url)":/)
      await test.flush()
      expect(test.relay.requests.filter((request) => request.operation === "telemetry.append")).toHaveLength(uploads.length)
    } finally { await test.stop() }
  })

  test("records real relay list and account timings without recording request or response contents", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      const report = test.store.latency.snapshot()
      expect(report.samples).toContainEqual(expect.objectContaining({ kind: "request", operation: "account.read", outcome: "ok" }))
      expect(report.samples).toContainEqual(expect.objectContaining({ kind: "request", operation: "session.list", outcome: "ok" }))
      const list = report.samples.find((sample) => sample.kind === "request" && sample.operation === "session.list")
      expect(list).toMatchObject({ queueMs: expect.any(Number), settlementMs: expect.any(Number), totalMs: expect.any(Number) })
      expect(JSON.stringify(report)).not.toMatch(/ses_a|dev_1|user_1|Studio Mac|"(?:message|input|value)":/)
    } finally { await test.stop() }
  })

  test("keeps only recent anonymous latency samples from the active machine and clears them on replacement and disconnect", async () => {
    const test = await fakeConnectionHarness()
    try {
      await test.store.load()
      await waitFor(() => test.sockets.length > 0)
      const first = test.sockets[0]!
      for (let index = 0; index < 65; index += 1) first.timing({ operation: "session.list", outcome: "ok", queueMs: 0, settlementMs: index, totalMs: index })
      const report = test.store.latency.snapshot()
      expect(report.samples).toHaveLength(60)
      expect(report.samples[0]).toMatchObject({ kind: "request", operation: "session.list", settlementMs: 5 })
      expect(report.samples.at(-1)).toMatchObject({ operation: "session.list", settlementMs: 64 })
      expect(JSON.stringify(report)).not.toMatch(/ses_a|dev_1|user_1|private/)
      test.store.connect("dev_2")
      expect(test.store.latency.snapshot().samples).toEqual([])
      first.timing({ operation: "session.list", outcome: "failed", queueMs: 1, settlementMs: 10, totalMs: 11 })
      expect(test.store.latency.snapshot().samples).toEqual([])
      test.sockets.at(-1)!.timing({ operation: "session.list", outcome: "unknown", queueMs: 1, settlementMs: 10, totalMs: 11 })
      expect(test.store.latency.snapshot().samples).toHaveLength(1)
      test.store.disconnect()
      expect(test.store.latency.snapshot().samples).toEqual([])
    } finally { await test.stop() }
  })

  test("compacts the selected Session without sending a prompt or clearing another Session's draft", async () => {
    let release = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.compact") return "default" as const
      await gate
      return { ok: true as const, value: { data: { id: request.input?.id, sessionID: request.sessionID, trigger: "manual", status: "ended", requestedThrough: { messageID: "msg_1", seq: 1 }, timeCreated: 100 } } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      const pending = test.store.compactSession()
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.compact"))
      const request = test.relay.requests.find((request) => request.operation === "session.compact")!
      expect(request.sessionID).toBe("ses_a")
      expect(request.input?.id).toMatch(/^cmp_[A-Za-z0-9_-]+$/)
      expect(test.store.state().mutations.find((mutation) => mutation.operation === "session.compact")?.state).toBe("sending")
      await test.store.selectSession("ses_b")
      test.store.setDraft("ses_b", "Keep this draft")
      release()
      expect(await pending).toBe(true)
      expect(test.store.state().activeSessionID).toBe("ses_b")
      expect(test.store.state().drafts.ses_b).toBe("Keep this draft")
      expect(test.store.state().mutations.some((mutation) => mutation.operation === "session.compact")).toBe(false)
      expect(test.store.state().mutationToasts ?? []).toEqual([])
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt" || request.operation === "session.command")).toEqual([])
    } finally { release(); await test.stop() }
  })

  test("settles a long compaction from its durable job instead of the request timeout", async () => {
    const test = await harness({ heldDeadlineMs: RemoteLimits.compactionTimeoutMs, handler: (request) => request.operation === "session.compact"
      ? new Promise<RelayHandlerOutcome>(() => {})
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      const pending = test.store.compactSession()
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.compact"))
      const jobID = test.relay.requests.find((request) => request.operation === "session.compact")!.input!.id as string
      test.relay.pushEvent("ses_a", { type: "session.compaction.started", data: { sessionID: "ses_a", jobID }, created: 10 })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "compaction" && message.jobID === jobID) ?? false)
      await test.expireRequest()
      await test.runUntil(() => test.store.latency.snapshot().samples.some((sample) => sample.kind === "request" && sample.operation === "session.compact" && sample.outcome === "unknown"))
      await test.runUntil(() => test.relay.requests.length > 0 && test.store.state().mutations.find((mutation) => mutation.operation === "session.compact")?.state === "sending", 30)
      expect(test.store.state().mutations.find((mutation) => mutation.operation === "session.compact")?.state).toBe("sending")
      expect(test.store.state().mutationToasts ?? []).toEqual([])
      test.relay.pushEvent("ses_a", { type: "session.compaction.ended", data: { sessionID: "ses_a", jobID, revision: 1, boundary: { messageID: "msg_1", seq: 1 }, metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 1_000, retainedTokens: 400 } }, created: 20 })
      await test.runUntil(() => !test.store.state().mutations.some((mutation) => mutation.operation === "session.compact"))
      expect(await pending).toBe(true)
      expect(test.store.state().mutationToasts ?? []).toEqual([])
    } finally { await test.stop() }
  })

  test("reports a compaction whose durable job fails after the request lost its outcome", async () => {
    const test = await harness({ heldDeadlineMs: RemoteLimits.compactionTimeoutMs, handler: (request) => request.operation === "session.compact"
      ? new Promise<RelayHandlerOutcome>(() => {})
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      const pending = test.store.compactSession()
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.compact"))
      const jobID = test.relay.requests.find((request) => request.operation === "session.compact")!.input!.id as string
      test.relay.pushEvent("ses_a", { type: "session.compaction.started", data: { sessionID: "ses_a", jobID }, created: 10 })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "compaction" && message.jobID === jobID) ?? false)
      await test.expireRequest()
      await test.runUntil(() => test.store.latency.snapshot().samples.some((sample) => sample.kind === "request" && sample.operation === "session.compact" && sample.outcome === "unknown"))
      test.relay.pushEvent("ses_a", { type: "session.compaction.failed", data: { sessionID: "ses_a", jobID, code: "provider_failed", error: { type: "compaction.failed", message: "Compaction failed: provider_failed" } }, created: 20 })
      await test.runUntil(() => test.store.state().mutations.find((mutation) => mutation.operation === "session.compact")?.state === "failed")
      expect(await pending).toBe(false)
      expect(test.store.state().mutationToasts).toMatchObject([{ state: "failed", detail: "Compaction failed: provider_failed" }])
    } finally { await test.stop() }
  })

  test("keeps a failed compaction visible and retries only explicitly with its same ID", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.compact"
      ? { ok: true, value: { data: { id: request.input?.id, sessionID: request.sessionID, trigger: "manual", status: "failed", failure: "provider_failed", requestedThrough: { messageID: "msg_1", seq: 1 }, timeCreated: 100 } } }
      : "default" })
    try {
      expect(await test.store.compactSession()).toBe(false)
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      expect(await test.store.compactSession()).toBe(false)
      const mutation = test.store.state().mutations.find((entry) => entry.operation === "session.compact")!
      expect(mutation.state).toBe("failed")
      expect(test.store.state().mutationToasts).toMatchObject([{ state: "failed", detail: "Compaction failed: provider_failed" }])
      expect(test.relay.requests.filter((request) => request.operation === "session.compact")).toHaveLength(1)
      await test.store.retryMutation(mutation.id)
      expect(test.relay.requests.filter((request) => request.operation === "session.compact").map((request) => request.input?.id)).toEqual([mutation.input.id, mutation.input.id])
    } finally { await test.stop() }
  })

  test("pages through completed, running and pruned compactions to the first message without showing any of them", async () => {
    const metrics = { excludedMessages: 5, excludedParts: 0, inputTokens: 1_000, retainedTokens: 400 }
    const user = (id: string, created: number) => ({ id, type: "user", text: id, time: { created } })
    const pages: Record<string, { readonly before?: string; readonly messages: readonly unknown[] }> = {
      newest: { before: "middle", messages: [{ id: "msg_running", type: "compaction", jobID: "cmp_new", trigger: "manual", status: "running", time: { created: 8 } }, user("msg_after", 9)] },
      middle: { before: "covered", messages: [
        user("msg_middle", 4),
        { id: "msg_complete", type: "compaction", jobID: "cmp_done", trigger: "manual", status: "completed", revision: 1, boundary: { messageID: "msg_covered", seq: 2 }, metrics, time: { created: 5 } },
        user("msg_retained", 6),
      ] },
      covered: { messages: [
        { id: "msg_compaction_abc", type: "synthetic", text: "<conversation-checkpoint>summary</conversation-checkpoint>", description: "Compaction checkpoint", metadata: { compactionCheckpoint: { manifestDigest: "abc", through: 4 } }, time: { created: 1 } },
        user("msg_first", 2), user("msg_covered", 3),
      ] },
    }
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: { sourceEpoch: "epoch_1", session: { id: request.sessionID }, watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 10 }, ...pages[typeof request.input?.before === "string" ? request.input.before : "newest"] } }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      expect(test.store.state().history?.before).toBe("middle")
      await test.store.loadOlderMessages()
      expect(test.store.state().history?.before).toBe("covered")
      await test.store.loadOlderMessages()
      expect(test.store.state().history?.before).toBeUndefined()
      expect(visibleTranscriptMessages(test.store.state().view?.messages ?? []).map((message) => message.id)).toEqual(["msg_first", "msg_covered", "msg_middle", "msg_retained", "msg_after"])
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot").map((request) => request.input?.before)).toEqual([undefined, "middle", "covered"])
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(0)
    } finally { await test.stop() }
  })

  test("continues paging for pending, running and failed compactions", async () => {
    const statuses = ["pending", "running", "failed"] as const
    for (const status of statuses) {
      const test = await harness({ handler: (request) => request.operation === "session.snapshot"
        ? { ok: true, value: { sourceEpoch: "epoch_1", session: { id: request.sessionID }, watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 10 },
          ...(request.input?.before ? {} : { before: "older" }), messages: request.input?.before ? [
            { id: "msg_old", type: "user", text: "old", time: { created: 1 } },
          ] : [{ id: "msg_compact", type: "compaction", jobID: "cmp_new", trigger: "manual", status,
            ...(status === "failed" ? { code: "provider_failed", error: { type: "compaction.failed", message: "Failed" } } : {}), time: { created: 2 } }] } }
        : "default" })
      try {
        await test.store.load()
        await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
        await test.store.selectSession("ses_a")
        await test.store.loadOlderMessages()
        expect(test.store.state().history?.before).toBeUndefined()
        expect(test.store.state().view?.messages.some((message) => message.id === "msg_old")).toBe(true)
        expect(test.relay.requests.filter((request) => request.operation === "session.snapshot").map((request) => request.input?.before)).toEqual([undefined, "older"])
      } finally { await test.stop() }
    }
  })

  test("exposes an unresolved first carousel read and releases it after an authoritative empty result", async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.list" || request.input?.workspace !== undefined) return "default" as const
      if (request.input?.status === "running") await gate
      return { ok: true as const, value: { data: [] } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.list" && request.input?.status === "running"))
      expect(test.store.state().carouselStatus).toBe("loading")
      expect(test.store.state().carouselSessions).toEqual([])
      release()
      await test.runUntil(() => test.store.state().carouselStatus === "ready")
      expect(test.store.state().carouselSessions).toEqual([])
    } finally { release(); await test.stop() }
  })

  test("refreshes failed empty Session inventory without replacing its connection or selected draft", async () => {
    let mode: "failed" | "empty" | "populated" = "failed"
    const clock = { now: 1_000 }
    const test = await harness({ clock, handler: (request) => {
      if (request.operation === "workspace.list") return { ok: true, value: { data: [] } }
      if (request.operation !== "session.list") return "default"
      if (mode === "failed") return { ok: false, code: "invalid_message", message: "Synthetic Session inventory failed" }
      return { ok: true, value: { data: mode === "populated" && request.input?.status === "idle" ? [{ id: "ses_a", title: "Recovered Session", time: { created: 1, updated: 2 } }] : [] } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessionListStatus === "ready")
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().carouselStatus === "error")
      expect(test.store.state().connection.kind).toBe("connected")
      expect(test.store.state().sessionGroups).toEqual([])
      expect(test.store.state().sessions).toEqual([])
      await test.store.selectSession("ses_a")
      test.store.setDraft("ses_a", "Keep this synthetic draft")
      const generation = test.store.state().generation
      const deviceID = test.store.state().activeDeviceID
      const requestsBefore = test.relay.requests.length
      mode = "empty"
      clock.now += 6_000
      test.store.refreshSessions()
      test.store.refreshSessions()
      await test.runUntil(() => test.store.state().carouselStatus === "ready")
      expect(test.store.state().carouselSessions).toEqual([])
      mode = "populated"
      clock.now += 6_000
      test.store.refreshSessions()
      await test.runUntil(() => test.store.state().carouselSessions?.some((session) => session.title === "Recovered Session") === true)
      expect(test.store.state().generation).toBe(generation)
      expect(test.store.state().activeDeviceID).toBe(deviceID)
      expect(test.store.state().activeSessionID).toBe("ses_a")
      expect(test.store.state().drafts.ses_a).toBe("Keep this synthetic draft")
      expect(test.relay.requests.slice(requestsBefore).every((request) => !/^(session\.(create|prompt|command|switchModel|interrupt))$/.test(request.operation))).toBe(true)
      test.store.disconnect()
      const disconnectedRequests = test.relay.requests.length
      test.store.refreshSessions()
      await test.flush()
      expect(test.relay.requests.length).toBe(disconnectedRequests)
    } finally { await test.stop() }
  })

  test("keeps resident Sessions stable through a delayed filter until the keyed result settles", async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.list" || request.input?.search !== "Alpha") return "default" as const
      await gate
      return { ok: true as const, value: { data: [{ id: "ses_a", title: "Alpha session", agent: "god", model: { providerID: "openai", id: "gpt-5" }, time: { created: 1, updated: 2 } }] } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      const first = test.store.state().sessions.find((session) => session.id === "ses_a")
      test.store.searchSessions("Alpha")
      expect(test.store.state().sessionListStatus).toBe("loading")
      expect(test.store.state().sessionRowsStale).toBe(true)
      expect(test.store.state().sessions).toHaveLength(2)
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.list" && request.input?.search === "Alpha"))
      expect(test.store.state().sessions).toHaveLength(2)
      release()
      await test.runUntil(() => test.store.state().sessionListStatus === "ready" && test.store.state().sessions.length === 1)
      expect(test.store.state().sessionRowsStale).toBe(false)
      expect(test.store.state().sessions[0]).toBe(first)
    } finally { release(); await test.stop() }
  })

  test("selects a resident Session from another surface while a delayed search is pending", async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.list" || request.input?.search !== "Alpha") return "default" as const
      await gate
      return { ok: true as const, value: { data: [] } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      test.store.searchSessions("Alpha")
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.list" && request.input?.search === "Alpha"))
      await test.store.selectSession("ses_a")
      expect(test.store.state().activeSessionID).toBe("ses_a")
      expect(test.store.state().sessionQuery).toBe("")
      expect(test.store.state().sessionRowsStale).toBe(false)
    } finally { release(); await test.stop() }
  })

  test("status-driven first-page refresh of an unchanged query keeps the list ready and never marks resident rows stale", async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    let workspaceReads = 0
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.list" || request.input?.workspace === undefined) return "default" as const
      workspaceReads += 1
      if (workspaceReads > 1) await gate
      return "default" as const
    } })
    try {
      await test.store.load()
      await test.runUntil(() => workspaceReads === 1 && test.store.state().sessions.length === 2 && test.store.state().sessionStatus !== undefined)
      expect(test.store.state().sessionRowsStale).toBe(false)
      test.relay.pushStatus(["ses_unlisted"], [])
      await test.runUntil(() => workspaceReads >= 2)
      expect(test.store.state().sessionListStatus).toBe("ready")
      expect(test.store.state().sessionRowsStale).toBe(false)
      expect(test.store.state().sessions).toHaveLength(2)
      expect(test.store.state().sessionPageLoading).toBe(true)
      expect(test.store.state().sessionPaginationLoading).toBe(false)
      release()
      await test.runUntil(() => !test.store.state().sessionPageLoading)
      expect(test.store.state().sessionRowsStale).toBe(false)
      expect(test.store.state().sessionPaginationLoading).toBe(false)
    } finally { release(); await test.stop() }
  })

  test("shows pagination loading only while a cursor page is pending and clears it on success or failure", async () => {
    for (const failed of [false, true]) {
      let rejectPage = failed
      const gate = Promise.withResolvers<void>()
      const row = { id: "ses_a", title: "Alpha", time: { created: 1, updated: 1 } }
      const test = await harness({ handler: async (request) => {
        if (request.operation !== "session.list" || request.input?.workspace === undefined) return "default"
        if (request.input.cursor === undefined) return { ok: true, value: { data: [row], cursor: { next: "next_page" } } }
        await gate.promise
        return rejectPage ? { ok: false, code: "internal_error", message: "Session page unavailable" }
          : { ok: true, value: { data: [{ ...row, id: "ses_b", title: "Beta" }], cursor: {} } }
      } })
      try {
        await test.store.load()
        await test.runUntil(() => test.store.state().sessionHasNext)
        expect(test.store.state().sessionPaginationLoading).toBe(false)
        const pending = test.store.nextSessionsPage()
        await test.runUntil(() => test.relay.requests.some((request) => request.input?.cursor === "next_page"))
        expect(test.store.state().sessionPageLoading).toBe(true)
        expect(test.store.state().sessionPaginationLoading).toBe(true)
        expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a"])
        gate.resolve()
        await pending
        expect(test.store.state().sessionPageLoading).toBe(false)
        expect(test.store.state().sessionPaginationLoading).toBe(false)
        expect(test.store.state().connection.kind).toBe("connected")
        expect(test.store.state().sessionListStatus).toBe("ready")
        expect(test.store.state().sessionListNotice).toBe(failed ? "Session list: Session page unavailable" : undefined)
        expect(test.store.state().sessionHasNext).toBe(failed)
        expect(test.store.state().sessions.map((session) => session.id)).toEqual(failed ? ["ses_a"] : ["ses_a", "ses_b"])
        if (failed) {
          rejectPage = false
          await test.store.nextSessionsPage()
          expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
          expect(test.store.state().sessionListNotice).toBeUndefined()
          expect(test.store.state().sessionHasNext).toBe(false)
        }
      } finally { gate.resolve(); await test.stop() }
    }
  })

  test("reads complete compaction totals only when diagnostics ask for them", async () => {
    const metrics = { excludedMessages: 4, excludedParts: 0, inputTokens: 1_000, retainedTokens: 400 }
    const test = await harness({
      messages: { ses_a: [
        { id: "msg_before", type: "user", text: "Work", time: { created: 1 } },
        { id: "msg_compact", type: "compaction", jobID: "cmp_latest", trigger: "manual", status: "completed", revision: 1, boundary: { messageID: "msg_before", seq: 1 }, metrics, time: { created: 2 } },
      ] },
      handler: (request) => request.operation === "session.compaction.list"
        ? { ok: true, value: { data: [
          { jobID: "cmp_old", trigger: "consider", status: "completed", metrics: { ...metrics, inputTokens: 500, retainedTokens: 200 }, created: 0 },
          { jobID: "cmp_latest", trigger: "manual", status: "completed", metrics, created: 2 },
        ], truncated: false, completedBefore: 0, completedCount: 2, totalSavedTokens: 900 } }
        : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_b"))
      await test.store.selectSession("ses_b")
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(0)
      await test.store.selectSession("ses_a")
      await test.flush()
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(0)
      await test.store.loadCompactions()
      await test.store.loadCompactions()
      expect(test.store.state().view?.compactionHistory?.totalSavedTokens).toBe(900)
      expect(test.store.state().view?.compactionHistory?.completedCount).toBe(2)
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list").map((request) => request.sessionID)).toEqual(["ses_a"])
    } finally { await test.stop() }
  })

  test("records a live compaction and falls back silently when an older connector cannot list history", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.compaction.list"
      ? { ok: false, code: "unknown_operation", message: "Update device" } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(0)
      test.relay.pushEvent("ses_a", { type: "session.compaction.started", data: { sessionID: "ses_a", jobID: "cmp_live" }, created: 10 })
      await test.runUntil(() => test.store.state().view?.messages.some((message) => message.kind === "compaction" && message.status === "running") ?? false)
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(0)
      await test.store.loadCompactions()
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(1)
      expect(test.store.state().view?.compactionHistory).toBeUndefined()
      expect(test.store.state().view?.messages.find((message) => message.kind === "compaction")).toMatchObject({ jobID: "cmp_live", status: "running" })
      expect(test.store.state().notice).toBeUndefined()
    } finally { await test.stop() }
  })

  test("keeps a started v5 compaction recorded when another job is admitted and shows none in the chat", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      const current = () => (test.store.state().view?.messages ?? []).filter((message) => message.kind === "compaction")
      const shown = () => visibleTranscriptMessages(test.store.state().view?.messages ?? []).filter((message) => message.kind === "compaction")
      const push = (type: string, seq: number, data: Record<string, unknown>) => test.relay.pushEvent("ses_a", {
        type: `session.compaction.${type}`, durable: { aggregateID: "ses_a", seq, version: 2 }, data,
      })
      push("admitted", 1, { jobID: "cmp_live", pressure: { estimatedInputTokens: 810, safeInputTokens: 950 } })
      await test.runUntil(() => test.store.state().view?.watermark === 1)
      expect(current()).toMatchObject([{ jobID: "cmp_live", status: "pending" }])
      push("started", 2, { jobID: "cmp_live" })
      await test.runUntil(() => test.store.state().view?.watermark === 2)
      expect(current()).toMatchObject([{ jobID: "cmp_live", status: "running" }])
      push("admitted", 3, { jobID: "cmp_next", pressure: { estimatedInputTokens: 800, safeInputTokens: 950 } })
      await test.runUntil(() => test.store.state().view?.watermark === 3)
      expect(current()).toMatchObject([{ jobID: "cmp_live", status: "running" }, { jobID: "cmp_next", status: "pending" }])
      push("ended", 4, { jobID: "cmp_live", revision: 1, boundary: { messageID: "msg_before", seq: 1 },
        metrics: { excludedMessages: 2, excludedParts: 0, inputTokens: 810, retainedTokens: 260 } })
      await test.runUntil(() => test.store.state().view?.watermark === 4)
      expect(current()).toMatchObject([{ jobID: "cmp_live", status: "completed" }, { jobID: "cmp_next", status: "pending" }])
      push("started", 5, { jobID: "cmp_next" })
      await test.runUntil(() => test.store.state().view?.watermark === 5)
      expect(current()).toMatchObject([{ jobID: "cmp_live", status: "completed" }, { jobID: "cmp_next", status: "running" }])
      push("admitted", 6, { jobID: "cmp_superseded" })
      push("failed", 7, { jobID: "cmp_superseded", code: "superseded", error: { type: "compaction.failed", message: "Superseded" } })
      await test.runUntil(() => test.store.state().view?.watermark === 7)
      expect(current()).toMatchObject([{ jobID: "cmp_live", status: "completed" }, { jobID: "cmp_next", status: "running" }, { jobID: "cmp_superseded", status: "failed" }])
      expect(shown()).toEqual([])
    } finally { await test.stop() }
  })

  test("a v5 snapshot refresh does not rewind an 80% live context measurement to 81%", async () => {
    const gate = Promise.withResolvers<void>()
    const model = { providerID: "openai", id: "gpt-5" }
    const tokens = (input: number) => ({ input, output: 0, reasoning: 0, cache: { read: 0, write: 0 } })
    let reads = 0
    let checkpoint = false
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.snapshot") return "default" as const
      if (++reads === 2) await gate.promise
      return { ok: true, value: {
        session: { id: "ses_a", model }, sourceEpoch: "epoch_1",
        watermark: { type: "log.synced", aggregateID: "ses_a", seq: checkpoint ? 4 : 1 },
        messages: [{ id: "msg_previous", type: "assistant", model, agent: "build", tokens: tokens(810),
          diagnostics: { contextLimit: 1_000 }, time: { created: 1, completed: 2 }, content: [] }, ...(checkpoint ? [
            { id: "msg_compact", type: "compaction", jobID: "cmp_live", trigger: "consider", status: "completed", revision: 1,
              boundary: { messageID: "msg_previous", seq: 1 }, metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 800, retainedTokens: 260 }, time: { created: 3 } },
          ] : [])],
      } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      const percent = () => contextWindowDisplay(test.store.state().view, model)?.usedPercent
      expect(percent()).toBe(81)
      const reload = test.store.reloadMessages()
      await test.runUntil(() => reads === 2)
      const diagnostics = (used: number) => test.relay.pushEvent("ses_a", { type: "session.diagnostics.updated", data: { diagnostics: {
        model, context: { total: used, limit: 1_000, remaining: 1_000 - used, percent: used / 10 },
        tokens: { uncachedInput: used, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0 },
        cache: { mechanism: "none", eligible: used, readReported: false, writeReported: false },
      } } })
      diagnostics(800)
      await test.runUntil(() => percent() === 80)
      gate.resolve()
      await reload
      expect(percent()).toBe(80)
      await test.store.reloadMessages()
      expect(percent()).toBe(80)
      checkpoint = true
      await test.store.reloadMessages()
      expect(percent()).toBeUndefined()
      diagnostics(260)
      await test.runUntil(() => percent() === 26)
    } finally { gate.resolve(); await test.stop() }
  })

  test("updates a loaded compaction total once from a live completion without another history read", async () => {
    const metrics = { excludedMessages: 4, excludedParts: 0, inputTokens: 1_000, retainedTokens: 400 }
    const test = await harness({ messages: { ses_a: [{ id: "msg_compact", type: "compaction", jobID: "cmp_live", trigger: "consider", status: "running", time: { created: 2 } }] },
      handler: (request) => request.operation === "session.compaction.list" ? { ok: true, value: { data: [{ jobID: "cmp_live", trigger: "consider", status: "running", created: 2 }], truncated: false, completedBefore: 0, completedCount: 0, totalSavedTokens: 0 } } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      await test.store.loadCompactions()
      expect(test.store.state().view?.compactionHistory?.data).toHaveLength(1)
      for (let index = 0; index < 2; index++) test.relay.pushEvent("ses_a", { type: "session.compaction.ended", data: { sessionID: "ses_a", jobID: "cmp_live", revision: 1, metrics, boundary: { messageID: "msg_before", seq: 1 } }, created: 3 })
      await test.runUntil(() => test.store.state().view?.compactionHistory?.completedCount === 1)
      expect(test.store.state().view?.compactionHistory?.totalSavedTokens).toBe(600)
      expect(test.relay.requests.filter((request) => request.operation === "session.compaction.list")).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("reaches every compaction page by page and back, keeps receiving new ones and recovers from a failed or outdated page", async () => {
    const metrics = { excludedMessages: 1, excludedParts: 0, inputTokens: 100, retainedTokens: 40 }
    const recorded = Array.from({ length: 2_350 }, (_, index) => `cmp_${index}`)
    const answer = (before: string | undefined) => {
      const end = before === undefined ? recorded.length : Number(before)
      const start = Math.max(0, end - 100)
      return { ok: true as const, value: { data: recorded.slice(start, end).map((jobID) => ({ jobID, trigger: "consider", status: "completed", metrics, created: 5 })),
        truncated: start > 0, completedBefore: recorded.length - (end - start), completedCount: recorded.length, totalSavedTokens: 60 * recorded.length, ...(start === 0 ? {} : { older: `${start}` }) } }
    }
    const refusals: Extract<RelayHandlerOutcome, { ok: false }>[] = []
    const test = await harness({ handler: (request) => {
      if (request.operation !== "session.compaction.list") return "default"
      const refused = refusals.shift()
      if (refused !== undefined) return refused
      const before = request.input === undefined ? undefined : Reflect.get(request.input, "before")
      return answer(typeof before === "string" ? before : undefined)
    } })
    const newest = () => test.store.state().view?.compactionHistory
    const browse = () => test.store.state().view?.compactionBrowse
    const shown = () => (browse()?.page ?? newest())?.data.map((item) => item.jobID) ?? []
    const finish = (jobID: string) => {
      recorded.push(jobID)
      test.relay.pushEvent("ses_a", { type: "session.compaction.ended", data: { sessionID: "ses_a", jobID, revision: 1, metrics, boundary: { messageID: "msg_before", seq: 1 } }, created: 9 })
    }
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      await test.store.loadCompactions()

      const firsts = [shown()[0]]
      const seen = new Set(shown())
      while ((browse()?.page ?? newest())?.older !== undefined) {
        await test.store.stepCompactions("older")
        expect(shown().length).toBeLessThanOrEqual(100)
        expect(newest()?.data).toHaveLength(100)
        shown().forEach((jobID) => seen.add(jobID))
        firsts.push(shown()[0])
      }
      expect([...seen].sort()).toEqual([...recorded].sort())
      finish("cmp_live_1")
      finish("cmp_live_2")
      await test.runUntil(() => newest()?.completedCount === 2_352)
      expect(shown()[0]).toBe("cmp_0")
      firsts.pop()
      while (firsts.length > 1) {
        await test.store.stepCompactions("newer")
        expect(shown()[0]).toBe(firsts.pop())
      }
      await test.store.stepCompactions("newer")
      expect(browse()).toBeUndefined()
      expect(shown()).toEqual(recorded.slice(-100))

      await test.store.stepCompactions("older")
      expect(shown()).toEqual(recorded.slice(-200, -100))

      refusals.push({ ok: false, code: "internal_error", message: "Busy" })
      await test.store.stepCompactions("older")
      expect(browse()).toMatchObject({ read: "failed", retry: "older" })
      expect(shown()).toEqual(recorded.slice(-200, -100))
      await Promise.all([test.store.stepCompactions("older"), test.store.stepCompactions("older")])
      expect(shown()).toEqual(recorded.slice(-300, -200))

      refusals.push({ ok: false, code: "invalid_message", message: "Compaction history cursor is invalid" }, { ok: false, code: "internal_error", message: "Busy" })
      await test.store.stepCompactions("older")
      expect(browse()).toEqual({ places: [], read: "failed", retry: "older" })
      await test.store.stepCompactions("older")
      expect(browse()?.read).toBeUndefined()
      expect(shown()).toEqual(recorded.slice(-200, -100))
    } finally { await test.stop() }
  })

  test("does not publish a compaction history after selecting another Session", async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ messages: { ses_a: [{ id: "msg_compact", type: "compaction", jobID: "cmp_old", trigger: "manual", status: "running", time: { created: 2 } }] },
      handler: async (request) => {
        if (request.operation !== "session.compaction.list") return "default" as const
        await gate
        return { ok: true as const, value: { data: [{ jobID: "cmp_old", trigger: "manual", status: "running", created: 2 }], truncated: false, completedBefore: 0, completedCount: 0, totalSavedTokens: 0 } }
      } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      const reading = test.store.loadCompactions()
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.compaction.list"))
      await test.store.selectSession("ses_b")
      release()
      await reading
      expect(test.store.state().view?.id).toBe("ses_b")
      expect(test.store.state().view?.compactionHistory).toBeUndefined()
    } finally { release(); await test.stop() }
  })

  test("parses explicit workspace identity from the backend Session Location", () => {
    expect(readSessionInfo({ id: "ses_a", projectID: "prj_a", title: "A", time: { updated: 2 }, location: { directory: "/work", workspaceID: "wsp_explicit" } }))
      .toMatchObject({ id: "ses_a", projectID: "prj_a", directory: "/work", workspaceID: "wsp_explicit" })
  })

  test("filters the sidebar to matching rows and resets search and status when a Session opens", async () => {
    const test = await harness({ paceLongTimers: true, handler: (request) => {
      if (request.operation === "workspace.list") return { ok: true, value: { data: [
        { id: "wsp_work", projectID: "prj_work", directory: "/work" },
        { id: "wsp_other", projectID: "prj_other", directory: "/other" },
      ] } }
      if (request.operation === "session.get" && request.sessionID === "ses_b") return { ok: true, value: { data: {
        id: "ses_b", title: "Beta session", projectID: "prj_other", location: { directory: "/other" }, time: { created: 1, updated: 2 },
      } } }
      if (request.operation === "session.list") return { ok: true, value: { data: request.input?.search || request.input?.status === "idle" ? [] : [
        request.input?.workspace === "wsp_other"
          ? { id: "ses_b", title: "Beta session", projectID: "prj_other", location: { directory: "/other" }, time: { created: 1, updated: 2 } }
          : { id: "ses_a", title: "Alpha session", projectID: "prj_work", location: { directory: "/work" }, time: { created: 1, updated: 2 } },
      ] } }
      return "default"
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.some((session) => session.id === "ses_a"))
      await test.store.selectSession("ses_a")
      test.store.searchSessions("no match")
      await test.runUntil(() => test.store.state().sessionListStatus === "ready" && test.store.state().sessionQuery === "no match")
      expect(test.store.state().sessions).toEqual([])
      expect(test.store.state().activeSessionID).toBe("ses_a")
      test.store.searchSessions("", "idle")
      await test.runUntil(() => test.store.state().sessionListStatus === "ready" && test.store.state().sessionFilter === "idle")
      expect(test.store.state().sessions).toEqual([])
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().sessionListStatus === "ready" && test.store.state().sessions.some((session) => session.id === "ses_a"))
      expect(test.store.state().sessionQuery).toBe("")
      expect(test.store.state().sessionFilter).toBe("all")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a"])
      test.store.searchSessions("no match", "idle")
      await test.runUntil(() => test.store.state().sessionListStatus === "ready" && test.store.state().sessionQuery === "no match", 700)
      void test.store.selectSession("ses_b")
      await test.runUntil(() => test.store.state().selectedWorkspaceID === "wsp_other" && test.store.state().sessionListStatus === "ready", 500)
      expect(test.store.state().sessionQuery).toBe("")
      expect(test.store.state().sessionFilter).toBe("all")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_b"])
    } finally { await test.stop() }
  }, 15_000)
  test("loads the owner, connects the only device, and lists advertised sessions", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().owner?.id === "user_1")
      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.store.state().devices.map((device) => device.id)).toEqual(["dev_1"])
      await test.runUntil(() => test.store.state().connection.kind === "connected")
      await test.runUntil(() => test.store.state().sessions.length > 0)
      expect(test.store.state().advertised).toEqual(["ses_a", "ses_b"])
      const sessions = test.store.state().sessions
      expect(sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
      expect(sessions[0]).toMatchObject({
        title: "Alpha session",
        agent: "god",
        model: { id: "gpt-5", providerID: "openai" },
        modelLabel: "openai/gpt-5",
      })
    } finally {
      await test.stop()
    }
  })

  test("an authoritative status read stops an already selected Session's stale elapsed clock", async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ handler: async (request) => {
      if (request.operation === "session.status") { await gate; return { ok: true, value: { running: [], attention: [] } } }
      return "default" as const
    } })
    try {
      await test.store.load()
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.status"))
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.execution.started", data: { sessionID: "ses_a" } })
      await test.flush()
      expect(test.store.state().view).toMatchObject({ status: "running", executionStarted: 1_000 })
      release()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      expect(test.store.state().view?.status).toBe("idle")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
      expect(sessionExecutionLabel(test.store.state().view!, 2_000)).toBe("ready")
    } finally { release(); await test.stop() }
  })

  test("live status frames end an idle Session's timer without fabricating a new execution", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.execution.started", data: { sessionID: "ses_a" } })
      await test.flush()
      expect(test.store.state().view?.status).toBe("running")
      test.relay.pushStatus([], [])
      await waitFor(() => test.store.state().view?.status === "idle")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
      test.relay.pushStatus(["ses_a"], [])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_a") === true)
      expect(test.store.state().view?.status).toBe("running")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
      test.relay.pushEvent("ses_a", { type: "session.execution.failed", data: { sessionID: "ses_a", error: { type: "provider_error", message: "Provider failed" } } })
      await test.flush()
      test.relay.pushStatus([], [])
      await waitFor(() => test.store.state().sessionStatus?.running.size === 0)
      expect(test.store.state().view?.status).toBe("failed")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
    } finally { await test.stop() }
  })

  test("snapshot publication cannot revive a stale running timer against an idle owner status", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.execution.started", data: { sessionID: "ses_a" } })
      await test.runUntil(() => test.store.state().view?.status === "running")
      expect(test.store.state().view).toMatchObject({ status: "running", executionStarted: 1_000 })
      await test.store.reloadMessages()
      expect(test.store.state().view?.status).toBe("idle")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
    } finally { await test.stop() }
  })

  test("reconciles a missed terminal event after reconnect and starts a fresh clock on the next execution", async () => {
    let running: readonly string[] = ["ses_a"]
    let watermark = 1
    let now = 1_000
    const test = await harness({ now: () => now, handler: (request) => {
      if (request.operation === "session.status") return { ok: true, value: { running, attention: [] } }
      if (request.operation === "session.snapshot") return { ok: true, value: {
        sourceEpoch: "epoch_1", session: { id: request.sessionID }, messages: [], watermark: { type: "log.synced", aggregateID: request.sessionID, seq: watermark },
      } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.execution.started", durable: { aggregateID: "ses_a", seq: 2, version: 1 }, data: { sessionID: "ses_a" } })
      await test.runUntil(() => test.store.state().view?.watermark === 2)
      expect(test.store.state().view).toMatchObject({ status: "running", executionStarted: 1_000 })
      running = []
      watermark = 3
      now = 11_000
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().view?.watermark === 3 &&
        test.store.state().sessionStatus?.running.size === 0)
      expect(test.store.state().view?.status).toBe("idle")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
      expect(sessionExecutionLabel(test.store.state().view!, now)).toBe("ready")
      test.relay.pushEvent("ses_a", { type: "session.execution.started", durable: { aggregateID: "ses_a", seq: 4, version: 1 }, data: { sessionID: "ses_a" } })
      await test.runUntil(() => test.store.state().view?.watermark === 4)
      expect(test.store.state().view?.executionStarted).toBe(11_000)
      expect(sessionExecutionLabel(test.store.state().view!, 12_000)).toBe("cooking · 1.0s")
    } finally { await test.stop() }
  })

  test("keeps a child execution running while its recorded root family is in the status set", async () => {
    const child = { id: "ses_child", parentID: "ses_a", title: "Child task", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.status") return { ok: true, value: { running: ["ses_a"], attention: [] } }
      if (request.operation === "session.get" && request.sessionID === "ses_child") return { ok: true, value: { data: child } }
      if (request.operation === "session.snapshot" && request.sessionID === "ses_child") return { ok: true, value: {
        sourceEpoch: "epoch_1", session: child, messages: [], watermark: { type: "log.synced", aggregateID: "ses_child", seq: 0 },
      } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_child")
      test.relay.pushEvent("ses_child", { type: "session.execution.started", data: { sessionID: "ses_child" } })
      await test.flush()
      test.relay.pushStatus(["ses_a"], [])
      await test.flush()
      expect(test.store.state().selectedSessionInfo?.parentID).toBe("ses_a")
      expect(test.store.state().view).toMatchObject({ id: "ses_child", status: "running", executionStarted: 1_000 })
      await test.store.reloadMessages()
      expect(test.store.state().view).toMatchObject({ id: "ses_child", status: "running", executionStarted: 1_000 })
    } finally { await test.stop() }
  })

  test("keeps a nested child's timer when its direct parent is not a known root", async () => {
    const nested = { id: "ses_nested", parentID: "ses_middle", title: "Nested task", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.status") return { ok: true, value: { running: ["ses_a"], attention: [] } }
      if (request.operation === "session.get" && request.sessionID === "ses_nested") return { ok: true, value: { data: nested } }
      if (request.operation === "session.snapshot" && request.sessionID === "ses_nested") return { ok: true, value: {
        sourceEpoch: "epoch_1", session: nested, messages: [], watermark: { type: "log.synced", aggregateID: "ses_nested", seq: 0 },
      } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined && test.store.state().sessions.some((row) => row.id === "ses_a"))
      await test.store.selectSession("ses_nested")
      expect(test.store.state().selectedSessionInfo?.parentID).toBe("ses_middle")
      expect(test.store.state().sessions.some((row) => row.id === "ses_middle")).toBe(false)
      test.relay.pushEvent("ses_nested", { type: "session.execution.started", data: { sessionID: "ses_nested" } })
      await test.flush()
      test.relay.pushStatus(["ses_a"], [])
      await test.flush()
      expect(test.store.state().view).toMatchObject({ id: "ses_nested", status: "running", executionStarted: 1_000 })
      await test.store.reloadMessages()
      expect(test.store.state().view).toMatchObject({ id: "ses_nested", status: "running", executionStarted: 1_000 })
    } finally { await test.stop() }
  })

  test("reconciles a direct child of a loaded root when that family is idle", async () => {
    const child = { id: "ses_child", parentID: "ses_a", title: "Child task", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
    let snapshotSeq = 0
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.get" && request.sessionID === "ses_child") return { ok: true, value: { data: child } }
      if (request.operation === "session.snapshot" && request.sessionID === "ses_child") return { ok: true, value: {
        sourceEpoch: "epoch_1", session: child, messages: [], watermark: { type: "log.synced", aggregateID: "ses_child", seq: snapshotSeq },
      } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined && test.store.state().sessions.some((row) => row.id === "ses_a"))
      await test.store.selectSession("ses_child")
      test.relay.pushEvent("ses_child", { type: "session.execution.started", data: { sessionID: "ses_child" } })
      await test.flush()
      test.relay.pushStatus([], [])
      await test.flush()
      expect(test.store.state().view).toMatchObject({ id: "ses_child", status: "idle", executionStarted: undefined })
      test.relay.pushEvent("ses_child", { type: "session.execution.started", data: { sessionID: "ses_child" } })
      await test.flush()
      snapshotSeq = 2
      await test.store.reloadMessages()
      expect(test.store.state().view).toMatchObject({ id: "ses_child", status: "idle", executionStarted: undefined })
    } finally { await test.stop() }
  })

  test("reconciles a child whose root is known only to the running-and-recent carousel", async () => {
    const root = { id: "ses_carousel", title: "Carousel root", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
    const child = { id: "ses_child", parentID: root.id, title: "Child task", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.list") return { ok: true, value: { data: request.input?.workspace === undefined && request.input?.status === "idle" ? [root] : [] } }
      if (request.operation === "session.get" && request.sessionID === child.id) return { ok: true, value: { data: child } }
      if (request.operation === "session.snapshot" && request.sessionID === child.id) return { ok: true, value: {
        sourceEpoch: "epoch_1", session: child, messages: [], watermark: { type: "log.synced", aggregateID: child.id, seq: 0 },
      } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().carouselSessions?.some((row) => row.id === root.id) === true)
      expect(test.store.state().sessions.some((row) => row.id === root.id)).toBe(false)
      await test.store.selectSession(child.id)
      test.relay.pushEvent(child.id, { type: "session.execution.started", data: { sessionID: child.id } })
      await test.flush()
      test.relay.pushStatus([], [])
      await test.flush()
      expect(test.store.state().view).toMatchObject({ id: child.id, status: "idle", executionStarted: undefined })
    } finally { await test.stop() }
  })

  test("canonical root running has no invented execution timing and never overwrites failure", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_a")
      test.relay.pushStatus(["ses_a"], [])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_a") === true)
      expect(test.store.state().view?.status).toBe("running")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
      test.relay.pushEvent("ses_a", { type: "session.execution.failed", data: { sessionID: "ses_a", error: { type: "provider_error", message: "Provider failed" } } })
      await test.flush()
      test.relay.pushStatus(["ses_a"], [])
      await test.flush()
      expect(test.store.state().view?.status).toBe("failed")
      expect(test.store.state().view?.lastError).toMatchObject({ code: "provider_error", message: "Provider failed" })
      test.relay.pushEvent("ses_a", { type: "session.execution.interrupted", data: { sessionID: "ses_a", reason: "user" } })
      await test.flush()
      test.relay.pushStatus([], [])
      await test.flush()
      expect(test.store.state().view?.status).toBe("interrupted")
    } finally { await test.stop() }
  })

  test("publishes a bounded first workspace page and loads older Sessions only on demand", async () => {
    const count = 1_205
    const relay = await startRelayDouble({
      handler: (request) => {
        if (request.operation === "workspace.list") return { ok: true, value: { data: [
          { id: "wsp_api", projectID: "prj_api", directory: "/work/api" },
          { id: "wsp_web", projectID: "prj_web", directory: "/work/web" },
        ] } }
        if (request.operation !== "session.list") return "default"
        const offset = typeof request.input?.cursor === "string" ? Number(request.input.cursor) : 0
        const limit = typeof request.input?.limit === "number" ? request.input.limit : 200
        const data = Array.from({ length: Math.min(limit, count / 2 - offset) }, (_, index) => {
          const value = (offset + index) * 2 + (request.input?.workspace === "wsp_web" ? 1 : 0)
          return {
            id: `ses_${value}`,
            title: `Session ${value}`,
            projectID: value % 2 === 0 ? "prj_api" : "prj_web",
            location: { directory: value % 2 === 0 ? "/work/api" : "/work/web" },
            time: { created: value, updated: value },
          }
        })
        const next = offset + data.length < count / 2 ? String(offset + data.length) : undefined
        return { ok: true, value: { data, cursor: { next } } }
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers) =>
        createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10 }),
    })
    try {
      await store.load()
      await waitFor(() => store.state().sessions.length === 25)
      expect(store.state().sessions[0]?.id).toBe("ses_48")
      expect(store.state().sessions.at(-1)?.id).toBe("ses_0")
      expect(relay.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined)).toHaveLength(1)
      expect(relay.requests.find((request) => request.operation === "session.list" && request.input?.workspace !== undefined)?.input).toMatchObject({ order: "active", parentID: null, limit: 25 })
      await store.nextSessionsPage()
      expect(store.state().sessions[0]?.id).toBe("ses_98")
      expect(store.state().sessions).toHaveLength(50)
      store.selectWorkspace("wsp_web")
      await waitFor(() => store.state().sessions[0]?.id === "ses_49")
      expect(store.state().sessions.every((session) => session.projectID === "prj_web")).toBe(true)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("refuses a repeated cursor instead of appending the same Session page indefinitely", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.list"
      ? { ok: true, value: { data: [{ id: "ses_a", title: "Alpha", time: { created: 1, updated: 1 } }], cursor: { next: "same" } } }
      : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessionHasNext)
      await test.store.nextSessionsPage()
      expect(test.store.state().sessionListStatus).toBe("error")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a"])
    } finally {
      await test.stop()
    }
  })

  test("create and delete invalidations supersede in-flight bounded Session pages", async () => {
    const oldPage = Promise.withResolvers<void>()
    let phase = "initial"
    let settledPages = 0
    const row = (id: string) => ({ id, title: id, time: { created: 1, updated: 1 } })
    const relay = await startRelayDouble({
      handler: async (request) => {
        if (request.operation !== "session.list" || request.input?.workspace === undefined) return "default"
        if (phase === "initial") {
          await oldPage.promise
          return { ok: true, value: { data: [row("ses_deleted")] } }
        }
        return { ok: true, value: { data: [row("ses_created"), row("ses_stable")] } }
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers) => {
        const transport = createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers })
        return { ...transport, request: async (operation, input) => {
          const outcome = await transport.request(operation, input)
          if (operation === "session.list" && input?.input?.workspace !== undefined) settledPages++
          return outcome
        } }
      },
    })
    const published: string[][] = []
    const unsubscribe = store.subscribe(() => published.push(store.state().sessions.map((session) => session.id)))
    try {
      await store.load()
      await waitFor(() => relay.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined).length === 1)
      phase = "created"
      relay.pushSessions([])
      phase = "deleted"
      relay.pushSessions([])
      oldPage.resolve()
      await waitFor(() => settledPages >= 2 && store.state().sessions.length === 2)
      await Bun.sleep(20)
      expect(relay.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined)).toHaveLength(2)
      expect(store.state().sessions.map((session) => session.id)).toEqual(["ses_created", "ses_stable"])
      expect(published.filter((ids) => ids.length > 0).every((ids) => ids.join(",") === "ses_created,ses_stable")).toBe(true)
    } finally {
      oldPage.resolve()
      unsubscribe()
      store.dispose()
      await relay.stop()
    }
  })

  test("reports an authenticated device offline when its open relay rejects the session list as agent unavailable", async () => {
    let agent: "gone" | "present" = "gone"
    const test = await harness({
      handler: () => agent === "gone" ? noAgent(5_000) : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      await flushUntilQuiet(test)

      expect(test.store.state().connection).toEqual({ kind: "offline", deviceName: "dev_1" })
      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.store.state().devices.map((device) => device.id)).toEqual(["dev_1"])
      expect(test.store.state().transport.kind).toBe("idle")
      expect(test.store.state().sessions).toEqual([])
      expect(test.relay.connections).toBe(1)

      agent = "present"
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "connected" && test.store.state().sessions.length === 2)
      expect(test.relay.connections).toBe(2)
      expect(test.probes.delays()).toEqual([])
    } finally {
      await test.stop()
    }
  })

  test("an unavailable workspace read preserves the confirmed inventory and machine connection", async () => {
    let workspaceReadUnavailable = false
    const test = await harness({ handler: (request) =>
      workspaceReadUnavailable && request.operation === "workspace.list"
        ? { ok: false, code: "internal_error", message: "The runtime could not complete the read in time" }
        : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      const confirmed = test.store.state().sessions.map((session) => session.id)
      workspaceReadUnavailable = true
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().sessionListNotice?.includes("could not complete the read") === true)
      expect(test.store.state().connection.kind).toBe("connected")
      expect(test.store.state().sessionListStatus).toBe("ready")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(confirmed)
      expect(test.store.state().notifications.some((notice) => notice.category === "machine-offline")).toBe(false)
      workspaceReadUnavailable = false
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().sessionListNotice === undefined)
    } finally { await test.stop() }
  })

  test("does not call a browser relay drop a machine disconnect and retains its latest close reason", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      test.relay.dropConnections(1012, "Relay restarted")
      await test.runUntil(() => test.store.state().connection.kind === "connected" && test.relay.connections >= 2)
      expect(test.store.state().notifications.filter((entry) => entry.category === "machine-offline")).toEqual([])
      expect(test.store.state().lastRelayDrop).toEqual({ code: 1012, reason: "Relay restarted" })
      expect(test.store.state().connection.kind).toBe("connected")
      test.relay.dropConnections(1001, "Phone relay link slept")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.relay.connections >= 3)
      expect(test.store.state().notifications.filter((entry) => entry.category === "machine-offline")).toEqual([])
      expect(test.store.state().lastRelayDrop).toEqual({ code: 1001, reason: "Phone relay link slept" })
      test.store.connect("dev_1")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.relay.connections >= 4)
      expect(test.store.state().lastRelayDrop).toEqual({ code: 1001, reason: "Phone relay link slept" })
      test.store.disconnect()
      expect(test.store.state().lastRelayDrop).toBeUndefined()
    } finally { await test.stop() }
  })

  test("a read that finds no agent shows the machine offline silently; each relay-confirmed outage alerts once", async () => {
    let agent: "present" | "gone" = "present"
    let at = 6_000
    const test = await harness({ handler: () => agent === "gone" ? noAgent(at) : "default" })
    const notices = () => test.store.state().notifications.filter((entry) => entry.category === "machine-offline")
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      expect(notices()).toEqual([])
      agent = "gone"
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      await test.runUntil(() => notices().length === 1)
      expect(notices()).toMatchObject([{ id: "offline_dev_1_6000", at: 6_000, synced: false, live: true }])

      at = 6_500
      await test.probes.fireNext()
      await test.runUntil(() => test.relay.connections === 2)
      await flushUntilQuiet(test)
      expect(test.store.state().connection.kind).toBe("offline")
      expect(notices().map((entry) => entry.id)).toEqual(["offline_dev_1_6000"])

      agent = "present"
      await test.probes.fireNext()
      await test.runUntil(() => test.store.state().connection.kind === "connected")
      expect(notices().map((entry) => entry.id)).toEqual(["offline_dev_1_6000"])

      agent = "gone"
      at = 9_000
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      await test.runUntil(() => notices().length === 2)
      expect(notices().map((entry) => entry.id)).toEqual(["offline_dev_1_9000", "offline_dev_1_6000"])
    } finally { await test.stop() }
  })

  test("keeps one machine-offline notice when a later account refresh confirms the same outage", async () => {
    let agent = "present"
    const test = await harness({ handler: () =>
      agent === "gone" ? { ok: false, code: "agent_unavailable", message: "No local agent is connected" } : "default" })
    const notices = () => test.store.state().notifications.filter((entry) => entry.category === "machine-offline")
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      agent = "gone"
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      test.relay.pushNotices({ type: "notice.offline", at: 5_000 })
      await test.runUntil(() => notices().length === 1)
      const id = notices()[0]!.id
      test.relay.setMe({ user: { id: "user_1" }, session: { expiresAt: 4_102_444_800_000 },
        devices: [{ id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online: false }] })
      await test.store.load()
      expect(notices().map((entry) => entry.id)).toEqual([id])
      await test.store.readNotification(id)
      expect(notices()).toEqual([])
    } finally { await test.stop() }
  })

  test("an account read that reports the machine offline leaves a connection the machine is answering", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2 && test.store.state().connection.kind === "connected")
      test.relay.setMe({ user: { id: "user_1" }, session: { expiresAt: 4_102_444_800_000 },
        devices: [{ id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online: false }] })
      await test.store.load()
      await flushUntilQuiet(test)

      expect(test.store.state().connection.kind).toBe("connected")
      expect(test.store.state().transport.kind).toBe("open")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
      expect(test.relay.connections).toBe(1)
      expect(test.probes.delays()).toEqual([])
    } finally { await test.stop() }
  })

  test("an offline account read for an unanswered connection probes the machine and a later online read reconnects", async () => {
    let answering = false
    const test = await harness({ handler: (request) =>
      answering || request.operation.startsWith("notice.") || request.operation.startsWith("telemetry.") ? "default" : new Promise(() => {}) })
    const account = (online: boolean) => test.relay.setMe({ user: { id: "user_1" }, session: { expiresAt: 4_102_444_800_000 },
      devices: [{ id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online }] })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().transport.kind === "open")
      account(false)
      await test.store.load()

      expect(test.store.state().connection.kind).toBe("offline")
      expect(test.store.state().transport.kind).toBe("idle")
      expect(test.probes.delays()).toEqual([2_000])

      answering = true
      account(true)
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "connected" && test.store.state().sessions.length === 2)
      expect(test.relay.connections).toBe(2)
      expect(test.probes.delays()).toEqual([])
    } finally { await test.stop() }
  })

  test("restores an offline device after a later advertised session list succeeds", async () => {
    let agent: "gone" | "present" = "gone"
    const test = await harness({
      handler: () => agent === "gone" ? noAgent(5_000) : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      expect(test.probes.delays()).toEqual([2_000])

      agent = "present"
      await test.probes.fireNext()
      await test.runUntil(() => test.store.state().sessions.length === 2)

      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.probes.delays()).toEqual([])
    } finally {
      await test.stop()
    }
  })

  test("reports the device offline when its relay has no local agent for any request", async () => {
    let clock = 5_000
    const test = await harness({ handler: () => noAgent(clock += 1_000) })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      await flushUntilQuiet(test)

      expect(test.store.state().connection).toEqual({ kind: "offline", deviceName: "dev_1" })
      expect(test.store.state().transport.kind).toBe("idle")
      expect(test.store.state().sessions).toEqual([])
      expect(test.relay.connections).toBe(1)
      expect(test.probes.delays()).toEqual([2_000])

      const fired: number[] = []
      for (let attempt = 0; attempt < 7; attempt += 1) {
        const before = test.relay.connections
        fired.push((await test.probes.fireNext())!)
        await test.runUntil(() => test.relay.connections === before + 1 && test.store.state().transport.kind === "idle")
        await flushUntilQuiet(test, 3)
        expect(test.store.state().connection.kind).toBe("offline")
      }
      expect(fired).toEqual([2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000])
      expect(test.probes.delays()).toEqual([60_000])
      expect(test.relay.connections).toBe(8)
      expect(test.store.state().notifications.filter((entry) => entry.category === "machine-offline").map((entry) => entry.id)).toEqual(["offline_dev_1_6000"])

      const attempts = test.relay.connections
      test.page.online()
      await test.runUntil(() => test.relay.connections === attempts + 1)
      await flushUntilQuiet(test, 3)
      expect(test.relay.connections).toBe(attempts + 1)
      expect(test.store.state().connection.kind).toBe("offline")
    } finally {
      await test.stop()
    }
  })

  test("keeps the last list while the agent is gone and reconnects when it returns without Sessions", async () => {
    let agent: "present" | "gone" | "empty" = "present"
    const test = await harness({
      handler: (request) => {
        if (agent === "gone") return noAgent(5_000)
        if (agent === "empty" && (request.operation === "workspace.list" || request.operation === "session.list")) return { ok: true, value: { data: [] } }
        return "default"
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)

      agent = "gone"
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      expect(test.store.state().connection).toEqual({ kind: "offline", deviceName: "dev_1" })
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])

      agent = "empty"
      await test.runUntil(() => test.probes.delays().length > 0)
      await test.probes.fireNext()
      await test.runUntil(() => test.store.state().connection.kind === "connected")

      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      expect(test.store.state().sessionListStatus).toBe("ready")
      expect(test.store.state().sessionGroups).toEqual([])
      expect(test.store.state().sessions).toEqual([])
    } finally {
      await test.stop()
    }
  })

  test("keeps the last session list when a connected device's agent becomes unavailable", async () => {
    let agent: "present" | "gone" = "present"
    const test = await harness({
      handler: () => agent === "gone" ? noAgent(5_000) : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)

      agent = "gone"
      test.relay.pushSessions(["ses_a", "ses_b"])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      await flushUntilQuiet(test)

      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
      expect(test.store.state().transport.kind).toBe("idle")
      expect(test.relay.connections).toBe(1)
    } finally {
      await test.stop()
    }
  })

  test("keeps the selected device's last session list when an account refresh reports it offline", async () => {
    let answering = true
    const test = await harness({ handler: (request) =>
      answering || request.operation.startsWith("notice.") || request.operation.startsWith("telemetry.") ? "default" : new Promise(() => {}) })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      answering = false
      test.relay.dropConnections(1012, "Relay restarted")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.relay.connections >= 2)

      test.relay.setMe({
        user: { id: "user_1" },
        session: { expiresAt: 4_102_444_800_000 },
        devices: [{ id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online: false }],
      })
      await test.store.load()

      expect(test.store.state().connection).toEqual({ kind: "offline", deviceName: "Studio Mac" })
      expect(test.store.state().activeDeviceID).toBe("dev_1")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
      expect(test.store.state().notifications.filter((entry) => entry.category === "machine-offline")).toEqual([])
      await test.store.load()
      expect(test.store.state().notifications.filter((entry) => entry.category === "machine-offline")).toEqual([])
      test.store.searchSessions("no match")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
    } finally {
      await test.stop()
    }
  })

  test("reports a failed initial Session list and retries without reconnecting", async () => {
    let lists = 0
    const test = await harness({
      handler: (request) => {
        if (request.operation !== "session.list" || request.input?.workspace === undefined) return "default"
        lists += 1
        return lists === 1 ? { ok: false, code: "invalid_message", message: "the agent rejected this read" } : "default"
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessionListStatus === "error")
      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      expect(test.store.state().sessionListNotice).toBe("Session list: the agent rejected this read")
      expect(test.store.state().sessions).toEqual([])
      const connections = test.relay.connections
      test.store.refreshSessions()
      await test.runUntil(() => test.store.state().sessions.length === 2)
      expect(test.store.state().sessionListStatus).toBe("ready")
      expect(test.store.state().sessionListNotice).toBeUndefined()
      expect(test.relay.connections).toBe(connections)
      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
    } finally {
      await test.stop()
    }
  })

  test("keeps a generic closed relay distinct from an unavailable local agent", async () => {
    const test = await fakeConnectionHarness()
    try {
      test.store.connect("dev_1")
      test.sockets[0]?.publish({ kind: "closed", code: 1006, reason: "The relay connection closed unexpectedly", retryable: true })

      expect(test.store.state().connection).toEqual({ kind: "error", message: "The relay connection closed unexpectedly" })
    } finally {
      await test.stop()
    }
  })

  test("keeps the current device connected when a replaced list carried agent unavailable", async () => {
    let lists = 0
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.list" && request.input?.workspace !== undefined) {
          lists += 1
          return lists === 1 ? noAgent(5_000) : "default"
        }
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => lists === 1 && test.store.state().connection.kind === "offline")
      expect(test.probes.delays()).toEqual([2_000])
      test.store.connect("dev_2")
      await test.runUntil(() => test.store.state().activeDeviceID === "dev_2" && test.store.state().sessions.length === 2)

      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_2" })
      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.probes.delays()).toEqual([])
      test.page.show()
      test.page.online()
      await flushUntilQuiet(test, 3)
      expect(test.relay.connections).toBe(2)
    } finally {
      await test.stop()
    }
  })

  test("a short agent restart shows offline, then recovers on a visibility return and on the next probe", async () => {
    let agent: "present" | "gone" = "present"
    let clock = 5_000
    const test = await harness({ handler: () => agent === "gone" ? noAgent(clock += 1_000) : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2)

      agent = "gone"
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      test.page.hide()
      test.page.show()
      await test.runUntil(() => test.relay.connections === 2)
      await test.runUntil(() => test.store.state().transport.kind === "idle")
      expect(test.store.state().connection.kind).toBe("offline")
      expect(test.probes.delays()).toEqual([4_000])

      agent = "present"
      test.page.hide()
      expect(test.relay.connections).toBe(2)
      test.page.show()
      await test.runUntil(() => test.store.state().connection.kind === "connected")
      expect(test.relay.connections).toBe(3)
      expect(test.probes.delays()).toEqual([])

      agent = "gone"
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().connection.kind === "offline")
      expect(test.probes.delays()).toEqual([2_000])
      agent = "present"
      await test.probes.fireNext()
      await test.runUntil(() => test.store.state().connection.kind === "connected")
      expect(test.store.state().sessions.map((session) => session.id)).toEqual(["ses_a", "ses_b"])
    } finally {
      await test.stop()
    }
  })

  test("reports a signed-out browser session without fabricating devices", async () => {
    const relay = await startRelayDouble({
      meStatus: 401,
      me: { error: { code: "unauthorized", message: "Sign in required" } },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      expect(store.state().connection).toEqual({ kind: "signed-out" })
      expect(store.state().devices).toHaveLength(0)
      expect(store.state().sessions).toHaveLength(0)
      expect(store.state().mutations).toHaveLength(0)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("keeps a signed-in account with no enrolled device out of the signed-out state", async () => {
    const relay = await startRelayDouble({
      me: { user: { id: "user_1" }, session: { expiresAt: 4_102_444_800_000 }, devices: [] },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      expect(store.state().owner?.id).toBe("user_1")
      expect(store.state().devices).toHaveLength(0)
      expect(store.state().connection).toEqual({ kind: "no-device-enrolled" })
      expect(store.state().notice).toBeUndefined()
      // No relay connection is opened without a device, so nothing is fabricated.
      expect(relay.connections).toBe(0)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("asks for a machine instead of signing out when the account has several devices", async () => {
    const relay = await startRelayDouble({
      me: {
        user: { id: "user_1" },
        session: { expiresAt: 4_102_444_800_000 },
        devices: [
          { id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online: true },
          { id: "dev_2", name: "Laptop", createdAt: 2, status: "active", online: true },
        ],
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      expect(store.state().activeDeviceID).toBeUndefined()
      expect(store.state().connection).toEqual({ kind: "no-device-selected" })
      expect(relay.connections).toBe(0)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("auto-connects the one active device while retaining revoked device history", async () => {
    const relay = await startRelayDouble({
      me: {
        user: { id: "user_1" },
        session: { expiresAt: 4_102_444_800_000 },
        devices: [
          { id: "dev_revoked", name: "Old laptop", createdAt: 1, status: "revoked", online: false },
          { id: "dev_active", name: "Studio Mac", createdAt: 2, status: "active", online: true },
        ],
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      await waitFor(() => store.state().connection.kind === "connected")
      expect(store.state().activeDeviceID).toBe("dev_active")
      expect(store.state().devices.map((device) => device.status)).toEqual(["revoked", "active"])
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("does not auto-connect a revoked device", async () => {
    const relay = await startRelayDouble({
      me: {
        user: { id: "user_1" },
        session: { expiresAt: 4_102_444_800_000 },
        devices: [{ id: "dev_revoked", name: "Old laptop", createdAt: 1, status: "revoked", online: false }],
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      expect(store.state().connection).toEqual({ kind: "no-device-enrolled" })
      expect(store.state().devices.map((device) => device.status)).toEqual(["revoked"])
      expect(relay.connections).toBe(0)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("retains an offline active device without offering a relay connection", async () => {
    const relay = await startRelayDouble({
      me: {
        user: { id: "user_1" },
        session: { expiresAt: 4_102_444_800_000 },
        devices: [{ id: "dev_offline", name: "Sleeping Mac", createdAt: 1, status: "active", online: false }],
      },
    })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      expect(store.state().devices).toHaveLength(1)
      expect(store.state().devices[0]).toMatchObject({ id: "dev_offline", online: false })
      expect(store.state().activeDeviceID).toBeUndefined()
      expect(relay.connections).toBe(0)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("returns to a device-less state on disconnect while the account stays signed in", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().connection.kind === "connected")
      test.store.disconnect()
      expect(test.store.state().connection).toEqual({ kind: "no-device-selected" })
      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.store.state().activeDeviceID).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("signs the browser out on logout even though the account still owns a device", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().connection.kind === "connected")
      await test.store.logout()
      expect(test.store.state().connection).toEqual({ kind: "signed-out" })
      expect(test.store.state().owner).toBeUndefined()
      expect(test.store.state().devices).toHaveLength(0)
      expect(test.store.state().activeDeviceID).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("reports remote access as not configured when the deployment has no API", async () => {
    // A static deployment answers /api/me with the single-page fallback document.
    const relay = await startRelayDouble({ me: "<!doctype html><html><body>app shell</body></html>", meStatus: 200 })
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: relay.httpURL }),
      createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers }),
    })
    try {
      await store.load()
      expect(store.state().connection).toEqual({ kind: "unavailable", reason: "not-configured" })
      // The connection state already explains itself in the status strip and empty state.
      expect(store.state().notice).toBeUndefined()
      expect(store.state().devices).toHaveLength(0)
      expect(store.state().sessions).toHaveLength(0)
    } finally {
      store.dispose()
      await relay.stop()
    }
  })

  test("resumes a session with subscribe plus a canonical snapshot", async () => {
    const test = await harness({
      messages: {
        ses_a: [
          { id: "msg_1", type: "user", text: "Old prompt", time: { created: 1 } },
          { id: "msg_2", type: "assistant", agent: "god", content: [{ type: "text", text: "Old answer" }], time: { created: 2, completed: 3 } },
        ],
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const operations = test.relay.requests.map((request) => request.operation)
      expect(operations).toContain("event.subscribe")
      expect(operations).toContain("session.snapshot")
      expect(operations.indexOf("session.snapshot")).toBeGreaterThan(operations.indexOf("event.subscribe"))
      const view = test.store.state().view
      expect(view?.messages.map((message) => message.id)).toEqual(["msg_1", "msg_2"])
      expect(view?.title).toBe("Alpha session")
      expect(view?.watermark).toBe(0)
      expect(view?.sourceEpoch).toBe("epoch_1")
    } finally {
      await test.stop()
    }
  })

  test("unsubscribes the previous session when the selection moves on", async () => {
    const test = await harness()
    const unsubscribes = () => test.relay.requests.filter((request) => request.operation === "event.unsubscribe")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(unsubscribes()).toHaveLength(0)

      await test.store.selectSession("ses_b")
      await waitFor(() => unsubscribes().length === 1)
      expect(unsubscribes().map((request) => request.sessionID)).toEqual(["ses_a"])
      expect(test.store.state().activeSessionID).toBe("ses_b")
    } finally {
      await test.stop()
    }
  })

  test("ends the previous stream when the next session is not available", async () => {
    const test = await harness({
      handler: (request) =>
        request.operation === "event.subscribe" && request.sessionID === "ses_b"
          ? { ok: false, code: "unauthorized", message: "Session is not served by the connected agent" }
          : "default",
    })
    const unsubscribes = () => test.relay.requests.filter((request) => request.operation === "event.unsubscribe")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      await test.store.selectSession("ses_b")
      await waitFor(() => unsubscribes().length === 1)
      expect(unsubscribes().map((request) => request.sessionID)).toEqual(["ses_a"])
      expect(test.store.state().live).toEqual({ sessionID: "ses_b", status: "unavailable", verified: false,
        cause: { stage: "subscribe", code: "unauthorized", message: "Session is not served by the connected agent" } })
      expect(test.store.state().activeSessionID).toBe("ses_b")
    } finally {
      await test.stop()
    }
  })

  test("a late subscription for the same Session releases only its own wire ID", async () => {
    const first = Promise.withResolvers<void>()
    let admissions = 0
    const test = await harness({ handler: async (request) => {
      if (request.operation === "event.subscribe" && ++admissions === 1) await first.promise
      return "default" as const
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "connected")
      const older = test.store.selectSession("ses_a")
      await waitFor(() => admissions === 1)
      await test.store.selectSession("ses_a")
      first.resolve()
      await older
      const admissionsSeen = test.relay.requests.filter((request) => request.operation === "event.subscribe")
      expect(admissionsSeen).toHaveLength(2)
      const releases = () => test.relay.requests.filter((request) => request.operation === "event.unsubscribe")
      await waitFor(() => releases().length > 0)
      expect(releases().map((r) => r.input?.subscription_id)).toEqual([`sub-${admissionsSeen[0]!.id}`])
      await test.store.selectSession("ses_b")
      await waitFor(() => releases().length === 2)
      expect(releases()[1]?.input?.subscription_id).toBe(`sub-${admissionsSeen[1]!.id}`)
      expect(test.store.state().activeSessionID).toBe("ses_b")
    } finally { first.resolve(); await test.stop() }
  })

  test("an overflowing snapshot replay window preserves the live view and rereads canonical history", async () => {
    const stalled = Promise.withResolvers<void>()
    let reads = 0
    const test = await fakeConnectionHarness({ snapshot: async (id) => {
      const initial = ++reads === 1
      if (initial) await stalled.promise
      return { data: { sourceEpoch: "epoch_1", session: { id, title: initial ? "obsolete" : "recovered" },
        messages: [{ id: "msg_prior", type: "user", text: "retained", time: { created: 1 } },
          { id: "msg_stream", type: "assistant", time: { created: 2 }, content: Array.from({ length: 130 }, () => ({ type: "text", text: "" })) }],
        watermark: { type: "log.synced", aggregateID: id, seq: 0 } } }
    } })
    const titles: (string | undefined)[] = []
    const off = test.store.subscribe(() => titles.push(test.store.state().view?.title))
    try {
      await test.store.load()
      const selecting = test.store.selectSession("ses_a")
      await waitFor(() => reads === 1)
      for (let part = 0; part < 130; part++) test.sockets[0]!.event("ses_a", {
        type: "session.text.delta", sourceEpoch: "epoch_1", data: { assistantMessageID: "msg_stream", ordinal: part, delta: "a" },
      })
      await test.flush()
      const live = test.store.state().view?.messages.at(-1)
      expect(live?.kind === "assistant" && live.parts.length).toBe(130)
      stalled.resolve()
      await selecting
      await waitFor(() => test.store.state().view?.title === "recovered")
      expect(titles).not.toContain("obsolete")
      expect(test.store.state().view?.messages[0]?.id).toBe("msg_prior")
      const recovered = test.store.state().view?.messages.at(-1)
      expect(recovered?.kind === "assistant" && recovered.parts.map((part) => part.kind === "text" && part.text)).toEqual(Array(130).fill("a"))
      expect(reads).toBe(2)
    } finally { stalled.resolve(); off(); await test.stop() }
  })

  test("a suspended render timer drains bounded batches in order across parts and Sessions", async () => {
    const test = await fakeConnectionHarness()
    try {
      await test.store.load()
      await test.store.selectSession("ses_a")
      const socket = test.sockets[0]!
      const emit = (session: string, ordinal: number, delta: string, type = "session.text.delta") =>
        socket.event(session, { type, data: { assistantMessageID: "msg_live", ordinal, delta } })
      for (let i = 0; i < 100; i++) {
        emit("ses_b", 1, "foreign")
        emit("ses_a", 0, "a")
        emit("ses_a", 0, "b")
        emit("ses_a", 1, String(i) + ",", "session.reasoning.delta")
      }
      expect(test.store.state().view?.messages.some((message) => message.id === "msg_live")).toBe(true)
      await test.flush()
      const last = test.store.state().view?.messages.at(-1)
      expect(last?.kind === "assistant" && last.parts).toMatchObject([
        { kind: "text", text: "ab".repeat(100) },
        { kind: "reasoning", text: Array.from({ length: 100 }, (_, i) => i + ",").join("") },
      ])
    } finally { await test.stop() }
  })

  test("a superseded selection releases its own stream and keeps the winner's", async () => {
    const gates = new Map<string, Promise<void>>()
    const releases = new Map<string, () => void>()
    const gateFor = (sessionID: string) => {
      const open = gates.get(sessionID)
      if (open !== undefined) return open
      let release: () => void = () => {}
      const gate = new Promise<void>((resolve) => {
        release = resolve
      })
      gates.set(sessionID, gate)
      releases.set(sessionID, release)
      return gate
    }
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "event.subscribe") await gateFor(request.sessionID ?? "")
        return "default" as const
      },
    })
    const unsubscribes = () => test.relay.requests.filter((request) => request.operation === "event.unsubscribe")
    const release = (sessionID: string) => {
      const open = releases.get(sessionID)
      if (open === undefined) throw new Error(`no gated subscribe for ${sessionID}`)
      open()
    }
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)

      const first = test.store.selectSession("ses_a")
      await waitFor(() => releases.has("ses_a"))
      const second = test.store.selectSession("ses_b")
      await waitFor(() => releases.has("ses_b"))

      // The winner settles first, then the superseded selection resolves.
      release("ses_b")
      await second
      expect(test.store.state().activeSessionID).toBe("ses_b")

      release("ses_a")
      await first
      await waitFor(() => unsubscribes().length === 1)
      expect(unsubscribes().map((request) => request.sessionID)).toEqual(["ses_a"])
      expect(test.store.state().activeSessionID).toBe("ses_b")

      // The winner still owns its registration, so the next move releases it.
      await test.store.selectSession("ses_a")
      await waitFor(() => unsubscribes().length === 2)
      expect(unsubscribes().map((request) => request.sessionID)).toEqual(["ses_a", "ses_b"])
    } finally {
      await test.stop()
    }
  })

  test("keeps the selection's replay window when a reload settles during it", async () => {
    const gates = new Map<string, Promise<void>>()
    const releases = new Map<string, () => void>()
    const gateFor = (sessionID: string) => {
      const open = gates.get(sessionID)
      if (open !== undefined) return open
      let release: () => void = () => {}
      const gate = new Promise<void>((resolve) => {
        release = resolve
      })
      gates.set(sessionID, gate)
      releases.set(sessionID, release)
      return gate
    }
    let gateSnapshots = false
    const test = await harness({
      watermark: 10,
      messages: { ses_b: [{ id: "msg_1", type: "user", text: "before", time: { created: 1 } }] },
      handler: async (request) => {
        if (request.operation === "session.snapshot" && gateSnapshots) await gateFor(request.sessionID ?? "")
        return "default" as const
      },
    })
    const release = (sessionID: string) => {
      const open = releases.get(sessionID)
      if (open === undefined) throw new Error(`no gated snapshot for ${sessionID}`)
      open()
    }
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      gateSnapshots = true
      const reload = test.store.reloadMessages()
      await waitFor(() => releases.has("ses_a"))
      const selection = test.store.selectSession("ses_b")
      await waitFor(() => releases.has("ses_b"))

      // The reload settles while the selection's own snapshot is still open.
      release("ses_a")
      await reload
      test.relay.pushEvent("ses_b", {
        id: "evt_live",
        type: "session.text.delta",
        data: { assistantMessageID: "msg_a1", ordinal: 0, delta: "STREAMED" },
      })
      await test.flush()
      release("ses_b")
      await selection
      await test.flush()

      expect(test.store.state().activeSessionID).toBe("ses_b")
      const messages = test.store.state().view?.messages ?? []
      expect(messages.map((message) => message.id)).toEqual(["msg_1", "msg_a1"])
      const streamed = messages.flatMap((message) =>
        message.kind === "assistant" ? message.parts.filter((part) => part.kind === "text").map((part) => part.text) : [],
      )
      expect(streamed).toEqual(["STREAMED"])
    } finally {
      await test.stop()
    }
  })

  test("releases only what the current connection registered", async () => {
    const test = await harness()
    const unsubscribes = () => test.relay.requests.filter((request) => request.operation === "event.unsubscribe")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      // Switching machines replaces the socket, and the relay tracks subscriptions per socket.
      test.store.connect("dev_2")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().sessions.length > 0)
      // The replaced socket publishes its close after the new one is live.
      await test.flush()

      await test.store.selectSession("ses_b")
      expect(unsubscribes()).toHaveLength(0)

      // The live connection still owns the session it registered.
      await test.store.selectSession("ses_a")
      await waitFor(() => unsubscribes().length === 1)
      expect(unsubscribes().map((request) => request.sessionID)).toEqual(["ses_b"])
    } finally {
      await test.stop()
    }
  })

  test("keeps the winner's snapshot when a superseded selection settles later", async () => {
    const gates = new Map<string, Promise<void>>()
    const releases = new Map<string, () => void>()
    const gateFor = (sessionID: string) => {
      const open = gates.get(sessionID)
      if (open !== undefined) return open
      let release: () => void = () => {}
      const gate = new Promise<void>((resolve) => {
        release = resolve
      })
      gates.set(sessionID, gate)
      releases.set(sessionID, release)
      return gate
    }
    const test = await harness({
      watermark: 10,
      messages: { ses_b: [{ id: "msg_1", type: "user", text: "before", time: { created: 1 } }] },
      handler: async (request) => {
        if (request.operation === "session.snapshot") await gateFor(request.sessionID ?? "")
        return "default" as const
      },
    })
    const release = (sessionID: string) => {
      const open = releases.get(sessionID)
      if (open === undefined) throw new Error(`no gated snapshot for ${sessionID}`)
      open()
    }
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)

      const first = test.store.selectSession("ses_a")
      await waitFor(() => releases.has("ses_a"))
      const second = test.store.selectSession("ses_b")
      await waitFor(() => releases.has("ses_b"))

      // The superseded selection settles while the winner's snapshot is still open.
      release("ses_a")
      await first
      test.relay.pushEvent("ses_b", {
        id: "evt_live",
        type: "session.text.delta",
        data: { assistantMessageID: "msg_a1", ordinal: 0, delta: "STREAMED" },
      })
      await test.flush()
      release("ses_b")
      await second
      await test.flush()

      expect(test.store.state().activeSessionID).toBe("ses_b")
      const messages = test.store.state().view?.messages ?? []
      expect(messages.map((message) => message.id)).toEqual(["msg_1", "msg_a1"])
      const streamed = messages.flatMap((message) =>
        message.kind === "assistant" ? message.parts.filter((part) => part.kind === "text").map((part) => part.text) : [],
      )
      expect(streamed).toEqual(["STREAMED"])
    } finally {
      await test.stop()
    }
  })

  test("scopes subscriptions to the connection that registered them", async () => {
    // The relay tracks a client's subscriptions per socket, so a replaced socket's
    // close says nothing about the connection that replaced it. This double holds
    // that close back to publish it after the replacement has registered, an
    // ordering a real socket cannot be asked to produce.
    const sockets: { readonly publish: (status: RemoteTransportStatus) => void; readonly unsubscribes: string[] }[] = []
    const store = createRemoteStore({
      http: createRemoteHttp({ baseURL: "http://127.0.0.1:1" }),
      createTransport: (_deviceID, handlers) => {
        const socket = { publish: handlers.onStatus ?? (() => {}), unsubscribes: [] as string[] }
        sockets.push(socket)
        const transport: RemoteTransport = {
          connect: () => handlers.onStatus?.({ kind: "open" }),
          // The replaced socket reports nothing here; the case publishes it by hand.
          close: () => {},
          setPriority: () => {},
          status: () => ({ kind: "open" }),
          hasMatchingContract: () => true,
          request: async (operation, input) => {
            if (operation === "event.subscribe") return { status: "ok", value: { subscription_id: `sub_${input?.sessionID}` } }
            if (operation === "workspace.list") return { status: "ok", value: { data: [] } }
            if (operation === "event.unsubscribe") socket.unsubscribes.push(String(input?.sessionID))
            if (operation === "session.snapshot") {
              return {
                status: "ok",
                value: {
                  session: { title: "t" },
                  messages: [],
                  watermark: { type: "log.synced", aggregateID: input?.sessionID, seq: 0 },
                },
              }
            }
            return { status: "ok", value: { data: {} } }
          },
        }
        return transport
      },
    })
    try {
      store.connect("dev_1")
      await store.selectSession("ses_a")
      expect(sockets).toHaveLength(1)
      expect(sockets[0]?.unsubscribes).toEqual([])

      store.connect("dev_2")
      await store.selectSession("ses_b")
      // The replacement never registered ses_a, so it must not release it.
      expect(sockets[1]?.unsubscribes).toEqual([])

      // The replaced socket's late close must not end the live connection's stream.
      sockets[0]?.publish({ kind: "closed", code: 1000, reason: "switching device", retryable: false })
      expect(store.state().connection).toEqual({ kind: "connected", deviceName: "dev_2" })
      await store.selectSession("ses_a")
      expect(sockets[1]?.unsubscribes).toEqual(["ses_b"])
    } finally {
      store.dispose()
    }
  })

  test("a replaced connection's late rejection cannot tear down the live connection", async () => {
    const test = await fakeConnectionHarness()
    const alertCategories = () => test.store.state().notifications.map((entry) => entry.category)
    try {
      await test.store.load()
      expect(test.sockets).toHaveLength(1)
      await waitFor(() => test.store.state().connection.kind === "connected")
      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      await test.store.selectSession("ses_a")
      test.sockets[0]?.statusFrame(["ses_a"], [])
      test.sockets[0]?.event("ses_a", { id: "evt_done", type: "session.execution.succeeded", data: {} })
      await test.flush()
      expect(alertCategories()).toEqual([])
      test.sockets[0]?.statusFrame([], [])
      expect(alertCategories()).toEqual([])
      test.sockets[0]?.notices({ type: "notice.added", notices: [{ id: "ntc_1", category: "agent-completed", sessionID: "ses_a", createdAt: 1 }], total: 1 })
      expect(alertCategories()).toEqual(["agent-completed"])

      // The device switch replaces the socket, so the alerts it raised end with it.
      test.store.connect("dev_1")
      expect(test.sockets).toHaveLength(2)
      await waitFor(() => test.store.state().connection.kind === "connected")
      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      await test.store.selectSession("ses_a")
      test.sockets[1]?.statusFrame(["ses_a"], [])
      test.sockets[1]?.event("ses_a", { id: "evt_done_again", type: "session.execution.succeeded", data: {} })
      await test.flush()
      expect(alertCategories()).toEqual([])
      test.sockets[1]?.statusFrame([], [])
      expect(alertCategories()).toEqual([])
      test.sockets[1]?.notices({ type: "notice.added", notices: [{ id: "ntc_2", category: "agent-completed", sessionID: "ses_a", createdAt: 2 }], total: 1 })
      expect(alertCategories()).toEqual(["agent-completed"])

      // A late 4401 from the replaced socket must not sign the browser out or end
      // the alerts of the connection that replaced it.
      test.sockets[0]?.publish({ kind: "closed", code: 4401, reason: "Your session expired.", retryable: false })
      test.sockets[0]?.statusFrame(["ses_a"], ["ses_a"])

      expect(test.store.state().connection).toEqual({ kind: "connected", deviceName: "dev_1" })
      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.store.state().devices.map((device) => device.id)).toEqual(["dev_1"])
      expect(test.store.state().activeDeviceID).toBe("dev_1")
      expect(alertCategories()).toEqual(["agent-completed"])
      expect(test.store.state().view?.status).toBe("idle")
      expect(test.store.state().view?.executionStarted).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("a live device rejection tears down that device and refreshes the still-signed-in account", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "connected")

      test.relay.setMe({
        user: { id: "user_1" },
        session: { expiresAt: 4_102_444_800_000 },
        devices: [{ id: "dev_1", name: "Studio Mac", createdAt: 1, status: "revoked", online: false }],
      })
      test.relay.dropConnections(4403, "device revoked")
      await test.runUntil(() => test.store.state().connection.kind === "no-device-enrolled")

      expect(test.store.state().owner?.id).toBe("user_1")
      expect(test.store.state().devices.map((device) => device.status)).toEqual(["revoked"])
      expect(test.store.state().activeDeviceID).toBeUndefined()
      expect(test.store.state().sessions).toHaveLength(0)
      expect(test.store.state().advertised).toHaveLength(0)
    } finally {
      await test.stop()
    }
  })

  test("a revoked device aborts an in-flight attachment image read", async () => {
    let aborted = false
    let started = false
    const test = await harness({ handler: (request) => request.operation === "session.attachment.read"
      ? { wire: (peer, dispatch) => peer.asset(dispatch, Uint8Array.of(1), "image/png", true) } : "default",
    createAttachmentSocket: (url, protocol) => {
      expect(new URL(url).pathname).toBe(`/api/remote/devices/dev_1/sessions/ses_a/attachments/${"a".repeat(64)}`)
      expect(protocol).toBe("qmux-01.moqt-16")
      class ConnectingSocket extends EventTarget {
        readyState = 0
        close() { this.readyState = 3; aborted = true }
      }
      started = true
      return new ConnectingSocket() as unknown as WebSocket
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().connection.kind === "connected")
      const read = test.store.loadImageSource({ deviceID: "dev_1", sessionID: "ses_a", digest: "a".repeat(64), mime: "image/png" })
      const settled = read.then(() => false, () => true)
      await test.runUntil(() => started)
      test.relay.dropConnections(4403, "device revoked")
      await test.runUntil(() => aborted)
      expect(aborted).toBe(true)
      expect(await settled).toBe(true)
    } finally { await test.stop() }
  })

  test("ignores frames and reconnects from the connection that was replaced", async () => {
    const test = await fakeConnectionHarness()
    const streamed = () =>
      (test.store.state().view?.messages ?? []).flatMap((message) =>
        message.kind === "assistant" ? message.parts.filter((part) => part.kind === "text").map((part) => part.text) : [],
      )
    try {
      await test.store.load()
      await test.store.selectSession("ses_a")
      test.store.connect("dev_1")
      await test.store.selectSession("ses_a")

      // The replacement advertises and streams its own state.
      test.sockets[1]?.sessions(["ses_b"])
      expect(test.store.state().advertised).toEqual([])
      test.sockets[1]?.event("ses_a", {
        id: "evt_live",
        type: "session.text.delta",
        data: { assistantMessageID: "msg_live", ordinal: 0, delta: "LIVE" },
      })
      await test.flush()
      expect(streamed()).toEqual(["LIVE"])

      // Frames and a reconnect from the replaced socket must not reach the store.
      test.sockets[0]?.sessions(["ses_stale"])
      test.sockets[0]?.event("ses_a", {
        id: "evt_stale",
        type: "session.text.delta",
        data: { assistantMessageID: "msg_stale", ordinal: 0, delta: "STALE" },
      })
      test.sockets[0]?.reconnect()
      await test.flush()

      expect(test.store.state().advertised).toEqual([])
      expect(streamed()).toEqual(["LIVE"])
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("keeps a superseded selection's snapshot failure out of the winner's context", async () => {
    let releaseFirst: (() => void) | undefined
    const firstSnapshot = new Promise<void>((resolve) => {
      releaseFirst = resolve
    })
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.snapshot" && request.sessionID === "ses_a") {
          await firstSnapshot
          return { ok: false, code: "internal_error", message: "snapshot read failed" }
        }
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)

      const first = test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.snapshot" && request.sessionID === "ses_a"))
      const second = test.store.selectSession("ses_b")
      await second
      await waitFor(() => test.store.state().view?.id === "ses_b")
      expect(test.store.state().notice).toBeUndefined()

      releaseFirst?.()
      await first

      // The failed read belonged to a selection the winner already replaced.
      expect(test.store.state().activeSessionID).toBe("ses_b")
      expect(test.store.state().view?.id).toBe("ses_b")
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("settles a selection with a newer streamed event without announcing its older snapshot", async () => {
    const gate = Promise.withResolvers<void>()
    let reads = 0
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.snapshot") return "default" as const
      reads += 1
      if (reads === 1) await gate.promise
      return { ok: true, value: {
        sourceEpoch: "epoch_1", session: { id: "ses_a" },
        messages: [{ id: reads === 1 ? "msg_old" : "msg_fresh", type: "assistant", agent: "god",
          content: [{ type: "text", text: reads === 1 ? "OLD" : "FRESH" }], time: { created: 1 } }],
        watermark: { type: "log.synced", aggregateID: "ses_a", seq: reads === 1 ? 1 : 3 },
      } }
    } })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      const selection = test.store.selectSession("ses_a")
      await waitFor(() => ["session.snapshot", "session.todo.list"].every((operation) => test.relay.requests.some((request) => request.operation === operation)))
      const before = { watermark: test.store.state().view?.watermark, messages: test.store.state().view?.messages.map((message) => message.id) }
      test.relay.pushEvent("ses_a", { id: "evt_live", type: "session.text.ended", data: { assistantMessageID: "msg_live", ordinal: 0, text: "LATEST" },
        durable: { aggregateID: "ses_a", seq: 2, version: 1 } })
      await test.flush()
      expect({ watermark: test.store.state().view?.watermark, messages: test.store.state().view?.messages.map((message) => message.id) }).toEqual(before)
      expect(before.messages).toEqual([])

      gate.resolve()
      await selection
      await test.runUntil(() => test.store.state().view?.watermark === 2)
      await test.flush()
      expect(test.store.state().activeSessionID).toBe("ses_a")
      expect(test.store.state().view?.watermark).toBe(2)
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_old", "msg_live"])
      expect(test.store.state().history).toEqual({ status: "idle" })
      expect(test.store.state().notice).toBeUndefined()
      expect(test.store.state().unhandledEvents).toBe(0)
      expect(test.relay.requests.some((request) => request.operation === "session.pending.list")).toBe(true)

      await test.store.reloadMessages()
      expect(reads).toBe(2)
      expect(test.store.state().view?.watermark).toBe(3)
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_fresh"])
      expect(test.store.state().history).toEqual({ status: "idle" })
      expect(test.store.state().notice).toBeUndefined()
    } finally { gate.resolve(); await test.stop() }
  })

  test("reports an actual initial snapshot read failure", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: false, code: "internal_error", message: "snapshot read failed" } : "default" })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().notice).toContain("snapshot read failed")
      expect(test.store.state().history).toBeUndefined()
    } finally { await test.stop() }
  })

  test("keeps a replaced connection's snapshot failure out of the new connection", async () => {
    const test = await harness({
      handler: async (request) => {
        // The old connection's read never settles on the relay; the device switch
        // closes the socket, which is what settles it in the transport.
        if (request.operation === "session.snapshot" && request.sessionID === "ses_a") await new Promise<void>(() => {})
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      const selection = test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.snapshot" && request.sessionID === "ses_a"))

      test.store.connect("dev_2")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().sessions.length > 0)
      await selection
      await test.flush()

      expect(test.store.state().activeDeviceID).toBe("dev_2")
      expect(test.store.state().activeSessionID).toBeUndefined()
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("does not let a replaced connection's session list repopulate the new connection", async () => {
    let lists = 0
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.list" && request.input?.workspace !== undefined) {
          lists += 1
          if (lists === 1) {
            return { ok: true, value: { data: [{ id: "ses_a", title: "Old device session", time: { created: 1, updated: 1 } }] } }
          }
          return { ok: false, code: "invalid_message", message: "the new device is not ready" }
        }
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => lists === 1 && test.store.state().sessions[0]?.title === "Old device session")

      test.store.connect("dev_2")
      await test.runUntil(() => test.store.state().transport.kind === "open" && lists === 2)
      await test.flush()

      // The new connection has no list of its own yet; the replaced device's
      // sessions must not stand in for it.
      expect(test.store.state().activeDeviceID).toBe("dev_2")
      expect(test.store.state().sessions).toEqual([])
    } finally {
      await test.stop()
    }
  })

  test("keeps the newest advertisement's list when an earlier read settles later", async () => {
    let lists = 0
    let releaseOlder: (() => void) | undefined
    const olderRead = new Promise<void>((resolve) => {
      releaseOlder = resolve
    })
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.list" && request.input?.workspace !== undefined) {
          lists += 1
          if (lists === 1) {
            await olderRead
            return { ok: true, value: { data: [{ id: "ses_a", title: "Older list", time: { created: 1, updated: 1 } }] } }
          }
          return { ok: true, value: { data: [{ id: "ses_b", title: "Newer list", time: { created: 1, updated: 2 } }] } }
        }
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => lists === 1)
      test.relay.pushSessions(["ses_b"])
      releaseOlder?.()
      await test.runUntil(() => lists === 2)
      await test.runUntil(() => test.store.state().sessions.length === 1)
      expect(test.store.state().sessions[0]?.title).toBe("Newer list")
      await Bun.sleep(50)

      expect(test.store.state().sessions.map((session) => session.title)).toEqual(["Newer list"])
    } finally {
      await test.stop()
    }
  })

  test("defer toggles the Session's autonomy and follows Session-state notices", async () => {
    let autonomy: Record<string, unknown> = { mode: "normal", ...manualModes }
    const test = await harness({
      handler: (request) => {
        if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(autonomy) } }
        if (request.operation !== "session.autonomy.set") return "default" as const
        const input = request.input ?? {}
        if (input.defer === true) autonomy = { ...autonomy, defer: {} }
        if (input.defer === false) autonomy = Object.fromEntries(Object.entries(autonomy).filter(([key]) => key !== "defer"))
        return { ok: true, value: { data: autonomyData(autonomy) } }
      },
    })
    const sets = () => test.relay.requests.filter((request) => request.operation === "session.autonomy.set").map((request) => ({ sessionID: request.sessionID, input: request.input }))
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)

      expect(await test.store.setDefer(true)).toBe(true)
      expect(test.store.state().view?.autonomy?.defer).toEqual({})
      expect(await test.store.sendPrompt({ text: "Continue", delivery: "queue" })).toBe(true)
      expect(await test.store.runCommand({ command: "build", delivery: "queue" })).toBe(true)
      expect(test.store.state().view?.autonomy?.defer).toEqual({})
      await test.runUntil(() => test.store.state().mutations.length === 0)
      const admissions = test.relay.requests.filter(request => request.operation === "session.prompt" || request.operation === "session.command")
      expect(admissions).toMatchObject([
        { operation: "session.prompt", sessionID: "ses_a", input: { id: "msg_local_1", text: "Continue", delivery: "queue" } },
        { operation: "session.command", sessionID: "ses_a", input: { id: "msg_local_2", command: "build", delivery: "queue" } },
      ])
      expect(test.store.state().view?.autonomy?.defer).toEqual({})
      expect(await test.store.setDefer(false)).toBe(true)
      expect(test.store.state().view?.autonomy?.defer).toBeUndefined()
      expect(sets()).toEqual([
        { sessionID: "ses_a", input: { defer: true } },
        { sessionID: "ses_a", input: { defer: false } },
      ])

      autonomy = { ...autonomy, defer: {} }
      const reads = test.relay.requests.filter((request) => request.operation === "session.autonomy.get").length
      test.relay.pushEvent("ses_a", { id: "evt_team", type: "session.context.observed", created: 30, data: { sessionID: "ses_a", source: "team-view", text: "{}" } })
      test.relay.pushEvent("ses_a", { id: "evt_defer", type: "session.context.observed", created: 31, data: { sessionID: "ses_a", source: "session-state", text: "Decisions are deferred." } })
      await test.runUntil(() => test.store.state().view?.autonomy?.defer !== undefined)
      expect(test.relay.requests.filter((request) => request.operation === "session.autonomy.get").length).toBe(reads + 1)
    } finally {
      await test.stop()
    }
  })

  test("rehydrates graded guardrail outcomes over the relay and reconciles live settlements without duplication", async () => {
    const grades = [{ choice: "approve_all", confidence: 0.934567, evidence: "Targets verified." }]
    const decision = { sessionID: "ses_a", requestID: "grq_graded", created: 1, reply: "always" as const, choice: "approve_all", confidence: 0.934567, grades }
    const test = await harness({ handler: (request) => request.operation === "session.guardrail.status"
      ? { ok: true, value: { data: { rootSessionID: "ses_a", approvals: 0, blocked: 0, counters: [], customRules: 0, invalidFiles: [], decisions: [decision, { ...decision, sessionID: "ses_child", requestID: "grq_child" }] } } }
      : "default" as const })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.guardrailDecisions?.length === 1)
      expect(test.store.state().view?.guardrailDecisions?.[0]).toEqual(decision)
      test.relay.pushEvent("ses_a", { type: "session.guardrail.decided", created: 1, data: { ...decision, reviewSessionID: "ses_a" } })
      test.relay.pushEvent("ses_a", { type: "session.guardrail.decided", created: 2, data: { ...decision, sessionID: "ses_a", reviewSessionID: "ses_a", requestID: "grq_new" } })
      await test.runUntil(() => test.store.state().view?.guardrailDecisions?.length === 2)
      expect(test.store.state().view?.guardrailDecisions?.map((item) => item.requestID)).toEqual(["grq_graded", "grq_new"])
      expect(test.store.state().view?.guardrailDecisions?.every((item) => item.grades?.[0]?.evidence === "Targets verified.")).toBe(true)
    } finally { await test.stop() }
  })

  test("an acknowledged recovery retires before refresh and a stale list cannot restore it", async () => {
    const item = { itemID: "rvw_recovery", sessionID: "ses_child", rootSessionID: "ses_a", sessionTitle: "Child", created: 1, reason: "restart", kind: "recovery",
      origin: { messageID: "msg_1", callID: "call_1" }, payload: { type: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] } }
    const stale = Promise.withResolvers<void>()
    const refresh = Promise.withResolvers<void>()
    let reads = 0
    const app = await harness({ handler: async (request) => {
      if (request.operation === "session.review.list") {
        const n = ++reads
        if (n === 2) await stale.promise
        if (n > 2) await refresh.promise
        return { ok: true, value: { data: n > 2 ? [] : [item] } }
      }
      if (request.operation === "session.review.decide") return { ok: true, value: null }
      return "default" as const
    } })
    try {
      await app.store.load()
      await waitFor(() => app.store.state().sessions.length > 0)
      await app.store.selectSession("ses_a")
      await app.runUntil(() => app.store.state().view?.review?.items.length === 1)
      const earlier = app.store.reloadReview()
      await app.runUntil(() => reads === 2)
      expect(await app.store.decideReview(item.itemID, { kind: "recovery", choice: "stop" })).toBe(true)
      expect(app.store.state().view?.review?.items).toEqual([])
      stale.resolve()
      await earlier
      expect(await app.store.decideReview(item.itemID, { kind: "recovery", choice: "continue" })).toBe(false)
      expect(app.relay.requests.filter(request => request.operation === "session.review.decide").map(request => request.input))
        .toEqual([{ itemID: item.itemID, decision: { kind: "recovery", choice: "stop" } }])
    } finally {
      stale.resolve()
      refresh.resolve()
      await app.stop()
    }
  })

  test("a restart recovery accepts only a human Continue or Stop, sent once, never dismissed and never to another kind", async () => {
    let items: Record<string, unknown>[] = [{ itemID: "rvw_recovery", sessionID: "ses_child", rootSessionID: "ses_a", sessionTitle: "Child", created: 1, reason: "restart", kind: "recovery",
      origin: { messageID: "msg_1", callID: "call_1" }, child: { agent: "general", description: "Prepare" },
      payload: { type: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] } }]
    let releaseDecide: (() => void) | undefined
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.review.list") return { ok: true, value: { data: items } }
        if (request.operation === "session.review.decide") {
          await new Promise<void>((resolve) => { releaseDecide = resolve })
          items = items.filter((item) => item.itemID !== request.input?.itemID)
          return { ok: true, value: null }
        }
        return "default" as const
      },
    })
    const count = (operation: string) => test.relay.requests.filter((request) => request.operation === operation).length
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.review?.items.length === 1)
      expect(test.store.state().view?.review?.items[0]).toMatchObject({ kind: "recovery", reason: "restart", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] })
      expect(await test.store.decideReview("rvw_recovery", { kind: "guardrail", reply: "once" })).toBe(false)
      expect(await test.store.decideReview("rvw_recovery", { kind: "question", dismissed: true })).toBe(false)
      expect(count("session.review.decide")).toBe(0)

      const deciding = test.store.decideReview("rvw_recovery", { kind: "recovery", choice: "stop" })
      await test.runUntil(() => count("session.review.decide") === 1)
      expect(await test.store.decideReview("rvw_recovery", { kind: "recovery", choice: "continue" })).toBe(false)
      expect(test.store.state().mutations.find((mutation) => mutation.id === "review_rvw_recovery")?.state).toBe("sending")
      releaseDecide?.()
      expect(await deciding).toBe(true)
      await test.runUntil(() => test.store.state().view?.review?.items.length === 0)
      expect(test.relay.requests.find((request) => request.operation === "session.review.decide")).toMatchObject({ sessionID: "ses_a", input: { itemID: "rvw_recovery", decision: { kind: "recovery", choice: "stop" } } })
      expect(count("session.prompt")).toBe(0)
    } finally {
      releaseDecide?.()
      await test.stop()
    }
  })

  test("Review toast retries dispatch once per in-flight item and allow deliberate retry after refusal", async () => {
    const items = ["rvw_recovery", "rvw_other"].map((itemID) => ({
      itemID, sessionID: `ses_${itemID}`, rootSessionID: "ses_a", sessionTitle: "Child", created: 1, reason: "restart", kind: "recovery",
      origin: { messageID: "msg_1", callID: "call_1" }, child: { agent: "general", description: "Prepare" },
      payload: { type: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] },
    }))
    const first = { itemID: "rvw_recovery", decision: { kind: "recovery", choice: "stop" } } as const
    const other = { itemID: "rvw_other", decision: { kind: "recovery", choice: "continue" } } as const
    let release!: () => void
    const held = new Promise<void>((resolve) => { release = resolve })
    let attempts = 0
    let otherAttempts = 0
    const app = await harness({ handler: async (request) => {
      if (request.operation === "session.review.list") return { ok: true, value: { data: items } }
      if (request.operation !== "session.review.decide") return "default" as const
      const independent = request.input?.itemID === other.itemID
      const attempt = independent ? ++otherAttempts : ++attempts
      if (!independent && attempt === 2) await held
      if (attempt === 1 || !independent && attempt === 2) return { ok: false, code: "invalid_message", message: `Refused ${attempt}` } as const
      return { ok: true, value: null }
    } })
    const decisions = () => app.relay.requests.filter((request) => request.operation === "session.review.decide")
      .map(({ sessionID, input }) => ({ sessionID, input }))
    const id = `review_${first.itemID}`
    const otherID = `review_${other.itemID}`
    const mutation = (key: string) => app.store.state().mutations.find((entry) => entry.id === key)
    try {
      await app.store.load()
      await waitFor(() => app.store.state().sessions.length > 0)
      await app.store.selectSession("ses_a")
      await app.runUntil(() => app.store.state().view?.review?.items.length === 2)
      for (const { itemID, decision } of [first, other]) expect(await app.store.decideReview(itemID, decision)).toBe(false)
      expect(app.store.state().mutationToasts?.map((toast) => toast.id)).toEqual([id, otherID])
      const retry = app.store.retryMutation(id)
      await app.runUntil(() => attempts === 2)
      const repeat = app.store.retryMutation(id)
      const independent = app.store.retryMutation(otherID)
      await app.runUntil(() => !mutation(otherID))
      expect(mutation(id)?.state).toBe("sending")
      release()
      await Promise.all([retry, repeat, independent])
      expect(decisions()).toEqual([first, other, first, other].map((input) => ({ sessionID: "ses_a", input })))
      expect(mutation(id)).toMatchObject({ state: "failed", detail: "Refused 2" })
      expect(app.store.state().mutationToasts).toMatchObject([{ id, state: "failed", detail: "Refused 2" }])
      await app.store.retryMutation(id)
      expect(mutation(id)).toBeUndefined()
      expect(app.store.state().mutationToasts).toEqual([])
      expect(decisions()).toEqual([first, other, first, other, first].map((input) => ({ sessionID: "ses_a", input })))
    } finally {
      release()
      await app.stop()
    }
  })

  test("lists the family's review items on selection, re-lists after review events, and decides each item once without waking", async () => {
    let items: Record<string, unknown>[] = [
      { itemID: "rvw_delete", sessionID: "ses_a", rootSessionID: "ses_a", sessionTitle: "A", created: 1, reason: "escalated", kind: "guardrail", origin: { requestID: "grq_1" },
        payload: { type: "guardrail", action: "shell", resources: ["rm -rf x"], ruleIDs: ["r"], reason: "delete", hardReview: true, directories: [], fingerprint: "a".repeat(64), requestID: "grq_1" } },
    ]
    let releaseDecide: (() => void) | undefined
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.review.list") return { ok: true, value: { data: items } }
        if (request.operation === "session.review.decide") {
          await new Promise<void>((resolve) => { releaseDecide = resolve })
          items = items.filter((item) => item.itemID !== request.input?.itemID)
          return { ok: true, value: null }
        }
        return "default" as const
      },
    })
    const count = (operation: string) => test.relay.requests.filter((request) => request.operation === operation).length
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.review?.items.length === 1)
      expect(await test.store.decideReview("rvw_delete", { kind: "question", dismissed: true })).toBe(false)

      const deciding = test.store.decideReview("rvw_delete", { kind: "guardrail", reply: "reject" })
      await test.runUntil(() => count("session.review.decide") === 1)
      expect(await test.store.decideReview("rvw_delete", { kind: "guardrail", reply: "reject" })).toBe(false)
      expect(test.store.state().mutations.find((mutation) => mutation.id === "review_rvw_delete")?.state).toBe("sending")
      releaseDecide?.()
      expect(await deciding).toBe(true)
      await test.runUntil(() => test.store.state().view?.review?.items.length === 0)
      expect(test.relay.requests.find((request) => request.operation === "session.review.decide")).toMatchObject({ sessionID: "ses_a", input: { itemID: "rvw_delete", decision: { kind: "guardrail", reply: "reject" } } })
      expect(count("session.prompt")).toBe(0)
      expect(count("session.autonomy.set")).toBe(0)

      items = [{ itemID: "rvw_child", sessionID: "ses_child", rootSessionID: "ses_a", sessionTitle: "Child", created: 2, reason: "free_text", kind: "subagent_question",
        origin: { questionID: "qst_1" }, child: { agent: "general", description: "Prepare" }, payload: { type: "subagent_question", text: "Which?" } }]
      const lists = count("session.review.list")
      test.relay.pushEvent("ses_a", { id: "evt_step", type: "session.step.ended", created: 40, data: { sessionID: "ses_a", assistantMessageID: "msg_step" } })
      test.relay.pushEvent("ses_a", { id: "evt_task", type: "session.task.updated", created: 41, data: { sessionID: "ses_a", change: { type: "started" } } })
      test.relay.pushEvent("ses_a", { id: "evt_deferred", type: "guardrail.deferred", created: 42, data: { rootSessionID: "ses_a", sessionID: "ses_a", requestID: "grq_2", itemID: "rvw_2" } })
      await test.runUntil(() => test.store.state().view?.review?.items[0]?.itemID === "rvw_child")
      expect(count("session.review.list") - lists).toBeLessThanOrEqual(2)

      items = []
      test.relay.pushSessions([])
      await test.runUntil(() => test.store.state().view?.review?.items.length === 0)

      const beforeSwitch = count("session.review.list")
      await test.store.selectSession("ses_b")
      expect(test.store.state().view?.id).toBe("ses_b")
      await test.runUntil(() => count("session.review.list") > beforeSwitch && test.store.state().view?.review !== undefined)
      expect(test.relay.requests.filter((request) => request.operation === "session.review.list").at(-1)?.sessionID).toBe("ses_b")
    } finally {
      releaseDecide?.()
      await test.stop()
    }
  })

  test("does not apply a superseded session's autonomy response to the current view", async () => {
    let releaseSet: (() => void) | undefined
    const released = new Promise<void>((resolve) => {
      releaseSet = resolve
    })
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.autonomy.set") {
          await released
          return "default" as const
        }
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      const pending = test.store.setAutonomous({ permissions: "auto" })
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.autonomy.set"))

      // The user moves to another session while the reply is still in flight.
      await test.store.selectSession("ses_b")
      await waitFor(() => test.store.state().view?.id === "ses_b" && test.store.state().view?.autonomy?.permissions === "manual")

      releaseSet?.()
      await pending

      expect(test.store.state().view?.id).toBe("ses_b")
      expect(test.store.state().view?.autonomy).toMatchObject({ permissions: "manual" })
    } finally {
      await test.stop()
    }
  })

  test("keeps a reconnect reload out of the connection that replaced it", async () => {
    let holdLists = false
    let held = 0
    const heldLists = new Promise<void>(() => {})
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "session.list" && request.input?.workspace !== undefined && holdLists) {
          held += 1
          await heldLists
        }
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      // The reconnect's own list read stays open across the device switch.
      holdLists = true
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => held >= 1)

      holdLists = false
      test.store.connect("dev_2")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().sessions.length > 0)
      await test.flush()

      expect(test.store.state().activeDeviceID).toBe("dev_2")
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("releases the reconnect's own stream when the selection moved on", async () => {
    let subscribes = 0
    let releaseReconnect: (() => void) | undefined
    const reconnectSubscribe = new Promise<void>((resolve) => {
      releaseReconnect = resolve
    })
    const test = await harness({
      handler: async (request) => {
        if (request.operation === "event.subscribe") {
          subscribes += 1
          // The reconnect re-registers the session on the live socket, and the user
          // moves on before that response settles.
          if (subscribes === 2) await reconnectSubscribe
        }
        return "default" as const
      },
    })
    const unsubscribes = () => test.relay.requests.filter((request) => request.operation === "event.unsubscribe")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")

      test.relay.dropConnections(1006, "")
      await test.runUntil(() => subscribes === 2)

      await test.store.selectSession("ses_b")
      expect(test.store.state().activeSessionID).toBe("ses_b")

      releaseReconnect?.()
      await waitFor(() => unsubscribes().some((request) => request.sessionID === "ses_a"))
      expect(unsubscribes().map((request) => request.sessionID)).toEqual(["ses_a"])
      expect(test.store.state().activeSessionID).toBe("ses_b")
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })

  test("a deliberate disconnect keeps the device-less state after the socket's late close", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().connection.kind === "connected")
      test.store.disconnect()
      expect(test.store.state().connection).toEqual({ kind: "no-device-selected" })

      // The real socket publishes its close after the synchronous close() call.
      await waitFor(() => test.relay.closeEvents.length > 0)
      await test.flush()

      expect(test.store.state().connection).toEqual({ kind: "no-device-selected" })
      expect(test.store.state().activeDeviceID).toBeUndefined()
      expect(test.store.state().owner?.id).toBe("user_1")
    } finally {
      await test.stop()
    }
  })

  test("batches streamed deltas into one state notification and keeps tool output bounded", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      let requestsSeen = -1
      await test.runUntil(() => {
        const settled = test.relay.requests.length === requestsSeen && test.store.state().carouselStatus === "ready"
        requestsSeen = test.relay.requests.length
        return settled
      })
      let notifications = 0
      const unsubscribe = test.store.subscribe(() => (notifications += 1))

      for (const delta of ["Hel", "lo ", "world"]) {
        test.relay.pushEvent("ses_a", { id: "evt_1", type: "session.text.delta", data: { assistantMessageID: "msg_a1", ordinal: 0, delta } })
      }
      test.relay.pushEvent("ses_a", {
        id: "evt_2",
        type: "session.tool.success",
        data: {
          assistantMessageID: "msg_a1",
          callID: "call_1",
          structured: {},
          executed: true,
          content: [{ type: "text", text: "x".repeat(9_000) }],
        },
      })
      expect(notifications).toBe(0)
      await test.flush()
      expect(notifications).toBe(1)

      const assistant = test.store.state().view?.messages.find((message) => message.id === "msg_a1")
      expect(assistant?.kind).toBe("assistant")
      if (assistant?.kind !== "assistant") return
      expect(assistant.parts[0]).toMatchObject({ kind: "text", text: "Hello world" })
      const tool = assistant.parts.find((part) => part.kind === "tool")
      expect(tool?.kind).toBe("tool")
      if (tool?.kind !== "tool") return
      expect(tool.content[0]?.kind).toBe("text")
      expect(tool.content[0]?.kind === "text" ? tool.content[0].text.length : 0).toBe(9_000)
      unsubscribe()
    } finally {
      await test.stop()
    }
  })

  test("sends a prompt with a durable message id and clears the mutation on success", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.sendPrompt({ text: "Run the tests", delivery: "queue" })
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.prompt"))
      await test.runUntil(() => test.store.latency.snapshot().samples.some((sample) => sample.kind === "client" && sample.metric === "prompt.admit"))
      const prompt = test.relay.requests.find((request) => request.operation === "session.prompt")
      expect(prompt?.input).toEqual({ id: "msg_local_1", text: "Run the tests", delivery: "queue" })
      expect(prompt?.sessionID).toBe("ses_a")
      expect(test.store.state().mutations).toHaveLength(0)
      expect(test.store.state().view?.messages.at(-1)).toMatchObject({ kind: "user", id: "msg_local_1", text: "Run the tests", delivery: "queue" })
      expect(test.store.state().mutationToasts).toEqual([])
      expect(test.store.latency.snapshot().samples).toContainEqual(expect.objectContaining({ kind: "client", surface: "web", metric: "prompt.admit" }))
    } finally {
      await test.stop()
    }
  })

  test("keeps an uncertain prompt in sending state with zero error toasts and retries it automatically on reconnect with the same message id", async () => {
    let closeOnPrompt = true
    const test = await harness({
      handler: (request) => {
        if (request.operation === "session.prompt" && closeOnPrompt) {
          closeOnPrompt = false
          return "close"
        }
        return "default"
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.sendPrompt({ text: "Deploy", delivery: "steer" })).toBe(true)
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(test.store.state().mutations.every((mutation) => mutation.state === "sending")).toBe(true)
      expect(test.store.state().mutationToasts ?? []).toEqual([])

      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().mutations.length === 0)
      const prompts = test.relay.requests.filter((request) => request.operation === "session.prompt")
      expect(prompts).toHaveLength(2)
      expect(prompts[0]?.input?.id).toBe(prompts[1]?.input?.id)
      expect(test.store.state().mutationToasts ?? []).toEqual([])
      expect(test.store.state().mutations).toHaveLength(0)
    } finally {
      await test.stop()
    }
  })

  test("an admitted pending read resolves an uncertain prompt without replaying it", async () => {
    let admitted: string | undefined
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.prompt") {
        expect(request.sessionID).toBe("ses_a")
        expect(request.input?.id).toBe("msg_local_1")
        admitted = "msg_local_1"
        return "close"
      }
      if (request.operation === "session.pending.list") return { ok: true, value: { data: admitted === undefined ? [] : [{ id: admitted, sessionID: "ses_a", admittedSeq: 2, timeCreated: 2,
        type: "user", data: { text: "Continue safely" }, delivery: "steer" }] } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.messages.some((message) => message.id === "msg_local_1")).toBe(false)
      await test.store.sendPrompt({ text: "Continue safely", delivery: "steer" })
      await test.runUntil(() => test.store.state().transport.kind === "open")
      await test.runUntil(() => test.store.state().mutations.every((mutation) => mutation.id !== "msg_local_1"))
      expect(test.store.state().view?.id).toBe("ses_a")
      expect(test.store.state().view?.messages.filter((message) => message.id === "msg_local_1")).toHaveLength(1)
      expect(test.store.state().mutationToasts?.find((toast) => toast.id === "msg_local_1")).toBeUndefined()
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("pending inputs show only user-authored rows and Remove and Steer now call the relay then refresh the list", async () => {
    const row = (id: string, text: string, delivery: "steer" | "queue") => ({ id, sessionID: "ses_a", admittedSeq: 2, timeCreated: 2, type: "user", data: { text }, delivery })
    let rows: readonly Record<string, unknown>[] = [
      row("msg_p1", "First queued", "queue"),
      { id: "msg_sys", sessionID: "ses_a", admittedSeq: 3, timeCreated: 3, type: "synthetic", delivery: "queue", data: { text: "{\"internal\":true}", description: "Internal", metadata: { contextSource: "session-state" } } },
      row("msg_p2", "Second queued", "queue"),
    ]
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.pending.list") return { ok: true, value: { data: rows } }
      if (request.operation !== "session.pending.remove" && request.operation !== "session.pending.steer") return "default"
      const id = request.input?.messageID
      if (!rows.some((entry) => entry.id === id)) return { ok: false, code: "not_found", message: "That input is no longer pending" }
      rows = request.operation === "session.pending.remove" ? rows.filter((entry) => entry.id !== id) : rows.map((entry) => entry.id === id ? { ...entry, delivery: "steer" } : entry)
      return { ok: true, value: null }
    } })
    const tray = () => pendingTrayItems(test.store.state().view?.messages ?? []).map((item) => item.id)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => tray().length === 2)
      expect(tray()).toEqual(["msg_p1", "msg_p2"])

      expect(await test.store.settlePendingInput("steer", "msg_p1")).toBeUndefined()
      expect(tray()).toEqual(["msg_p2"])
      expect(test.store.state().view?.messages.find((message) => message.id === "msg_p1")).toMatchObject({ kind: "user", delivery: "steer" })
      expect(await test.store.settlePendingInput("remove", "msg_p2")).toBeUndefined()
      expect(tray()).toEqual([])
      const calls = test.relay.requests.filter((request) => request.operation === "session.pending.remove" || request.operation === "session.pending.steer")
      expect(calls.map((request) => [request.operation, request.sessionID, request.input])).toEqual([
        ["session.pending.steer", "ses_a", { messageID: "msg_p1" }],
        ["session.pending.remove", "ses_a", { messageID: "msg_p2" }],
      ])

      expect(await test.store.settlePendingInput("remove", "msg_p2")).toBe("That input is no longer pending.")
      expect(tray()).toEqual([])
    } finally { await test.stop() }
  })

  test("replies to permission, guardrail, and native form requests with protocol payloads", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { id: "evt_p", type: "permission.asked", data: { id: "per_1", action: "edit", resources: ["src/**"] } })
      test.relay.pushEvent("ses_a", {
        id: "evt_g",
        type: "guardrail.asked",
        data: { id: "grq_1", rootSessionID: "ses_a", ruleIDs: [], action: "rm -rf build", resources: ["build"], reason: "Deletion" },
      })
      test.relay.pushEvent("ses_a", {
        id: "evt_q",
        type: "form.created",
        data: {
          form: {
            id: "frm_1",
            sessionID: "ses_a",
            title: "Question",
            metadata: { kind: "question" },
            fields: [{ key: "q0", type: "string", title: "Which?", options: [{ value: "a", label: "A" }], custom: true }],
          },
        },
      })
      await test.flush()
      expect(test.store.state().view?.requests.map((request) => request.kind)).toEqual(["permission", "guardrail", "form"])

      await test.store.replyPermission("per_1", "once")
      await test.store.replyGuardrail("grq_1", "reject")
      await test.store.replyForm("frm_1", { q0: "a" })
      await waitFor(() => test.relay.requests.filter((request) => request.operation.endsWith(".reply")).length === 3)
      const replies = test.relay.requests.filter((request) => request.operation.endsWith(".reply"))
      expect(replies.map((request) => request.operation)).toEqual([
        "session.permission.reply",
        "session.guardrail.request.reply",
        "session.form.reply",
      ])
      expect(replies[0]?.input).toEqual({ requestID: "per_1", reply: "once" })
      expect(replies[1]?.input).toEqual({ requestID: "grq_1", reply: "reject" })
      expect(replies[2]?.input).toEqual({ formID: "frm_1", answer: { q0: "a" } })
    } finally {
      await test.stop()
    }
  })

  test("hydrates native forms, applies live settlement, and cancels with the form payload", async () => {
    const form = {
      id: "frm_seed",
      sessionID: "ses_a",
      title: "Question",
      metadata: { kind: "question" },
      fields: [{ key: "q0", type: "string", title: "Which module?", options: [{ value: "core", label: "Core" }], custom: true }],
    }
    const test = await harness({ forms: [form] })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0).catch(async (cause: unknown) => {
        console.error(JSON.stringify({ diagnostic: "form-inventory", transport: test.store.state().transport, connection: test.store.state().connection,
          sessionListStatus: test.store.state().sessionListStatus, notice: test.store.state().notice, ...await test.relay.diagnostics() }))
        throw cause
      })
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.requests).toMatchObject([{ kind: "form", id: "frm_seed", form }])

      test.relay.pushEvent("ses_a", { id: "evt_form_live", type: "form.created", data: { form: { ...form, id: "frm_live" } } })
      await test.flush()
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_seed", "frm_live"])

      test.relay.pushEvent("ses_a", { id: "evt_form_replied", type: "form.replied", data: { id: "frm_live", sessionID: "ses_a", answer: { q0: "core" } } })
      await test.flush()
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_seed"])

      test.relay.pushEvent("ses_a", { id: "evt_form_cancelled_created", type: "form.created", data: { form: { ...form, id: "frm_cancelled" } } })
      test.relay.pushEvent("ses_a", { id: "evt_form_cancelled", type: "form.cancelled", data: { id: "frm_cancelled", sessionID: "ses_a" } })
      await test.flush()
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_seed"])

      await test.store.cancelForm("frm_seed")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.form.cancel"))
      expect(test.relay.requests.find((request) => request.operation === "session.form.cancel")?.input).toEqual({ formID: "frm_seed" })
      expect(test.store.state().view?.requests).toHaveLength(0)
    } finally {
      await test.stop()
    }
  })

  test("request readiness survives permission and Form lists arriving before the first snapshot", async () => {
    const release = Promise.withResolvers<void>()
    const h = await harness({
      permissions: [{ id: "per_early", action: "read", resources: ["src"] }],
      forms: [{ id: "frm_early", sessionID: "ses_a", title: "Deployment", fields: [{ key: "q0", type: "string", title: "Which?" }] }],
      handler: async request => {
        if (request.operation === "session.snapshot") await release.promise
        return "default" as const
      },
    })
    try {
      await h.store.load()
      await waitFor(() => h.store.state().sessions.length > 0)
      const selected = h.store.selectSession("ses_a")
      await h.runUntil(() => h.store.state().view?.requests.length === 2)
      expect(h.store.state().view?.requestsStatus).toBe("ready")
      release.resolve()
      await selected
      expect(h.store.state().view?.requests.map(row => row.id)).toEqual(["per_early", "frm_early"])
      expect(h.store.state().view?.requestsStatus).toBe("ready")
      expect(h.store.state().view?.requestReadiness).toEqual({ permission: true, guardrail: true, form: true })
      expect(h.relay.requests.filter(row => row.operation.endsWith(".reply"))).toEqual([])
    } finally { release.resolve(); await h.stop() }
  })

  test("request readiness recovers after a pending Form retry without replaying any answer", async () => {
    let forms = 0
    const form = { id: "frm_retry", sessionID: "ses_a", title: "Deployment", fields: [{ key: "q0", type: "string", title: "Which?" }] }
    const h = await harness({ forms: [form], handler: request => request.operation === "session.form.list" && ++forms === 1
      ? { ok: false, code: "internal_error", message: "Temporarily unavailable" } : "default" })
    try {
      await h.store.load()
      await waitFor(() => h.store.state().sessions.length > 0)
      await h.store.selectSession("ses_a")
      await h.runUntil(() => h.store.state().view?.requests.some(row => row.id === form.id) === true)
      expect(forms).toBe(2)
      expect(h.store.state().view?.requestsStatus).toBe("ready")
      expect(h.relay.requests.filter(row => row.operation.endsWith(".reply"))).toEqual([])
    } finally { await h.stop() }
  })

  test("request readiness requires a successful form read as well as the family read on explicit refresh", async () => {
    let forms = 0
    let permissions = 0
    const h = await harness({ handler: request => {
      if (request.operation === "session.form.list" && ++forms < 3) return { ok: false, code: "forbidden", message: "Form read denied" }
      if (request.operation === "session.permission.list" && ++permissions === 3) return { ok: false, code: "forbidden", message: "Permission read denied" }
      return "default"
    } })
    try {
      await h.store.load()
      await waitFor(() => h.store.state().sessions.length > 0)
      await h.store.selectSession("ses_a")
      await h.runUntil(() => h.store.state().view?.requestsStatus === "error")
      await flushUntilQuiet(h)
      expect(forms).toBe(1)
      await h.store.reloadReview()
      expect(h.store.state().view?.requestsStatus).toBe("error")
      expect(forms).toBe(2)
      await h.store.reloadReview()
      expect(h.store.state().view?.requestsStatus).toBe("error")
      expect(forms).toBe(3)
      await h.store.reloadReview()
      expect(h.store.state().view?.requestsStatus).toBe("ready")
      expect(permissions).toBe(4)
      expect(forms).toBe(4)
      expect(h.relay.requests.filter(row => row.operation.endsWith(".reply"))).toEqual([])
    } finally { await h.stop() }
  })

  test("reconciles live permission, guardrail review, and Form changes over pending list reads", async () => {
    const form = {
      id: "frm_live",
      sessionID: "ses_a",
      title: "Question",
      fields: [{ key: "q0", type: "string", title: "Which?" }],
    }
    const permission = { id: "per_live", action: "edit", resources: ["src/**"] }
    const guardrail = {
      id: "grq_live", sessionID: "ses_a", rootSessionID: "ses_a", ruleIDs: [],
      action: "rm -rf build", resources: ["build"], reason: "Human decision",
    }
    for (const settling of [false, true]) {
      let release: (() => void) | undefined
      const gate = new Promise<void>((resolve) => { release = resolve })
      const test = await harness({
        ...(settling ? { permissions: [permission], guardrailRequests: [guardrail], forms: [form] } : {}),
        handler: async (request) => {
          if (request.operation !== "session.form.list") return "default" as const
          await gate
          return "default" as const
        },
      })
      try {
        await test.store.load()
        await waitFor(() => test.store.state().sessions.length > 0)
        const selected = test.store.selectSession("ses_a")
        await waitFor(() => test.relay.requests.some((request) => request.operation === "session.form.list"))
        if (settling) {
          test.relay.pushEvent("ses_a", { type: "permission.replied", data: { requestID: permission.id, reply: "reject" } })
          test.relay.pushEvent("ses_a", { type: "guardrail.replied", data: { requestID: guardrail.id, sessionID: "ses_a", rootSessionID: "ses_a", reply: "reject" } })
          test.relay.pushEvent("ses_a", { type: "form.cancelled", data: { id: form.id, sessionID: "ses_a" } })
        } else {
          test.relay.pushEvent("ses_a", { type: "permission.asked", data: permission })
          test.relay.pushEvent("ses_a", { type: "guardrail.asked", data: guardrail })
          test.relay.pushEvent("ses_a", { type: "form.created", data: { form } })
        }
        await test.flush()
        const expected = settling ? [] : [permission.id, guardrail.id, form.id]
        expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(expected)
        release?.()
        await selected
        expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(expected)
        if (!settling) {
          expect(test.store.state().view?.requests.find((request) => request.id === guardrail.id)).toMatchObject({ kind: "guardrail", reason: "Human decision" })
        }
      } finally {
        release?.()
        await test.stop()
      }
    }
  })

  test("refuses foreign forms and does not let a stale form reply alter a newly selected session", async () => {
    const form = (id: string, sessionID: string) => ({
      id,
      sessionID,
      title: "Question",
      metadata: { kind: "question" },
      fields: [{ key: "q0", type: "string", title: "Which module?", options: [{ value: "core", label: "Core" }] }],
    })
    let releaseReply: (() => void) | undefined
    const replyGate = new Promise<void>((resolve) => {
      releaseReply = resolve
    })
    const test = await harness({
      forms: [form("frm_a", "ses_a"), form("frm_b", "ses_b")],
      handler: async (request) => {
        if (request.operation !== "session.form.reply") return "default" as const
        await replyGate
        return "default" as const
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_a"])

      test.relay.pushEvent("ses_a", { id: "evt_form_foreign", type: "form.created", data: { form: form("frm_foreign", "ses_b") } })
      await test.flush()
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_a"])

      const reply = test.store.replyForm("frm_a", { q0: "core" })
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.form.reply"))
      await test.store.selectSession("ses_b")
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_b"])
      if (releaseReply === undefined) throw new Error("Reply gate was not initialized")
      releaseReply()
      await reply
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["frm_b"])

      await test.store.replyForm("frm_foreign", { q0: "core" })
      expect(test.relay.requests.filter((request) => request.operation === "session.form.reply")).toHaveLength(1)
      expect(test.store.state().notice).toContain("another session")
    } finally {
      await test.stop()
    }
  })

  test("permission replies reject duplicate in-flight decisions and retain a conflict", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await harness({ permissions: [{ id: "per_1", action: "edit", resources: ["src/**"] }],
      handler: (request) => request.operation === "session.permission.reply" ? held.promise : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const first = test.store.replyPermission("per_1", "once")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.permission.reply"))
      const duplicate = test.store.replyPermission("per_1", "reject")
      expect(await Promise.race([duplicate.then(() => true), Bun.sleep(150).then(() => false)])).toBe(true)
      expect(test.relay.requests.filter((request) => request.operation === "session.permission.reply")).toHaveLength(1)
      held.resolve({ ok: false, code: "internal_error", message: "already settled from another browser" })
      await first
      expect(test.store.state().view?.requests.map((request) => request.id)).toContain("per_1")
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "permission")).toMatchObject({ state: "failed", detail: "already settled from another browser" })
    } finally { held.resolve("default"); await test.stop() }
  })

  test("a settled permission reply cannot remove another selected Session's request", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await harness({ permissions: [{ id: "per_1", action: "edit", resources: ["src/**"] }],
      handler: (request) => request.operation === "session.permission.reply" ? held.promise : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const pending = test.store.replyPermission("per_1", "once")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.permission.reply"))
      await test.store.selectSession("ses_b")
      expect(test.store.state().view?.requests.map((request) => request.id)).toContain("per_1")
      held.resolve({ ok: true, value: null })
      await pending
      expect(test.store.state().view?.requests.map((request) => request.id)).toContain("per_1")
    } finally { held.resolve("default"); await test.stop() }
  })

  test("a disconnected permission reply cannot settle a reconnected Session's request", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await harness({ permissions: [{ id: "per_1", action: "edit", resources: ["src/**"] }],
      handler: (request) => request.operation === "session.permission.reply" ? held.promise : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const pending = test.store.replyPermission("per_1", "once")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.permission.reply"))
      test.store.disconnect()
      await pending
      test.store.connect("dev_1")
      await waitFor(() => test.store.state().transport.kind === "open")
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.requests.map((request) => request.id)).toContain("per_1")
      held.resolve({ ok: true, value: null })
      expect(test.store.state().view?.requests.map((request) => request.id)).toContain("per_1")
    } finally { held.resolve("default"); await test.stop() }
  })

  test("removes a request locally after a successful reply and keeps it on failure", async () => {
    let failReply = false
    const test = await harness({
      permissions: [{ id: "per_1", action: "edit", resources: ["src/**"] }],
      guardrailRequests: [
        { id: "grq_1", sessionID: "ses_a", rootSessionID: "ses_a", action: "rm -rf build", resources: ["build"], reason: "Deletion" },
      ],
      handler: (request) =>
        failReply && request.operation === "session.permission.reply"
          ? { ok: false, code: "internal_error", message: "reply failed" }
          : "default",
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["per_1", "grq_1"])

      await test.store.replyGuardrail("grq_1", "reject")
      await waitFor(() => test.store.state().view?.requests.length === 1)
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["per_1"])

      failReply = true
      await test.store.replyPermission("per_1", "once")
      expect(test.store.state().view?.requests.map((request) => request.id)).toEqual(["per_1"])
      expect(test.store.state().mutations.some((mutation) => mutation.state === "failed")).toBe(true)
      const failed = test.store.state().mutationToasts?.at(-1)
      expect(failed).toMatchObject({ state: "failed", label: expect.any(String) })
      test.store.dismissMutationToast(failed?.id ?? "")
      expect(test.store.state().mutationToasts).toEqual([])
      expect(test.store.state().mutations.some((mutation) => mutation.state === "failed")).toBe(true)
    } finally {
      await test.stop()
    }
  })

  test("sets a category, sets a goal, and stops it through the autonomy operations", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.setAutonomous({ permissions: "auto" })
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.autonomy.set"))
      expect(test.relay.requests.find((request) => request.operation === "session.autonomy.set")?.input).toEqual({ permissions: "auto" })
      expect(test.store.state().view?.autonomy).toMatchObject({ permissions: "auto", effective: { permissions: "auto" } })

      expect(await test.store.setGoal("Ship the remote workspace")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal))
      expect(test.relay.requests.filter(setsGoal).at(-1)?.input).toEqual({
        goal: "Ship the remote workspace", generation: 1,
      })
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Ship the remote workspace")
      expect(test.store.state().view?.autonomy).toMatchObject({ mode: "normal", permissions: "auto", goal: { text: "Ship the remote workspace" } })

      await test.store.stopGoal()
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.autonomy.set" && request.input?.goal === null))
      expect(test.relay.requests.find((request) => request.operation === "session.autonomy.set" && request.input?.goal === null)?.input).toEqual({ goal: null })
    } finally {
      await test.stop()
    }
  })

  test("changes one category per mutation and leaves the others unchanged", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      const sets = () => test.relay.requests.filter((request) => request.operation === "session.autonomy.set")
      const modes = () => {
        const autonomy = test.store.state().view?.autonomy
        return [autonomy?.permissions, autonomy?.guardrails, autonomy?.answers]
      }
      expect(modes()).toEqual(["manual", "manual", "manual"])

      expect(await test.store.setAutonomous({ answers: "auto" })).toBe(true)
      expect(sets()).toHaveLength(1)
      expect(sets()[0]).toMatchObject({ sessionID: "ses_a", input: { answers: "auto" } })
      expect(Object.keys(sets()[0]?.input ?? {})).toEqual(["answers"])
      expect(modes()).toEqual(["manual", "manual", "auto"])

      expect(await test.store.setAutonomous({ guardrails: "auto" })).toBe(true)
      expect(sets().at(-1)?.input).toEqual({ guardrails: "auto" })
      expect(modes()).toEqual(["manual", "auto", "auto"])
      expect(test.store.state().view?.autonomy?.effective).toMatchObject({ permissions: "manual", guardrails: "auto", answers: "auto", inherited: {} })

      expect(await test.store.setAutonomous({ permissions: "auto" })).toBe(true)
      expect(modes()).toEqual(["auto", "auto", "auto"])
      expect(sets()).toHaveLength(3)
      expect(test.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)

      await test.store.selectSession("ses_b")
      await waitFor(() => test.store.state().view?.id === "ses_b" && test.store.state().view?.autonomy !== undefined)
      expect(modes()).toEqual(["manual", "manual", "manual"])
    } finally {
      await test.stop()
    }
  })

  test("set-all sends all three categories in one mutation", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      expect(await test.store.setAutonomous({ permissions: "auto", guardrails: "auto", answers: "auto" })).toBe(true)
      const sets = test.relay.requests.filter((request) => request.operation === "session.autonomy.set")
      expect(sets).toHaveLength(1)
      expect(sets[0]?.input).toEqual({ permissions: "auto", guardrails: "auto", answers: "auto" })
      expect(test.store.state().view?.autonomy).toMatchObject({ permissions: "auto", guardrails: "auto", answers: "auto" })
    } finally {
      await test.stop()
    }
  })

  test("an empty change or an unselected Session sends nothing", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      expect(await test.store.setAutonomous({ permissions: "auto" })).toBe(false)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      expect(await test.store.setAutonomous({})).toBe(false)
      expect(test.relay.requests.some((request) => request.operation === "session.autonomy.set")).toBe(false)
    } finally {
      await test.stop()
    }
  })

  test("coalesces rapid autonomy and execution updates without dropping independent fields", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.autonomy.set") return "default" as const
      await gate
      return "default" as const
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      const first = test.store.setAutonomous({ permissions: "auto" })
      await waitFor(() => test.store.state().mutations.some((mutation) => mutation.operation === "session.autonomy.set" && mutation.state === "sending"))
      const second = test.store.setAutonomous({ guardrails: "auto" })
      const off = test.store.setAutonomous({ permissions: "manual" })
      const on = test.store.setAutonomous({ permissions: "auto" })
      const full = test.store.setExecution("full_access")
      const sandbox = test.store.setExecution("sandboxed")
      const sent = () => test.relay.requests.filter((request) => request.operation === "session.autonomy.set").map((request) => request.input)
      release?.()
      expect(await Promise.all([first, second, off, on, full, sandbox])).toEqual([true, true, false, true, false, true])
      expect(sent()).toEqual([{ permissions: "auto" }, { guardrails: "auto", permissions: "auto" }, { execution: "sandboxed" }])
    } finally {
      release?.()
      await test.stop()
    }
  })

  test("a rejected mode change does not drop a queued switch back to sandboxed", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await harness({ handler: (request) => request.operation === "session.autonomy.set" && request.input?.permissions !== undefined ? held.promise : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      const mode = test.store.setAutonomous({ permissions: "auto" })
      const safe = test.store.setExecution("sandboxed")
      held.resolve({ ok: false, code: "forbidden", message: "Denied by policy" })
      expect(await Promise.all([mode, safe])).toEqual([false, true])
      expect(test.relay.requests.filter((r) => r.operation === "session.autonomy.set").map((r) => r.input))
        .toEqual([{ permissions: "auto" }, { execution: "sandboxed" }])
      expect(test.store.state().mutations.filter((m) => m.operation === "session.autonomy.set")).toMatchObject([{ state: "failed", detail: "Denied by policy" }])
    } finally {
      held.resolve("default")
      await test.stop()
    }
  })

  test("an unknown outcome is read back once and never replayed", async () => {
    const test = await harness({ heldDeadlineMs: 30_000, handler: (request) => request.operation === "session.autonomy.set"
      ? "silent" as const : "default" as const })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      const reads = () => test.relay.requests.filter((request) => request.operation === "session.autonomy.get").length
      const before = reads()
      await flushUntilQuiet(test)
      const pending = test.store.setAutonomous({ answers: "auto" })
      await waitFor(() => test.relay.requests.some(request => request.operation === "session.autonomy.set"))
      await test.expireRequest()
      expect(await pending).toBe(false)
      await waitFor(() => reads() > before)
      expect(test.relay.requests.filter((request) => request.operation === "session.autonomy.set")).toHaveLength(1)
      expect(test.store.state().mutations.find((mutation) => mutation.operation === "session.autonomy.set")).toMatchObject({ state: "unknown", input: { answers: "auto" } })
      expect(test.store.state().mutationToasts?.at(-1)).toMatchObject({ label: "Autonomous", state: "unknown" })
    } finally {
      await test.stop()
    }
  })

  test("a failed change stays visible until the next attempt replaces it", async () => {
    let fail = true
    const test = await harness({ handler: (request) => request.operation === "session.autonomy.set" && fail
      ? { ok: false, code: "forbidden", message: "Denied by policy" } : "default" as const })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      expect(await test.store.setAutonomous({ permissions: "auto" })).toBe(false)
      expect(test.store.state().mutations.filter((mutation) => mutation.operation === "session.autonomy.set")).toMatchObject([{ state: "failed", detail: "Denied by policy" }])
      expect(test.store.state().view?.autonomy?.permissions).toBe("manual")
      fail = false
      expect(await test.store.setAutonomous({ permissions: "auto" })).toBe(true)
      expect(test.store.state().mutations.filter((mutation) => mutation.operation === "session.autonomy.set")).toEqual([])
    } finally {
      await test.stop()
    }
  })

  test("keeps the inherited source of an effective mode from the authoritative read", async () => {
    const effective = { permissions: "auto", guardrails: "manual", answers: "auto", inherited: { permissions: "ses_parent", answers: "ses_root" }, deferred: false, guardrailsEnabled: true, execution: "sandboxed" }
    const test = await harness({ handler: (request) => request.operation === "session.autonomy.get"
      ? { ok: true, value: { data: { mode: "normal", ...manualModes, effective } } } : "default" as const })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy !== undefined)
      expect(test.store.state().view?.autonomy).toMatchObject({ ...manualModes, effective })
    } finally {
      await test.stop()
    }
  })

  test("the removed YOLO flag shape and a response without effective modes leave autonomy unreported", async () => {
    const modern = { permissions: "manual", guardrails: "manual", answers: "manual" }
    const effective = { ...modern, inherited: {}, deferred: false, guardrailsEnabled: true, execution: "sandboxed" }
    for (const data of [
      { mode: "normal", yolo: false, autoPermission: false, autoGuardrail: false, autoAnswer: false, effective: { yolo: false, permissionsAuto: false, permissionModelReviews: false, asleep: false, guardrailsEnabled: true, ordinaryReviewsAuto: false, modelReviews: false, hardModelReviews: false } },
      { mode: "normal", yolo: 2, effective },
      { mode: "normal", ...modern, effective: { ...effective, permissions: true } },
      { mode: "normal", ...modern },
      { mode: "normal", permissions: "manual", guardrails: "manual", effective },
    ]) {
      const test = await fakeConnectionHarness({ autonomy: data })
      try {
        await test.store.load()
        await test.store.selectSession("ses_a")
        expect(test.sockets.at(-1)!.requests).toContain("session.autonomy.get")
        await test.flush()
        expect(test.store.state().view?.autonomy).toBeUndefined()
      } finally {
        await test.stop()
      }
    }
  })

  test("the removed single-flag setters are gone from the store", async () => {
    const test = await harness()
    try {
      for (const name of ["setYolo", "setAutoPermission", "setAutoGuardrail", "setAutoAnswer"]) expect(name in test.store).toBe(false)
    } finally {
      await test.stop()
    }
  })

  test("shows the goal an unknown outcome left active without claiming the request succeeded", async () => {
    let goal = false
    const test = await harness({ heldDeadlineMs: 30_000, handler: (request) => {
      if (setsGoal(request)) { goal = true; return "silent" as const }
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData({ mode: "normal", ...manualModes,
        ...(goal ? { goal: { text: "Ship the workspace", status: "active", iteration: 0, noProgress: 0, maxNoProgress: 3 } } : {}) }) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Ship the workspace")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal))
      await test.expireRequest()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.status === "active")
      await waitFor(() => test.store.state().drafts.ses_a === "/goal Ship the workspace")
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
      expect(test.relay.requests.filter((request) => request.operation === "session.autonomy.get").length).toBeGreaterThanOrEqual(2)
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "goal")).toMatchObject({ state: "unknown" })
      expect(test.store.state().mutationToasts?.find((toast) => toast.label === "Set goal")).toMatchObject({ state: "unknown" })
    } finally { await test.stop() }
  })

  test("a goal synthesis exceeding the ordinary request deadline still activates the goal", async () => {
    const test = await harness({ requestTimeoutMs: 30, handler: (request) => {
      if (!setsGoal(request)) return "default"
      return { ok: true, value: { data: autonomyData({ mode: "normal", ...manualModes, revision: 1,
        goalRequest: { status: "accepted", generation: 1, text: "Ship the workspace", maxNoProgress: 3 } }) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Ship the workspace")).toBe(true)
      await waitFor(() => test.store.state().view?.autonomy?.goalRequest?.status === "accepted")
      test.relay.pushEvent("ses_a", goalUpdate("Ship the workspace", 2, "generating"))
      await test.runUntil(() => test.store.state().view?.autonomy?.goalRequest?.status === "generating")
      await Bun.sleep(65)
      test.relay.pushEvent("ses_a", goalUpdate("Ship the workspace", 3, "active"))
      await test.runUntil(() => test.store.state().view?.autonomy?.goal?.status === "active")
      expect(test.store.state().mutations).toEqual([])
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("keeps an unconfirmed goal outcome retryable after an autonomy read", async () => {
    const test = await harness({ handler: (request) => setsGoal(request)
      ? { ok: false, code: "outcome_unknown", message: "Request timed out" } : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Inspect the migration")).toBe(true)
      await waitFor(() => test.store.state().drafts.ses_a === "/goal Inspect the migration")
      expect(test.store.state().view?.autonomy?.goal).toBeUndefined()
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "goal")).toMatchObject({ state: "unknown", detail: "The goal request was not confirmed. Check the Session goal before retrying." })
      expect(test.store.state().mutationToasts?.at(-1)).toMatchObject({ label: "Set goal", state: "unknown" })
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
    } finally { await test.stop() }
  })

  const activeGoal = (text: string) => ({ mode: "normal", ...manualModes, goal: { text, status: "active", iteration: 0, noProgress: 0, maxNoProgress: 3 } })
  const goalUpdate = (text: string, revision: number, status: "generating" | "active") => ({
    type: "session.autonomy.updated", data: { sessionID: "ses_a", revision,
      state: { ...(status === "active" ? activeGoal(text) : { mode: "normal", ...manualModes }),
        goalRequest: { generation: 1, text, status, maxNoProgress: 3 } } }
  })

  const confirmedGoal = (status: "accepted" | "generating" | "active") => autonomyData({
    ...(status === "active" ? activeGoal("Ship the workspace") : { mode: "normal", ...manualModes }),
    revision: 3, goalRequest: { generation: 1, text: "Ship the workspace", status, maxNoProgress: 3 },
  })
  const goalToasts = (store: RemoteStore) => store.state().mutationToasts?.filter((toast) => toast.label === "Set goal") ?? []

  for (const status of ["accepted", "generating", "active"] as const) test(`takes back the restored goal text when a later read shows the request ${status}`, async () => {
    let confirmed = false
    const test = await harness({ handler: (request) => {
      if (setsGoal(request)) return { ok: false, code: "outcome_unknown", message: "Request timed out" }
      if (request.operation === "session.autonomy.get")
        return { ok: true, value: { data: confirmed ? confirmedGoal(status) : autonomyData({ mode: "normal", ...manualModes }) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.setGoal("Ship the workspace")
      await waitFor(() => test.store.state().drafts.ses_a === "/goal Ship the workspace")
      confirmed = true
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.store.state().view?.autonomy?.goalRequest?.status === status, 400)
      expect(test.store.state().drafts.ses_a ?? "").toBe("")
      expect(test.store.state().mutations).toEqual([])
      expect(goalToasts(test.store)).toEqual([])
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("leaves no goal text behind when the read after a lost response already confirms the request", async () => {
    let requested = false
    const test = await harness({ heldDeadlineMs: 30_000, handler: (request) => {
      if (setsGoal(request)) { requested = true; return "silent" as const }
      if (request.operation === "session.autonomy.get")
        return { ok: true, value: { data: requested ? confirmedGoal("active") : autonomyData({ mode: "normal", ...manualModes }) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.setGoal("Ship the workspace")
      await waitFor(() => test.relay.requests.some(setsGoal))
      await test.expireRequest()
      await test.runUntil(() => test.store.state().view?.autonomy?.goal?.status === "active", 400)
      await test.flush()
      expect(test.store.state().drafts.ses_a ?? "").toBe("")
      expect(test.store.state().mutations).toEqual([])
      expect(goalToasts(test.store)).toEqual([])
    } finally { await test.stop() }
  })

  test("a goal failure from the journal restores its submitting draft and ignores an older progress event", async () => {
    const text = "Check parser"
    const test = await harness({ handler: (request) => request.operation === "session.autonomy.set"
      ? { ok: true, value: { data: autonomyData({ mode: "normal", ...manualModes, revision: 1,
          goalRequest: { text, maxNoProgress: 3, generation: 1, status: "accepted" } }) } } : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.setGoal(text)
      await waitFor(() => test.store.state().view?.autonomy?.goalRequest?.status === "accepted")
      test.relay.pushEvent("ses_a", { type: "session.autonomy.updated", data: { sessionID: "ses_a", revision: 3,
        state: { mode: "normal", ...manualModes, goalRequest: { text, maxNoProgress: 3, generation: 1, status: "failed", failure: "calculation_failed" } } } })
      await test.runUntil(() => test.store.state().drafts.ses_a === `/goal ${text}`)
      test.relay.pushEvent("ses_a", goalUpdate(text, 2, "generating"))
      await test.flush()
      expect(test.store.state().view?.autonomy?.goalRequest?.status).toBe("failed")
    } finally { await test.stop() }
  })

  test("accepts a goal at once, keeps it in flight without blocking, and finishes it from the settled response", async () => {
    const calculation = Promise.withResolvers<void>()
    const test = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      await calculation.promise
      return { ok: true, value: { data: autonomyData(activeGoal("Ship the workspace")) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await Promise.race([test.store.setGoal("Ship the workspace"), Bun.sleep(250).then(() => "still waiting")])).toBe(true)
      expect(test.store.state().mutations).toMatchObject([{ kind: "goal", state: "sending", sessionID: "ses_a", input: { goal: "Ship the workspace" } }])
      expect(test.store.state().view?.autonomy?.goal).toBeUndefined()
      calculation.resolve()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.status === "active")
      expect(test.store.state().mutations).toEqual([])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
    } finally { calculation.resolve(); await test.stop() }
  })

  test("refuses a second goal while one is being set and sends the first only once", async () => {
    const calculation = Promise.withResolvers<void>()
    const test = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      await calculation.promise
      return { ok: true, value: { data: autonomyData(activeGoal("First objective")) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await Promise.race([test.store.setGoal("First objective"), Bun.sleep(250).then(() => "still waiting")])).toBe(true)
      expect(await test.store.setGoal("Second objective")).toBe(false)
      expect(test.store.state().notice).toBe("A goal is already being set for this Session.")
      calculation.resolve()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "First objective")
      expect(test.relay.requests.filter(setsGoal).map((request) => request.input)).toEqual([{ goal: "First objective", generation: 1 }])
    } finally { calculation.resolve(); await test.stop() }
  })

  test("returns a failed goal to an empty draft and never overwrites newer typing", async () => {
    const failure = Promise.withResolvers<void>()
    const test = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      await failure.promise
      return { ok: false, code: "internal_error", message: "Goal calculation failed" }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      void test.store.setGoal("Inspect the migration")
      await waitFor(() => test.relay.requests.some(setsGoal))
      failure.resolve()
      await waitFor(() => test.store.state().mutations.some((mutation) => mutation.kind === "goal" && mutation.state === "failed"))
      expect(test.store.state().drafts.ses_a).toBe("/goal Inspect the migration")
      expect(test.store.state().mutationToasts?.at(-1)).toMatchObject({ label: "Set goal", state: "failed", detail: "Goal calculation failed" })
    } finally { failure.resolve(); await test.stop() }

    const typing = Promise.withResolvers<void>()
    const typed = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      await typing.promise
      return { ok: false, code: "internal_error", message: "Goal calculation failed" }
    } })
    try {
      await typed.store.load()
      await waitFor(() => typed.store.state().sessions.length > 0)
      await typed.store.selectSession("ses_a")
      void typed.store.setGoal("Inspect the migration")
      await waitFor(() => typed.relay.requests.some(setsGoal))
      typed.store.setDraft("ses_a", "Also check the docs")
      typing.resolve()
      await waitFor(() => typed.store.state().mutations.some((mutation) => mutation.kind === "goal" && mutation.state === "failed"))
      expect(typed.store.state().drafts.ses_a).toBe("Also check the docs")
    } finally { typing.resolve(); await typed.stop() }
  })

  test("keeps whitespace the user typed while a failed goal was calculating", async () => {
    const calculation = Promise.withResolvers<void>()
    const test = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      await calculation.promise
      return { ok: false, code: "internal_error", message: "Goal calculation failed" }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Inspect the migration")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal))
      test.store.setDraft("ses_a", "  ")
      calculation.resolve()
      await waitFor(() => test.store.state().mutations.some((mutation) => setsGoal(mutation) && mutation.state === "failed"))
      expect(test.store.state().drafts.ses_a).toBe("  ")
    } finally { calculation.resolve(); await test.stop() }
  })

  test("shows the goal the stream admits without attributing it to an uncertain request", async () => {
    let goal = false
    const test = await harness({ handler: (request) => {
      if (setsGoal(request)) return { ok: false, code: "outcome_unknown", message: "Request timed out" }
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(goal ? activeGoal("Ship the workspace") : { mode: "normal", ...manualModes }) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      void test.store.setGoal("Ship the workspace")
      await waitFor(() => test.store.state().mutations.some((mutation) => mutation.kind === "goal" && mutation.state === "unknown"))
      goal = true
      test.relay.pushEvent("ses_a", goalUpdate("Ship the workspace", 3, "active"))
      await test.runUntil(() => test.store.state().view?.autonomy?.goal?.status === "active")
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "goal")).toMatchObject({ state: "unknown" })
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("drops an earlier unresolved goal request when a new goal starts so a later goal cannot confirm it", async () => {
    let requests = 0
    let clock = 1_000
    const test = await harness({ heldDeadlineMs: 30_000, now: () => clock++, handler: (request) => {
      if (!setsGoal(request)) return "default"
      requests += 1
      return requests === 1 ? "silent" as const : { ok: true, value: { data: autonomyData(activeGoal("Second objective")) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      void test.store.setGoal("First objective")
      await waitFor(() => test.relay.requests.some(setsGoal))
      await test.expireRequest()
      await waitFor(() => test.store.state().drafts.ses_a === "/goal First objective")
      expect(await test.store.setGoal("Second objective")).toBe(true)
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Second objective")
      expect(test.store.state().mutations).toEqual([])
      expect(test.store.state().mutationToasts?.filter((toast) => toast.label === "Set goal").map((toast) => toast.state)).toEqual(["unknown"])
    } finally { await test.stop() }
  })

  test("keeps a goal whose response was lost with the connection unknown when the reconnect read shows a goal", async () => {
    let goal = false
    const test = await harness({ handler: (request) => {
      if (setsGoal(request)) { goal = true; return "silent" }
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(goal ? activeGoal("Ship the workspace") : { mode: "normal", ...manualModes }) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      void test.store.setGoal("Ship the workspace")
      await waitFor(() => test.relay.requests.some(setsGoal))
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().view?.autonomy?.goal?.status === "active")
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "goal")).toMatchObject({ state: "unknown" })
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("a goal active before the Session autonomy loaded does not confirm the request", async () => {
    const autonomy = Promise.withResolvers<void>()
    const calculation = Promise.withResolvers<void>()
    const test = await harness({ handler: async (request) => {
      if (request.operation === "session.autonomy.get") {
        await autonomy.promise
        return { ok: true, value: { data: autonomyData(activeGoal("Existing objective")) } }
      }
      if (!setsGoal(request)) return "default"
      await calculation.promise
      return { ok: true, value: { data: autonomyData(activeGoal("Replacement objective")) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      void test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.autonomy.get"))
      expect(test.store.state().view?.autonomy).toBeUndefined()
      expect(await test.store.setGoal("Replacement objective")).toBe(true)
      autonomy.resolve()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Existing objective")
      expect(test.store.state().mutations).toMatchObject([{ kind: "goal", state: "sending" }])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
      calculation.resolve()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Replacement objective")
      expect(test.store.state().mutations).toEqual([])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
    } finally { autonomy.resolve(); calculation.resolve(); await test.stop() }
  })

  test("a goal another writer starts while a request is open shows as active but is not reported as its success", async () => {
    const calculation = Promise.withResolvers<void>()
    let other = false
    const test = await harness({ handler: async (request) => {
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(other ? activeGoal("Other writer objective") : { mode: "normal", ...manualModes }) } }
      if (!setsGoal(request)) return "default"
      await calculation.promise
      return { ok: true, value: { data: autonomyData({ ...activeGoal("Requested objective"), revision: 4 }) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Requested objective")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal))
      other = true
      test.relay.pushEvent("ses_a", goalUpdate("Other writer objective", 3, "active"))
      await test.runUntil(() => test.store.state().view?.autonomy?.goal?.text === "Other writer objective")
      expect(test.store.state().mutations).toMatchObject([{ kind: "goal", state: "sending" }])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
      expect(await test.store.setGoal("Second objective")).toBe(false)
      expect(test.store.state().notice).toBe("A goal is already being set for this Session.")
      calculation.resolve()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Requested objective")
      expect(test.store.state().mutations).toEqual([])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
    } finally { calculation.resolve(); await test.stop() }
  })

  test("keeps a recovered goal draft and the unknown outcome when another writer's goal appears", async () => {
    let other = false
    const test = await harness({ handler: (request) => {
      if (setsGoal(request)) return { ok: false, code: "outcome_unknown", message: "Request timed out" }
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(other ? activeGoal("Other writer objective") : { mode: "normal", ...manualModes }) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      void test.store.setGoal("Inspect the migration")
      await waitFor(() => test.store.state().drafts.ses_a === "/goal Inspect the migration")
      other = true
      test.relay.pushEvent("ses_a", goalUpdate("Other writer objective", 3, "active"))
      await test.runUntil(() => test.store.state().view?.autonomy?.goal?.text === "Other writer objective")
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "goal")).toMatchObject({ state: "unknown" })
      expect(test.store.state().drafts.ses_a).toBe("/goal Inspect the migration")
    } finally { await test.stop() }
  })

  test("reports a replacement goal whose text equals the goal it replaced from its own response", async () => {
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(activeGoal("Ship the workspace")) } }
      if (setsGoal(request)) return { ok: true, value: { data: autonomyData(activeGoal("Ship the workspace")) } }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Ship the workspace")
      expect(await test.store.setGoal("  Ship   the workspace ")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal) && test.store.state().mutations.length === 0)
      expect(test.store.state().mutations).toEqual([])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
    } finally { await test.stop() }
  })

  test("keeps a replacement goal unknown when its response is lost and the active goal has the replaced text", async () => {
    const test = await harness({ handler: (request) => {
      if (request.operation === "session.autonomy.get") return { ok: true, value: { data: autonomyData(activeGoal("Ship the workspace")) } }
      if (setsGoal(request)) return { ok: false, code: "outcome_unknown", message: "Request timed out" }
      return "default"
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "Ship the workspace")
      expect(await test.store.setGoal("Ship the workspace")).toBe(true)
      await waitFor(() => test.store.state().drafts.ses_a === "/goal Ship the workspace")
      expect(test.store.state().mutations.find((mutation) => mutation.kind === "goal")).toMatchObject({ state: "unknown" })
    } finally { await test.stop() }
  })

  test("refuses a second goal while the autonomy read of an unknown outcome is open", async () => {
    const read = Promise.withResolvers<void>()
    let reads = 0
    const test = await harness({ heldDeadlineMs: 30_000, handler: async (request) => {
      if (setsGoal(request)) return "silent" as const
      if (request.operation !== "session.autonomy.get") return "default"
      reads += 1
      if (reads > 1) await read.promise
      return { ok: true, value: { data: autonomyData({ mode: "normal", ...manualModes }) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      void test.store.setGoal("First objective")
      await waitFor(() => test.relay.requests.some(setsGoal))
      await test.expireRequest()
      await waitFor(() => test.store.state().mutations.some((mutation) => mutation.kind === "goal" && mutation.state === "unknown"))
      expect(await test.store.setGoal("Second objective")).toBe(false)
      expect(test.store.state().notice).toBe("A goal is already being set for this Session.")
      read.resolve()
      await waitFor(() => test.store.state().drafts.ses_a === "/goal First objective")
      expect(test.relay.requests.filter(setsGoal)).toHaveLength(1)
    } finally { read.resolve(); await test.stop() }
  })

  for (const [name, leave] of [
    ["switches to another machine", (store: Harness["store"]) => store.connect("dev_2")],
    ["disconnects", (store: Harness["store"]) => store.disconnect()],
  ] as const) test(`leaves no goal request, draft, or toast behind when the workspace ${name} during a goal request`, async () => {
    const calculation = Promise.withResolvers<void>()
    const test = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      await calculation.promise
      return { ok: true, value: { data: autonomyData(activeGoal("Ship the workspace")) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Ship the workspace")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal))
      leave(test.store)
      await test.runUntil(() => name === "disconnects" || test.store.state().transport.kind === "open")
      await Bun.sleep(50)
      expect(test.store.state().drafts.ses_a).toBeUndefined()
      expect(test.store.state().mutations.some((mutation) => mutation.kind === "goal")).toBe(false)
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBeFalsy()
      test.store.connect("dev_1")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Ship the workspace")).toBe(true)
    } finally { calculation.resolve(); await test.stop() }
  })

  test("a same-machine connection replacement lets its new goal proceed without the old goal settling into it", async () => {
    const second = Promise.withResolvers<void>()
    let goals = 0
    const test = await harness({ handler: async (request) => {
      if (!setsGoal(request)) return "default"
      goals += 1
      if (goals === 1) return "silent"
      await second.promise
      return { ok: true, value: { data: autonomyData(activeGoal("New connection objective")) } }
    } })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Old connection objective")).toBe(true)
      await waitFor(() => goals === 1)
      test.store.connect("dev_1")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("New connection objective")).toBe(true)
      await waitFor(() => goals === 2)
      expect(test.store.state().drafts.ses_a).toBeUndefined()
      expect(test.store.state().mutations.filter(setsGoal)).toMatchObject([
        { input: { goal: "New connection objective" }, state: "sending" },
      ])
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
      expect(await test.store.setGoal("Third objective")).toBe(false)
      expect(goals).toBe(2)
      second.resolve()
      await waitFor(() => test.store.state().view?.autonomy?.goal?.text === "New connection objective")
      expect(test.store.state().mutations.some(setsGoal)).toBe(false)
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
    } finally { second.resolve(); await test.stop() }
  })

  test("disposal drops an in-flight goal without restoring its draft or outcome", async () => {
    const test = await harness({ handler: (request) => setsGoal(request) ? "silent" : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(await test.store.setGoal("Old objective")).toBe(true)
      await waitFor(() => test.relay.requests.some(setsGoal))
      test.store.dispose()
      await Bun.sleep(0)
      expect(test.store.state().drafts.ses_a).toBeUndefined()
      expect(test.store.state().mutations.some(setsGoal)).toBe(false)
      expect(test.store.state().mutationToasts?.some((toast) => toast.label === "Set goal")).toBe(false)
    } finally { await test.stop() }
  })

  test("interrupts the current Session once while the acknowledgement is pending", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await harness({ handler: (request) => request.operation === "session.interrupt" ? held.promise : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      await test.store.interrupt("ses_b")
      const first = test.store.interrupt("ses_a")
      await test.store.interrupt()
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.interrupt"))
      expect(test.relay.requests.filter((request) => request.operation === "session.interrupt").map((request) => request.sessionID)).toEqual(["ses_a"])
      expect(test.relay.requests.find((request) => request.operation === "session.interrupt")?.input).toEqual({ signalOnly: true })
      held.resolve("default")
      await first
      expect(test.store.state().mutations.some((entry) => entry.kind === "interrupt" && entry.state === "sending")).toBe(false)
    } finally {
      held.resolve("default")
      await test.stop()
    }
  })

  test("an unexpected live StreamEnd resumes the selected Session and reconciles the authoritative final text", async () => {
    const sessionID = "ses_a"
    const test = await harness({ messages: { [sessionID]: [
      { id: "msg_user", type: "user", text: "Earlier prompt", time: { created: 1 } },
      { id: "msg_live", type: "assistant", time: { created: 2 }, content: [{ type: "text", text: "" }] },
    ] } })
    const text = () => {
      const assistant = test.store.state().view?.messages.find(row => row.id === "msg_live")
      const part = assistant?.kind === "assistant" ? assistant.parts[0] : undefined
      return part?.kind === "text" ? part.text : undefined
    }
    const requests = (op: string) => test.relay.requests.filter(r => r.operation === op).map(r => r.sessionID)
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession(sessionID)
      test.store.setDraft(sessionID, "Unsent draft")
      const part = { assistantMessageID: "msg_live", ordinal: 0 }
      test.relay.pushEvent(sessionID, { type: "session.text.delta", data: { ...part, delta: "first" } })
      await test.runUntil(() => text() === "first")
      const connections = test.relay.connections
      test.relay.endEvents(sessionID)
      await test.runUntil(() => requests("session.snapshot").length === 2)
      expect(test.store.state().notice).toContain("interrupted")
      expect(text()).toBe("first")
      test.relay.pushEvent(sessionID, { type: "session.text.delta", data: { ...part, delta: "last" } })
      await test.runUntil(() => text() === "firstlast")
      test.relay.pushEvent(sessionID, { type: "session.text.ended", data: { ...part, text: "first MISSING last" } })
      await test.runUntil(() => text() === "first MISSING last")
      expect(test.store.state().view?.messages.map(row => row.id)).toEqual(["msg_user", "msg_live"])
      expect(test.store.state().drafts[sessionID]).toBe("Unsent draft")
      expect(requests("event.subscribe")).toEqual([sessionID, sessionID])
      expect(requests("event.unsubscribe")).toEqual([])
      expect(requests("session.prompt")).toEqual([])
      expect(test.relay.connections).toBe(connections)
      expect(test.relay.closeEvents).toEqual([])
    } finally { await test.stop() }
  })

  test.each(["denied", "switch"])("an interrupted stream fences its recovery on %s", async (action) => {
    const gate = Promise.withResolvers<void>()
    let admissions = 0
    const test = await harness({ handler: async request => {
      if (request.operation === "event.subscribe" && request.sessionID === "ses_a" && ++admissions === 2) {
        await gate.promise
        if (action === "denied") return { ok: false, code: "forbidden", message: "Session access revoked" }
      }
      return "default"
    } })
    const requests = (op: string) => test.relay.requests.filter(r => r.operation === op && r.sessionID === "ses_a")
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const before = requests("session.snapshot").length
      test.relay.endEvents("ses_a")
      await test.runUntil(() => admissions === 2)
      if (action === "switch") await test.store.selectSession("ses_b")
      gate.resolve()
      if (action === "denied") {
        await test.runUntil(() => test.store.state().live?.status === "unavailable")
        expect(test.store.state().live).toEqual({ sessionID: "ses_a", status: "unavailable", verified: true,
          cause: { stage: "subscribe", code: "unauthorized", message: "Session access revoked" } })
        expect(test.store.state().notice).toBe("Live updates refused: Session access revoked (subscribe · unauthorized). The last confirmed history stays visible.")
        expect(requests("event.unsubscribe")).toHaveLength(0)
      } else {
        await test.runUntil(() => requests("event.unsubscribe").length === 1)
        expect(requests("event.unsubscribe")[0]!.input?.subscription_id).toBe("sub-" + requests("event.subscribe")[1]!.id)
        expect(test.store.state().view?.id).toBe("ses_b")
        expect(test.store.state().notice).toBeUndefined()
      }
      expect(requests("session.snapshot")).toHaveLength(before)
      expect(test.store.state().transport.kind).toBe("open")
    } finally { gate.resolve(); await test.stop() }
  })

  test("reloads history read-only after a reconnect and leaves the caller's draft untouched", async () => {
    const test = await harness({
      messages: {
        ses_a: [{ id: "msg_1", type: "user", text: "before", time: { created: 1 } }],
      },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.store.setDraft("ses_a", "work in progress")
      test.relay.dropConnections(1006, "")
      await test.runUntil(
        () => test.store.state().transport.kind === "open" && test.store.state().notice?.includes("read-only") === true,
      )
      expect(test.store.state().notice).toContain("read-only")
      expect(test.store.state().view?.id).toBe("ses_a")
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])
      expect(test.store.state().drafts.ses_a).toBe("work in progress")
      expect(test.relay.requests.filter((request) => request.operation === "event.subscribe").map((request) => request.sessionID)).toEqual(["ses_a", "ses_a"])
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toEqual([])
    } finally {
      await test.stop()
    }
  })

  test("counts unknown events instead of rendering them", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { id: "evt_x", type: "session.pinned", data: {} })
      test.relay.pushEvent("ses_a", { id: "evt_y", type: "session.context.observed", data: { source: "session-state", text: "…" } })
      await test.flush()
      expect(test.store.state().unhandledEvents).toBe(1)
      expect(test.store.state().view?.messages).toEqual([{ kind: "system", id: "evt_y", text: "…", source: "session-state", created: 1_000 }])
    } finally {
      await test.stop()
    }
  })

  test("drops the browser session and devices when the rejected relay refresh finds an expired account", async () => {
    const test = await harness()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().connection.kind === "connected")
      test.relay.setMe({ error: { code: "unauthorized", message: "Sign in required" } }, 401)
      test.relay.dropConnections(4401, "Your session expired.")
      await waitFor(() => test.store.state().connection.kind === "signed-out")
      expect(test.store.state().devices).toHaveLength(0)
      expect(test.store.state().advertised).toHaveLength(0)
    } finally {
      await test.stop()
    }
  })

  test("seeds chips from the authoritative autonomy read and lists pending requests", async () => {
    const test = await harness({
      autonomy: { mode: "normal", permissions: "auto", guardrails: "auto", answers: "manual", goal: { text: "Ship it", status: "active", iteration: 4, noProgress: 0, maxNoProgress: 5 } },
      permissions: [{ id: "per_1", action: "edit", resources: ["src/**"] }],
      guardrailRequests: [
        { id: "grq_mine", sessionID: "ses_a", rootSessionID: "ses_a", action: "rm -rf build", resources: ["build"], reason: "Deletion" },
        { id: "grq_child", sessionID: "ses_child", rootSessionID: "ses_a", action: "rm -rf dist", resources: ["dist"], reason: "Deletion" },
      ],
      forms: [
        {
          id: "frm_1",
          sessionID: "ses_a",
          title: "Question",
          metadata: { kind: "question" },
          fields: [{ key: "q0", type: "string", title: "Which?", options: [{ value: "a", label: "A" }], custom: true }],
        },
      ],
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      const view = test.store.state().view
      expect(view?.autonomy).toMatchObject({ mode: "normal", permissions: "auto", guardrails: "auto", answers: "manual", goal: { iteration: 4 } })
      expect(view?.requests.map((request) => request.id)).toEqual(["per_1", "grq_mine", "grq_child", "frm_1"])
      const foreign = view?.requests.find((request) => request.id === "grq_child")
      expect(foreign && canReplyToRequest(foreign, "ses_a")).toBe(true)
      const mine = view?.requests.find((request) => request.id === "grq_mine")
      expect(mine && canReplyToRequest(mine, "ses_a")).toBe(true)

      await test.store.replyGuardrail("grq_child", "reject")
      expect(test.relay.requests.find((request) => request.operation === "session.guardrail.request.reply")).toMatchObject({ sessionID: "ses_a", input: { requestID: "grq_child", reply: "reject" } })
      expect(test.store.state().view?.requests.some((request) => request.id === "grq_child")).toBe(false)

      await test.store.replyGuardrail("grq_mine", "once")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.guardrail.request.reply"))
    } finally {
      await test.stop()
    }
  })

  test("drops events at or below the snapshot watermark and applies later ones", async () => {
    const test = await harness({
      watermark: 5,
      messages: { ses_a: [{ id: "msg_1", type: "user", text: "before", time: { created: 1 } }] },
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.watermark).toBe(5)

      test.relay.pushEvent("ses_a", {
        id: "evt_dup",
        type: "session.text.ended",
        durable: { aggregateID: "ses_a", seq: 5, version: 1 },
        data: { assistantMessageID: "msg_dup", ordinal: 0, text: "duplicate" },
      })
      await test.flush()
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])

      test.relay.pushEvent("ses_a", {
        id: "evt_next",
        type: "session.text.ended",
        durable: { aggregateID: "ses_a", seq: 6, version: 1 },
        data: { assistantMessageID: "msg_2", ordinal: 0, text: "fresh" },
      })
      await test.flush()
      expect(test.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1", "msg_2"])
      expect(test.store.state().view?.watermark).toBe(6)
    } finally {
      await test.stop()
    }
  })

  test("sparse durable positions do not reload history, but an explicit loss signal does", async () => {
    let watermark = 5
    const test = await harness({ handler: (request) => request.operation === "session.snapshot"
      ? { ok: true, value: { sourceEpoch: "epoch_1", session: { id: request.sessionID }, messages: [],
        watermark: { type: "log.synced", aggregateID: request.sessionID, seq: watermark } } }
      : "default" })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      watermark = 9
      test.relay.pushEvent("ses_a", {
        id: "evt_gap",
        type: "session.execution.started",
        durable: { aggregateID: "ses_a", seq: 9, version: 1 },
        data: {},
      })
      await test.flush()
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot")).toHaveLength(1)
      expect(test.store.state().view?.watermark).toBe(9)
      watermark = 10
      test.relay.pushResync("ses_a")
      await test.runUntil(() => test.store.state().view?.watermark === 10)
      expect(test.relay.requests.filter((request) => request.operation === "session.snapshot")).toHaveLength(2)
      expect(test.store.state().notice).toBeUndefined()
    } finally {
      await test.stop()
    }
  })
})

describe("prompt receipt after missed execution events", () => {
  const child = { id: "ses_child", parentID: "ses_a", title: "Child task", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
  const user = { id: "msg_user", type: "user", text: "do it", time: { created: 1 } }
  const executionEvent = (type: string, sessionID: string, seq: number) => ({ type, sourceEpoch: "epoch_1", durable: { aggregateID: sessionID, seq, version: 1 }, data: { sessionID, ...(type === "session.execution.failed" ? { error: { type: "interrupted_by_restart", message: "Execution interrupted by restart" } } : type === "session.execution.interrupted" ? { reason: "shutdown" } : {}) } })
  const receiptOf = (store: RemoteStore) => {
    const view = store.state().view!
    const message = view.messages.findLast((item) => item.kind === "user")!
    if (message.kind !== "user") throw new Error("no user message")
    return promptReceipt(message.state, message.delivery, undefined, latestPromptProcessing(view.status, view.messages, message.id)).state
  }
  const sessionHandler = (options: { sessionID: string; parentFamilyRunning: boolean; log: () => readonly unknown[]; snapshotWatermark: () => number; failStatus?: () => boolean; consumed?: () => boolean }) => (request: { operation: string; input?: Readonly<Record<string, unknown>>; sessionID?: string }): RelayHandlerResult => {
    const info = options.sessionID === child.id ? child : { id: "ses_a", title: "Session A", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }
    if (request.operation === "session.status") {
      if (options.failStatus?.() === true) return { ok: false, code: "internal_error", message: "restarting" }
      return { ok: true, value: { running: options.parentFamilyRunning ? ["ses_a"] : [], attention: [] } }
    }
    if (request.operation === "session.get" && request.sessionID === options.sessionID) return { ok: true, value: { data: info } }
    if (request.operation === "session.snapshot" && request.sessionID === options.sessionID) return { ok: true, value: {
      sourceEpoch: "epoch_1", session: info, messages: [options.consumed?.() === true ? { ...user, time: { created: 1, consumed: 2 } } : user], watermark: { type: "log.synced", aggregateID: options.sessionID, seq: options.snapshotWatermark() },
    } }
    if (request.operation === "session.log.read" && request.sessionID === options.sessionID) return { ok: true, value: { data: options.log() } }
    return "default"
  }

  test("retries a failed status read after reconnect so a stale Processing receipt settles to Read", async () => {
    let failStatus = false
    let consumed = false
    let watermark = 1
    const test = await harness({ handler: sessionHandler({ sessionID: "ses_a", parentFamilyRunning: false, log: () => [], snapshotWatermark: () => watermark, consumed: () => consumed,
      failStatus: () => { const failing = failStatus; failStatus = false; return failing } }) })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", executionEvent("session.execution.started", "ses_a", 2))
      await test.flush()
      expect(receiptOf(test.store)).toBe("processing")
      failStatus = true
      consumed = true
      watermark = 3
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.relay.requests.filter((request) => request.operation === "session.status").length >= 3 && test.store.state().sessionStatus !== undefined)
      expect(test.store.state().view?.status).toBe("idle")
      expect(receiptOf(test.store)).toBe("read")
    } finally { await test.stop() }
  })

  for (const [type, status] of [["session.execution.failed", "failed"], ["session.execution.interrupted", "interrupted"], ["session.execution.succeeded", "idle"]] as const) {
    test(`applies a ${status} outcome logged while disconnected to a child whose family is still running`, async () => {
      let logged: readonly unknown[] = []
      let watermark = 1
      let consumed = false
      const test = await harness({ handler: sessionHandler({ sessionID: child.id, parentFamilyRunning: true, log: () => logged, snapshotWatermark: () => watermark, consumed: () => consumed }) })
      try {
        await test.store.load()
        await waitFor(() => test.store.state().sessionStatus !== undefined)
        await test.store.selectSession(child.id)
        test.relay.pushEvent(child.id, executionEvent("session.execution.started", child.id, 2))
        await test.flush()
        expect(test.store.state().view?.status).toBe("running")
        expect(receiptOf(test.store)).toBe("processing")
        logged = [executionEvent(type, child.id, 3)]
        watermark = 3
        consumed = true
        test.relay.dropConnections(1006, "")
        await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().view?.watermark === 3 && test.store.state().sessionStatus !== undefined)
        await test.runUntil(() => test.store.state().view?.status !== "running")
        expect(test.store.state().view?.status).toBe(status)
        expect(receiptOf(test.store)).toBe("read")
        expect(test.relay.requests.some((request) => request.operation === "session.log.read" && request.input?.after === 2)).toBe(true)
      } finally { await test.stop() }
    })
  }

  test("keeps a root interrupted by a restart interrupted instead of folding it into idle", async () => {
    let logged: readonly unknown[] = []
    let watermark = 1
    let consumed = false
    const test = await harness({ handler: sessionHandler({ sessionID: "ses_a", parentFamilyRunning: false, log: () => logged, snapshotWatermark: () => watermark, consumed: () => consumed }) })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", executionEvent("session.execution.started", "ses_a", 2))
      await test.flush()
      logged = [executionEvent("session.execution.interrupted", "ses_a", 3)]
      watermark = 3
      consumed = true
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().view?.watermark === 3 && test.store.state().sessionStatus?.running.size === 0)
      await test.runUntil(() => test.store.state().view?.status === "interrupted")
      expect(test.store.state().view?.status).toBe("interrupted")
      expect(receiptOf(test.store)).toBe("read")
    } finally { await test.stop() }
  })

  test("leaves a child running when the log ends with a newer execution start", async () => {
    let logged: readonly unknown[] = []
    let watermark = 1
    const test = await harness({ handler: sessionHandler({ sessionID: child.id, parentFamilyRunning: true, log: () => logged, snapshotWatermark: () => watermark }) })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession(child.id)
      test.relay.pushEvent(child.id, executionEvent("session.execution.started", child.id, 2))
      await test.flush()
      logged = [executionEvent("session.execution.failed", child.id, 3), executionEvent("session.execution.started", child.id, 4)]
      watermark = 4
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.store.state().transport.kind === "open" && test.store.state().view?.watermark === 4 && test.store.state().sessionStatus !== undefined)
      await test.flush()
      await test.flush()
      expect(test.relay.requests.some((request) => request.operation === "session.log.read")).toBe(true)
      expect(test.store.state().view?.status).toBe("running")
      expect(receiptOf(test.store)).toBe("processing")
    } finally { await test.stop() }
  })

  test("applies an outcome the connector logged past the applied watermark when the Session list is re-advertised", async () => {
    let logged: readonly unknown[] = []
    let watermark = 1
    let consumed = false
    const test = await harness({ handler: sessionHandler({ sessionID: child.id, parentFamilyRunning: true, log: () => logged, snapshotWatermark: () => watermark, consumed: () => consumed }) })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      await test.store.selectSession(child.id)
      test.relay.pushEvent(child.id, executionEvent("session.execution.started", child.id, 2))
      await test.flush()
      expect(test.store.state().view?.status).toBe("running")
      logged = [executionEvent("session.execution.interrupted", child.id, 3)]
      test.relay.pushSessions([child.id])
      await test.runUntil(() => test.store.state().view?.status === "interrupted")
      consumed = true
      watermark = 3
      await test.store.reloadMessages()
      expect(test.store.state().view?.status).toBe("interrupted")
      expect(receiptOf(test.store)).toBe("read")
    } finally { await test.stop() }
  })

  test("holdMachineOffline, wakeOfflineMachine, and manual same-device connect never emit a blank frame and preserve session state", async () => {
    let agent: "present" | "gone" = "present"
    let snapshotReads = 0
    const test = await harness({
      handler: (request) => {
        if (agent === "gone") return noAgent(5_000)
        if (request.operation === "session.snapshot") {
          snapshotReads += 1
          return { ok: true, value: {
            sourceEpoch: "epoch_1",
            session: { id: "ses_a", title: "Alpha" },
            before: "msg_older",
            watermark: { type: "log.synced", aggregateID: "ses_a", seq: snapshotReads },
            messages: [{ id: "msg_1", type: "user", text: "Hello", time: { created: 1 } }],
          } }
        }
        if (request.operation === "session.todo.list") return { ok: true, value: { data: [{ content: "Keep todos", status: "pending", priority: "high" }] } }
        if (request.operation === "session.subagent.list") return { ok: true, value: { data: [{ sessionID: "ses_child", parentID: "ses_a", description: "Worker", agent: "builder", model: { providerID: "openai", id: "gpt-5" }, background: true, state: "running", revision: 1, time: { created: 1, updated: 2 } }], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }
        if (request.operation === "session.family.activity") return { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }, { sessionID: "ses_child", executing: true }] } }
        if (request.operation === "catalog.get") return { ok: true, value: { agents: [{ id: "build", name: "Build", mode: "primary", hidden: false }], models: [], commands: [], skills: [], references: [], resources: [] } }
        return "default"
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length === 2 && test.store.state().carouselStatus === "ready" && test.store.state().sessionStatus !== undefined)
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await test.store.loadCatalog({ sessionID: "ses_a" })
      await test.runUntil(() =>
        test.store.state().todos?.length === 1 &&
        test.store.state().team?.status === "ready" &&
        test.store.state().familyActivity?.status === "ready" &&
        test.store.state().history?.before === "msg_older" &&
        test.store.state().catalogs["session:ses_a"]?.status === "ready",
      )

      const blankFrames: string[] = []
      const record = (phase: string) => () => {
        const current = test.store.state()
        if (current.activeDeviceID !== "dev_1") blankFrames.push(`${phase}:activeDeviceID`)
        if (current.activeSessionID !== "ses_a") blankFrames.push(`${phase}:activeSessionID`)
        if (current.view === undefined) blankFrames.push(`${phase}:view`)
        if (current.sessions.length === 0) blankFrames.push(`${phase}:sessions`)
        if (current.todos === undefined || current.todos.length === 0) blankFrames.push(`${phase}:todos`)
        if (current.team === undefined) blankFrames.push(`${phase}:team`)
        if (current.familyActivity === undefined) blankFrames.push(`${phase}:familyActivity`)
        if ((current.carouselSessions?.length ?? 0) === 0) blankFrames.push(`${phase}:carouselSessions`)
        if (current.history === undefined) blankFrames.push(`${phase}:history`)
        if (current.sessionStatus === undefined) blankFrames.push(`${phase}:sessionStatus`)
        if (current.catalogs["session:ses_a"]?.status !== "ready") blankFrames.push(`${phase}:catalogs`)
      }

      const stopOffline = test.store.subscribe(record("offline"))
      try {
        agent = "gone"
        test.relay.pushSessions(["ses_a", "ses_b"])
        await test.runUntil(() => test.store.state().connection.kind === "offline")
      } finally { stopOffline() }

      const stopWake = test.store.subscribe(record("wake"))
      try {
        agent = "present"
        await test.runUntil(() => test.probes.delays().length > 0)
        await test.probes.fireNext()
        await test.runUntil(() => test.store.state().connection.kind === "connected" && snapshotReads >= 2)
      } finally { stopWake() }

      const beforeManual = snapshotReads
      const stopManual = test.store.subscribe(record("manual"))
      try {
        test.store.connect("dev_1")
        await test.runUntil(() => test.store.state().transport.kind === "open" && snapshotReads > beforeManual)
      } finally { stopManual() }

      expect(blankFrames).toEqual([])
      expect(test.store.state().view?.id).toBe("ses_a")
      expect(test.store.state().todos?.[0]?.content).toBe("Keep todos")
      expect(test.store.state().team?.status).toBe("ready")
      expect(test.store.state().familyActivity?.status).toBe("ready")
      expect(test.store.state().history?.before).toBe("msg_older")
    } finally { await test.stop() }
  })

  test("preserves generationSpeed and contextWindow across a same-session snapshot that omits them", async () => {
    const model = { providerID: "openai", id: "gpt-5" }
    let reads = 0
    const test = await harness({
      handler: (request) => {
        if (request.operation !== "session.snapshot") return "default"
        reads += 1
        if (reads === 1) {
          const speed = { model, tokens: 120, durationNs: 2_000_000_000, tokensPerSecond: 60 }
          return { ok: true, value: {
            sourceEpoch: "epoch_1",
            session: { id: "ses_a", model },
            watermark: { type: "log.synced", aggregateID: "ses_a", seq: 1 },
            generationSpeed: { latest: speed, recent: [speed] },
            messages: [{ id: "msg_1", type: "assistant", model, agent: "build", tokens: { input: 500, output: 120, reasoning: 0, cache: { read: 0, write: 0 } }, diagnostics: { contextLimit: 1_000 }, time: { created: 1, completed: 2 }, content: [] }],
          } }
        }
        return { ok: true, value: {
          sourceEpoch: "epoch_1",
          session: { id: "ses_a", model },
          watermark: { type: "log.synced", aggregateID: "ses_a", seq: 2 },
          messages: [{ id: "msg_2", type: "user", text: "Follow up", time: { created: 3 } }],
        } }
      },
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      await test.store.selectSession("ses_a")
      expect(test.store.state().view?.generationSpeed?.latest?.tokensPerSecond).toBe(60)
      expect(test.store.state().view?.contextWindow?.used).toBe(620)
      await test.store.reloadMessages()
      expect(reads).toBe(2)
      expect(test.store.state().view?.generationSpeed?.latest?.tokensPerSecond).toBe(60)
      expect(test.store.state().view?.contextWindow?.used).toBe(620)
    } finally { await test.stop() }
  })

  test("preserves interaction view during transient reconnect and clears it when switching sessions", async () => {
    const generation = "11111111-1111-4111-8111-111111111111"
    const test = await harness({
      handler: (request) => request.operation === "session.interaction.status"
        ? { ok: true, value: { data: { state: "active", platform: "chrome", generation, label: "Docs tab" } } }
        : request.operation === "session.interaction.detail" ? { ok: true, value: { data: { generation } } } : "default",
    })
    try {
      await test.store.load()
      await test.runUntil(() => test.store.state().sessions.length > 0)
      test.store.watchInteraction(true)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => {
        const status = test.store.state().interaction?.status
        return typeof status === "object" && status.state === "active"
      })
      const observed: (string | undefined)[] = []
      const unsubscribe = test.store.subscribe(() => {
        const status = test.store.state().interaction?.status
        observed.push(typeof status === "string" ? status : status?.state)
      })
      try {
        test.relay.dropConnections(1006, "")
        await test.runUntil(() => test.store.state().transport.kind === "open" && test.relay.requests.filter((request) => request.operation === "session.interaction.status").length >= 2)
      } finally { unsubscribe() }
      expect(observed.every((state) => state === "active")).toBe(true)
      await test.store.selectSession("ses_b")
      expect(test.store.state().activeSessionID).toBe("ses_b")
    } finally { await test.stop() }
  })
})
