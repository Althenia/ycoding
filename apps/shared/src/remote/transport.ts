import {
  Connection,
  MutationClass,
  PeerRole,
  Streaming,
  remoteDescriptors,
  remoteEventTypes,
  receiveBinary,
  frameReservation,
  decodeRemoteResult,
  decodeRemoteEvent,
  create,
  encodeStrict,
  FrameSchema,
  ControlSchema,
  PublicEventSchema,
  SessionLogItemSchema,
  remotePayloadCodecs,
  ConnectorNoticePageSchema,
  Connector_ErrorSchema,
  decodeLossless,
  quotaFromWire,
  PriorityMode,
  AttentionNeed,
  LedgerClass,
  FailureCategory,
  ReservationBudget,
  takeAsset,
  httpBulkQuery,
  isSessionID,
  validRemoteInput,
  readHttpBulk,
  readMoqBulk,
  WireLimit,
  RemoteCloseCode,
  type Decision,
  type Frame,
  type RemoteError,
  type RemoteAlertDetail,
  type RemoteNotice,
  type RemoteQuota,
  type Scope,
  type Presentation,
} from "./index"
import {
  CONTRACT_DIGEST,
  decodeCompatible,
  EventRecordSchema,
  IndexNoticeSchema,
  TrackEventFragmentSchema,
  type EventBatch,
} from "../protocol/v5/index"
import {
  MOQ_PUBLISH_DONE_UNAUTHORIZED,
  MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
  MOQ_REQUEST_ERROR_NOT_SUPPORTED,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
  MOQ_SUBPROTOCOL,
  MoqCarrier,
  type MoqActiveMode,
  type MoqTrackEvent,
  type MoqTrackFrame,
} from "../protocol/v5/moq"
import { lifecycleEventType } from "../client/lifecycle"
import { independentSessionDecision, mutationLane, requestPriority, RequestTurns } from "../protocol/v5/connection/request-priority"
import { prepareRemoteRequest, readWireMessage } from "./wire"
import { VoiceStartError, type VoiceClient } from "./voice"
import { createVoiceChannel } from "./voice-channel"

export type NoticePresentationView =
  | { readonly kind: "notice"; readonly notice: RemoteNotice; readonly detail?: RemoteAlertDetail }
  | { readonly kind: "offline"; readonly at: number }
  | (RemoteQuota & { readonly kind: "quota" })
export type NoticeFrame =
  | { readonly type: "notice.added"; readonly notices: readonly RemoteNotice[]; readonly total: number }
  | { readonly type: "notice.removed"; readonly ids: readonly string[]; readonly total: number }
  | { readonly type: "notice.cleared" }
  | { readonly type: "notice.unavailable" }
  | { readonly type: "notice.offline"; readonly at: number }
  | (RemoteQuota & { readonly type: "notice.quota"; readonly at: number })
  | { readonly type: "notice.present"; readonly items: readonly NoticePresentationView[] }

type RequestFailure = RemoteError | { readonly code: "conflict"; readonly message: string }

export type RemoteRequestOutcome =
  | { readonly status: "ok"; readonly value: unknown }
  | { readonly status: "failed"; readonly error: RequestFailure }
  | { readonly status: "unknown"; readonly error: RemoteError; readonly localDeadline?: true }
  | {
      readonly status: "unavailable"
      readonly reason: "not-connected" | "in-flight-limit" | "request-limit" | "cancelled" | "connection-changed"
    }
export type RemoteTransportStatus =
  | { readonly kind: "idle" }
  | { readonly kind: "connecting"; readonly attempt: number }
  | { readonly kind: "open"; readonly rttMs?: number }
  | { readonly kind: "reconnecting"; readonly attempt: number; readonly delayMs: number }
  | { readonly kind: "closed"; readonly code: number; readonly reason: string; readonly retryable: boolean }
export type RemoteRequestTiming = {
  readonly operation: string
  readonly outcome: RemoteRequestOutcome["status"]
  readonly reason?: Extract<RemoteRequestOutcome, { status: "unavailable" }>["reason"]
  readonly queueMs: number
  readonly settlementMs?: number
  readonly totalMs: number
  /** The relay-assigned v5 connection epoch the request used; the relay logs the same epoch for this leg. */
  readonly connection?: string
  /** The v5 request ID on that connection, which the relay logs beside its upstream request ID. */
  readonly requestID?: string
}
/**
 * Connection lifecycle observed by this browser. `connection` is the relay-assigned v5 connection epoch from
 * Ready; `reason` is a fixed label, never free text from the peer.
 */
export type RemoteConnectionDiagnostic =
  | { readonly phase: "connecting"; readonly attempt: number }
  | {
      readonly phase: "established"
      readonly connection: string
      readonly mapping: MoqActiveMode | "pending"
      readonly revision: 5
      readonly contract: string
      readonly reconnect: boolean
      readonly elapsedMs: number
    }
  | {
      readonly phase: "closed"
      readonly connection?: string
      readonly initiator: "relay" | "client" | "transport"
      readonly code: number
      readonly reason: string
      readonly established: boolean
      readonly uptimeMs?: number
    }
  | { readonly phase: "reconnecting"; readonly attempt: number; readonly delayMs: number }
type CloseCause = { readonly initiator: "relay" | "client" | "transport"; readonly reason: string }
const closeLabel = (reason: string) => (/^[A-Z][A-Z_]{0,31}$/.test(reason) ? reason : "other")
export type RemoteSubscriptionLostDetail = { readonly code?: number; readonly reason?: string }
export type RemoteTransportHandlers = {
  readonly onSubscriptionLost?: (
    sessionID: string,
    subscriptionID: string,
    detail?: RemoteSubscriptionLostDetail,
  ) => void
  readonly onResync?: (sessionID: string, messageID?: string) => void
  readonly onStatus?: (status: RemoteTransportStatus) => void
  readonly onSessions?: () => void
  readonly onIndexResumed?: () => void
  readonly onSessionStatus?: (status: {
    readonly running: readonly string[]
    readonly attention: readonly string[]
    readonly outstanding?: readonly string[]
    readonly failed?: readonly string[]
    readonly lost?: readonly string[]
  }) => void
  readonly onEvents?: (sessionID: string, events: readonly unknown[]) => void
  readonly onIndexNotices?: (notices: readonly unknown[]) => void
  readonly onNotices?: (frame: NoticeFrame) => void
  readonly onRequestTiming?: (timing: RemoteRequestTiming) => void
  readonly onConnection?: (diagnostic: RemoteConnectionDiagnostic) => void
  readonly onReconnect?: () => void
}
type BulkFetch = (input: string, init?: RequestInit) => Promise<Response>
export type RemoteTransportRequest = {
  readonly sessionID?: string
  readonly workspaceID?: string
  readonly input?: Readonly<Record<string, unknown>>
  readonly timeoutMs?: number
  readonly signal?: AbortSignal
  readonly hydrateLive?: false
  readonly httpBulk?: { readonly deviceID: string; readonly fetch?: BulkFetch }
  readonly moqAttachment?: { readonly deviceID: string }
}
export type RemoteTransport = VoiceClient & {
  readonly connect: () => void
  readonly close: (code?: number, reason?: string) => void
  readonly request: (operation: string, request?: RemoteTransportRequest) => Promise<RemoteRequestOutcome>
  readonly status: () => RemoteTransportStatus
  readonly setPriority: (mode: "interactive" | "background") => void
  readonly hasMatchingContract: () => boolean
}
export type RemoteResendRequest = {
  readonly operation: string
  readonly sessionID?: string
  readonly workspaceID?: string
  readonly issuedRevision: unknown
}
export type RemoteTransportFence = Pick<RemoteTransportOptions, "revision" | "admit">
export type RemoteTransportOptions = {
  readonly url: string
  /** Revision of the caller's scope, read when a request is first attempted. */
  readonly revision: () => unknown
  /** Fence for the one resend of a request that was never written; false means the connection changed. */
  readonly admit: (request: RemoteResendRequest) => boolean | Promise<boolean>
  readonly handlers?: RemoteTransportHandlers
  readonly createSocket?: (url: string, protocol: string) => WebSocket
  readonly createAttachmentSocket?: Parameters<typeof readMoqBulk>[3]["createSocket"]
  readonly schedule?: (callback: () => void, ms: number) => () => void
  readonly resetDelayMs?: number
  readonly maxDelayMs?: number
  readonly pingIntervalMs?: number
  readonly pongTimeoutMs?: number
  readonly document?: Pick<EventTarget, "addEventListener" | "removeEventListener"> & { readonly hidden: boolean }
  readonly window?: Pick<EventTarget, "addEventListener" | "removeEventListener">
  readonly requestTimeoutMs?: number
  readonly maxInFlight?: number
  readonly random?: () => number
  readonly now?: () => number
}

export type RemoteAsset = NonNullable<ReturnType<typeof takeAsset>> & { readonly mime: string }

const normalFrameBudget = WireLimit.CLIENT_RATE - 3

export function clientFrameDelay(sentAt: number[], now: number): number {
  while (sentAt[0] !== undefined && now - sentAt[0] >= WireLimit.RATE_WINDOW_MS) sentAt.shift()
  return sentAt.length < normalFrameBudget
    ? 0
    : Math.max(1, Math.ceil(WireLimit.RATE_WINDOW_MS - (now - sentAt[0]!)))
}

type Admission = { sourceEpoch?: string }
type Pending = {
  readonly operation: string
  readonly admission?: Admission
  superseded?: boolean
  readonly scope: Scope
  readonly resolve: (outcome: RemoteRequestOutcome) => void
  logID?: string
  cleanupDeadline?: number
  readonly withdrawalID?: string
  readonly supervised: boolean
  readonly deadline?: number
  readonly timeoutOutcome: () => RemoteRequestOutcome
  readonly unreadableOutcome: RemoteRequestOutcome
  readonly expire: (repump?: boolean) => void
  readonly bulk?: { readonly path: string; readonly controller: AbortController } & (
    { readonly kind: "http"; readonly fetch: BulkFetch } | { readonly kind: "moq" }
  )
  cancel: () => void
  sent: boolean
  transmit: () => void
}
type QueuedRequest = {
  readonly operation: string
  readonly rosterSessionID?: string
  readonly lane?: string
  readonly subscriptionID?: string
  readonly bytes: number
  readonly stream: boolean
  settled: boolean
  cancelTimer?: () => void
  cleanupAbort: () => void
  readonly start: () => void
  readonly finish: (outcome: RemoteRequestOutcome) => void
}
type SupervisedCleanup = {
  readonly subscriptionID: string
  readonly sessionID: string
  readonly deadline: number
  waitingBytes?: number
  cancelTimer?: () => void
}
type EventSubscription = {
  readonly sessionID: string
  readonly id: string
  readonly admission: Admission
  hydration: "active" | "idle" | "invalidated"
  withdrawals: number
  ended: boolean
  retired: boolean
}
type TrackSub = {
  receiptID?: string
  through?: bigint
  readonly moqRequestID: number
  readonly track: string
  readonly id: string
  readonly sessionID: string
  readonly subscription: EventSubscription
  readonly buffered: { readonly sourceEpoch: string; readonly events: readonly unknown[] }[]
  bufferedBytes: number
}
type PendingTrackSub = {
  readonly moqRequestID: number
  readonly admission: Admission
  readonly track: string
  readonly sessionID: string
  readonly id: string
  readonly resolve: (outcome: RemoteRequestOutcome) => void
  readonly cleanup: () => void
  readonly deadline?: number
  readonly expire: () => void
  superseded: boolean
}
type PartialTrackEvent = {
  readonly eventID: string
  readonly createdMs: bigint
  readonly subscriptionID: string
  readonly sourceEpoch: string
  readonly bytes: Uint8Array
  offset: number
}

type Owner = {
  readonly socket: WebSocket
  readonly connection: Connection
  readonly pending: Map<string, Pending>
  readonly resendFences: Set<() => void>
  readonly queuedWithdrawals: Set<QueuedRequest>
  readonly queuedOrdinary: Set<QueuedRequest>
  readonly admissionTurns: RequestTurns
  readonly waitingBytes: ReservationBudget
  ordinaryNext: boolean
  readonly supervisedCleanups: Map<string, SupervisedCleanup>
  readonly logs: Map<string, { readonly entry: Pending; synced: boolean; watermark?: number; execution?: unknown; executionBytes: number; bytes: number; readonly recall: unknown[]; readonly lifecycle: unknown[] }>
  readonly logBytes: ReservationBudget
  // Multiple live IDs can share a Session. Its latest admission owns snapshot hydration.
  readonly liveByID: Map<string, EventSubscription>
  readonly subscriptions: Map<string, EventSubscription>
  readonly pendingTrackSubs: Map<number, PendingTrackSub>
  readonly trackSubsByRequest: Map<number, TrackSub>
  readonly trackSubsByID: Map<string, TrackSub>
  readonly sentAt: number[]
  readonly assets: ReservationBudget
  readonly trackFragments: Map<number, PartialTrackEvent>
  readonly trackFragmentBudget: ReservationBudget
  carrier?: MoqCarrier
  voice?: ReturnType<typeof createVoiceChannel>
  moqMode?: MoqActiveMode
  indexRequestID?: number
  indexReceiptID?: string
  indexThrough?: bigint
  indexRetries: number
  indexStopped: boolean
  indexNeedsResync: boolean
  cancelIndexResubscribe?: () => void
  started: boolean
  readonly outbox: Uint8Array<ArrayBuffer>[]
  writing: boolean
  active: boolean
  sourceEpoch?: string
  startedAt: number
  establishedAt?: number
  lastInboundAt: number
  lastWakeProbeAt?: number
  tick?: { readonly at: number; readonly cancel: () => void }
  cancelProbe?: () => void
  ping?: { readonly id: bigint; readonly at: number; windowAt: number; restored?: boolean }
  rtt?: number
  remove?: () => void
}

function releaseTrackFragment(owner: Owner, requestID: number) {
  const fragment = owner.trackFragments.get(requestID)
  if (!fragment) return
  owner.trackFragments.delete(requestID)
  owner.trackFragmentBudget.release(fragment.bytes.byteLength)
}

