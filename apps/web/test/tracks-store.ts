import { ConnectorNoticePageSchema, ResultSchema, TypedPayloadSchema, create, encodeStrict, type Decision } from "@ycoding-ai/remote"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport, type RemoteTransportHandlers } from "../src/remote/transport"
import type { RelayRequestView } from "../src/remote/wire-views"
import { BinarySocket, fixtureSession, fixtureSnapshot, fixtureSourceEpoch } from "./wire-peer"
import { logReadResult } from "./relay-double"
import type { MoqTrackFrame } from "../../shared/src/protocol/v5/moq"

export class VisibilitySignals extends EventTarget {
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

type Dispatch = Extract<Decision, { type: "dispatch" }>

export type TracksStoreOptions = {
  /** Answers a request before the default agent; returns true when it handled the request. */
  readonly respond?: (request: RelayRequestView, dispatch: Dispatch, peer: BinarySocket) => boolean
  /** Replaces the default acceptance of a track SUBSCRIBE. */
  readonly trackSubscribe?: (requestID: number, track: string, socket: BinarySocket) => void
  readonly trackFrame?: (frame: MoqTrackFrame, socket: BinarySocket) => void
  /** Backend source epoch announced by the socket at this index. */
  readonly sourceEpoch?: (index: number) => string
  /** A shared clock lets two stores run against one schedule. */
  readonly clock?: { now: number }
  readonly tasks?: TracksTask[]
  readonly deviceID?: string
  readonly onHandlers?: (handlers: RemoteTransportHandlers) => void
  /** A device that runs an earlier contract. */
  readonly olderDevice?: boolean
}

export type TracksTask = { readonly at: number; readonly callback: () => void; cancelled: boolean }

const defaultAutonomy = {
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
}

function answer(request: RelayRequestView, dispatch: Dispatch, peer: BinarySocket, snapshots: Map<string, number>, malformed: string[]) {
  if (request.operation === "workspace.list") return peer.result(dispatch, { data: [] })
  if (request.operation === "session.scenario.list") {
    const input = request.input ?? {}
    const unexpected = Object.keys(input).filter((key) => key !== "messageID" && key !== "limit")
    if (request.sessionID === undefined || unexpected.length > 0 || (input.messageID !== undefined && typeof input.messageID !== "string")) {
      malformed.push(`session.scenario.list ${JSON.stringify({ sessionID: request.sessionID, input })}`)
      return
    }
    return peer.result(dispatch, { data: { blocks: [], truncated: false } })
  }
  if (request.operation === "session.list")
    return peer.result(dispatch, { data: { data: [fixtureSession("ses_a"), fixtureSession("ses_b")], cursor: {} } })
  if (request.operation === "session.status") return peer.result(dispatch, { running: [], attention: [] })
  if (request.operation === "session.get" && request.sessionID)
    return peer.result(dispatch, { data: fixtureSession(request.sessionID) })
  if (request.operation === "session.snapshot" && request.sessionID) {
    snapshots.set(request.sessionID, (snapshots.get(request.sessionID) ?? 0) + 1)
    return peer.result(dispatch, fixtureSnapshot(request.sessionID))
  }
  if (request.operation === "session.log.read" && request.sessionID) return peer.result(dispatch, logReadResult({ data: [] }, { after: 0 }))
  if (request.operation === "session.autonomy.get") return peer.result(dispatch, defaultAutonomy)
  if (request.operation === "session.compaction.list")
    return peer.result(dispatch, { data: { data: [], truncated: false, completedBefore: 0, completedCount: 0, totalSavedTokens: 0 } })
  if (request.operation === "telemetry.consent.get") return peer.result(dispatch, { data: { noticeVersion: 1 } })
  if (request.operation === "notice.subscribe")
    return peer.body({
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
              create(ConnectorNoticePageSchema, { notice: { kind: { case: "added", value: { notices: [], total: 0n } } }, unavailable: false }),
            ),
          }),
        },
      }),
    })
  if (request.operation === "session.usageReport")
    return peer.result(dispatch, {
      data: { group: "model", rows: [], rowCount: 0, scope: "session", total: { logical: 0, physical: 0, helpers: 0, continued: 0, fallback: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } } },
    })
  if (request.operation === "session.guardrail.status" && request.sessionID)
    return peer.result(dispatch, {
      data: { rootSessionID: request.sessionID, profile: "standard", customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [], decisions: [] },
    })
  if (
    request.operation === "session.pending.list" ||
    request.operation === "session.todo.list" ||
    request.operation === "session.capturedChanges.list" ||
    request.operation === "session.permission.list" ||
    request.operation === "session.guardrail.request.list" ||
    request.operation === "session.review.list" ||
    request.operation === "session.form.list"
  )
    return peer.result(dispatch, { data: [] })
  peer.result(dispatch, { data: {} })
}

/** A store on the real transport and the `ycoding/v5/tracks` mapping, driven by a deterministic clock. */
export function storeTracksFixture(options: TracksStoreOptions = {}) {
  const page = new VisibilitySignals()
  const net = new VisibilitySignals()
  const sockets: BinarySocket[] = []
  const clock = options.clock ?? { now: 1_000 }
  const tasks = options.tasks ?? []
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
      const next = tasks.filter((task) => !task.cancelled && task.at <= end).sort((left, right) => left.at - right.at)[0]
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
  const malformed: string[] = []
  const store = createRemoteStore({
    http: createRemoteHttp(),
    batchMs: 0,
    now: () => clock.now,
    monotonicNow: () => clock.now,
    schedule,
    document: page,
    window: net,
    createTransport: (_deviceID, handlers, fence) =>
      (options.onHandlers?.(handlers),
      ((transport) => options.olderDevice === true ? { ...transport, hasMatchingContract: () => false } : transport)(createRemoteTransport({
        url: "wss://fixture.invalid/moq/v5/client",
        ...fence,
        handlers,
        document: page,
        window: net,
        now: () => clock.now,
        schedule,
        resetDelayMs: 50,
        random: () => 0,
        createSocket: () => {
          const socket = new BinarySocket(
            () => clock.now,
            (request, dispatch, peer) => {
              if (options.respond?.(request, dispatch, peer)) return
              answer(request, dispatch, peer, snapshotCounts, malformed)
            },
            options.sourceEpoch?.(sockets.length) ?? fixtureSourceEpoch,
            undefined,
            { mode: "tracks", trackSubscribe: options.trackSubscribe, trackFrame: options.trackFrame },
          )
          sockets.push(socket)
          return socket as unknown as WebSocket
        },
      }))),
  })
  store.connect(options.deviceID ?? "dev_tracks")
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
      if (malformed.length > 0) throw new Error(`Malformed fixture requests: ${malformed.join("; ")}`)
    },
  }
}