function assembleTrackBatch(owner: Owner, requestID: number, batch: EventBatch) {
  const marker = batch.events.find((record) => record.event?.typeName === TrackEventFragmentSchema.typeName)
  const pending = owner.trackFragments.get(requestID)
  if (!marker) {
    if (pending) throw new Error("interrupted event fragment")
    return { batch, bytes: 0 }
  }
  if (batch.events.length !== 1 || marker.durable || !marker.event) throw new Error("invalid event fragment")
  const piece = decodeCompatible(TrackEventFragmentSchema, marker.event.payload)
  const end = piece.offset + piece.data.byteLength
  if (
    piece.totalBytes > owner.connection.budgets.messageBytes ||
    !piece.data.byteLength ||
    end > piece.totalBytes ||
    piece.data.byteLength > owner.connection.budgets.pieceBytes
  ) throw new Error("invalid event fragment extent")
  if (!pending && (piece.offset !== 0 || !owner.trackFragmentBudget.reserve(piece.totalBytes)))
    throw new Error("event fragment budget or position")
  const fragment = pending ?? {
    eventID: marker.eventId,
    createdMs: marker.createdMs,
    subscriptionID: batch.subscriptionId,
    sourceEpoch: batch.sourceEpoch,
    bytes: new Uint8Array(piece.totalBytes),
    offset: 0,
  }
  owner.trackFragments.set(requestID, fragment)
  if (
    fragment.offset !== piece.offset || fragment.bytes.byteLength !== piece.totalBytes ||
    fragment.eventID !== marker.eventId || fragment.createdMs !== marker.createdMs ||
    fragment.subscriptionID !== batch.subscriptionId || fragment.sourceEpoch !== batch.sourceEpoch
  ) throw new Error("event fragment identity changed")
  fragment.bytes.set(piece.data, piece.offset)
  fragment.offset = end
  if (end !== fragment.bytes.byteLength) return undefined
  releaseTrackFragment(owner, requestID)
  const record = decodeCompatible(EventRecordSchema, fragment.bytes)
  if (record.eventId !== fragment.eventID || record.createdMs !== fragment.createdMs ||
      !record.event || record.event.typeName === TrackEventFragmentSchema.typeName)
    throw new Error("event record does not match its fragments")
  return { batch: { ...batch, events: [record] }, bytes: end }
}

const neverWritten = new WeakSet<RemoteRequestOutcome>()
const streamTimedOut: RemoteRequestOutcome = { status: "unknown", error: { code: "outcome_unknown", message: "The stream did not settle before its deadline" } }
const readTimedOut: RemoteRequestOutcome = { status: "failed", error: { code: "timeout", message: "The request timed out." } }
const unsentTimedOut: RemoteRequestOutcome = { status: "failed", error: { code: "timeout", message: "The request timed out before it was sent." } }
// Track rejection reasons that name a lost or replaced machine connection rather than the Session.
const agentReasons: ReadonlySet<string> = new Set([
  "agent-unavailable",
  "agent-lost",
  "source-epoch-changed",
  "agent offline",
  "agent disconnected",
  "epoch changed",
])
const noCloseCode = 1006
const terminalCodes = new Set<number>([
  1002,
  RemoteCloseCode.unsupported,
  RemoteCloseCode.policyViolation,
  RemoteCloseCode.tooLarge,
  RemoteCloseCode.unauthorized,
  RemoteCloseCode.forbidden,
])
const resendWaitMs = 10_000
const supervisedCleanupCapMs = 15_000
const maxIndexResubscribes = 3

function unsentOutcome(): RemoteRequestOutcome {
  const outcome: RemoteRequestOutcome = { status: "unavailable", reason: "not-connected" }
  neverWritten.add(outcome)
  return outcome
}

const wireField = (value: unknown, key: string): unknown => typeof value === "object" && value !== null ? Reflect.get(value, key) : undefined

function matchesSession(sessionID: string, record: { durable?: { aggregateId: string } }, event: unknown) {
  const aggregate = wireField(wireField(event, "durable"), "aggregateID")
  return (!record.durable || record.durable.aggregateId === sessionID) && (aggregate === undefined || aggregate === sessionID)
}

export function createRemoteTransport(options: RemoteTransportOptions): RemoteTransport {
  const handlers = options.handlers ?? {}
  const maxInFlight = Math.min(options.maxInFlight ?? WireLimit.PENDING_REQUESTS, WireLimit.PENDING_REQUESTS)
  const reserve = Math.floor(maxInFlight / 8)
  const headroom = (operation: string) => {
    if (operation === "event.unsubscribe") return 0
    const priority = requestPriority(operation)
    return priority === "decision" ? 0 : priority === "intent" ? reserve : reserve * 2
  }
  const hasSlot = (free: number, entries: Iterable<{ operation: string }>, operation: string) => {
    if (!free) return false
    if (free > headroom(operation)) return true
    let ordinary = free
    let nonDecision = free
    for (const entry of entries) {
      const priority = requestPriority(entry.operation)
      if (priority !== "ordinary") ordinary++
      if (priority === "decision") nonDecision++
    }
    return nonDecision > reserve && (requestPriority(operation) === "intent" || ordinary > reserve * 2)
  }
  const hasRoom = (value: Owner, operation: string, bytes: number) =>
    bytes + headroom(operation) * 1024 <= value.connection.normalQueueAvailable &&
    hasSlot(value.connection.requestSlots, value.pending.values(), operation)
  const switches = (operation: string) => operation === "session.switchModel" || operation === "session.switchAgent"
  const sends = (operation: string) =>
    operation === "session.prompt" ||
    operation === "session.command" ||
    operation === "session.turn.start" ||
    operation === "session.turn.steer"
  const waitingForSwitch = (value: Owner, operation: string, lane?: string) => {
    if (!lane || (!sends(operation) && !switches(operation))) return false
    for (const entry of value.pending.values())
      if (switches(entry.operation) && entry.scope.target.case === "session" && entry.scope.target.value === lane) return true
    return false
  }
  const refuseDependentSends = (value: Owner, lane: string, operation: string, after?: QueuedRequest) => {
    for (const item of value.queuedOrdinary) {
      if (after) {
        if (item === after) after = undefined
        continue
      }
      if (item.lane !== lane) continue
      if (item.operation === operation) break
      if (sends(item.operation)) item.finish({ status: "failed", error: {
        code: "invalid_message", message: "The Session switch was not confirmed. The input was not sent.",
      } })
    }
  }
  const now = options.now ?? (() => performance.now())
  const schedule =
    options.schedule ??
    ((callback, ms) => {
      const timer = setTimeout(callback, ms)
      return () => clearTimeout(timer)
    })
  const random = options.random ?? Math.random
  const visibility = options.document
  const network = options.window
  const browser = network && "navigator" in network ? network.navigator : undefined
  const connection = browser && typeof browser === "object" && "connection" in browser ? browser.connection : undefined
  const networkChanges = connection instanceof EventTarget ? connection : undefined
  const offline = () => browser && typeof browser === "object" && "onLine" in browser && browser.onLine === false
  const pingInterval = () => options.pingIntervalMs ?? (visibility?.hidden ? 20_000 : 5_000)
  const pongTimeout = options.pongTimeoutMs ?? 1_000
  let current: RemoteTransportStatus = { kind: "idle" }
  let owner: Owner | undefined
  let attempt = 0
  let conflictUntil = -Infinity
  let closedByUs = false
  let connectedOnce = false
  let cancelReconnect: (() => void) | undefined
  let priority: "interactive" | "background" = visibility?.hidden ? "background" : "interactive"
  let timingWarningReported = false
  const reportTiming = (timing: RemoteRequestTiming) => {
    try {
      handlers.onRequestTiming?.(timing)
    } catch {
      if (!timingWarningReported) console.warn("Web latency diagnostics observer failed.")
      timingWarningReported = true
    }
  }
  const reportConnection = (diagnostic: RemoteConnectionDiagnostic) => {
    try {
      handlers.onConnection?.(diagnostic)
    } catch {
      if (!timingWarningReported) console.warn("Web latency diagnostics observer failed.")
      timingWarningReported = true
    }
  }
  const openWaiters = new Set<(open?: Owner) => void>()
  const currentStatus = (status: RemoteTransportStatus) => current === status
  const publish = (status: RemoteTransportStatus) => {
    current = status
    if (status.kind === "open" || (status.kind === "closed" && !status.retryable))
      for (const waiter of openWaiters) waiter(status.kind === "open" ? owner : undefined)
    handlers.onStatus?.(status)
  }
  const untilOpen = (signal?: AbortSignal, deadline = Infinity) => {
    if (signal?.aborted || (current.kind === "closed" && !current.retryable)) return Promise.resolve(undefined)
    if (current.kind === "open") return Promise.resolve(owner)
    return new Promise<Owner | undefined>((resolve) => {
      const finish = (open?: Owner) => {
        cancelWait()
        signal?.removeEventListener("abort", giveUp)
        openWaiters.delete(finish)
        resolve(open)
      }
      const giveUp = () => finish()
      const cancelWait = schedule(giveUp, Math.max(0, Math.min(resendWaitMs, deadline - now())))
      signal?.addEventListener("abort", giveUp, { once: true })
      openWaiters.add(finish)
    })
  }
  const currentOwner = (value: Owner) => value.active && owner === value && !closedByUs
  // A synchronous socket can deliver a reply inside send; the outbox keeps carrier output in production order.
  const write = (value: Owner, messages: readonly Uint8Array<ArrayBuffer>[]) => {
    if (!currentOwner(value)) return
    value.outbox.push(...messages)
    if (value.writing) return
    value.writing = true
    try {
      while (value.outbox.length && value.socket.readyState === 1 && currentOwner(value)) value.socket.send(value.outbox.shift()!)
    } catch {
      end(value, noCloseCode, "The relay connection failed", { initiator: "transport", reason: "SEND_FAILED" })
    } finally {
      value.writing = false
    }
  }
  const hangUp = (value: Owner, code: number, reason: string, cause: CloseCause) => {
    const socket = value.socket
    if (socket.readyState >= 2) return
    if (cause.initiator !== "client") return socket.close()
    try {
      if (value.carrier && socket.readyState === 1) {
        value.outbox.push(...value.carrier.close(code, reason))
        while (value.outbox.length && socket.readyState === 1) socket.send(value.outbox.shift()!)
      }
    } catch {
      return socket.close()
    }
    const nativeCode = Number.isInteger(code) && code >= 3000 && code <= 4999 ? code : 1000
    socket.close(nativeCode, new TextEncoder().encode(reason).byteLength <= 123 ? reason : "")
  }
  const stopListening = () => {
    visibility?.removeEventListener("visibilitychange", followVisibility)
    network?.removeEventListener("online", resume)
    network?.removeEventListener("offline", suspend)
    network?.removeEventListener("pageshow", resume)
    networkChanges?.removeEventListener("change", resume)
  }
  const disconnected = (code: number, reason: string, timeout = false, established = false) => {
    const retryable = !closedByUs && (timeout || !terminalCodes.has(code))
    if (!retryable) stopListening()
    const closed: RemoteTransportStatus = { kind: "closed", code, reason, retryable }
    publish(closed)
    if (!retryable || !currentStatus(closed)) return
    if (code === RemoteCloseCode.agentConflict) conflictUntil = now() + 60_000
    const base = options.resetDelayMs ?? 500
    const retry = Math.min(options.maxDelayMs ?? 2_000, established && options.resetDelayMs === undefined ? base : base * 2 ** attempt)
    const delayMs = Math.max(Math.ceil(conflictUntil - now()), Math.round(retry * (0.5 + random() / 2)))
    attempt = Math.min(attempt + 1, 30)
    reportConnection({ phase: "reconnecting", attempt, delayMs })
    if (!currentStatus(closed)) return
    const reconnecting: RemoteTransportStatus = { kind: "reconnecting", attempt, delayMs }
    if (!offline()) cancelReconnect = schedule(() => {
      if (currentStatus(reconnecting) && !closedByUs) connect()
    }, delayMs)
    publish(reconnecting)
  }
  const end = (value: Owner, code: number, reason: string, cause: CloseCause, timeout = false) => {
    if (!value.active) return
    value.active = false
    value.voice?.disconnect()
    value.tick?.cancel()
    value.cancelProbe?.()
    value.cancelIndexResubscribe?.()
    value.cancelIndexResubscribe = undefined
    value.indexRequestID = undefined
    value.indexReceiptID = undefined
    value.indexThrough = undefined
    value.indexNeedsResync = false
    value.remove?.()
    for (const stop of value.resendFences) stop()
    value.resendFences.clear()
    hangUp(value, code, reason, cause)
    value.outbox.length = 0
    value.carrier = undefined
    if (owner === value)
      reportConnection({
        phase: "closed",
        ...(value.connection.connectionEpoch ? { connection: value.connection.connectionEpoch } : {}),
        initiator: cause.initiator,
        code,
        reason: cause.reason,
        established: value.establishedAt !== undefined,
        ...(value.establishedAt === undefined ? {} : { uptimeMs: Math.max(0, Math.round(now() - value.establishedAt)) }),
      })
    for (const entry of [...value.pending.values(), ...Array.from(value.logs.values(), (log) => log.entry)]) {
      entry.resolve(
        entry.deadline !== undefined && now() >= entry.deadline
          ? entry.timeoutOutcome()
          : entry.sent
          ? {
              status: "unknown",
              error: { code: "outcome_unknown", message: "The connection changed after this request was sent. Check the current state before repeating it." },
            }
          : unsentOutcome(),
      )
    }
    for (const entry of value.pendingTrackSubs.values()) {
      entry.cleanup()
      entry.resolve({
        status: "unknown",
        error: {
          code: "outcome_unknown",
          message: "The connection changed after this request was sent. Check the current state before repeating it.",
        },
      })
    }
    for (const cleanup of value.supervisedCleanups.values()) cleanup.cancelTimer?.()
    value.supervisedCleanups.clear()
    for (const queued of [...value.queuedWithdrawals, ...value.queuedOrdinary])
      queued.finish({ status: "unavailable", reason: "connection-changed" })
    value.pending.clear()
    value.pendingTrackSubs.clear()
    value.trackSubsByRequest.clear()
    value.trackSubsByID.clear()
    for (const id of value.trackFragments.keys()) releaseTrackFragment(value, id)
    value.logs.clear()
    value.subscriptions.clear()
    value.liveByID.clear()
    value.connection.close(FailureCategory.EPOCH)
    if (owner !== value) return
    owner = undefined
    if (value.establishedAt !== undefined && now() - value.establishedAt >= 60_000) attempt = 0
    disconnected(code, reason, timeout, value.establishedAt !== undefined)
  }
  const subscribeIndex = (value: Owner) => {
    if (
      !currentOwner(value) ||
      value.moqMode !== "tracks" ||
      !value.carrier ||
      value.socket.readyState !== 1 ||
      value.indexStopped ||
      value.indexRequestID !== undefined
    ) return
    value.cancelIndexResubscribe?.()
    value.cancelIndexResubscribe = undefined
    value.indexReceiptID = undefined
    value.indexThrough = undefined
    const subscribed = value.carrier.subscribe("index", true)
    value.indexRequestID = subscribed.requestID
    write(value, subscribed.send)
  }
  const resetIndex = (value: Owner, unsubscribe: boolean, requestID: number, retryable: boolean) => {
    if (!currentOwner(value)) return
    value.cancelIndexResubscribe?.()
    value.cancelIndexResubscribe = undefined
    const receiptID = value.indexReceiptID ?? "index"
    value.indexRequestID = undefined
    value.indexReceiptID = undefined
    value.indexThrough = undefined
    value.indexNeedsResync = true
    if (unsubscribe && value.carrier && value.socket.readyState === 1)
      write(value, value.carrier.unsubscribe(requestID))
    if (value.connection.state !== "closed")
      process(value, value.connection.resetTrack(receiptID, now()))
    if (!retryable || value.indexStopped || value.indexRetries >= maxIndexResubscribes) {
      value.indexStopped = true
      return
    }
    const base = options.resetDelayMs ?? 500
    const retry = Math.min(options.maxDelayMs ?? 2_000, base * 2 ** value.indexRetries)
    const delayMs = Math.round(retry * (0.5 + random() / 2))
    value.indexRetries += 1
    value.cancelIndexResubscribe = schedule(() => {
      value.cancelIndexResubscribe = undefined
      subscribeIndex(value)
    }, delayMs)
  }
  const process = (value: Owner, decisions: readonly Decision[]) => {
    if (!currentOwner(value)) return
    const completed = decisions.filter(
      (decision): decision is Extract<Decision, { type: "bulkComplete"; metadata: object }> =>
        decision.type === "bulkComplete" && decision.metadata !== undefined,
    )
    for (const decision of decisions) {
      if (!currentOwner(value)) break
      if (decision.type === "closed") {
        const reason = decision.reason ?? FailureCategory[decision.category]
        end(
          value,
          decision.code,
          reason,
          { initiator: "client", reason: closeLabel(reason) },
          decision.deadline !== undefined,
        )
        continue
      }
      if (decision.type === "ready") {
        value.sourceEpoch = decision.sourceEpoch
        const reconnected = connectedOnce
        connectedOnce = true
        value.establishedAt = now()
        reportConnection({
          phase: "established",
          connection: decision.epoch,
          mapping: value.moqMode ?? "pending",
          revision: 5,
          contract: CONTRACT_DIGEST.slice(0, 12),
          reconnect: reconnected,
          elapsedMs: Math.max(0, Math.round(value.establishedAt - value.startedAt)),
        })
        if (!currentOwner(value)) return
        publish({ kind: "open" })
        if (!currentOwner(value)) return
        subscribeIndex(value)
        enqueuePriority(value)
        if (reconnected && currentOwner(value)) handlers.onReconnect?.()
        continue
      }
      if (decision.type === "events") {
        if (decision.batch.scope?.target.case === "machine") {
          const notices = decision.batch.events.flatMap((event) => {
            if (event.event?.typeName !== IndexNoticeSchema.typeName) return []
            const decoded = decodeCompatible(IndexNoticeSchema, event.event.payload)
            return [readWireMessage(IndexNoticeSchema, decoded)]
          })
          if (notices.length > 0) handlers.onIndexNotices?.(notices)
          if (decision.ordinal !== undefined) {
            const consumed =
              value.moqMode === "tracks"
                ? value.connection.consumeTrack("index", LedgerClass.EVENT, decision.ordinal, now())
                : value.connection.consume(LedgerClass.EVENT, decision.ordinal, now())
            process(value, consumed)
          }
          continue
        }
        if (decision.batch.scope?.target.case !== "session") throw new Error("Invalid Session event scope")
        const sessionID = decision.batch.scope.target.value
        const events = decision.batch.events.map((event) => {
          const decoded = decodeRemoteEvent(event.event!)
          return readWireMessage(
            decoded.$typeName === PublicEventSchema.typeName ? PublicEventSchema : SessionLogItemSchema,
            decoded,
          )
        })
        const log = value.logs.get(decision.batch.subscriptionId)
        if (log && log.entry.cleanupDeadline === undefined) {
          for (const [index, event] of events.entries()) {
            if (typeof event !== "object" || event === null) continue
            const type = Reflect.get(event, "type")
            const record = decision.batch.events[index]!
            if (!matchesSession(sessionID, record, event) || (type === "log.synced" &&
              (log.synced || Reflect.get(event, "aggregateID") !== sessionID || Reflect.get(event, "sourceEpoch") !== decision.batch.sourceEpoch))) {
              log.entry.cleanupDeadline = now() + supervisedCleanupCapMs
              log.entry.resolve({ status: "failed", error: { code: "invalid_message", message: "The log has an invalid replay position" } })
              scheduleSupervisedCleanup(value, sessionID, decision.batch.subscriptionId)
              break
            }
            if (type === "log.synced") {
              log.synced = true
              const seq = Reflect.get(event, "seq")
              if (typeof seq === "number") log.watermark = seq
              continue
            }
            const execution = typeof type === "string" && type.startsWith("session.execution.")
            const recall = type === "session.cue.detected" || type === "session.recall.recorded"
            if (!execution && !recall && !lifecycleEventType(type)) continue
            const bytes = record.event!.payload.byteLength
            const previous = execution ? log.executionBytes : 0
            if ((!execution && log.recall.length + log.lifecycle.length >= value.connection.budgets.eventQueueCount) ||
              !value.logBytes.reserve(Math.max(0, bytes - previous))) {
              log.entry.cleanupDeadline = now() + supervisedCleanupCapMs
              log.entry.resolve({ status: "failed", error: { code: "message_too_large", message: "The log exceeds the browser replay budget" } })
              scheduleSupervisedCleanup(value, decision.batch.scope.target.value, decision.batch.subscriptionId)
              break
            }
            if (bytes < previous) value.logBytes.release(previous - bytes)
            log.bytes += bytes - previous
            if (execution) {
              log.execution = event
              log.executionBytes = bytes
            } else if (recall) log.recall.push(event)
            else log.lifecycle.push(event)
          }
        } else if (!log && decision.batch.events[0]?.event?.typeName === PublicEventSchema.typeName) {
          const live = value.liveByID.get(decision.batch.subscriptionId)
          if (live && !live.retired && events.some((event, index) => !matchesSession(sessionID, decision.batch.events[index]!, event))) {
            const notify = !live.withdrawals
            live.retired = true
            scheduleSupervisedCleanup(value, sessionID, live.id)
            if (notify && currentOwner(value)) handlers.onSubscriptionLost?.(sessionID, live.id, { reason: "malformed_track_event" })
          } else if (live && !live.retired) handlers.onEvents?.(sessionID, events)
        }
        if (decision.ordinal !== undefined) {
          const trackID =
            value.moqMode === "tracks"
              ? log
                ? `session/${decision.batch.scope.target.value}/log/${decision.batch.subscriptionId}`
                : `session/${decision.batch.scope.target.value}/live`
              : undefined
          process(
            value,
            trackID
              ? value.connection.consumeTrack(trackID, LedgerClass.EVENT, decision.ordinal, now())
              : value.connection.consume(LedgerClass.EVENT, decision.ordinal, now()),
          )
        }
        continue
      }
      if (decision.type === "streamEnded") {
        const log = value.logs.get(decision.subscriptionID)
        if (!log) {
          const subscription = value.liveByID.get(decision.subscriptionID)
          if (!subscription) continue
          const { sessionID, id } = subscription
          value.liveByID.delete(id)
          if (value.subscriptions.get(sessionID) === subscription) value.subscriptions.delete(sessionID)
          subscription.ended = true
          if (value.supervisedCleanups.has(id) || [...value.queuedWithdrawals].some((item) => item.subscriptionID === id))
            subscription.retired = true
          finishCleanup(value, id)
          if (!subscription.withdrawals && !subscription.retired) handlers.onSubscriptionLost?.(sessionID, id)
          continue
        }
        value.logs.delete(decision.subscriptionID)
        value.logBytes.release(log.bytes)
        finishCleanup(value, decision.subscriptionID)
        log.entry.resolve(log.synced
          ? { status: "ok", value: { ...(log.watermark === undefined ? {} : { watermark: log.watermark }), ...(log.execution === undefined ? {} : { execution: log.execution }), ...(log.recall.length === 0 ? {} : { recall: log.recall }), ...(log.lifecycle.length === 0 ? {} : { lifecycle: log.lifecycle }) } }
          : { status: "unknown", error: { code: "outcome_unknown", message: "The log stream ended before synchronization" } })
        continue
      }
      if (decision.type === "resync") {
        if (decision.scope.target.case === "session") {
          const subscription = value.subscriptions.get(decision.scope.target.value)
          if (decision.subscriptionID && decision.subscriptionID !== subscription?.id) continue
          if (subscription) subscription.hydration = "invalidated"
          handlers.onResync?.(decision.scope.target.value, decision.messageID)
        }
        continue
      }
      if (decision.type === "control") {
        const control = decision.frame.body.case === "control" ? decision.frame.body.value.kind : undefined
        if (control?.case === "inventoryInvalidated") handlers.onSessions?.()
        if (control?.case === "status")
          handlers.onSessionStatus?.({
            running: control.value.running,
            attention: control.value.attention,
            ...(control.value.outstanding ? { outstanding: control.value.outstanding.items } : {}),
            ...(control.value.failed ? { failed: control.value.failed.items } : {}),
            ...(control.value.lost ? { lost: control.value.lost.items } : {}),
          })
        if (control?.case === "notice") handlers.onNotices?.(noticeView(control.value))
        continue
      }
      if (decision.type === "httpBulkStart") {
        const bulk = value.pending.get(decision.start.requestId)?.bulk
        if (!bulk) throw new Error("Bulk transfer has no request owner")
        void readBulk(value, decision, bulk)
        continue
      }
      if (decision.type === "settled") {
        const entry = value.pending.get(decision.requestID)
        if (!entry) continue
        if (entry.deadline !== undefined && now() >= entry.deadline &&
          entry.operation !== "event.unsubscribe" && entry.operation !== "event.subscribe" && entry.operation !== "session.log") {
          const asset = completed.find((delivery) => delivery.start.requestId === decision.requestID)
          if (asset) value.connection.releaseBulk(asset.transferID)
          entry.resolve(entry.timeoutOutcome())
          continue
        }
        if (decision.status === "unsent") {
          entry.resolve(unsentOutcome())
          continue
        }
        if (decision.status === "unavailable") {
          entry.resolve({ status: "unavailable", reason: "not-connected" })
          continue
        }
        if (decision.status === "unknown") {
          entry.resolve({
            status: "unknown",
            error: { code: "outcome_unknown", message: "The request did not settle" },
          })
          continue
        }
        if (decision.status === "unreadable") {
          entry.resolve(entry.unreadableOutcome)
          continue
        }
        if (!decision.payload) throw new Error("Missing typed result")
        const codec = remotePayloadCodecs.get(entry.operation)!
        const schema =
          decision.status === "success"
            ? codec.result.schema
            : decision.payload.typeName === Connector_ErrorSchema.typeName
              ? Connector_ErrorSchema
              : codec.errors.get(decision.payload.typeName)?.schema
        if (!schema) throw new Error("Unknown result schema")
        if (
          decision.status === "success" &&
          (entry.operation === "notice.subscribe" || entry.operation === "notice.list")
        ) {
          const page = decodeRemoteResult(entry.operation, decision.payload, ConnectorNoticePageSchema)
          const notices = noticeView(page.notice!)
          if (notices.type !== "notice.added") throw new Error("Invalid notice page")
          entry.resolve({
            status: "ok",
            value: {
              notices: notices.notices,
              total: notices.total,
              unavailable: page.unavailable,
              ...(page.next ? { next: page.next } : {}),
            },
          })
          continue
        }
        const decoded = decodeRemoteResult(entry.operation, decision.payload)
        const result = readWireMessage(schema, decoded)
        if (decision.status === "rejected") {
          const record = result as {
            code?: RemoteError["code"]
            message?: string
            _tag?: string
            reason?: unknown
            kind?: string
          }
          if (decision.payload.typeName === "ycoding.v5.ModelSwitchBlockedError") {
            entry.resolve({ status: "failed", error: {
              code: "invalid_message", message: "This conversation exceeds the selected model’s context window.",
            } })
            continue
          }
          if (decision.payload.typeName === "ycoding.v5.MessageDeleteRefusedError") {
            if (record.reason !== "read" && record.reason !== "not_owned") throw new Error("Unknown message deletion refusal")
            const error: RemoteError = record.reason === "read"
              ? { code: "message_read", message: "YCoding has already read this message." }
              : { code: "message_not_owned", message: "You can only delete your own messages." }
            entry.resolve({ status: "failed", error })
            continue
          }
          const error: RequestFailure = {
            code: record.code ?? (
              entry.operation === "session.deleteMessage" &&
                decision.payload.typeName === "ycoding.v5.InvalidRequestError" && record.kind === "subagent_read_only"
                ? "subagent_read_only"
                : entry.operation === "event.unsubscribe" && decision.payload.typeName === "ycoding.v5.InvalidRequestError" && record.kind === "not_found"
                  ? "not_found"
                  : failureCode(decision.payload.typeName, record.kind)
            ),
            message: record.message ?? record._tag ?? "The device rejected the request",
          }
          entry.resolve(decision.payload.typeName === Connector_ErrorSchema.typeName && error.code === "outcome_unknown"
            ? { status: "unknown", error } : { status: "failed", error })
          continue
        }
        if (entry.operation === "session.attachment.read") {
          const delivery = completed.find((delivery) => delivery.start.requestId === decision.requestID)
          const asset = delivery && takeAsset(value.connection, delivery, value.assets)
          if (!asset) {
            if (delivery) value.connection.releaseBulk(delivery.transferID)
            entry.resolve({ status: "failed", error: { code: "internal_error", message: delivery ? "The browser attachment budget is full" : "The attachment result had no body" } })
            continue
          }
          const content: RemoteAsset = { ...asset, mime: decodeLossless(asset.metadata.mime!) }
          entry.resolve({
            status: "ok",
            value: content,
          })
          continue
        }
        const fields = result as Record<string, unknown>
        if (entry.operation === "session.log" || entry.operation === "event.subscribe") {
          const subscriptionID = fields.subscription_id
          if (typeof subscriptionID !== "string" || entry.scope.target.case !== "session") throw new Error("Missing subscription identity")
          const sessionID = entry.scope.target.value
          const isLog = entry.operation === "session.log"
          process(value, value.connection.acceptSubscription(
            decision.requestID, subscriptionID, entry.scope, now(), "receive", isLog ? entry.admission?.sourceEpoch : undefined,
          ))
          if (!currentOwner(value)) return
          const abandoned = entry.cleanupDeadline !== undefined || (entry.deadline !== undefined && now() >= entry.deadline)
          if (isLog) {
            entry.logID = subscriptionID
            value.pending.delete(decision.requestID)
            value.logs.set(subscriptionID, { entry, synced: false, executionBytes: 0, bytes: 0, recall: [], lifecycle: [] })
            if (!abandoned) continue
          } else {
            const subscription: EventSubscription = {
              sessionID, id: subscriptionID, admission: entry.admission!,
              hydration: "active", withdrawals: 0, ended: false, retired: abandoned,
            }
            value.liveByID.set(subscriptionID, subscription)
            if (!abandoned) value.connection.beginHydration(subscriptionID)
            if (!abandoned && !entry.superseded) {
              value.subscriptions.set(sessionID, subscription)
              if (subscription.admission.sourceEpoch) completeHydration(value, subscription, subscription.admission.sourceEpoch)
            }
          }
          if (abandoned) {
            entry.cleanupDeadline ??= (entry.deadline ?? now()) + supervisedCleanupCapMs
            entry.resolve(streamTimedOut)
            scheduleSupervisedCleanup(value, sessionID, subscriptionID, false, entry.cleanupDeadline)
            continue
          }
        }
        if (entry.operation === "session.snapshot" && entry.admission && entry.scope.target.case === "session") {
          const sourceEpoch = wireField(fields.data, "sourceEpoch")
          const snapshotSession = wireField(wireField(fields.data, "session"), "id")
          const watermarkSession = wireField(wireField(fields.data, "watermark"), "aggregateID")
          const sessionID = entry.scope.target.value
          if (typeof sourceEpoch === "string" && sourceEpoch && (snapshotSession === undefined || snapshotSession === sessionID) &&
            (watermarkSession === undefined || watermarkSession === sessionID)) {
            const subscription = value.subscriptions.get(sessionID)
            if (subscription?.admission === entry.admission) completeHydration(value, subscription, sourceEpoch)
            else if (pendingAdmission(value, sessionID) === entry.admission) entry.admission.sourceEpoch = sourceEpoch
          }
        }
        entry.resolve({ status: "ok", value: result })
        continue
      }
      if (decision.type === "bulkComplete" && decision.metadata === undefined)
        value.connection.releaseBulk(decision.transferID)
    }
  }
  const pendingAdmission = (value: Owner, sessionID: string) => {
    for (const pending of value.pendingTrackSubs.values())
      if (!pending.superseded && pending.sessionID === sessionID) return pending.admission
    for (const pending of value.pending.values())
      if (pending.operation === "event.subscribe" && !pending.superseded && pending.scope.target.value === sessionID)
        return pending.admission
    return undefined
  }
  const rosterAdmission = (value: Owner, sessionID: string | undefined, at: number) => {
    if (!sessionID || value.subscriptions.has(sessionID) || pendingAdmission(value, sessionID)) return undefined
    const delay = clientFrameDelay(value.sentAt, at)
    if (delay > 0) return at + delay
    const available = normalFrameBudget - value.sentAt.length
    if (available > maxInFlight - 2 * reserve) return undefined
    const last = value.sentAt.at(-1)!
    const remaining = value.sentAt[0]! + WireLimit.RATE_WINDOW_MS - last
    const next = last + Math.ceil(remaining / (available + 1))
    return next > at ? next : undefined
  }
  const completeHydration = (value: Owner, subscription: EventSubscription, canonicalSourceEpoch: string) => {
    subscription.admission.sourceEpoch = canonicalSourceEpoch
    const invalidated = subscription.hydration === "invalidated"
    subscription.hydration = "idle"
    const trackSub = value.trackSubsByID.get(subscription.id)
    if (!trackSub) {
      process(value, value.connection.completeHydration(subscription.id, canonicalSourceEpoch, now()))
      return
    }
    const buffered = trackSub.buffered.splice(0)
    trackSub.bufferedBytes = 0
    if (invalidated) {
      handlers.onResync?.(trackSub.sessionID)
      return
    }
    for (const item of buffered) {
      if (!currentOwner(value) || value.subscriptions.get(trackSub.sessionID) !== trackSub.subscription) return
      if (item.sourceEpoch !== canonicalSourceEpoch) {
        trackSub.subscription.hydration = "invalidated"
        handlers.onResync?.(trackSub.sessionID)
        return
      }
      if (item.events.length > 0) handlers.onEvents?.(trackSub.sessionID, item.events)
    }
  }
  const removeTrackSub = (
    value: Owner,
    trackSub: TrackSub,
    options?: { readonly notify?: boolean; readonly detail?: RemoteSubscriptionLostDetail; readonly unsubscribe?: boolean },
  ) => {
    releaseTrackFragment(value, trackSub.moqRequestID)
    value.trackSubsByRequest.delete(trackSub.moqRequestID)
    value.trackSubsByID.delete(trackSub.id)
    value.liveByID.delete(trackSub.id)
    if (value.subscriptions.get(trackSub.sessionID) === trackSub.subscription)
      value.subscriptions.delete(trackSub.sessionID)
    trackSub.buffered.length = 0
    trackSub.bufferedBytes = 0
    if (options?.unsubscribe && value.carrier && value.socket.readyState === 1)
      write(value, value.carrier.unsubscribe(trackSub.moqRequestID))
    const shared = [...value.trackSubsByRequest.values()].some((other) => other.receiptID === trackSub.receiptID)
    if (trackSub.receiptID && !shared && value.connection.state !== "closed")
      process(value, value.connection.resetTrack(trackSub.receiptID, now()))
    trackSub.subscription.ended = true
    if (options?.notify && currentOwner(value) && !trackSub.subscription.withdrawals && !trackSub.subscription.retired)
      handlers.onSubscriptionLost?.(trackSub.sessionID, trackSub.id, options.detail)
  }
  const pendingWithdrawal = (value: Owner, id: string) => {
    for (const entry of value.pending.values()) if (entry.withdrawalID === id) return entry
    return undefined
  }
  const drainAdmissions = (value: Owner) => {
    let resume: number | undefined
    while (
      (value.queuedWithdrawals.size || value.queuedOrdinary.size || value.supervisedCleanups.size) &&
      value.connection.requestSlots > 0 &&
      currentOwner(value) &&
      value.socket.readyState === 1
    ) {
      const available = value.connection.normalQueueAvailable
      const lanes = new Set<string>()
      let ordinary: QueuedRequest | undefined
      let rank = Infinity
      const at = now()
      for (const item of value.queuedOrdinary) {
        const next = rosterAdmission(value, item.rosterSessionID, at)
        if (next !== undefined) {
          resume = next
          continue
        }
        const queueLane = !item.lane
          ? undefined
          : item.operation === "session.interrupt" || item.operation === "session.turn.interrupt"
            ? `interrupt:${item.lane}`
            : item.operation === "session.remove"
              ? `remove:${item.lane}`
              : independentSessionDecision(item.operation)
                ? `decision:${item.lane}`
                : item.lane
        if (queueLane && lanes.has(queueLane)) continue
        if (queueLane) lanes.add(queueLane)
        if (!hasRoom(value, item.operation, item.bytes) || waitingForSwitch(value, item.operation, item.lane)) continue
        const candidate = value.admissionTurns.rank(requestPriority(item.operation))
        if (candidate < rank) {
          rank = candidate
          ordinary = item
        }
      }
      const withdrawals = Array.from(value.queuedWithdrawals)
      const withdrawal = withdrawals.find((item) => hasRoom(value, item.operation, item.bytes) &&
        (!item.subscriptionID || !pendingWithdrawal(value, item.subscriptionID)))
      const cleanup = Array.from(value.supervisedCleanups.values()).find((item) =>
        item.waitingBytes !== undefined && item.waitingBytes <= available && !pendingWithdrawal(value, item.subscriptionID) &&
        !withdrawals.some((caller) => caller.subscriptionID === item.subscriptionID))
      if (ordinary && (value.ordinaryNext || (!cleanup && !withdrawal))) {
        value.ordinaryNext = false
        ordinary.start()
        if (ordinary.rosterSessionID) break
        continue
      }
      if (cleanup) {
        cleanup.waitingBytes = undefined
        const input = { sessionID: cleanup.sessionID, input: { subscription_id: cleanup.subscriptionID } }
        value.ordinaryNext = true
        void admitRequest(value, "event.unsubscribe", "event.unsubscribe", input, cleanup.deadline, true, now(),
          prepareRemoteRequest("event.unsubscribe", input), true)
        continue
      }
      if (!withdrawal) break
      value.ordinaryNext = true
      withdrawal.start()
    }
    return resume
  }
  const drain = (value: Owner) => {
    if (value.socket.readyState !== 1 || !value.carrier || !value.started) return undefined
    const carrier = value.carrier
    for (;;) {
      const resume = drainAdmissions(value)
      if (!currentOwner(value)) return undefined
      const prepared = value.connection.prepareHandoff(now())
      process(value, value.connection.takeDecisions())
      if (!prepared || !currentOwner(value)) return resume
      if (prepared.frame.body.case === "request") {
        const entry = value.pending.get(prepared.frame.body.value.requestId)
        if (entry?.deadline !== undefined && now() >= entry.deadline) {
          value.connection.abortPrepared(prepared)
          entry.expire(false)
          if (!currentOwner(value)) return undefined
          continue
        }
      }
      if (prepared.frame.ledger === LedgerClass.NORMAL) {
        const at = now()
        const delay = clientFrameDelay(value.sentAt, at)
        if (delay > 0) {
          value.connection.abortPrepared(prepared)
          return at + delay
        }
      }
      if (!value.connection.reservation.reserve(prepared.reservedBytes)) {
        value.connection.abortPrepared(prepared)
        process(value, value.connection.close(FailureCategory.LIMIT))
        return undefined
      }
      try {
        const bytes = encodeStrict(FrameSchema, prepared.frame)
        process(value, value.connection.handoff(prepared, bytes.byteLength, now()))
        if (!currentOwner(value)) return undefined
        if (
          prepared.frame.ledger === LedgerClass.NORMAL &&
          prepared.frame.body.case !== "hello" &&
          prepared.frame.body.case !== "ready"
        )
          value.sentAt.push(now())
        if (prepared.frame.body.case === "request") value.pending.get(prepared.frame.body.value.requestId)?.transmit()
        if (prepared.frame.body.case === "control" && prepared.frame.body.value.kind.case === "ping") {
          const at = now()
          value.ping = { id: prepared.frame.body.value.kind.value.id, at, windowAt: at }
          startProbe(value)
        }
        write(value, carrier.send(bytes))
        if (!currentOwner(value)) return undefined
      } finally {
        value.connection.reservation.release(prepared.reservedBytes)
      }
    }
  }
  const readBulk = async (value: Owner, declaration: Extract<Decision, { type: "httpBulkStart" }>, bulk: NonNullable<Pending["bulk"]>) => {
    const signal = bulk.controller.signal
    const apply = (decisions: Decision[]) => {
      process(value, decisions)
      pump(value)
    }
    try {
      if (bulk.kind === "moq") {
        await readMoqBulk(value.connection, declaration, new URL(bulk.path, options.url), {
          now, apply, signal, createSocket: options.createAttachmentSocket,
        })
        return
      }
      const { fetch: send } = bulk
      const response = await send(`${bulk.path}?${httpBulkQuery(value.connection, declaration)}`, {
        credentials: "same-origin", mode: "same-origin", redirect: "error", cache: "no-store", signal,
      })
      if (signal.aborted) {
        await response.body?.cancel(signal.reason)
        return
      }
      await readHttpBulk(value.connection, declaration, response, { now, apply, signal })
    } catch {
      if (currentOwner(value) && !signal.aborted) apply(value.connection.cancelTransfer(declaration.start.transferId, now()))
    }
  }
  const pendingProbeAt = (value: Owner) => {
    if (visibility?.hidden || value.ping || pingInterval() <= 1_000) return Infinity
    for (const entry of value.pending.values()) {
      if (entry.sent) return Math.max(value.lastInboundAt, value.lastWakeProbeAt ?? -Infinity) + 1_000
    }
    return Infinity
  }
  const pump = (value: Owner) => {
    if (!currentOwner(value)) return
    if (value.socket.readyState >= 2) {
      end(value, noCloseCode, "The relay connection dropped.", { initiator: "transport", reason: "DROPPED" })
      return
    }
    const paced = drain(value)
    if (!currentOwner(value)) return
    const at = Math.min(paced ?? Infinity, value.connection.nextDeadline() ?? Infinity, pendingProbeAt(value))
    if (value.tick?.at === at) return
    value.tick?.cancel()
    value.tick = undefined
    if (!Number.isFinite(at)) return
    const cancel = schedule(() => {
      if (!currentOwner(value) || value.tick?.cancel !== cancel) return
      value.tick = undefined
      advance(value)
    }, Math.max(1, Math.ceil(at - now())))
    value.tick = { at, cancel }
  }
  const advance = (value: Owner) => {
    if (!currentOwner(value)) return
    const at = now()
    process(value, value.connection.advance(at))
    if (at >= pendingProbeAt(value)) probeQuietLink(value)
    if (currentOwner(value)) pump(value)
  }
  const acceptInput = (value: Owner) => {
    if (!currentOwner(value)) return false
    const at = now()
    if (value.tick && at >= value.tick.at) process(value, value.connection.advance(at))
    return currentOwner(value)
  }
  const enqueuePriority = (value: Owner) => {
    const body: Frame["body"] = {
      case: "control",
      value: create(ControlSchema, {
        kind: {
          case: "priority",
          value: { mode: priority === "interactive" ? PriorityMode.INTERACTIVE : PriorityMode.BACKGROUND },
        },
      }),
    }
    process(value, value.connection.enqueue(body, frameReservation(body), now()))
    pump(value)
  }
  const setPriority = (mode: "interactive" | "background") => {
    if (priority === mode) return
    priority = mode
    if (owner && current.kind === "open") enqueuePriority(owner)
  }
  const startProbe = (value: Owner, restored = false) => {
    if (!currentOwner(value)) return
    value.cancelProbe?.()
    value.cancelProbe = undefined
    if (!value.ping || visibility?.hidden) return
    if (restored) value.ping.windowAt = now()
    const deadline = value.ping.windowAt + pongTimeout + Math.min(500, pongTimeout)
    const cancel = schedule(() => {
      if (!currentOwner(value) || visibility?.hidden || value.cancelProbe !== cancel) return
      end(value, 4000, "Relay heartbeat timed out", { initiator: "client", reason: "HEARTBEAT" })
    }, Math.max(0, Math.min(pongTimeout, deadline - now())))
    value.cancelProbe = cancel
  }
  const probeQuietLink = (value: Owner) => {
    if (!currentOwner(value) || visibility?.hidden || value.ping) return false
    const threshold = Math.min(1_000, Math.floor(pingInterval() / 4))
    const at = now()
    if (at - value.lastInboundAt < threshold) return false
    if (value.lastWakeProbeAt !== undefined && at - value.lastWakeProbeAt < threshold) return false
    value.lastWakeProbeAt = at
    process(value, value.connection.probeNow(at))
    return true
  }
  const followVisibility = () => {
    const value = owner
    if (value && currentOwner(value)) value.connection.setIdlePingInterval(pingInterval())
    if (value && currentOwner(value) && visibility?.hidden) {
      value.cancelProbe?.()
      value.cancelProbe = undefined
    }
    if (!visibility?.hidden) resume()
    setPriority(visibility?.hidden ? "background" : "interactive")
  }
  const suspend = () => {
    if (!offline() || closedByUs) return
    cancelReconnect?.()
    cancelReconnect = undefined
    if (owner) end(owner, noCloseCode, "Network offline", { initiator: "transport", reason: "OFFLINE" })
  }
  const resume = (event?: Event) => {
    if (closedByUs || offline()) return
    if (owner === undefined && current.kind === "reconnecting") {
      if (now() < conflictUntil) {
        if (!cancelReconnect) cancelReconnect = schedule(connect, Math.ceil(conflictUntil - now()))
        return
      }
      connect()
      return
    }
    const value = owner
    if (value && !visibility?.hidden) {
      advance(value)
      if (!currentOwner(value)) return
      if (!value.ping) {
        if (!probeQuietLink(value)) return
        pump(value)
        if (!currentOwner(value)) return
        const refreshed: Owner = value
        if (refreshed.ping && event) refreshed.ping.restored = true
        return
      }
      if (value.cancelProbe && (!event || value.ping.restored)) return
      if (event) value.ping.restored = true
      startProbe(value, true)
    }
  }
  const connect = () => {
    if (owner || current.kind === "connecting" || now() < conflictUntil) return
    closedByUs = false
    cancelReconnect?.()
    cancelReconnect = undefined
    visibility?.addEventListener("visibilitychange", followVisibility)
    network?.addEventListener("online", resume)
    network?.addEventListener("offline", suspend)
    network?.addEventListener("pageshow", resume)
    networkChanges?.addEventListener("change", resume)
    if (offline()) {
      publish({ kind: "reconnecting", attempt, delayMs: 0 })
      return
    }
    const connecting: RemoteTransportStatus = { kind: "connecting", attempt }
    publish(connecting)
    if (!currentStatus(connecting)) return
    reportConnection({ phase: "connecting", attempt })
    if (!currentStatus(connecting)) return
    let socket: WebSocket
    try {
      socket = (options.createSocket ?? ((url, protocol) => new WebSocket(url, protocol)))(options.url, MOQ_SUBPROTOCOL)
    } catch {
      if (!currentStatus(connecting)) return
      reportConnection({ phase: "closed", initiator: "transport", code: noCloseCode, reason: "SOCKET_ERROR", established: false })
      if (currentStatus(connecting)) disconnected(noCloseCode, "The relay connection failed")
      return
    }
    if (!currentStatus(connecting)) return socket.close()
    socket.binaryType = "arraybuffer"
    const value: Owner = {
      socket,
      connection: new Connection({
        role: PeerRole.REMOTE_CLIENT,
        peer: PeerRole.RELAY,
        operations: remoteDescriptors,
        eventTypes: [...remoteEventTypes, IndexNoticeSchema.typeName],
        now: now(),
        budgets: { pendingRequests: maxInFlight, pingIntervalMs: pingInterval() },
        transferAbort: true,
      }),
      pending: new Map(),
      resendFences: new Set(),
      queuedWithdrawals: new Set(),
      queuedOrdinary: new Set(),
      admissionTurns: new RequestTurns(),
      waitingBytes: new ReservationBudget(WireLimit.NORMAL_QUEUE_BYTES),
      ordinaryNext: false,
      supervisedCleanups: new Map(),
      logs: new Map(),
      logBytes: new ReservationBudget(WireLimit.EVENT_QUEUE_BYTES),
      subscriptions: new Map(),
      liveByID: new Map(),
      pendingTrackSubs: new Map(),
      trackSubsByRequest: new Map(),
      trackSubsByID: new Map(),
      sentAt: [],
      assets: new ReservationBudget(32 * 1024 * 1024),
      trackFragments: new Map(),
      trackFragmentBudget: new ReservationBudget(WireLimit.BULK_MESSAGE_BYTES),
      indexRetries: 0,
      indexStopped: false,
      indexNeedsResync: false,
      started: false,
      outbox: [],
      writing: false,
      active: true,
      startedAt: now(),
      lastInboundAt: now(),
    }
    owner = value
    const opened = () => {
      if (value.carrier || !acceptInput(value)) return
      if (socket.protocol !== MOQ_SUBPROTOCOL) {
        end(value, 1002, "The relay did not select the MoQ subprotocol", { initiator: "client", reason: "SUBPROTOCOL" })
        return
      }
      value.carrier = MoqCarrier.create({
        side: "initiator",
        maxIncomingFrameBytes: WireLimit.SERVER_FRAME_BYTES,
        mode: "auto",
      })
      value.voice = createVoiceChannel(
        value.carrier,
        (records) => write(value, records),
        () => value.outbox.reduce((total, item) => total + item.length, socket.bufferedAmount ?? 0),
        schedule,
      )
      write(value, value.carrier.start())
    }
    const receiveTrackSubscribeEvent = (trackEvent: MoqTrackEvent) => {
      if (trackEvent.track.startsWith("voice/")) return value.voice?.event(trackEvent)
      if (trackEvent.track === "index") {
        if (value.indexRequestID === undefined || trackEvent.requestID !== value.indexRequestID) return
        if (trackEvent.type === "subscribeOk") {
          if (value.indexNeedsResync) {
            value.indexNeedsResync = false
            handlers.onSessions?.()
            handlers.onIndexResumed?.()
          }
          return
        }
        if (trackEvent.type === "subscribeError") {
          const retryable =
            trackEvent.code !== MOQ_REQUEST_ERROR_UNAUTHORIZED &&
            trackEvent.code !== MOQ_REQUEST_ERROR_NOT_SUPPORTED &&
            (trackEvent.code !== MOQ_REQUEST_ERROR_DOES_NOT_EXIST || agentReasons.has(trackEvent.reason))
          resetIndex(value, false, trackEvent.requestID, retryable)
        }
        return
      }
      const pending = value.pendingTrackSubs.get(trackEvent.requestID)
      if (!pending) return
      if (pending.deadline !== undefined && now() >= pending.deadline) return pending.expire()
      value.pendingTrackSubs.delete(trackEvent.requestID)
      pending.cleanup()
      if (trackEvent.type === "subscribeOk") {
        const subscription: EventSubscription = {
          sessionID: pending.sessionID,
          id: pending.id,
          admission: pending.admission,
          hydration: "active",
          withdrawals: 0,
          ended: false,
          retired: false,
        }
        const trackSub: TrackSub = {
          moqRequestID: trackEvent.requestID,
          track: pending.track,
          id: pending.id,
          sessionID: pending.sessionID,
          subscription,
          buffered: [],
          bufferedBytes: 0,
        }
        value.liveByID.set(subscription.id, subscription)
        value.trackSubsByRequest.set(trackEvent.requestID, trackSub)
        value.trackSubsByID.set(trackSub.id, trackSub)
        if (!pending.superseded) {
          value.subscriptions.set(pending.sessionID, subscription)
          if (pending.admission.sourceEpoch) completeHydration(value, subscription, pending.admission.sourceEpoch)
        }
        pending.resolve({ status: "ok", value: { subscription_id: pending.id } })
        return
      }
      if (trackEvent.type === "subscribeError") {
        const code: RemoteError["code"] =
          trackEvent.code === MOQ_REQUEST_ERROR_UNAUTHORIZED
            ? "unauthorized"
            : trackEvent.code === MOQ_REQUEST_ERROR_DOES_NOT_EXIST
              ? agentReasons.has(trackEvent.reason) ? "agent_unavailable" : "not_found"
              : "internal_error"
        pending.resolve({
          status: "failed",
          error: { code, message: trackEvent.reason || "Track subscription rejected" },
        })
      }
    }
    const receiveTrackLifecycleEvent = (trackEvent: MoqTrackEvent) => {
      value.lastInboundAt = now()
      if (trackEvent.track.startsWith("voice/")) return value.voice?.event(trackEvent)
      if (trackEvent.track === "index") {
        if (value.indexRequestID === undefined || trackEvent.requestID !== value.indexRequestID) return
        if (trackEvent.type === "publishDone") {
          releaseTrackFragment(value, trackEvent.requestID)
          resetIndex(value, false, trackEvent.requestID, trackEvent.code !== MOQ_PUBLISH_DONE_UNAUTHORIZED)
          return
        }
        if (trackEvent.type === "trackFailed" || (trackEvent.type === "subgroupReset" && trackEvent.subgroup === 0)) {
          releaseTrackFragment(value, trackEvent.requestID)
          resetIndex(value, true, trackEvent.requestID, true)
        }
        return
      }
      if (trackEvent.type === "publishDone" || trackEvent.type === "trackFailed" ||
          (trackEvent.type === "subgroupReset" && trackEvent.subgroup === 0))
        releaseTrackFragment(value, trackEvent.requestID)
      if ((trackEvent.type === "subgroupReset" || trackEvent.type === "subgroupEnded") && trackEvent.subgroup >= 1)
        return
      if (trackEvent.type === "publishDone") {
        const trackSub = value.trackSubsByRequest.get(trackEvent.requestID)
        if (!trackSub) return
        removeTrackSub(value, trackSub, {
          notify: true,
          detail: { code: trackEvent.code, ...(trackEvent.reason ? { reason: trackEvent.reason } : {}) },
        })
        return
      }
      if (trackEvent.type === "trackFailed" || (trackEvent.type === "subgroupReset" && trackEvent.subgroup === 0)) {
        const trackSub = value.trackSubsByRequest.get(trackEvent.requestID)
        if (!trackSub) return
        removeTrackSub(value, trackSub, {
          notify: true,
          unsubscribe: true,
          detail: trackEvent.code === undefined ? { reason: "track_failed" } : { code: trackEvent.code, reason: "track_failed" },
        })
      }
    }
    const receiveTrackFrame = (trackFrame: MoqTrackFrame) => {
      if (!currentOwner(value)) return
      value.lastInboundAt = now()
      if (trackFrame.track.startsWith("voice/")) return value.voice?.frame(trackFrame)
      const trackSub = value.trackSubsByRequest.get(trackFrame.requestID)
      const isIndex = trackFrame.track === "index"
      if (isIndex) {
        if (value.indexRequestID === undefined || trackFrame.requestID !== value.indexRequestID) return
      } else if (!trackSub) {
        return
      }
      let decoded: Frame
      try {
        decoded = decodeCompatible(FrameSchema, trackFrame.bytes)
      } catch {
        if (trackFrame.subgroup === 0) {
          if (isIndex) {
            releaseTrackFragment(value, trackFrame.requestID)
            resetIndex(value, true, trackFrame.requestID, true)
          } else if (trackSub) {
            removeTrackSub(value, trackSub, { notify: true, unsubscribe: true, detail: { reason: "malformed_track_frame" } })
          }
        }
        return
      }
      if (decoded.body.case === "eventBatch") {
        const incoming = decoded.body.value
        const reliable = trackFrame.subgroup === 0
        const keyed = incoming.subscriptionId.startsWith("delivery:")
        const receiptID = keyed ? incoming.subscriptionId : trackFrame.track
        const acknowledge = () => {
          if (!reliable || !currentOwner(value)) return
          if (isIndex) {
            if (value.indexRequestID !== trackFrame.requestID) return
            value.indexReceiptID = receiptID
            value.indexThrough = decoded.deliveryOrdinal
          } else if (trackSub) {
            if (value.trackSubsByRequest.get(trackFrame.requestID) !== trackSub) return
            trackSub.receiptID = receiptID
            trackSub.through = decoded.deliveryOrdinal
          }
          process(value, value.connection.consumeTrack(
            receiptID, LedgerClass.EVENT, decoded.deliveryOrdinal, now(), trackFrame.bytes.byteLength,
          ))
        }
        let assembled: ReturnType<typeof assembleTrackBatch>
        try {
          const revision: number = WireLimit.REVISION
          if (decoded.revision !== revision || decoded.ledger !== LedgerClass.EVENT) throw new Error("invalid event envelope")
          if (reliable) {
            const through = isIndex ? (value.indexThrough ?? 0n) : (trackSub?.through ?? 0n)
            const expectedReceipt = isIndex ? value.indexReceiptID : trackSub?.receiptID
            const wireID = trackFrame.wireRequestID ?? trackFrame.requestID
            if (decoded.deliveryOrdinal <= through || (expectedReceipt && expectedReceipt !== receiptID))
              throw new Error("event receipt changed")
            if (keyed && (receiptID !== "delivery:" + wireID || decoded.connectionEpoch !== value.connection.connectionEpoch ||
              !incoming.sourceEpoch || decoded.deliveryOrdinal !== through + 1n)) throw new Error("event delivery gap")
          }
          if ((isIndex && incoming.scope?.target.case !== "machine") ||
            (!isIndex && (!trackSub || incoming.scope?.target.case !== "session" ||
              incoming.scope.target.value !== trackSub.sessionID))) throw new Error("event track scope changed")
          if (keyed && reliable && !value.connection.admitDynamicEvent(receiptID, decoded.deliveryOrdinal, trackFrame.bytes.byteLength))
            throw new Error("event delivery window exceeded")
          if (keyed && reliable) {
            if (isIndex) value.indexReceiptID = receiptID
            else if (trackSub) trackSub.receiptID = receiptID
          }
          assembled = trackFrame.subgroup === 0
            ? assembleTrackBatch(value, trackFrame.requestID, incoming)
            : { batch: incoming, bytes: 0 }
        } catch {
          if (!reliable) return
          releaseTrackFragment(value, trackFrame.requestID)
          if (isIndex)
            resetIndex(value, true, trackFrame.requestID, true)
          else if (trackSub)
            removeTrackSub(value, trackSub, { notify: true, unsubscribe: true, detail: { reason: "invalid_event_fragment" } })
          return
        }
        if (!assembled) return acknowledge()
        const batch = assembled.batch
        const eventBytes = assembled.bytes || trackFrame.bytes.byteLength
        if (isIndex) {
          let notices: unknown[]
          try {
            notices = batch.events.flatMap((record) => {
              if (!record.event) throw new Error("missing index event")
              if (record.event.typeName !== IndexNoticeSchema.typeName) return []
              const notice = decodeCompatible(IndexNoticeSchema, record.event.payload)
              return [readWireMessage(IndexNoticeSchema, notice)]
            })
          } catch {
            if (!reliable) return
            releaseTrackFragment(value, trackFrame.requestID)
            resetIndex(value, true, trackFrame.requestID, true)
            return
          }
          if (notices.length > 0) {
            value.indexRetries = 0
            if (value.indexNeedsResync) {
              value.indexNeedsResync = false
              handlers.onSessions?.()
              handlers.onIndexResumed?.()
            }
            handlers.onIndexNotices?.(notices)
          }
        }
        if (!isIndex && batch.scope?.target.case !== "machine" && trackSub) {
          let events: unknown[]
          try {
            events = batch.events.map((record) => {
              const item = decodeRemoteEvent(record.event!)
              const event = readWireMessage(
                item.$typeName === PublicEventSchema.typeName ? PublicEventSchema : SessionLogItemSchema,
                item,
              )
              if (!matchesSession(trackSub.sessionID, record, event)) throw new Error("Invalid event aggregate")
              return event
            })
          } catch {
            if (!reliable) return
            removeTrackSub(value, trackSub, {
              notify: true,
              unsubscribe: true,
              detail: { reason: "malformed_track_event" },
            })
            return
          }
          if (trackSub.subscription.hydration === "active") {
            const budgets = value.connection.budgets
            if (trackSub.bufferedBytes + eventBytes > budgets.eventQueueBytes || trackSub.buffered.length >= budgets.eventQueueCount) {
              trackSub.buffered.length = 0
              trackSub.bufferedBytes = 0
              trackSub.subscription.hydration = "invalidated"
              handlers.onResync?.(trackSub.sessionID)
            }
            if (trackSub.subscription.hydration === "active") {
              trackSub.buffered.push({ sourceEpoch: batch.sourceEpoch, events })
              trackSub.bufferedBytes += eventBytes
            }
          }
          if (trackSub.subscription.hydration === "idle") {
            const epoch = trackSub.subscription.admission.sourceEpoch
            if (epoch && batch.sourceEpoch && batch.sourceEpoch !== epoch) {
              trackSub.subscription.hydration = "invalidated"
              handlers.onResync?.(trackSub.sessionID)
            }
            if (trackSub.subscription.hydration === "idle" && events.length > 0)
              handlers.onEvents?.(trackSub.sessionID, events)
          }
        }
        acknowledge()
      }
      if (decoded.body.case !== "eventBatch" && trackFrame.subgroup === 0 && currentOwner(value)) {
        if (isIndex) {
          releaseTrackFragment(value, trackFrame.requestID)
          resetIndex(value, true, trackFrame.requestID, true)
        } else if (trackSub) {
          removeTrackSub(value, trackSub, { notify: true, unsubscribe: true, detail: { reason: "stream_ended" } })
        }
      }
    }
    const receiveFrame = (bytes: Uint8Array) => {
      const incoming = receiveBinary(value.connection, bytes, now())
      if (incoming.frame) value.lastInboundAt = now()
      if (
        incoming.frame?.body.case === "control" &&
        incoming.frame.body.value.kind.case === "pong" &&
        value.ping?.id === incoming.frame.body.value.kind.value.id
      ) {
        const rtt = Math.max(0, now() - value.ping.at)
        value.rtt = value.rtt === undefined ? rtt : 0.3 * rtt + 0.7 * value.rtt
        value.ping = undefined
        if (current.kind === "open") publish({ kind: "open", rttMs: Math.round(value.rtt) })
      }
      if (incoming.frame) startProbe(value)
      process(value, incoming.decisions)
      if (
        incoming.frame?.ledger === LedgerClass.NORMAL &&
        ["request", "result", "control"].includes(incoming.frame.body.case ?? "") &&
        !incoming.decisions.some(
          (decision) => decision.type === "assetMetadata" || decision.type === "resync" || decision.type === "dropped",
        )
      )
        process(value, value.connection.consume(LedgerClass.NORMAL, incoming.frame.deliveryOrdinal, now()))
    }
    const received = (event: MessageEvent) => {
      if (!value.carrier || !currentOwner(value)) return
      if (!(event.data instanceof ArrayBuffer)) {
        process(value, value.connection.close(FailureCategory.MALFORMED))
        return
      }
      try {
        const incoming = value.carrier.receive(new Uint8Array(event.data))
        write(value, incoming.send)
        if (!currentOwner(value)) return
        if (incoming.ready && !value.started) {
          value.moqMode = incoming.mode ?? value.carrier.mode ?? "legacy"
          value.connection.setTracks(value.moqMode === "tracks")
          value.started = true
          process(value, value.connection.start(now()))
        }
        for (const bytes of incoming.frames) if (currentOwner(value)) receiveFrame(bytes)
        for (const trackEvent of incoming.events)
          if (currentOwner(value) && (trackEvent.type === "subscribeOk" || trackEvent.type === "subscribeError"))
            receiveTrackSubscribeEvent(trackEvent)
        for (const trackFrame of incoming.trackFrames) if (currentOwner(value)) receiveTrackFrame(trackFrame)
        for (const trackEvent of incoming.events)
          if (currentOwner(value) && trackEvent.type !== "subscribeOk" && trackEvent.type !== "subscribeError")
            receiveTrackLifecycleEvent(trackEvent)
        if (incoming.failure && currentOwner(value))
          process(
            value,
            value.connection.close(incoming.failure === "limit" ? FailureCategory.LIMIT : FailureCategory.MALFORMED),
          )
        if (incoming.close && currentOwner(value)) {
          const code = incoming.close.code ?? noCloseCode
          const reason = incoming.close.reason
          const timeout =
            (code === 1008 && reason === "INCOMPATIBLE:handshake-timeout") ||
            (code === 1002 && (reason === "LIMIT:heartbeat-timeout" || reason === "LIMIT:delivery-timeout"))
          end(
            value,
            code,
            reason || "The relay connection dropped.",
            { initiator: "relay", reason: timeout ? "TIMEOUT" : reason ? closeLabel(reason) : "NONE" },
            timeout,
          )
        }
        pump(value)
      } catch {
        const code = value.connection.state === "established" ? 1002 : 1008
        end(value, code, "MALFORMED", { initiator: "client", reason: "DECODE" })
      }
    }
    const closed = () => end(value, noCloseCode, "The relay connection dropped.", { initiator: "transport", reason: "DROPPED" })
    const errored = () => {
      end(value, 1006, "The relay connection failed", { initiator: "transport", reason: "SOCKET_ERROR" })
    }
    socket.addEventListener("open", opened)
    socket.addEventListener("message", received)
    socket.addEventListener("close", closed)
    socket.addEventListener("error", errored)
    value.remove = () => {
      socket.removeEventListener("open", opened)
      socket.removeEventListener("message", received)
      socket.removeEventListener("close", closed)
      socket.removeEventListener("error", errored)
    }
    pump(value)
  }
  const subscriptionOwner = (value: Owner, subscriptionID: string) =>
    value.liveByID.get(subscriptionID) ?? value.logs.get(subscriptionID)
  const finishCleanup = (value: Owner, subscriptionID: string) => {
    value.supervisedCleanups.get(subscriptionID)?.cancelTimer?.()
    value.supervisedCleanups.delete(subscriptionID)
    const done: RemoteRequestOutcome = { status: "ok", value: { data: {} } }
    for (const queued of value.queuedWithdrawals)
      if (queued.subscriptionID === subscriptionID) queued.finish(done)
    for (const [id, entry] of value.pending) {
      if (entry.withdrawalID !== subscriptionID || (entry.sent && !entry.supervised && !entry.cleanupDeadline)) continue
      value.pending.delete(id)
      process(value, value.connection.cancel(id, now()))
      entry.resolve(done)
    }
  }
  const enqueueRequest = (
    value: Owner,
    requestedOperation: string,
    operation: string,
    input: RemoteTransportRequest,
    deadline: number | undefined,
    started: number,
    prepared: ReturnType<typeof prepareRemoteRequest>,
    rosterSessionID?: string,
  ): Promise<RemoteRequestOutcome> => {
    const withdrawing = operation === "event.unsubscribe"
    const subscriptionID = withdrawing && typeof input.input?.subscription_id === "string" ? input.input.subscription_id : undefined
    const queue = withdrawing ? value.queuedWithdrawals : value.queuedOrdinary
    const bytes = prepared.payload.byteLength + 512
    const slots = headroom(operation)
    const full = withdrawing ? queue.size >= value.connection.budgets.subscriptions * 2 : !hasSlot(maxInFlight - queue.size, queue, operation)
    if (full || bytes + slots * 1024 > value.waitingBytes.limit - value.waitingBytes.used ||
      !value.waitingBytes.reserve(bytes))
      return Promise.resolve({ status: "unavailable", reason: "in-flight-limit" })
    return new Promise((resolve) => {
      const remove = () => {
        queued.settled = true
        queued.cancelTimer?.()
        queued.cleanupAbort()
        queue.delete(queued)
        value.waitingBytes.release(bytes)
      }
      const finish = (result: RemoteRequestOutcome) => {
        if (queued.settled) return
        if (queued.lane && switches(operation)) refuseDependentSends(value, queued.lane, operation, queued)
        remove()
        const outcome = deadline !== undefined && now() >= deadline ? unsentTimedOut : result
        const totalMs = Math.max(0, Math.round(now() - started))
        reportTiming({
          operation: requestedOperation,
          outcome: outcome.status,
          ...(outcome.status === "unavailable" ? { reason: outcome.reason } : {}),
          queueMs: totalMs,
          totalMs,
          connection: value.connection.connectionEpoch,
        })
        resolve(outcome)
      }
      const onAbort = () => {
        if (queued.settled) return
        finish({ status: "unavailable", reason: "cancelled" })
        if (subscriptionID) scheduleSupervisedCleanup(value, input.sessionID, subscriptionID, false,
          Math.min(now(), deadline ?? Infinity) + supervisedCleanupCapMs)
        if ((queued.lane || rosterSessionID) && currentOwner(value)) pump(value)
      }
      const onTimeout = () => {
        if (queued.settled) return
        finish(unsentTimedOut)
        if (subscriptionID) scheduleSupervisedCleanup(value, input.sessionID, subscriptionID, false, (deadline ?? now()) + supervisedCleanupCapMs)
        if ((queued.lane || rosterSessionID) && currentOwner(value)) pump(value)
      }
      const queued: QueuedRequest = {
        operation,
        rosterSessionID,
        lane: prepared.codec.operation.mutation === MutationClass.MUTATION ? mutationLane(prepared.scope) ?? undefined : undefined,
        subscriptionID,
        bytes,
        stream: prepared.codec.operation.streaming === Streaming.EVENTS,
        settled: false,
        cleanupAbort: () => input.signal?.removeEventListener("abort", onAbort),
        start: () => {
          if (queued.settled) return
          if (input.signal?.aborted) {
            onAbort()
            return
          }
          if (deadline !== undefined && now() >= deadline) {
            onTimeout()
            return
          }
          if (!currentOwner(value) || value.socket.readyState !== 1) {
            finish({ status: "unavailable", reason: "connection-changed" })
            return
          }
          remove()
          value.admissionTurns.record(requestPriority(operation))
          void admitRequest(value, requestedOperation, operation, input, deadline, false, started, prepared, true).then(resolve)
        },
        finish,
      }
      queue.add(queued)
      if (deadline !== undefined) queued.cancelTimer = schedule(onTimeout, Math.max(0, deadline - now()))
      input.signal?.addEventListener("abort", onAbort, { once: true })
    })
  }
  const scheduleSupervisedCleanup = (
    value: Owner,
    sessionID: string | undefined,
    subscriptionID: string | undefined,
    transmitted = false,
    supervisorDeadline = now() + supervisedCleanupCapMs,
  ) => {
    if (
      !currentOwner(value) ||
      value.socket.readyState !== 1 ||
      !sessionID ||
      !subscriptionID ||
      !subscriptionOwner(value, subscriptionID) ||
      value.supervisedCleanups.has(subscriptionID)
    )
      return
    const record: SupervisedCleanup = {
      subscriptionID,
      sessionID,
      deadline: supervisorDeadline,
    }
    record.cancelTimer = schedule(() => {
      if (!currentOwner(value) || value.supervisedCleanups.get(subscriptionID) !== record) return
      value.supervisedCleanups.delete(subscriptionID)
      end(value, 4000, "CLEANUP_TIMEOUT", { initiator: "client", reason: "CLEANUP_TIMEOUT" }, true)
    }, Math.max(0, supervisorDeadline - now()))
    value.supervisedCleanups.set(subscriptionID, record)
    const pending = pendingWithdrawal(value, subscriptionID)
    if (transmitted || pending?.sent) return
    const input: RemoteTransportRequest = { sessionID, input: { subscription_id: subscriptionID } }
    const prepared = prepareRemoteRequest("event.unsubscribe", input)
    if (prepared.payload.byteLength + 512 > value.connection.normalFrameLimit) return
    if (pending || !value.connection.requestSlots || value.queuedWithdrawals.size || value.queuedOrdinary.size ||
      prepared.payload.byteLength + 512 > value.connection.normalQueueAvailable) {
      record.waitingBytes = prepared.payload.byteLength + 512
      return
    }
    void admitRequest(value, "event.unsubscribe", "event.unsubscribe", input, supervisorDeadline, true, now(), prepared)
  }
  const admitRequest = (
    value: Owner,
    requestedOperation: string,
    operation: string,
    input: RemoteTransportRequest,
    deadline: number | undefined,
    supervised: boolean,
    started: number,
    prepared: ReturnType<typeof prepareRemoteRequest>,
    deferPump = false,
  ): Promise<RemoteRequestOutcome> => {
    const subscriptionID = input.input?.subscription_id
    if (input.signal?.aborted) {
      if (!supervised) {
        const totalMs = Math.max(0, Math.round(now() - started))
        reportTiming({ operation: requestedOperation, outcome: "unavailable", reason: "cancelled", queueMs: totalMs, totalMs })
      }
      return Promise.resolve<RemoteRequestOutcome>({ status: "unavailable", reason: "cancelled" })
    }
    if (deadline !== undefined && now() >= deadline) {
      if (!supervised) {
        const totalMs = Math.max(0, Math.round(now() - started))
        reportTiming({ operation: requestedOperation, outcome: "failed", queueMs: totalMs, settlementMs: 0, totalMs })
      }
      return Promise.resolve(unsentTimedOut)
    }
    const trackWithdrawal = value.moqMode === "tracks" && operation === "event.unsubscribe" && typeof subscriptionID === "string" && subscriptionID.startsWith("track:")
    if (
      value.moqMode === "tracks" &&
      operation === "event.subscribe" &&
      prepared.scope.target.case === "session"
    ) {
      const carrier = value.carrier
      if (!carrier || value.socket.readyState !== 1) {
        if (!supervised) reportTiming({ operation: requestedOperation, outcome: "unavailable", reason: "not-connected", queueMs: 0, totalMs: 0 })
        return Promise.resolve<RemoteRequestOutcome>({ status: "unavailable", reason: "not-connected" })
      }
      const sessionID = prepared.scope.target.value
      const track = `session/${sessionID}/live`
      for (const existing of value.pendingTrackSubs.values())
        if (existing.sessionID === sessionID) existing.superseded = true
      for (const existing of value.pending.values())
        if (
          existing.operation === "event.subscribe" &&
          existing.scope.target.case === "session" &&
          existing.scope.target.value === sessionID
        )
          existing.superseded = true
      const started = now()
      const subscribed = carrier.subscribe(track, true)
      const id = `track:${subscribed.requestID}`
      return new Promise((resolve) => {
        let settled = false
        let cancelTimer = () => {}
        const finish = (outcome: RemoteRequestOutcome) => {
          if (settled) return
          settled = true
          cleanup()
          resolve(outcome)
          const totalMs = Math.max(0, Math.round(now() - started))
          if (!supervised)
            reportTiming({
              operation: requestedOperation,
              outcome: outcome.status,
              ...(outcome.status === "unavailable" ? { reason: outcome.reason } : {}),
              queueMs: 0,
              settlementMs: totalMs,
              totalMs,
            })
        }
        const onAbort = () => {
          if (settled || !currentOwner(value)) return
          value.pendingTrackSubs.delete(subscribed.requestID)
          if (currentOwner(value) && value.carrier && value.socket.readyState === 1)
            write(value, value.carrier.unsubscribe(subscribed.requestID))
          finish({ status: "unavailable", reason: "cancelled" })
          pump(value)
        }
        const cleanup = () => {
          cancelTimer()
          input.signal?.removeEventListener("abort", onAbort)
        }
        const expire = () => {
          if (settled || !currentOwner(value)) return
          value.pendingTrackSubs.delete(subscribed.requestID)
          if (value.carrier && value.socket.readyState === 1) write(value, value.carrier.unsubscribe(subscribed.requestID))
          finish(streamTimedOut)
          pump(value)
        }
        if (deadline !== undefined) cancelTimer = schedule(expire, Math.max(0, deadline - now()))
        value.pendingTrackSubs.set(subscribed.requestID, {
          deadline,
          expire,
          moqRequestID: subscribed.requestID,
          admission: {},
          track,
          sessionID,
          id,
          resolve: finish,
          cleanup,
          superseded: false,
        })
        input.signal?.addEventListener("abort", onAbort, { once: true })
        write(value, subscribed.send)
      })
    }
    if (trackWithdrawal) {
      const trackSub = value.trackSubsByID.get(subscriptionID)
      if (trackSub) {
        if (prepared.scope.target.case !== "session" || prepared.scope.target.value !== trackSub.sessionID)
          return Promise.resolve({ status: "failed", error: { code: "invalid_message", message: "The subscription belongs to another Session" } })
        trackSub.subscription.retired = true
        removeTrackSub(value, trackSub, { notify: false, unsubscribe: true })
        pump(value)
      }
      reportTiming({ operation: requestedOperation, outcome: "ok", queueMs: 0, settlementMs: 0, totalMs: 0 })
      return Promise.resolve<RemoteRequestOutcome>({ status: "ok", value: { data: {} } })
    }
    if (input.moqAttachment && operation !== "session.attachment.read") throw new Error("MoQ bulk is only available for attachment reads")
    const bulk: Pending["bulk"] = input.moqAttachment ? {
      kind: "moq", path: bulkPath(operation, input, input.moqAttachment.deviceID), controller: new AbortController(),
    } : input.httpBulk ? {
      kind: "http", path: bulkPath(operation, input, input.httpBulk.deviceID), fetch: input.httpBulk.fetch ?? fetch,
      controller: new AbortController(),
    } : undefined
    const head = operation === "session.snapshot" && input.input?.before === undefined && input.hydrateLive !== false
    const admission: Admission | undefined = operation === "event.subscribe" ? {}
      : (operation === "session.log" || head) && prepared.scope.target.case === "session"
        ? pendingAdmission(value, prepared.scope.target.value) ?? value.subscriptions.get(prepared.scope.target.value)?.admission
        : undefined
    const admitted = value.connection.request(
      prepared.codec.operation.operationId,
      prepared.scope,
      prepared.payload,
      prepared.payload.byteLength + 512,
      now(),
    )
    if (!admitted.requestID) {
      process(value, admitted.decisions)
      if (!deferPump) pump(value)
      return Promise.resolve({ status: "unavailable", reason: value.connection.state === "established" ? "request-limit" : "not-connected" })
    }
    const id = admitted.requestID
    if (bulk) value.connection.expectHttpBulk(id)
    return new Promise((resolve) => {
      const sessionID = prepared.scope.target.case === "session" ? prepared.scope.target.value : undefined
      // StreamEnd may arrive before the unsubscribe settles, including during cancellation.
      const targetID = operation === "event.unsubscribe" && typeof subscriptionID === "string" ? subscriptionID : undefined
      const target = targetID && subscriptionOwner(value, targetID)
      const withdrawal = target && "sessionID" in target && target.sessionID === sessionID ? target : undefined
      if (withdrawal) withdrawal.withdrawals++
      const stream = prepared.codec.operation.streaming === Streaming.EVENTS
      const mutation = prepared.codec.operation.mutation === MutationClass.MUTATION && !targetID
      let localDeadline = false
      const timeoutOutcome = (): RemoteRequestOutcome => {
        if (!entry.sent) return unsentTimedOut
        if (stream) return streamTimedOut
        if (mutation) return { status: "unknown", ...(localDeadline ? { localDeadline: true } : {}),
          error: { code: "outcome_unknown", message: "The transmitted request did not settle before its deadline" } }
        return readTimedOut
      }
      let transmitted: number | undefined
      let callerSettled = false
      const settleCaller = (outcome: RemoteRequestOutcome) => {
        if (callerSettled) return
        callerSettled = true
        input.signal?.removeEventListener("abort", abort)
        resolve(outcome)
        const totalMs = Math.max(0, Math.round(now() - started))
        const queueMs = Math.min(totalMs, Math.max(0, Math.round((transmitted ?? now()) - started)))
        if (!supervised)
          reportTiming({
            operation: requestedOperation,
            outcome: outcome.status,
            ...(outcome.status === "unavailable" ? { reason: outcome.reason } : {}),
            queueMs,
            ...(transmitted === undefined ? {} : { settlementMs: totalMs - queueMs }),
            totalMs,
            connection: value.connection.connectionEpoch,
            requestID: id,
          })
      }
      const stop = (outcome: RemoteRequestOutcome, repump = true) => {
        if (callerSettled || (entry.logID ? value.logs.get(entry.logID)?.entry !== entry : value.pending.get(id) !== entry)) return
        const ownsTarget = targetID && target && subscriptionOwner(value, targetID) === target
        const cleanupDeadline = Math.min(now(), deadline ?? Infinity) + supervisedCleanupCapMs
        if (entry.sent && !entry.logID && (stream || ownsTarget)) {
          entry.cancel()
          entry.superseded = true
          entry.cleanupDeadline = cleanupDeadline
          if (stream) {
            entry.cancel = schedule(() => {
              if (currentOwner(value) && value.pending.get(id) === entry)
                end(value, 4000, "CLEANUP_TIMEOUT", { initiator: "client", reason: "CLEANUP_TIMEOUT" }, true)
            }, Math.max(0, cleanupDeadline - now()))
          } else scheduleSupervisedCleanup(value, sessionID, targetID, true, entry.cleanupDeadline)
          settleCaller(outcome)
        } else {
          value.pending.delete(id)
          if (!entry.logID) process(value, value.connection.cancel(id, now()))
          if (entry.logID) entry.cleanupDeadline = cleanupDeadline
          entry.resolve(outcome)
          if (!supervised && (entry.logID || ownsTarget))
            scheduleSupervisedCleanup(value, sessionID, entry.logID ?? targetID, false, cleanupDeadline)
        }
        if (repump) pump(value)
      }
      const abort = () => stop(deadline !== undefined && now() >= deadline ? timeoutOutcome() : entry.sent
        ? { status: "unknown", error: { code: "outcome_unknown", message: "The transmitted request was cancelled before settlement" } }
        : { status: "unavailable", reason: "cancelled" })
      const expire = (repump = true) => {
        localDeadline = true
        stop(timeoutOutcome(), repump)
      }
      let settled = false
      const entry: Pending = {
        operation,
        deadline,
        timeoutOutcome,
        unreadableOutcome: mutation
          ? { status: "unknown", error: { code: "outcome_unknown", message: "The device's reply could not be read. Check the current state before repeating it." } }
          : { status: "failed", error: { code: "invalid_message", message: "The device's reply could not be read. Try again." } },
        expire,
        admission,
        supervised,
        withdrawalID: targetID,
        scope: prepared.scope,
        bulk,
        sent: false,
        cancel: () => {},
        resolve: (outcome) => {
          if (settled) return
          settled = true
          entry.cancel()
          value.pending.delete(id)
          const log = entry.logID && value.logs.get(entry.logID)
          if (log && log.entry === entry) {
            value.logBytes.release(log.bytes)
            log.bytes = 0
            log.execution = undefined
            log.executionBytes = 0
            log.recall.length = 0
            log.lifecycle.length = 0
          }
          bulk?.controller.abort()
          const expired = deadline !== undefined && now() >= deadline
          if (sessionID && switches(operation) && (expired || outcome.status !== "ok")) refuseDependentSends(value, sessionID, operation)
          // The peer can already have handed off events or StreamEnd before it reads our unsubscribe.
          // Its successful reply fences those deliveries on this ordered socket.
          if (targetID && target && subscriptionOwner(value, targetID) === target) {
            if (outcome.status === "ok" || (outcome.status === "failed" && outcome.error.code === "not_found")) {
              process(value, value.connection.releaseSubscription(targetID, now()))
              value.liveByID.delete(targetID)
              if ("entry" in target) value.logBytes.release(target.bytes)
              value.logs.delete(targetID)
              if (withdrawal && value.subscriptions.get(withdrawal.sessionID) === withdrawal) value.subscriptions.delete(withdrawal.sessionID)
              finishCleanup(value, targetID)
              if ("entry" in target) target.entry.resolve({ status: "unknown", error: { code: "outcome_unknown", message: "The log was withdrawn" } })
            } else if (expired && !supervised && entry.sent) scheduleSupervisedCleanup(value, sessionID, targetID, true, deadline + supervisedCleanupCapMs)
          }
          if (withdrawal) {
            withdrawal.withdrawals--
            if (outcome.status === "ok" || outcome.status === "unknown" || (outcome.status === "failed" && outcome.error.code === "not_found")) withdrawal.retired = true
            if (!supervised && withdrawal.ended && !withdrawal.withdrawals && !withdrawal.retired && !value.liveByID.has(withdrawal.id) && currentOwner(value))
              handlers.onSubscriptionLost?.(withdrawal.sessionID, withdrawal.id)
          }
          if (
            operation === "session.snapshot" &&
            admission && value.sourceEpoch &&
            prepared.scope.target.case === "session" &&
            outcome.status !== "ok" &&
            !input.signal?.aborted &&
            currentOwner(value) &&
            value.connection.state === "established"
          ) {
            const subscription = value.subscriptions.get(prepared.scope.target.value)
            if (subscription?.hydration === "active" && subscription.admission === admission)
              completeHydration(value, subscription, value.sourceEpoch)
            else if (pendingAdmission(value, prepared.scope.target.value) === admission)
              admission.sourceEpoch = value.sourceEpoch
          }
          settleCaller(expired && (targetID || entry.logID || outcome.status !== "ok") ? timeoutOutcome() : outcome)
        },
        transmit: () => {
          entry.sent = true
          const cleanup = targetID && value.supervisedCleanups.get(targetID)
          if (cleanup) cleanup.waitingBytes = undefined
          transmitted = now()
        },
      }
      if (operation === "event.subscribe" && prepared.scope.target.case === "session") {
        for (const pending of value.pending.values())
          if (pending.operation === operation && pending.scope.target.case === "session" &&
            pending.scope.target.value === prepared.scope.target.value) pending.superseded = true
      }
      value.pending.set(id, entry)
      if (!supervised && deadline !== undefined) entry.cancel = schedule(expire, Math.max(0, deadline - now()))
      input.signal?.addEventListener("abort", abort, { once: true })
      process(value, admitted.decisions)
      if (operation === "session.snapshot" && prepared.scope.target.case === "session") {
        const subscription = value.subscriptions.get(prepared.scope.target.value)
        if (subscription?.hydration === "invalidated" && subscription.admission === admission) {
          const trackSub = value.trackSubsByID.get(subscription.id)
          if (trackSub) {
            trackSub.buffered.length = 0
            trackSub.bufferedBytes = 0
            subscription.hydration = "active"
          }
          if (!trackSub) {
            value.connection.beginHydration(subscription.id)
            subscription.hydration = "active"
          }
        }
      }
      probeQuietLink(value)
      if (!deferPump) pump(value)
    })
  }
  const send = (requestedOperation: string, input: RemoteTransportRequest = {}, deadline?: number): Promise<RemoteRequestOutcome> => {
    const operation = requestedOperation === "session.message.delete" ? "session.deleteMessage" : requestedOperation
    const value = owner
    const unavailable = (reason: Extract<RemoteRequestOutcome, { status: "unavailable" }>["reason"]) => {
      reportTiming({ operation: requestedOperation, outcome: "unavailable", reason, queueMs: 0, totalMs: 0 })
      return Promise.resolve<RemoteRequestOutcome>({ status: "unavailable", reason })
    }
    if (input.signal?.aborted) return unavailable("cancelled")
    if (deadline !== undefined && now() >= deadline) {
      reportTiming({ operation: requestedOperation, outcome: "failed", queueMs: 0, settlementMs: 0, totalMs: 0 })
      return Promise.resolve(unsentTimedOut)
    }
    if (!value || current.kind !== "open" || !acceptInput(value)) return unavailable("not-connected")
    if (!remotePayloadCodecs.has(operation)) {
      reportTiming({ operation: requestedOperation, outcome: "failed", queueMs: 0, totalMs: 0 })
      return Promise.resolve({
        status: "failed",
        error: { code: "unknown_operation", message: "This operation is not available over the remote connection." },
      })
    }
    if (operation === "session.interrupt" && (!validRemoteInput(operation, input.input) ||
      (input.input?.expectedExecutionID !== undefined && !value.connection.hasMatchingContract))) {
      reportTiming({ operation: requestedOperation, outcome: "failed", queueMs: 0, totalMs: 0 })
      return Promise.resolve({
        status: "failed",
        error: { code: "invalid_message", message: "A verified stop requires a current run ID, signalOnly and a matching runtime." },
      })
    }
    if (
      (operation === "meeting.start" || operation === "meeting.control") &&
      !value.connection.hasMatchingContract &&
      (input.input?.capture_source !== undefined || input.input?.include_mic !== undefined || input.input?.action === "capture")
    ) {
      reportTiming({ operation: requestedOperation, outcome: "failed", queueMs: 0, totalMs: 0 })
      return Promise.resolve({
        status: "failed",
        error: { code: "invalid_message", message: "Meeting audio sharing requires a matching runtime. Update both before sharing." },
      })
    }
    const subscriptionID = input.input?.subscription_id
    if (operation === "event.subscribe" || operation === "session.log") {
      let subscriptions =
        value.liveByID.size +
        value.pendingTrackSubs.size +
        value.logs.size +
        (value.indexRequestID !== undefined ? 1 : 0)
      for (const pending of value.pending.values())
        if (pending.operation === "event.subscribe" || pending.operation === "session.log") subscriptions++
      for (const queued of value.queuedOrdinary) if (queued.stream) subscriptions++
      if (subscriptions >= value.connection.budgets.subscriptions) return unavailable("request-limit")
    }
    const trackWithdrawal = value.moqMode === "tracks" && operation === "event.unsubscribe" && typeof subscriptionID === "string" && subscriptionID.startsWith("track:")
    if (!trackWithdrawal && operation === "event.unsubscribe" && typeof subscriptionID === "string") {
      const live = value.liveByID.get(subscriptionID)
      const sessionID = live?.sessionID ?? value.logs.get(subscriptionID)?.entry.scope.target.value
      if (sessionID && input.sessionID !== sessionID)
        return Promise.resolve({ status: "failed", error: { code: "invalid_message", message: "The subscription belongs to another Session" } })
      if (live && live.hydration !== "idle" && value.sourceEpoch) {
        value.connection.beginHydration(subscriptionID)
        completeHydration(value, live, live.admission.sourceEpoch ?? value.sourceEpoch)
      }
    }
    const track = trackWithdrawal || (value.moqMode === "tracks" && operation === "event.subscribe")
    const started = now()
    const compatibleInput =
      !value.connection.hasMatchingContract && input.input !== undefined && operation.startsWith("meeting.")
        ? {
            ...input,
            input: Object.fromEntries(
              Object.entries(input.input).filter(
                ([key]) =>
                  !(
                    (operation === "meeting.capabilities" &&
                      (key === "include_voice_routes" || key === "includeVoiceRoutes")) ||
                    ((operation === "meeting.snapshot" || operation === "meeting.intelligence") &&
                      (key === "include_transcript_channels" || key === "includeTranscriptChannels"))
                  ),
              ),
            ),
          }
        : input
    const prepared = prepareRemoteRequest(operation, compatibleInput)
    const bytes = prepared.payload.byteLength + 512
    if (!track && bytes > value.connection.normalFrameLimit) return unavailable("request-limit")
    const withdrawing = operation === "event.unsubscribe" && typeof subscriptionID === "string" && pendingWithdrawal(value, subscriptionID)
    const blocked = waitingForSwitch(value, operation, input.sessionID)
    const rosterSessionID = input.signal && (operation === "session.subagent.list" || operation === "session.team.shell.list") ? input.sessionID : undefined
    const urgent = !withdrawing && requestPriority(operation) === "decision" && hasRoom(value, operation, bytes) &&
      !Array.from(value.queuedOrdinary).some(item => requestPriority(item.operation) === "decision")
    if (!track && !urgent && (withdrawing || blocked || rosterAdmission(value, rosterSessionID, started) !== undefined || !hasRoom(value, operation, bytes) ||
      value.queuedWithdrawals.size || Array.from(value.queuedOrdinary).some(item => rosterAdmission(value, item.rosterSessionID, started) === undefined))) {
      const queued = enqueueRequest(value, requestedOperation, operation, {
        sessionID: input.sessionID, signal: input.signal, hydrateLive: input.hydrateLive,
        httpBulk: input.httpBulk, moqAttachment: input.moqAttachment,
        input: { subscription_id: subscriptionID, before: input.input?.before === undefined ? undefined : true,
          messageID: input.input?.messageID, digest: input.input?.digest },
      }, deadline, started, prepared, rosterSessionID)
      pump(value)
      return queued
    }
    return admitRequest(value, requestedOperation, operation, input, deadline, false, started, prepared)
  }
  const request: RemoteTransport["request"] = async (operation, input = {}) => {
    const timeout = input.timeoutMs ?? options.requestTimeoutMs ?? 30_000
    const deadline = timeout > 0 ? now() + timeout : undefined
    const issuedRevision = options.revision()
    const issuedEpoch = owner?.sourceEpoch
    const outcome = await send(operation, input, deadline)
    if (!neverWritten.has(outcome) || input.signal?.aborted) return outcome
    if (operation === "event.unsubscribe") return { status: "unavailable", reason: "connection-changed" }
    if (deadline !== undefined && now() >= deadline) return unsentTimedOut
    const retryOwner = await untilOpen(input.signal, deadline)
    if (deadline !== undefined && now() >= deadline) return unsentTimedOut
    if (input.signal?.aborted) return { status: "unavailable", reason: "cancelled" }
    if (!retryOwner) return outcome
    const changed: RemoteRequestOutcome = { status: "unavailable", reason: "connection-changed" }
    if (!currentOwner(retryOwner) || !issuedEpoch || retryOwner.sourceEpoch !== issuedEpoch) return changed
    const stopped = Promise.withResolvers<false>()
    const stop = () => stopped.resolve(false)
    retryOwner.resendFences.add(stop)
    input.signal?.addEventListener("abort", stop, { once: true })
    const cancelTimer = schedule(stop, deadline === undefined ? resendWaitMs : Math.max(0, deadline - now()))
    try {
      const admission = options.admit({
        operation,
        ...(input.sessionID === undefined ? {} : { sessionID: input.sessionID }),
        ...(input.workspaceID === undefined ? {} : { workspaceID: input.workspaceID }),
        issuedRevision,
      })
      const admitted = await Promise.race([admission, stopped.promise])
      if (deadline !== undefined && now() >= deadline) return unsentTimedOut
      if (input.signal?.aborted) return { status: "unavailable", reason: "cancelled" }
      return admitted && currentOwner(retryOwner) ? send(operation, input, deadline) : changed
    } finally {
      cancelTimer()
      retryOwner.resendFences.delete(stop)
      input.signal?.removeEventListener("abort", stop)
    }
  }
  return {
    connect,
    request,
    async startVoice(options) {
      if (!owner?.voice || !currentOwner(owner) || current.kind !== "open" || owner.moqMode !== "tracks" ||
        owner.connection.state !== "established" || owner.socket.readyState !== 1) throw new VoiceStartError("unavailable")
      return owner.voice.start(options)
    },
    status: () => current,
    setPriority,
    hasMatchingContract: () => owner !== undefined && owner.connection.hasMatchingContract,
    close: (code = 1000, reason = "client closed") => {
      closedByUs = true
      cancelReconnect?.()
      cancelReconnect = undefined
      stopListening()
      if (owner) {
        const value = owner
        end(value, code, reason, { initiator: "client", reason: "USER" })
      } else publish({ kind: "closed", code, reason, retryable: false })
    },
  }
}

function bulkPath(operation: string, input: RemoteTransportRequest, deviceID: string) {
  const messages = operation === "session.message"
  const item = messages ? input.input?.messageID : input.input?.digest
  if ((!messages && operation !== "session.attachment.read") || !/^[A-Za-z0-9_-]{1,64}$/.test(deviceID) ||
    !isSessionID(input.sessionID) || input.sessionID.length > 128 || typeof item !== "string" ||
    !(messages ? /^msg_[A-Za-z0-9_-]{1,124}$/ : /^[a-f0-9]{64}$/).test(item)) throw new Error("Invalid bulk target")
  return `/api/remote/devices/${deviceID}/sessions/${input.sessionID}/${messages ? "messages" : "attachments"}/${item}`
}

function noticeView(notice: import("./index").Notice): NoticeFrame {
  const kind = notice.kind
  if (kind.case === "cleared" || kind.case === "unavailable") return { type: `notice.${kind.case}` }
  if (kind.case === "offline") return { type: "notice.offline", at: Number(kind.value.atMs) }
  if (kind.case === "removed") return { type: "notice.removed", ids: kind.value.ids, total: Number(kind.value.total) }
  if (kind.case === "added")
    return {
      type: "notice.added",
      total: Number(kind.value.total),
      notices: kind.value.notices.map((notice) => ({
        id: notice.id,
        category: notice.category === 1 ? "approval-requested" : "agent-completed",
        sessionID: notice.sessionId,
        createdAt: Number(notice.createdMs),
      })),
    }
  if (kind.case === "present") return { type: "notice.present", items: kind.value.items.map(presentationView) }
  if (kind.case === "quotaPace") {
    const quota = kind.value.quota && quotaFromWire(kind.value.quota)
    if (!quota || kind.value.at <= 0n || kind.value.at > BigInt(Number.MAX_SAFE_INTEGER)) throw new Error("Invalid quota notice")
    return { type: "notice.quota", ...quota, at: Number(kind.value.at) }
  }
  throw new Error("Invalid notice")
}

function presentationView(item: Presentation): NoticePresentationView {
  if (item.kind.case === "offline") return { kind: "offline", at: Number(item.kind.value.atMs) }
  if (item.kind.case === "quotaPace") {
    const quota = quotaFromWire(item.kind.value)
    if (!quota) throw new Error("Invalid quota presentation")
    return { kind: "quota", ...quota }
  }
  if (item.kind.case !== "notice" || !item.kind.value.notice) throw new Error("Invalid notice presentation")
  const notice = item.kind.value.notice
  const detail = item.kind.value.detail
  const need =
    detail?.need === undefined
      ? undefined
      : (
          {
            [AttentionNeed.PERMISSION]: "permission",
            [AttentionNeed.QUESTION]: "question",
            [AttentionNeed.REVIEW]: "review",
            [AttentionNeed.FAILED]: "failed",
            [AttentionNeed.BLOCKED]: "blocked",
          } as const
        )[detail.need]
  return {
    kind: "notice",
    notice: {
      id: notice.id,
      category: notice.category === 1 ? "approval-requested" : "agent-completed",
      sessionID: notice.sessionId,
      createdAt: Number(notice.createdMs),
    },
    ...(detail
      ? {
          detail: {
            ...(detail.title ? { title: decodeLossless(detail.title) } : {}),
            ...(need ? { need } : {}),
            ...(detail.repeat === true ? { repeat: true } : {}),
          },
        }
      : {}),
  }
}

function failureCode(type: string, kind?: string): RequestFailure["code"] {
  if (type === "ycoding.v5.ConflictError") return "conflict"
  // Operations without ServiceUnavailableError encode backend failures as InvalidRequestError.
  if (type === "ycoding.v5.InvalidRequestError" && kind === "unavailable") return "service_unavailable"
  if (type === "ycoding.v5.InvalidRequestError" && kind === "disk-full") return "disk_full"
  if (
    [
      "ycoding.v5.SessionNotFoundError",
      "ycoding.v5.MessageNotFoundError",
      "ycoding.v5.AttachmentNotFoundError",
      "ycoding.v5.ShellNotFoundError",
    ].includes(type)
  )
    return "not_found"
  if (
    ["ycoding.v5.InvalidRequestError", "ycoding.v5.InvalidCursorError", "ycoding.v5.FormInvalidAnswerError"].includes(
      type,
    )
  )
    return "invalid_message"
  if (type === "ycoding.v5.UnauthorizedError") return "unauthorized"
  if (type === "ycoding.v5.ForbiddenError") return "forbidden"
  if (type === "ycoding.v5.TelemetryDisabled") return "telemetry_disabled"
  if (type === "ycoding.v5.ServiceUnavailableError") return "service_unavailable"
  return "internal_error"
}
