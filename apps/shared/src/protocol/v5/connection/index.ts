import { create, isFieldSet } from "@bufbuild/protobuf"
import { independentSessionDecision, mutationLane, requestPriority, RequestTurns } from "./request-priority"
import {
  CONTRACT_DIGEST,
  FrameSchema,
  HelloSchema,
  ReadySchema,
  PeerCapabilitiesSchema,
  ReceiveWindowsSchema,
  PeerRole,
  LedgerClass,
  FailureCategory,
  ControlSchema,
  PingSchema,
  PongSchema,
  CreditSchema,
  SenderMask,
  RequestSchema,
  CancelSchema,
  MutationClass,
  ScopeKind,
  Streaming,
  ContentKind,
  TypedPayloadSchema,
  EventBatchSchema,
  ResyncRequiredSchema,
  ScopeSchema,
  WireLimit,
  Settlement,
  ResultSchema,
  Connector_ErrorSchema,
  Connector_Error_code,
} from "../../generated/v5/index.js"
import type {
  Frame,
  OperationDescriptor,
  Scope,
  TypedPayload,
  Request,
  Result,
  BulkStart,
  BulkPiece,
  EventBatch,
  EventRecord,
  AssetMetadataResult,
  SubscriptionSnapshot,
} from "../../generated/v5/index.js"
import {
  boundedControl,
  contractVersionMismatch,
  decodeCompatible,
  encodeLossless,
  encodeStrict,
  UnsupportedVariant,
  validateBinary,
  validateCompatible,
} from "../validate.js"
import { validateAssetMetadata } from "../asset.js"
import { defaultBudgets, ReservationBudget } from "./budgets.js"
import type { Budgets, ConfigurableBudgets } from "./budgets.js"
import { Ledger } from "./ledger.js"
import type { Delivery } from "./ledger.js"
import type { Transfer } from "./bulk.js"
import { sameScope } from "./subscription.js"
import type { Subscription } from "./subscription.js"
import { eventReservationBytes, resyncReservationBytes, subscriptionSnapshotBytes, utf8Bytes } from "./events.js"
export { eventFrameBytes, eventReservationBytes, lateHeaderReservation } from "./events.js"

export { defaultBudgets, ReservationBudget } from "./budgets.js"
export type { Budgets, ConfigurableBudgets } from "./budgets.js"

const tinyPongHeadroom = 0
const tinyPingHeadroom = 1
const tinyDataHeadroom = 2

export type Options = {
  role: PeerRole
  peer: PeerRole
  operations: readonly OperationDescriptor[]
  eventTypes: readonly string[]
  now: number
  epoch?: string
  sourceEpoch?: string
  budgets?: Partial<ConfigurableBudgets>
  reservation?: ReservationBudget
  tracks?: boolean
  /** A remote client offers, and a relay acknowledges, early terminal settlement of a started relay transfer. */
  transferAbort?: boolean
  /** The contract digest a relay reports when it answers a hello; its own when not given. */
  contractDigest?: () => string
}

type CloseDetail = { reason?: string; deadline?: "handshake" | "heartbeat" | "delivery" }

export type Decision =
  | { type: "ready"; epoch: string; sourceEpoch: string }
  | ({ type: "closed"; code: number; category: FailureCategory } & CloseDetail)
  | { type: "control"; frame: Frame }
  | { type: "dropped"; reason: "late" | "duplicate" | "unknown" }
  | { type: "dispatch"; requestID: string; request: Request; operation: OperationDescriptor; ordinal: bigint }
  | {
      type: "settled"
      requestID: string
      status: "unsent" | "unavailable" | "unknown" | "success" | "rejected" | "unreadable"
      settlement?: Settlement
      payload?: TypedPayload
    }
  | { type: "cancelled"; requestID: string; mutation: boolean }
  | { type: "assetMetadata"; requestID: string; metadata: AssetMetadataResult; frame: Frame; ordinal: bigint }
  | { type: "eventBatchReleased"; ticket: bigint; consumed: boolean }
  | { type: "relayInterestRejected"; sessionID: string }
  | { type: "httpBulkStart"; start: BulkStart; metadata?: AssetMetadataResult }
  | { type: "httpBulkReleased"; transferID: string; through: bigint; consumed: boolean }
  | {
      type: "bulkComplete"
      transferID: string
      data: Uint8Array
      start: BulkStart
      metadata?: undefined
      result?: undefined
    }
  | {
      type: "bulkComplete"
      transferID: string
      data: Uint8Array
      start: BulkStart
      metadata: AssetMetadataResult
      result: TypedPayload
    }
  | { type: "bulkForward"; frame: Frame }
  | { type: "transferCancelled"; transferID: string }
  | { type: "events"; subscriptionID: string; batch: EventBatch; ordinal?: bigint }
  | { type: "resync"; subscriptionID?: string; scope: Scope; sourceEpoch: string; messageID?: string }
  | { type: "streamEnded"; subscriptionID: string }
  | { type: "trackStalled"; trackID: string }

type Queued = {
  frame: Frame
  order: bigint
  bytes: number
  available: number
  key: string
  count: number
  open?: boolean
  ticket?: bigint
  forwarded?: boolean
  eventFence?: bigint
  eventKey?: string
  trackID?: string
  priority: number
}
type Pending = {
  operation: OperationDescriptor
  scope: Scope
  transmitted: boolean
  asset?: AssetMetadataResult
  assetCount?: bigint
  assetCharge?: number
  http?: boolean
}
export type Prepared = { frame: Frame; reservedBytes: number; trackID?: string; priority: number }
export type Incoming = { readonly byteLength: number; readonly authority: number }
type Rate = { direction: "send" | "receive"; tiny: boolean; bytes: number; time: number }
type LedgerState = {
  kind: LedgerClass
  window: number
  sent: Delivery[]
  sentOrdinal: bigint
  receivedOrdinal: bigint
  credited: bigint
  consumed: bigint
  grantSent: bigint
}
type TrackLedgerEntryState = {
  kind: LedgerClass
  window: number
  sentOrdinal: bigint
  receivedOrdinal: bigint
  credited: bigint
  consumed: bigint
  grantSent: bigint
}
type TrackLedgerState = {
  trackID: string
  stalled?: boolean
  ledgers: TrackLedgerEntryState[]
}
type TrackState = {
  ledgers: Map<LedgerClass, Ledger>
  stalled: boolean
}
export type ConnectionSnapshot = {
  epoch: string
  sourceEpoch: string
  now: number
  started: boolean
  tracks?: boolean
  transferAbort?: true
  peerContract?: string
  reportedContract?: string
  ledgers: LedgerState[]
  trackLedgers?: TrackLedgerState[]
  trackRotations?: (string | undefined)[]
  dataTurn?: number
  sendWindows: [LedgerClass, number][]
  rates: Rate[]
  lastEvent: string
  lastBulk: string
  lastCreditClass?: LedgerClass
  lastCreditTrack?: string
  eventRun: number
  lastPing: number
  pingID: bigint
  outstandingPing?: bigint
  peerPing: bigint
  tinyReceiptSent: bigint
  requestOrdinal: bigint
  authority: number
  subscriptions: [string, Subscription][]
  sendingSubscriptions: [string, Subscription][]
  dropped: { results: number; transfers: number; events: number; oversizedInvalidations: number }
  eventTicket: bigint
  queueOrder: bigint
  relayClients: [string, { snapshot: SubscriptionSnapshot; bytes: number }][]
  relayIdentities: [string, { id: string; bytes: number }][]
}
export type EventMetadata = {
  subscriptionID: string
  scope: Scope
  sourceEpoch: string
  messageID?: string
  background?: boolean
}

const dataTurns = [1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3] as const

export class Connection {
  readonly budgets: Readonly<Budgets>
  readonly reservation: ReservationBudget
  private phase: "hello" | "ready" | "confirm" | "established" | "closed"
  private epoch = ""
  private sourceEpoch = ""
  private deadline: number
  private now: number
  private started = false
  private queue: Queued[] = []
  private prepared?: { token: Prepared; record: Queued; authority: number }
  private incoming = new Set<Incoming>()
  private notifications: Decision[] = []
  private tracksEnabled: boolean
  private transferAbortNegotiated = false
  private peerContract?: string
  private reportedContract?: string
  private ledgers: Map<LedgerClass, Ledger>
  private trackLedgers = new Map<string, TrackState>()
  private dynamicSendBytes = 0
  private trackRotations: (string | undefined)[] = [undefined, undefined, undefined, undefined]
  private dataTurn = 0
  private sendWindows: Map<LedgerClass, number>
  private rates: Rate[] = []
  private lastEvent = ""
  private lastBulk = ""
  private lastCreditClass?: LedgerClass
  private lastCreditTrack?: string
  private eventRun = 0
  private lastPing = -Infinity
  private idlePingInterval?: number
  private pingID = 0n
  private outstandingPing?: bigint
  private peerPing = 0n
  private pendingPong?: bigint
  private tinyReceiptSent = 0n
  private readyHanded = false
  private helloHanded = false
  private requestOrdinal = 0n
  private pending = new Map<string, Pending>()
  private pendingCancels = 0
  private deferredCancels: Frame["body"][] = []
  private readonly requestTurns = new RequestTurns()
  private readStreak = 0
  private inbound = new Map<string, Pending>()
  private awaitingSubscription = new Map<string, Pending>()
  private abandoned = new Map<string, { scope: Scope; isLog: boolean }>()
  private authority = 0
  private transfers = new Map<string, Transfer>()
  private outgoingTransfers = new Map<string, Transfer>()
  private httpSending = new Map<string, { through: bigint; handed: { index: bigint; bytes: number; time: number }[] }>()
  private httpCredits = new Map<string, bigint>()
  private subscriptions = new Map<string, Subscription>()
  private sendingSubscriptions = new Map<string, Subscription>()
  private dropped = { results: 0, transfers: 0, events: 0, oversizedInvalidations: 0 }
  private eventTicket = 0n
  private queueOrder = 0n
  private relayClients = new Map<string, { snapshot: SubscriptionSnapshot; bytes: number }>()
  private relayIdentities = new Map<string, { id: string; bytes: number }>()

  constructor(readonly options: Options) {
    if (!Number.isFinite(options.now)) throw new Error("time")
    const client = [PeerRole.LOCAL_CLIENT, PeerRole.REMOTE_CLIENT, PeerRole.AGENT].includes(options.role)
    const clientRole = client ? options.role : options.peer
    const serverRole = client ? options.peer : options.role
    if (
      !(
        (clientRole === PeerRole.LOCAL_CLIENT && serverRole === PeerRole.SERVER) ||
        ([PeerRole.REMOTE_CLIENT, PeerRole.AGENT].includes(clientRole) && serverRole === PeerRole.RELAY)
      )
    )
      throw new Error("peer roles")
    this.budgets = Object.freeze({ ...defaultBudgets, ...options.budgets })
    if (
      (
        [
          "clientFrameBytes",
          "serverFrameBytes",
          "handshakeBytes",
          "handshakeRetainedBytes",
          "handshakeTimeoutMs",
        ] as const
      ).some((key) => !Object.is(this.budgets[key], defaultBudgets[key]))
    )
      throw new Error("fixed wire limits")
    if (Object.values(this.budgets).some((value) => !Number.isSafeInteger(value) || value < 1))
      throw new Error("budgets")
    this.reservation =
      options.reservation ??
      new ReservationBudget(
        this.budgets.normalWindowBytes +
          this.budgets.normalQueueBytes +
          this.budgets.eventWindowBytes +
          this.budgets.eventQueueBytes +
          this.budgets.bulkWindowBytes * 2 +
          this.budgets.tinyBytes * 2 +
          this.budgets.handshakeRetainedBytes +
          this.budgets.messageBytes,
      )
    this.tracksEnabled = Boolean(options.tracks)
    this.ledgers = new Map([
      [LedgerClass.NORMAL, new Ledger(LedgerClass.NORMAL, this.budgets.normalWindowBytes)],
      [LedgerClass.EVENT, new Ledger(LedgerClass.EVENT, this.budgets.eventWindowBytes)],
      [LedgerClass.BULK, new Ledger(LedgerClass.BULK, this.budgets.bulkWindowBytes)],
      [LedgerClass.TINY, new Ledger(LedgerClass.TINY, this.budgets.tinyBytes)],
    ])
    this.sendWindows = new Map([...this.ledgers].map((entry) => [entry[0], entry[1].window]))
    this.phase = client ? "ready" : "hello"
    if (!client && (!options.epoch || !options.sourceEpoch)) throw new Error("server epochs")
    this.now = options.now
    this.deadline = options.now + this.budgets.handshakeTimeoutMs
  }

  get tracks() {
    return this.tracksEnabled
  }

  /** True once this relay-to-browser leg negotiated early terminal settlement of a started transfer. */
  get transferAbort() {
    return this.transferAbortNegotiated
  }

  /** True once the peer handshake reported the same contract digest. */
  get hasMatchingContract() {
    return this.peerContract === CONTRACT_DIGEST
  }

  /** The contract digest the peer reported in its handshake. */
  get peerContractDigest() {
    return this.peerContract
  }

  /** The contract digest this relay reported when it answered the peer's hello. */
  get reportedContractDigest() {
    return this.reportedContract
  }

  /** The bytes already queued for an open outgoing transfer, or undefined when none is open. */
  outgoingTransferBytes(transferID: string) {
    const transfer = this.outgoingTransfers.get(transferID)
    return transfer && !transfer.complete ? transfer.offset : undefined
  }

  private get offersTransferAbort() {
    return (
      Boolean(this.options.transferAbort) &&
      this.options.role === PeerRole.REMOTE_CLIENT &&
      this.options.peer === PeerRole.RELAY
    )
  }

  private get acknowledgesTransferAbort() {
    return (
      Boolean(this.options.transferAbort) &&
      this.options.role === PeerRole.RELAY &&
      this.options.peer === PeerRole.REMOTE_CLIENT
    )
  }

  private abortTerminal(error: TypedPayload) {
    if (!this.transferAbortNegotiated || error.typeName !== Connector_ErrorSchema.typeName) return false
    try {
      return transferAbortCodes.has(decodeCompatible(Connector_ErrorSchema, error.payload).code)
    } catch {
      return false
    }
  }

  setTracks(enabled: boolean) {
    if (this.started || (this.phase !== "hello" && this.phase !== "ready") || this.queue.length || this.incoming.size)
      throw new Error("tracks mode locked")
    this.tracksEnabled = enabled
  }

  get state() {
    return this.phase
  }
  get requestSlots() {
    return Math.max(0, this.budgets.pendingRequests - this.pending.size - this.awaitingSubscription.size - this.pendingCancels)
  }
  get normalQueueAvailable() {
    return this.budgets.normalQueueBytes - this.ledger(LedgerClass.NORMAL).queuedBytes
  }
  get normalFrameLimit() {
    return Math.min(this.budgets.normalQueueBytes, this.sendWindows.get(LedgerClass.NORMAL)!, this.frameCap(this.options.role))
  }
  setIdlePingInterval(ms: number) {
    if (!Number.isSafeInteger(ms) || ms < 1) throw new Error("ping interval")
    this.idlePingInterval = ms
  }
  get connectionEpoch() {
    return this.epoch
  }
  get httpHandedBytes() {
    return [...this.httpSending.values()]
      .flatMap((owner) => owner.handed)
      .reduce((total, piece) => total + piece.bytes, 0)
  }
  get counters() {
    return { ...this.dropped, retainedBytes: this.retainedBytes }
  }
  get retainedBytes() {
    return (
      this.assetMetadataRetainedBytes +
      this.httpHandedBytes +
      this.httpSending.size * 256 +
      this.relayInterestRetainedBytes +
      [...this.incoming].reduce((total, token) => total + token.byteLength, 0) +
      this.queue.reduce((total, record) => total + record.bytes, 0) +
      (this.prepared?.record.bytes ?? 0) +
      [...this.ledgers.values()].reduce((total, ledger) => total + ledger.handedBytes + ledger.receivedBytes, 0) +
      [...this.trackLedgers.values()]
        .flatMap((track) => [...track.ledgers.values()])
        .reduce((total, ledger) => total + ledger.handedBytes + ledger.receivedBytes, 0) +
      this.bulkRetainedBytes +
      this.hydrationBytes
    )
  }
  get hydrationBytes() {
    return [...this.subscriptions.values()]
      .flatMap((subscription) => subscription.buffered)
      .reduce((total, record) => total + record.bytes, 0)
  }

  acceptSubscription(
    requestID: string,
    subscriptionID: string,
    scope: Scope,
    now: number,
    direction: "send" | "receive" = "receive",
    canonicalSourceEpoch?: string,
  ): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const key = direction === "receive" ? requestID : `sent:${requestID}`
    const pending = this.awaitingSubscription.get(key)
    const subscriptions = direction === "receive" ? this.subscriptions : this.sendingSubscriptions
    if (
      !pending ||
      !subscriptionID ||
      !(scope.target.case === "machine" || scope.target.case === "session" || scope.target.case === "global") ||
      ((pending.scope.target.case === "session" ||
        pending.scope.target.case === "machine" ||
        scope.target.case === "machine") &&
        !sameScope(pending.scope, scope))
    )
      return this.close(FailureCategory.MALFORMED)
    if (
      (this.options.role === PeerRole.REMOTE_CLIENT || this.options.peer === PeerRole.REMOTE_CLIENT) &&
      scope.target.case !== "session" &&
      scope.target.case !== "machine"
    )
      return this.close(FailureCategory.DIRECTION)
    if (this.options.role === PeerRole.RELAY && !canonicalSourceEpoch) return this.close(FailureCategory.DIRECTION)
    const isLog = pending.operation.diagnosticName === "session.log"
    const existing = subscriptions.get(subscriptionID)
    if (existing) {
      if (
        !canonicalSourceEpoch ||
        !(this.options.role === PeerRole.RELAY || (this.options.role === PeerRole.AGENT && direction === "send")) ||
        !sameScope(existing.scope, scope) ||
        existing.sourceEpoch !== canonicalSourceEpoch ||
        Boolean(existing.isLog) !== isLog ||
        existing.eventTypes.length !== pending.operation.eventTypes.length ||
        !existing.eventTypes.every((type) => pending.operation.eventTypes.includes(type))
      )
        return this.close(FailureCategory.MALFORMED)
      this.awaitingSubscription.delete(key)
      return decisions
    }
    if (subscriptions.size >= this.budgets.subscriptions) return this.close(FailureCategory.LIMIT)
    this.awaitingSubscription.delete(key)
    subscriptions.set(subscriptionID, {
      scope,
      eventTypes: pending.operation.eventTypes,
      sourceEpoch:
        this.options.role === PeerRole.RELAY ? canonicalSourceEpoch! : (canonicalSourceEpoch ?? this.sourceEpoch),
      hydrating: false,
      invalidated: false,
      ending: false,
      resyncRequired: false,
      isLog,
      buffered: [],
    })
    return decisions
  }

  beginHydration(subscriptionID: string) {
    const subscription = this.subscriptions.get(subscriptionID)
    if (!subscription) throw new Error("subscription owner")
    this.clearHydration(subscription)
    subscription.hydrating = true
    subscription.invalidated = false
  }

  completeHydration(subscriptionID: string, canonicalSourceEpoch: string, now: number): Decision[] {
    const subscription = this.subscriptions.get(subscriptionID)
    if (!subscription) throw new Error("subscription owner")
    if (!canonicalSourceEpoch) throw new Error("canonical source epoch")
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const buffered = subscription.buffered
    this.clearHydration(subscription)
    subscription.hydrating = false
    subscription.sourceEpoch = canonicalSourceEpoch
    if (subscription.invalidated)
      return [
        ...decisions,
        { type: "resync", subscriptionID, scope: subscription.scope, sourceEpoch: canonicalSourceEpoch },
      ]
    const batches = buffered.map(
      (record): Decision =>
        record.batch.sourceEpoch === canonicalSourceEpoch
          ? { type: "events", subscriptionID, batch: record.batch }
          : { type: "resync", subscriptionID, scope: subscription.scope, sourceEpoch: record.batch.sourceEpoch },
    )
    subscription.resyncRequired = batches.some((decision) => decision.type === "resync")
    return [...decisions, ...batches]
  }

  /**
   * Releases a successful EVENTS Result this receiver will not register. The producer still owns `subscriptionID`, so its
   * later batches are dropped and its one StreamEnd retires the identity instead of failing the connection.
   */
  abandonSubscription(requestID: string, subscriptionID?: string) {
    const pending = this.awaitingSubscription.get(requestID)
    this.awaitingSubscription.delete(requestID)
    if (!pending || subscriptionID === undefined || this.subscriptions.has(subscriptionID)) return
    this.abandoned.set(subscriptionID, { scope: pending.scope, isLog: pending.operation.diagnosticName === "session.log" })
    if (this.abandoned.size > WireLimit.SUBSCRIPTIONS) this.abandoned.delete(this.abandoned.keys().next().value!)
  }

  releaseSubscription(subscriptionID: string, now: number, direction: "send" | "receive" = "receive"): Decision[] {
    const decisions = this.check(now)
    const subscriptions = direction === "receive" ? this.subscriptions : this.sendingSubscriptions
    const subscription = subscriptions.get(subscriptionID)
    if (!subscription) return decisions
    this.clearHydration(subscription)
    subscriptions.delete(subscriptionID)
    if (direction === "send")
      for (const [sessionID, identity] of this.relayIdentities) {
        if (identity.id !== subscriptionID) continue
        this.reservation.release(identity.bytes)
        this.relayIdentities.delete(sessionID)
      }
    if (direction === "send")
      this.removeQueued(
        (frame) =>
          (frame.body.case === "eventBatch" || frame.body.case === "streamEnd") &&
          frame.body.value.subscriptionId === subscriptionID,
      )
    return decisions
  }
  get bulkRetainedBytes() {
    return [...this.transfers.values()].reduce((total, transfer) => total + (transfer.data?.length ?? 0), 0)
  }
  forwardEventBatch(batch: EventBatch, now: number) {
    const decisions = this.check(now)
    if (this.phase === "closed") return { ticket: undefined, decisions }
    if (
      this.options.role !== PeerRole.RELAY ||
      this.options.peer !== PeerRole.REMOTE_CLIENT ||
      this.phase !== "established"
    )
      return { ticket: undefined, decisions: this.close(FailureCategory.DIRECTION) }
    const queued = this.queueFrame({ case: "eventBatch", value: batch }, eventReservationBytes(batch, this.epoch), now)
    if (this.state === "closed") return { ticket: undefined, decisions: queued }
    const record = this.queue[this.queue.length - 1]
    if (!record) return { ticket: undefined, decisions: this.close(FailureCategory.MALFORMED) }
    this.eventTicket++
    record.ticket = this.eventTicket
    record.forwarded = true
    record.open = false
    record.available = now
    return { ticket: record.ticket, decisions: [...decisions, ...queued] }
  }
  get assetMetadataRetainedBytes() {
    return (
      [...this.pending.values()].reduce((bytes, pending) => bytes + (pending.assetCharge ?? 0), 0) +
      [...this.transfers.values()].reduce((bytes, transfer) => bytes + (transfer.assetCharge ?? 0), 0)
    )
  }
  get relayInterestRetainedBytes() {
    return (
      [...this.relayClients.values()].reduce((bytes, entry) => bytes + entry.bytes, 0) +
      [...this.relayIdentities.values()].reduce((bytes, entry) => bytes + entry.bytes, 0)
    )
  }
  relaySubscriptionID(sessionID: string) {
    return this.relayIdentities.get(sessionID)?.id
  }
  updateRelayInterests(snapshot: SubscriptionSnapshot, now: number) {
    const decisions = this.check(now)
    const empty = { added: [] as string[], removed: [] as string[], decisions }
    if (this.state === "closed") return empty
    if (
      this.options.role !== PeerRole.AGENT ||
      this.options.peer !== PeerRole.RELAY ||
      !snapshot.clientId ||
      snapshot.sessionIds.some((id) => !id) ||
      new Set(snapshot.sessionIds).size !== snapshot.sessionIds.length
    )
      return { ...empty, decisions: this.close(FailureCategory.DIRECTION) }
    const before = new Set([...this.relayClients.values()].flatMap((entry) => entry.snapshot.sessionIds))
    const after = new Set(
      [...this.relayClients]
        .filter(([id]) => id !== snapshot.clientId)
        .flatMap(([, entry]) => entry.snapshot.sessionIds)
        .concat(snapshot.sessionIds),
    )
    const previous = this.relayClients.get(snapshot.clientId)
    const bytes = subscriptionSnapshotBytes(snapshot)
    if (
      snapshot.sessionIds.length > this.budgets.subscriptions ||
      after.size > this.budgets.subscriptions ||
      (!previous && snapshot.sessionIds.length && this.relayClients.size >= WireLimit.RELAY_PEERS) ||
      bytes > this.budgets.serverFrameBytes ||
      (snapshot.sessionIds.length && !this.reservation.reserve(bytes))
    )
      return { ...empty, decisions: this.close(FailureCategory.LIMIT) }
    if (snapshot.sessionIds.length) this.relayClients.set(snapshot.clientId, { snapshot, bytes })
    if (!snapshot.sessionIds.length) this.relayClients.delete(snapshot.clientId)
    if (previous) this.reservation.release(previous.bytes)
    const removed = [...before].filter((id) => !after.has(id)).sort()
    for (const id of removed) {
      const identity = this.relayIdentities.get(id)
      if (identity) decisions.push(...this.releaseSubscription(identity.id, now, "send"))
      this.relayIdentities.delete(id)
    }
    return { added: [...after].filter((id) => !before.has(id)).sort(), removed, decisions }
  }
  releaseRelayClient(clientID: string, now: number) {
    return this.updateRelayInterests(
      { $typeName: "ycoding.v5.SubscriptionSnapshot", clientId: clientID, sessionIds: [] },
      now,
    )
  }
  registerRelayInterest(sessionID: string, subscriptionID: string, sourceEpoch: string, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.state === "closed") return decisions
    if (
      this.options.role !== PeerRole.AGENT ||
      this.options.peer !== PeerRole.RELAY ||
      this.state !== "established" ||
      !sourceEpoch ||
      !subscriptionID ||
      ![...this.relayClients.values()].some((entry) => entry.snapshot.sessionIds.includes(sessionID)) ||
      this.relayIdentities.has(sessionID) ||
      this.sendingSubscriptions.has(subscriptionID)
    )
      return [...decisions, { type: "relayInterestRejected", sessionID }]
    if (this.sendingSubscriptions.size >= this.budgets.subscriptions) return this.close(FailureCategory.LIMIT)
    const operation = this.options.operations.find((operation) => operation.diagnosticName === "event.subscribe")
    if (!operation) return [...decisions, { type: "relayInterestRejected", sessionID }]
    const bytes = utf8Bytes(sessionID) + utf8Bytes(subscriptionID) + utf8Bytes(sourceEpoch)
    if (bytes > this.budgets.serverFrameBytes || !this.reservation.reserve(bytes))
      return this.close(FailureCategory.LIMIT)
    this.sendingSubscriptions.set(subscriptionID, {
      scope: create(ScopeSchema, { target: { case: "session", value: sessionID } }),
      eventTypes: operation.eventTypes,
      sourceEpoch,
      hydrating: false,
      invalidated: false,
      ending: false,
      resyncRequired: false,
      isLog: false,
      buffered: [],
    })
    this.relayIdentities.set(sessionID, { id: subscriptionID, bytes })
    return decisions
  }

  releaseBulk(transferID: string) {
    const transfer = this.transfers.get(transferID)
    if (!transfer?.complete) throw new Error("bulk owner")
    this.reservation.release((transfer.data?.length ?? 0) + (transfer.assetCharge ?? 0))
    this.transfers.delete(transferID)
  }

  expectHttpBulk(requestID: string) {
    const pending = this.pending.get(requestID)
    if (
      this.options.role !== PeerRole.REMOTE_CLIENT ||
      !pending ||
      pending.http ||
      ![Streaming.TYPED_BULK, Streaming.ASSET_BULK].includes(pending.operation.streaming) ||
      [...this.transfers.values()].some((transfer) => transfer.start.requestId === requestID)
    )
      throw new Error("HTTP request owner")
    pending.http = true
  }

  beginHttpBody(transferID: string, epoch: string, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const transfer = this.transfers.get(transferID)
    if (!transfer?.http || transfer.http.bound || epoch !== this.epoch) throw new Error("HTTP body owner")
    transfer.http.bound = true
    return transfer.start.byteCount === 0n
      ? decisions
      : [...decisions, ...this.consumeFor(transfer.http.trackID, LedgerClass.NORMAL, transfer.http.ordinal, now)]
  }

  receiveHttpPiece(transferID: string, data: Uint8Array, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const transfer = this.transfers.get(transferID)
    if (
      !transfer?.http?.bound ||
      !transfer.data ||
      transfer.complete ||
      transfer.index >= transfer.start.chunkCount ||
      data.length !==
        Number(
          transfer.start.byteCount - transfer.offset < 65536n ? transfer.start.byteCount - transfer.offset : 65536n,
        )
    )
      return this.close(FailureCategory.MALFORMED)
    transfer.data.set(data, Number(transfer.offset))
    transfer.offset += BigInt(data.length)
    transfer.index++
    if (transfer.offset === transfer.start.byteCount) return decisions
    return [...decisions, ...this.httpCredit(transfer, now)]
  }

  completeHttpBody(transferID: string, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const transfer = this.transfers.get(transferID)
    if (!transfer?.http?.bound || transfer.http.finished || transfer.offset !== transfer.start.byteCount)
      throw new Error("HTTP completion owner")
    transfer.http.finished = true
    return [
      ...decisions,
      ...(transfer.start.byteCount === 0n
        ? this.consumeFor(transfer.http.trackID, LedgerClass.NORMAL, transfer.http.ordinal, now)
        : this.httpCredit(transfer, now)),
    ]
  }

  private httpCredit(transfer: Transfer, now: number) {
    this.httpCredits.set(transfer.start.transferId, BigInt(transfer.index))
    return this.flushHttpCredits(now)
  }

  private flushHttpCredits(now: number) {
    const decisions: Decision[] = []
    for (const [transferID, through] of this.httpCredits) {
      if (!this.transfers.has(transferID)) {
        this.httpCredits.delete(transferID)
        continue
      }
      const queued = this.queue.find(
        (record) =>
          record.frame.body.case === "control" &&
          record.frame.body.value.kind.case === "credit" &&
          record.frame.body.value.kind.value.transferId === transferID,
      )?.frame.body
      if (queued?.case === "control" && queued.value.kind.case === "credit") {
        queued.value.kind.value.consumedThrough = through
        this.httpCredits.delete(transferID)
        continue
      }
      if (this.creditDeferred(now).deferred) break
      const before = this.queue.length
      decisions.push(
        ...this.queueFrame(
          {
            case: "control",
            value: create(ControlSchema, {
              kind: {
                case: "credit",
                value: create(CreditSchema, {
                  ledger: LedgerClass.BULK,
                  transferId: transferID,
                  consumedThrough: through,
                }),
              },
            }),
          },
          this.budgets.tinyFrameBytes,
          now,
          false,
          true,
        ),
      )
      if (this.queue.length > before) this.httpCredits.delete(transferID)
      if (this.phase === "closed") break
    }
    return decisions
  }

  attachHttpBulk(transferID: string, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const transfer = this.outgoingTransfers.get(transferID)
    if (
      this.options.role !== PeerRole.RELAY ||
      this.options.peer !== PeerRole.REMOTE_CLIENT ||
      !transfer ||
      transfer.startHanded === undefined ||
      !this.hasHandedBulkStart(transferID, transfer.startHanded) ||
      transfer.complete ||
      transfer.index !== 0 ||
      this.httpSending.has(transferID) ||
      transfer.start.chunkCount !== Number((transfer.start.byteCount + 65535n) / 65536n)
    )
      throw new Error("HTTP sender owner")
    if (!this.reservation.reserve(256)) return this.close(FailureCategory.LIMIT)
    this.httpSending.set(transferID, { through: 0n, handed: [] })
    return decisions
  }

  get httpWindowAvailable() {
    return Math.min(
      this.sendWindows.get(LedgerClass.BULK)! - this.totalHandedBytes(LedgerClass.BULK) - this.httpHandedBytes,
      this.options.peer === PeerRole.REMOTE_CLIENT ? this.budgets.relayPeerBytes - this.eventBulkBytes() : Infinity,
    )
  }

  handoffHttpPiece(piece: BulkPiece, now: number) {
    const decisions = this.check(now)
    if (this.phase === "closed") return { accepted: false, decisions }
    const transfer = this.outgoingTransfers.get(piece.transferId)
    const owner = this.httpSending.get(piece.transferId)
    if (
      !transfer ||
      !owner ||
      transfer.complete ||
      piece.index !== transfer.index ||
      piece.offset !== transfer.offset ||
      piece.index >= transfer.start.chunkCount ||
      piece.data.length !==
        Number(
          transfer.start.byteCount - transfer.offset < 65536n ? transfer.start.byteCount - transfer.offset : 65536n,
        )
    )
      return { accepted: false, decisions: this.close(FailureCategory.MALFORMED) }
    if (
      piece.data.length > this.httpWindowAvailable ||
      (this.prepared && this.classify(this.prepared.record.frame) === LedgerClass.BULK)
    )
      return { accepted: false, decisions }
    if (!this.reservation.reserve(piece.data.length))
      return { accepted: false, decisions: this.close(FailureCategory.LIMIT) }
    transfer.index++
    transfer.offset += BigInt(piece.data.length)
    owner.handed.push({ index: BigInt(transfer.index), bytes: piece.data.length, time: now })
    return { accepted: true, decisions }
  }

  httpBulkConsumed(transferID: string) {
    const owner = this.httpSending.get(transferID)
    const transfer = this.outgoingTransfers.get(transferID)
    return (
      !!owner &&
      !!transfer &&
      transfer.startHanded !== undefined &&
      !this.hasHandedBulkStart(transferID, transfer.startHanded) &&
      owner.handed.length === 0 &&
      owner.through === BigInt(transfer.index)
    )
  }

  private releaseHttpBulk(transferID: string): Decision[] {
    const owner = this.httpSending.get(transferID)
    if (!owner) return []
    this.reservation.release(256 + owner.handed.reduce((total, piece) => total + piece.bytes, 0))
    this.httpSending.delete(transferID)
    return [
      { type: "httpBulkReleased", transferID, through: owner.handed.at(-1)?.index ?? owner.through, consumed: false },
    ]
  }

  start(now: number): Decision[] {
    const decisions = this.advance(now)
    if (this.phase !== "ready" || this.started) return decisions
    this.started = true
    const frame = create(FrameSchema, {
      revision: 5,
      body: {
        case: "hello",
        value: create(HelloSchema, {
          revision: 5,
          contractDigest: digest(),
          role: this.options.role,
          receiveWindows: this.windows(),
          ...(this.offersTransferAbort
            ? { capabilities: create(PeerCapabilitiesSchema, { transferAbort: true }) }
            : {}),
        }),
      },
    })
    if (
      this.retainedBytes + this.budgets.handshakeBytes > this.budgets.handshakeRetainedBytes ||
      !this.reservation.reserve(this.budgets.handshakeBytes)
    )
      return this.close(FailureCategory.LIMIT)
    this.queue.push({
      frame,
      order: ++this.queueOrder,
      bytes: this.budgets.handshakeBytes,
      available: now,
      key: "",
      count: 0,
      priority: 0,
    })
    return decisions
  }

  admitIncoming(byteLength: number): Incoming | undefined {
    if (this.phase === "closed") return undefined
    const cap = this.frameCap(this.options.peer)
    if (
      !Number.isSafeInteger(byteLength) ||
      byteLength < 1 ||
      byteLength > cap ||
      ((this.phase === "hello" || this.phase === "ready") && byteLength > this.budgets.handshakeBytes) ||
      ((this.phase === "hello" || this.phase === "ready") &&
        this.retainedBytes + byteLength > this.budgets.handshakeRetainedBytes) ||
      !this.reservation.reserve(byteLength)
    ) {
      this.notifications.push(...this.close(FailureCategory.LIMIT))
      return undefined
    }
    const token = Object.freeze({ byteLength, authority: this.authority })
    this.incoming.add(token)
    return token
  }

  rejectIncoming(token: Incoming): Decision[] {
    this.releaseIncoming(token)
    return this.close(FailureCategory.MALFORMED)
  }

  acceptIncoming(token: Incoming, frame: Frame, now: number): Decision[] {
    if (!this.incoming.has(token)) throw new Error("incoming reservation")
    if (token.authority !== this.authority) return this.close(FailureCategory.DIRECTION, 4403)
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    if (this.phase === "established" || this.phase === "confirm") {
      const received = this.established(token, frame, now)
      return [...decisions, ...received, ...this.advance(now)]
    }
    this.releaseIncoming(token)
    if (frame.revision !== Number(WireLimit.REVISION))
      return this.close(FailureCategory.INCOMPATIBLE, undefined, contractVersionMismatch(frame.revision))
    if (frame.body.case !== "hello" && frame.body.case !== "ready") return this.close(FailureCategory.MALFORMED)
    if (["ledger", "deliveryOrdinal", "tinyConsumedThrough"].some((name) => has(frame, name)))
      return this.close(FailureCategory.MALFORMED)
    if (token.byteLength > this.budgets.handshakeBytes) return this.close(FailureCategory.LIMIT)
    const body = frame.body.value
    if (body.revision !== Number(WireLimit.REVISION))
      return this.close(FailureCategory.INCOMPATIBLE, undefined, contractVersionMismatch(body.revision))
    if (body.role !== this.options.peer || body.contractDigest.length !== 32)
      return this.close(FailureCategory.INCOMPATIBLE)
    if (!body.receiveWindows || !this.validWindows(body.receiveWindows)) return this.close(FailureCategory.LIMIT)
    for (const entry of [
      [LedgerClass.NORMAL, body.receiveWindows.normalBytes],
      [LedgerClass.EVENT, body.receiveWindows.eventBytes],
      [LedgerClass.BULK, body.receiveWindows.bulkBytes],
    ] as const) {
      const ledger = this.ledgers.get(entry[0])!
      if (frame.body.case === "ready" && entry[1] > BigInt(ledger.window)) return this.close(FailureCategory.LIMIT)
      ledger.window = Math.min(ledger.window, Number(entry[1]))
      this.sendWindows.set(entry[0], ledger.window)
    }
    if (frame.body.case === "hello") {
      if (this.phase !== "hello" || has(frame, "connectionEpoch")) return this.close(FailureCategory.EPOCH)
      this.epoch = this.options.epoch!
      this.sourceEpoch = this.options.sourceEpoch!
      this.transferAbortNegotiated =
        this.acknowledgesTransferAbort && frame.body.value.capabilities?.transferAbort === true
      this.reportedContract = this.options.contractDigest?.() ?? CONTRACT_DIGEST
      const ready = create(FrameSchema, {
        revision: 5,
        connectionEpoch: this.epoch,
        body: {
          case: "ready",
          value: create(ReadySchema, {
            revision: 5,
            contractDigest: digest(this.reportedContract),
            role: this.options.role,
            receiveWindows: this.windows(),
            connectionEpoch: this.epoch,
            sourceEpoch: this.sourceEpoch,
            ...(this.transferAbortNegotiated
              ? { capabilities: create(PeerCapabilitiesSchema, { transferAbort: true }) }
              : {}),
          }),
        },
      })
      if (!this.reservation.reserve(this.budgets.handshakeBytes)) return this.close(FailureCategory.LIMIT)
      this.queue.push({
        frame: ready,
        order: ++this.queueOrder,
        bytes: this.budgets.handshakeBytes,
        available: now,
        key: "",
        count: 0,
        priority: 0,
      })
      this.phase = "confirm"
      this.deadline = now + this.budgets.handshakeTimeoutMs
      this.peerContract = hex(body.contractDigest)
      logDigestMismatch(body.contractDigest)
      return []
    }
    if (
      this.phase !== "ready" ||
      !this.helloHanded ||
      !frame.body.value.connectionEpoch ||
      frame.connectionEpoch !== frame.body.value.connectionEpoch ||
      !frame.body.value.sourceEpoch
    )
      return this.close(FailureCategory.EPOCH)
    const acknowledged = frame.body.value.capabilities?.transferAbort === true
    if (acknowledged && !this.offersTransferAbort) return this.close(FailureCategory.MALFORMED)
    this.transferAbortNegotiated = acknowledged
    this.epoch = frame.body.value.connectionEpoch
    this.sourceEpoch = frame.body.value.sourceEpoch
    this.phase = "established"
    this.deadline = Infinity
    this.peerContract = hex(body.contractDigest)
    logDigestMismatch(body.contractDigest)
    const generated = this.ping(now)
    return [...generated, { type: "ready", epoch: this.epoch, sourceEpoch: this.sourceEpoch }]
  }

  enqueue(body: Frame["body"], reserveBytes: number, now: number): Decision[] {
    if (body.case === "eventBatch") return this.close(FailureCategory.MALFORMED)
    return this.queueFrame(body, reserveBytes, now)
  }

  enqueueEvent(event: EventRecord, metadata: EventMetadata, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const subscription = this.sendingSubscriptions.get(metadata.subscriptionID)
    if (!subscription || subscription.ending || !metadata.sourceEpoch || !sameScope(subscription.scope, metadata.scope))
      return this.close(FailureCategory.DIRECTION)
    const single = create(EventBatchSchema, {
      subscriptionId: metadata.subscriptionID,
      scope: subscription.scope,
      sourceEpoch: metadata.sourceEpoch,
      events: [event],
    })
    const cap = Math.min(
      this.budgets.eventBatchBytes,
      this.tracksEnabled ? this.trackWindowCap(LedgerClass.EVENT) : this.sendWindows.get(LedgerClass.EVENT)!,
    )
    if (eventReservationBytes(single, this.epoch) > cap) {
      this.queue.forEach((record) => {
        if (
          record.frame.body.case !== "eventBatch" ||
          record.frame.body.value.subscriptionId !== metadata.subscriptionID
        )
          return
        record.open = false
        record.available = now
      })
      const queued = this.queueFrame(
        {
          case: "control",
          value: create(ControlSchema, {
            kind: {
              case: "resyncRequired",
              value: create(ResyncRequiredSchema, {
                scope: metadata.scope,
                sourceEpoch: metadata.sourceEpoch,
                messageId: metadata.messageID,
              }),
            },
          }),
        },
        resyncReservationBytes(metadata.scope, metadata.sourceEpoch, metadata.messageID, this.epoch),
        now,
      )
      if (this.state === "closed") return queued
      const marker = this.queue[this.queue.length - 1]
      if (!marker) return this.close(FailureCategory.MALFORMED)
      marker.eventFence = this.eventTicket
      marker.eventKey = this.subscriptionKey(metadata.subscriptionID)
      this.dropped.oversizedInvalidations++
      return [
        ...queued,
        {
          type: "resync",
          subscriptionID: metadata.subscriptionID,
          scope: metadata.scope,
          sourceEpoch: metadata.sourceEpoch,
          messageID: metadata.messageID,
        },
      ]
    }
    if (!this.validEvents(single, "send")) return this.close(FailureCategory.MALFORMED)
    const batchPriority = this.tracksEnabled ? eventBatchPriority(single, subscription.isLog === true) : 0
    const open = this.queue.find(
      (record) =>
        record.open &&
        (!this.tracksEnabled || record.priority === batchPriority) &&
        record.frame.body.case === "eventBatch" &&
        record.frame.body.value.subscriptionId === metadata.subscriptionID,
    )
    const delay = metadata.background ? this.budgets.backgroundCoalesceMs : this.budgets.interactiveCoalesceMs
    if (open && open.frame.body.case === "eventBatch") {
      const batch = open.frame.body.value
      const merged = create(EventBatchSchema, { ...batch, events: [...batch.events, event] })
      const bytes = eventReservationBytes(merged, this.epoch)
      if (
        open.available > now &&
        batch.sourceEpoch === metadata.sourceEpoch &&
        merged.events.length <= this.budgets.eventBatchCount &&
        bytes <= cap
      ) {
        const added = bytes - open.bytes
        const prepared =
          this.prepared && this.classify(this.prepared.record.frame) === LedgerClass.EVENT
            ? this.prepared.record
            : undefined
        const queued = this.queue
          .filter((record) => this.classify(record.frame) === LedgerClass.EVENT)
          .reduce((total, record) => total + record.bytes, prepared?.bytes ?? 0)
        const count = this.queue
          .filter((record) => this.classify(record.frame) === LedgerClass.EVENT)
          .reduce((total, record) => total + record.count, prepared?.count ?? 0)
        if (
          queued + added > this.budgets.eventQueueBytes ||
          count + 1 > this.budgets.eventQueueCount ||
          (this.options.peer === PeerRole.REMOTE_CLIENT &&
            this.eventBulkBytes() + added > this.budgets.relayPeerBytes) ||
          !this.reservation.reserve(added)
        )
          return this.close(FailureCategory.LIMIT)
        open.frame.body.value = merged
        open.bytes = bytes
        open.count++
        open.available = Math.min(open.available, now + delay)
        if (open.count === this.budgets.eventBatchCount) {
          open.open = false
          open.available = now
        }
        return decisions
      }
      open.open = false
      open.available = now
    }
    subscription.sourceEpoch = metadata.sourceEpoch
    const queued = this.queueFrame(
      { case: "eventBatch", value: single },
      eventReservationBytes(single, this.epoch),
      now,
      metadata.background,
    )
    const record = this.queue[this.queue.length - 1]
    if (this.state !== "closed" && record?.frame.body.case === "eventBatch") {
      this.eventTicket++
      record.ticket = this.eventTicket
      record.open = this.budgets.eventBatchCount > 1
      if (!record.open) record.available = now
    }
    return [...decisions, ...queued]
  }

  private queueFrame(
    body: Frame["body"],
    reserveBytes: number,
    now: number,
    background = false,
    flow = false,
    unsupported = false,
  ): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    if (this.phase !== "established") return this.close(FailureCategory.EPOCH)
    const frame = create(FrameSchema, { revision: 5, body })
    const ending = body.case === "streamEnd" ? body.value.subscriptionId : undefined
    if (body.case === "streamEnd") {
      if (!allowed(frame, this.options.role)) return this.close(FailureCategory.DIRECTION)
      const subscription = this.sendingSubscriptions.get(body.value.subscriptionId)
      if (!subscription || subscription.ending) return this.close(FailureCategory.MALFORMED)
      this.queue.forEach((record) => {
        if (record.frame.body.case !== "eventBatch" || record.frame.body.value.subscriptionId !== ending) return
        record.available = now
        record.open = false
      })
    }
    if (this.classify(frame) === LedgerClass.TINY && !flow) return this.close(FailureCategory.DIRECTION)
    if (body.case === "request" && !this.pending.has(body.value.requestId)) return this.close(FailureCategory.MALFORMED)
    if (body.case === "eventBatch") {
      const subscription = this.sendingSubscriptions.get(body.value.subscriptionId)
      if (
        !subscription ||
        !sameScope(subscription.scope, body.value.scope) ||
        body.value.sourceEpoch !== subscription.sourceEpoch
      )
        return this.close(FailureCategory.DIRECTION)
      if (!this.validEvents(body.value, "send")) return this.close(FailureCategory.MALFORMED)
    }
    if (body.case === "result") {
      const pending = this.inbound.get(body.value.requestId)
      if (!unsupported && (!pending || this.validResult(body.value, pending.operation) !== true))
        return this.close(FailureCategory.MALFORMED)
      if (
        (body.value.outcome.case === "assetMetadata" && pending?.assetCount !== undefined) ||
        this.queue.some(
          (record) => record.frame.body.case === "result" && record.frame.body.value.requestId === body.value.requestId,
        ) ||
        (this.prepared?.record.frame.body.case === "result" &&
          this.prepared.record.frame.body.value.requestId === body.value.requestId) ||
        [...this.outgoingTransfers.values()].some((transfer) => transfer.start.requestId === body.value.requestId)
      )
        return this.close(FailureCategory.MALFORMED)
    }
    if (body.case === "bulkStart" || body.case === "bulkPiece" || body.case === "bulkEnd") {
      const failure = this.validateOutgoingBulk(frame)
      if (failure) return this.close(failure)
    }
    const kind = this.classify(frame)
    if (!kind || !allowed(frame, this.options.role)) return this.close(FailureCategory.DIRECTION)
    if (!boundedControl(frame)) return this.close(FailureCategory.MALFORMED)
    const { trackID, priority } = this.frameTrackAndPriority(frame)
    if (!Number.isSafeInteger(reserveBytes) || reserveBytes < 1 || reserveBytes > this.frameCap(this.options.role))
      return this.close(FailureCategory.LIMIT)
    const singleCap =
      trackID !== undefined && kind !== LedgerClass.TINY ? this.trackWindowCap(kind) : this.sendWindows.get(kind)!
    if (reserveBytes > singleCap) return this.close(FailureCategory.LIMIT)
    const queued = this.queue.filter((record) => this.classify(record.frame) === kind)
    const prepared = this.prepared && this.classify(this.prepared.record.frame) === kind ? [this.prepared.record] : []
    const records = [...queued, ...prepared]
    const bytes = records.reduce((total, record) => total + record.bytes, 0)
    const count = frame.body.case === "eventBatch" ? frame.body.value.events.length : 0
    const control = frame.body.case === "control" ? frame.body.value.kind.case : undefined
    const headroom = control === "pong" ? tinyPongHeadroom : control === "ping" ? tinyPingHeadroom : tinyDataHeadroom
    const over =
      kind === LedgerClass.NORMAL
        ? bytes + reserveBytes > this.budgets.normalQueueBytes
        : kind === LedgerClass.EVENT
          ? bytes + reserveBytes > this.budgets.eventQueueBytes ||
            records.reduce((total, record) => total + record.count, 0) + count > this.budgets.eventQueueCount ||
            reserveBytes > this.budgets.eventBatchBytes ||
            count > this.budgets.eventBatchCount
          : kind === LedgerClass.BULK
            ? bytes + reserveBytes > this.budgets.bulkWindowBytes
            : reserveBytes > this.budgets.tinyFrameBytes || !this.hasTinyRoom(headroom, reserveBytes)
    if (over) {
      if (kind === LedgerClass.TINY) return []
      return this.close(FailureCategory.LIMIT)
    }
    if (this.options.peer === PeerRole.REMOTE_CLIENT && (kind === LedgerClass.EVENT || kind === LedgerClass.BULK)) {
      if (this.eventBulkBytes() + reserveBytes > this.budgets.relayPeerBytes) return this.close(FailureCategory.LIMIT)
    }
    if (!this.reservation.reserve(reserveBytes)) return this.close(FailureCategory.LIMIT)
    if (!this.tracksEnabled && !records.length) {
      if (kind === LedgerClass.EVENT) this.lastEvent = ""
      if (kind === LedgerClass.BULK) this.lastBulk = ""
    }
    this.queue.push({
      frame,
      order: ++this.queueOrder,
      ticket: ending ? ++this.eventTicket : undefined,
      bytes: reserveBytes,
      count,
      available:
        now +
        (body.case === "eventBatch"
          ? background
            ? this.budgets.backgroundCoalesceMs
            : this.budgets.interactiveCoalesceMs
          : 0),
      key: ending ? this.subscriptionKey(ending) : streamKey(frame),
      ...(trackID !== undefined ? { trackID } : {}),
      priority,
    })
    if (body.case === "streamEnd") this.sendingSubscriptions.get(body.value.subscriptionId)!.ending = true
    if (body.case === "result" && body.value.outcome.case === "assetMetadata")
      this.inbound.get(body.value.requestId)!.assetCount = body.value.outcome.value.byteCount
    return decisions
  }

  request(operationID: number, scope: Scope, payload: Uint8Array, reserveBytes: number, now: number) {
    const decisions = this.check(now)
    if (this.phase === "closed") return { requestID: undefined, decisions }
    const operation = this.options.operations.find((operation) => operation.operationId === operationID)
    if (
      this.phase !== "established" ||
      !operation ||
      !this.validRequest(operation, scope, payload, this.options.role) ||
      this.requestSlots === 0 ||
      this.requestOrdinal === (1n << 64n) - 1n
    )
      return {
        requestID: undefined,
        decisions: [{ type: "settled", requestID: "", status: "unavailable" } satisfies Decision],
      }
    this.requestOrdinal++
    const requestID = this.requestOrdinal.toString()
    this.pending.set(requestID, { operation, scope, transmitted: false })
    return {
      requestID,
      decisions: this.enqueue(
        {
          case: "request",
          value: create(RequestSchema, {
            requestId: requestID,
            operationId: operationID,
            scope,
            payload,
          }),
        },
        reserveBytes,
        now,
      ),
    }
  }

  cancel(requestID: string, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const pending = this.pending.get(requestID)
    if (!pending) return []
    this.pending.delete(requestID)
    this.reservation.release(pending.assetCharge ?? 0)
    this.removeQueued((frame) => frame.body.case === "request" && frame.body.value.requestId === requestID)
    let declaration: { ordinal: bigint; trackID?: string } | undefined
    this.transfers.forEach((transfer) => {
      if (transfer.start.requestId !== requestID) return
      const ordinal = this.unconsumedHttpDeclaration(transfer)
      if (ordinal !== undefined) declaration = { ordinal, trackID: transfer.http?.trackID }
      this.httpCredits.delete(transfer.start.transferId)
      this.reservation.release((transfer.data?.length ?? 0) + (transfer.assetCharge ?? 0))
      this.transfers.delete(transfer.start.transferId)
    })
    if (pending.transmitted) decisions.push(...this.deferCancel({ case: "requestId", value: requestID }, now))
    if (declaration !== undefined)
      decisions.push(...this.consumeFor(declaration.trackID, LedgerClass.NORMAL, declaration.ordinal, now))
    return [...decisions, { type: "settled", requestID, status: pending.transmitted ? "unknown" : "unsent" }]
  }

  expireRequest(requestID: string, now: number): Decision[] {
    return this.cancel(requestID, now)
  }

  cancelTransfer(transferID: string, now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    const incoming = this.transfers.get(transferID)
    if (incoming?.complete) {
      this.releaseBulk(transferID)
      return [...decisions, { type: "transferCancelled", transferID }]
    }
    if (incoming) {
      const declaration = this.unconsumedHttpDeclaration(incoming)
      const trackID = incoming.http?.trackID
      this.httpCredits.delete(transferID)
      this.reservation.release((incoming.data?.length ?? 0) + (incoming.assetCharge ?? 0))
      this.transfers.delete(transferID)
      this.pending.delete(incoming.start.requestId)
      decisions.push(...this.deferCancel({ case: "transferId", value: transferID }, now))
      if (declaration !== undefined) decisions.push(...this.consumeFor(trackID, LedgerClass.NORMAL, declaration, now))
      return [
        ...decisions,
        { type: "settled", requestID: incoming.start.requestId, status: "unknown" },
        { type: "transferCancelled", transferID },
      ]
    }
    const outgoing = this.outgoingTransfers.get(transferID)
    if (!outgoing) return decisions
    this.removeQueued((frame) => streamKey(frame) === transferID)
    this.outgoingTransfers.delete(transferID)
    this.inbound.delete(outgoing.start.requestId)
    return [...decisions, ...this.releaseHttpBulk(transferID), { type: "transferCancelled", transferID }]
  }

  private unconsumedHttpDeclaration(transfer: Transfer) {
    const http = transfer.http
    return http && (!http.bound || (transfer.start.byteCount === 0n && !http.finished)) ? http.ordinal : undefined
  }

  prepareHandoff(now = this.now): Prepared | undefined {
    this.notifications.push(...this.advance(now))
    if (this.phase === "closed" || this.prepared) return undefined
    const index = this.pick(now)
    if (index < 0) return undefined
    const record = this.queue.splice(index, 1)[0]
    if (!record) return undefined
    const kind = this.classify(record.frame)
    const sentOrdinal =
      kind === undefined
        ? 0n
        : record.trackID !== undefined && kind !== LedgerClass.TINY
          ? (this.trackLedgers.get(record.trackID)?.ledgers.get(kind)?.sentOrdinal ?? 0n)
          : this.ledgers.get(kind)!.sentOrdinal
    if (kind && sentOrdinal === (1n << 64n) - 1n) {
      this.queue.unshift(record)
      this.notifications.push(...this.close(FailureCategory.LIMIT))
      return undefined
    }
    const frame = kind
      ? create(FrameSchema, {
          revision: 5,
          body: record.frame.body,
          connectionEpoch: this.epoch,
          ledger: kind,
          deliveryOrdinal: sentOrdinal + 1n,
          ...(record.trackID === undefined
            ? { tinyConsumedThrough: this.ledgers.get(LedgerClass.TINY)!.consumed }
            : {}),
        })
      : record.frame
    const token: Prepared = {
      frame,
      reservedBytes: record.bytes,
      ...(record.trackID !== undefined ? { trackID: record.trackID } : {}),
      priority: record.priority,
    }
    this.prepared = { token, record, authority: this.authority }
    return token
  }

  abortPrepared(token: Prepared) {
    if (this.prepared?.token !== token) throw new Error("prepared ownership")
    this.queue.unshift(this.prepared.record)
    this.prepared = undefined
  }

  handoff(token: Prepared, exactBytes: number, now: number): Decision[] {
    if (this.prepared?.token !== token) throw new Error("prepared ownership")
    if (this.prepared.authority !== this.authority) return this.close(FailureCategory.DIRECTION, 4403)
    const decisions = this.advance(now)
    if (this.phase === "closed") return decisions
    if (!Number.isSafeInteger(exactBytes) || exactBytes < 1 || exactBytes > token.reservedBytes)
      return this.close(FailureCategory.MALFORMED)
    const kind = this.classify(token.frame)
    if (kind && (!this.rate("send", kind, exactBytes, now) || exactBytes > this.frameCap(this.options.role)))
      return this.close(FailureCategory.LIMIT)
    if (kind) {
      const trackID = this.prepared.record.trackID
      const priority = this.prepared.record.priority
      if (has(token.frame, "tinyConsumedThrough")) this.tinyReceiptSent = token.frame.tinyConsumedThrough
      const delivery: Delivery = {
        ordinal: 0n,
        bytes: exactBytes,
        charge: exactBytes,
        time: now,
        consumed: false,
        key: this.prepared.record.key,
        ticket: this.prepared.record.ticket,
        forwarded: this.prepared.record.forwarded,
        resyncScope:
          token.frame.body.case === "control" && token.frame.body.value.kind.case === "resyncRequired"
            ? token.frame.body.value.kind.value.scope
            : undefined,
      }
      if (trackID !== undefined && kind !== LedgerClass.TINY) {
        if (exactBytes > this.sendAvailable(kind)) return this.close(FailureCategory.LIMIT)
        const trackLedger = this.ensureTrackLedger(trackID, kind)
        if (exactBytes > trackLedger.window - trackLedger.handedBytes) return this.close(FailureCategory.LIMIT)
        trackLedger.sentOrdinal++
        delivery.ordinal = trackLedger.sentOrdinal
        trackLedger.sent.push(delivery)
        if (priority >= 1 && priority <= 3) {
          this.trackRotations[priority] = trackID
          this.dataTurn = (this.dataTurn + 1) % dataTurns.length
        }
      }
      if (trackID === undefined || kind === LedgerClass.TINY) {
        if (
          this.tracksEnabled &&
          kind !== LedgerClass.TINY &&
          exactBytes > this.sendAvailable(kind)
        )
          return this.close(FailureCategory.LIMIT)
        const ledger = this.ledgers.get(kind)!
        ledger.sentOrdinal++
        delivery.ordinal = ledger.sentOrdinal
        ledger.sent.push(delivery)
      }
      this.reservation.release(token.reservedBytes - exactBytes)
      if (kind === LedgerClass.EVENT) {
        this.lastEvent = this.prepared.record.key
        this.eventRun = Math.min(this.budgets.eventToBulkRatio, this.eventRun + 1)
      }
      if (kind === LedgerClass.BULK) {
        this.lastBulk = this.prepared.record.key
        this.eventRun = 0
      }
    }
    if (!kind) this.reservation.release(token.reservedBytes)
    if (token.frame.body.case === "control" && token.frame.body.value.kind.case === "credit") {
      const credit = token.frame.body.value.kind.value
      const ledger = credit.trackId ? this.trackLedgers.get(credit.trackId)?.ledgers : this.ledgers
      if (!credit.transferId) ledger?.get(credit.ledger)?.granted(credit.consumedThrough)
    }
    if (token.frame.body.case === "hello") this.helloHanded = true
    if (token.frame.body.case === "control" && token.frame.body.value.kind.case === "cancel") this.pendingCancels--
    const operation = this.frameOperation(token.frame)
    if (operation) {
      const priority = requestPriority(operation.diagnosticName)
      this.requestTurns.record(priority)
      if (priority === "ordinary") this.readStreak = operation.mutation === MutationClass.READ ? this.readStreak + 1 : 0
    }
    if (token.frame.body.case === "control" && token.frame.body.value.kind.case === "ping") {
      this.outstandingPing = token.frame.body.value.kind.value.id
      this.lastPing = now
    }
    if (token.frame.body.case === "ready") {
      this.readyHanded = true
      this.deadline = now + this.budgets.handshakeTimeoutMs
    }
    if (token.frame.body.case === "request") this.pending.get(token.frame.body.value.requestId)!.transmitted = true
    if (token.frame.body.case === "result") {
      const pending = this.inbound.get(token.frame.body.value.requestId)
      if (pending?.operation.streaming === Streaming.EVENTS && token.frame.body.value.outcome.case === "success")
        this.awaitingSubscription.set(`sent:${token.frame.body.value.requestId}`, pending)
      if (token.frame.body.value.outcome.case !== "assetMetadata") this.inbound.delete(token.frame.body.value.requestId)
    }
    if (token.frame.body.case === "bulkStart")
      this.outgoingTransfers.get(token.frame.body.value.transferId)!.startHanded = token.frame.deliveryOrdinal
    if (token.frame.body.case === "bulkEnd") {
      const transfer = this.outgoingTransfers.get(token.frame.body.value.transferId)!
      this.inbound.delete(transfer.start.requestId)
      this.outgoingTransfers.delete(transfer.start.transferId)
      this.releaseHttpBulk(transfer.start.transferId)
    }
    if (token.frame.body.case === "streamEnd") this.sendingSubscriptions.delete(token.frame.body.value.subscriptionId)
    this.prepared = undefined
    return decisions
  }

  advance(now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase === "closed") return decisions
    if (this.phase === "established") {
      const pongDeadline = this.pongDeadline()
      if (pongDeadline !== undefined && now >= pongDeadline)
        return [...decisions, ...this.terminate(FailureCategory.LIMIT, { deadline: "heartbeat" })]
      const pong = this.flushPong(now)
      const cancels = this.flushCancels(now)
      const httpCredits = this.flushHttpCredits(now)
      const credits = this.flushCredits(now)
      const due = this.pingDue()
      const heartbeat = due !== undefined && now >= due ? this.ping(now) : []
      return [...decisions, ...pong, ...cancels, ...httpCredits, ...credits, ...heartbeat]
    }
    return decisions
  }

  probeNow(now: number): Decision[] {
    const decisions = this.check(now)
    if (this.phase !== "established" || this.outstandingPing !== undefined || !this.hasTinyRoom(tinyPingHeadroom))
      return decisions
    const isPing = (frame: Frame) => frame.body.case === "control" && frame.body.value.kind.case === "ping"
    if (
      (this.prepared && isPing(this.prepared.record.frame)) ||
      this.queue.some((record) => isPing(record.frame))
    )
      return decisions
    return [...decisions, ...this.ping(now)]
  }

  nextDeadline(): number | undefined {
    if (this.phase === "closed") return undefined
    let deadline = this.deadline
    for (const ledger of this.ledgers.values()) {
      if (ledger.kind === LedgerClass.TINY) continue
      const oldest = ledger.sent[0]
      if (oldest) deadline = Math.min(deadline, oldest.time + this.budgets.deliveryTimeoutMs)
    }
    for (const track of this.trackLedgers.values()) {
      if (track.stalled) continue
      for (const ledger of track.ledgers.values()) {
        const oldest = ledger.sent[0]
        if (oldest) deadline = Math.min(deadline, oldest.time + this.budgets.deliveryTimeoutMs)
      }
    }
    for (const owner of this.httpSending.values()) {
      const oldest = owner.handed[0]
      if (oldest) deadline = Math.min(deadline, oldest.time + this.budgets.deliveryTimeoutMs)
    }
    if (this.phase === "established" || this.phase === "confirm") {
      let hasOrdinaryNormal = false
      let hasPriorityNormal = false
      let hasTiny = false
      for (const record of this.queue) {
        const kind = this.classify(record.frame)
        if (kind === LedgerClass.NORMAL) {
          const op = this.frameOperation(record.frame)
          if (!op || requestPriority(op.diagnosticName) === "ordinary") hasOrdinaryNormal = true
          else hasPriorityNormal = true
        } else if (kind === LedgerClass.TINY) {
          hasTiny = true
        }
      }
      if (hasOrdinaryNormal) {
        const release = this.sendRateRelease(LedgerClass.NORMAL, 0, this.now, true)
        if (release !== undefined) deadline = Math.min(deadline, Math.max(release, this.now))
      }
      if (hasPriorityNormal) {
        const release = this.sendRateRelease(LedgerClass.NORMAL, 0, this.now, false)
        if (release !== undefined) deadline = Math.min(deadline, Math.max(release, this.now))
      }
      if (hasTiny) {
        const release = this.sendRateRelease(LedgerClass.TINY, 0, this.now, false)
        if (release !== undefined) deadline = Math.min(deadline, Math.max(release, this.now))
      }
    }
    if (this.phase === "established") {
      for (const record of this.queue) {
        if (record.available > this.now) deadline = Math.min(deadline, record.available)
      }
      const pong = this.pongDeadline()
      if (pong !== undefined) deadline = Math.min(deadline, Math.max(pong, this.now))
      const canReserveTiny =
        this.reservation.limit - this.reservation.used >= this.budgets.tinyFrameBytes &&
        this.sendWindows.get(LedgerClass.TINY)! >= this.budgets.tinyFrameBytes
      if (canReserveTiny) {
        const ping = this.pingDue()
        if (ping !== undefined) deadline = Math.min(deadline, Math.max(ping, this.now))
        if (this.pendingPong !== undefined && this.hasTinyRoom(tinyPongHeadroom)) deadline = Math.min(deadline, this.now)
        if (this.hasTinyRoom(tinyDataHeadroom)) {
          if (this.deferredCancels.length) deadline = Math.min(deadline, this.now)
          const credit = this.creditDeferred(this.now)
          const eventThreshold = this.trackEventCreditThreshold()
          const considerCredit = (ledger: Ledger, track: boolean) => {
            if (!ledger.grantBytes || ledger.consumed === ledger.grantSent) return
            const threshold = track && ledger.kind === LedgerClass.EVENT ? eventThreshold : this.creditThreshold(ledger.kind, track)
            if (ledger.grantBytes >= threshold) {
              if (credit.at !== undefined) deadline = Math.min(deadline, Math.max(credit.at, this.now))
              else if (!credit.deferred) deadline = Math.min(deadline, this.now)
            } else {
              const due = ledger.grantTime! + this.budgets.creditDelayMs
              if (credit.at !== undefined) deadline = Math.min(deadline, Math.max(due, credit.at, this.now))
              else if (!credit.deferred) deadline = Math.min(deadline, Math.max(due, this.now))
            }
          }
          for (const ledger of this.ledgers.values()) considerCredit(ledger, false)
          for (const track of this.trackLedgers.values()) {
            for (const ledger of track.ledgers.values()) considerCredit(ledger, true)
          }
          if (this.httpCredits.size > 0) {
            if (credit.at !== undefined) deadline = Math.min(deadline, Math.max(credit.at, this.now))
            else if (!credit.deferred) deadline = Math.min(deadline, this.now)
          }
        }
      }
    }
    return deadline === Infinity ? undefined : deadline
  }

  snapshot(): ConnectionSnapshot | undefined {
    if (
      this.phase !== "established" ||
      this.dynamicSendBytes ||
      this.queue.length ||
      this.prepared ||
      this.pendingPong !== undefined ||
      this.incoming.size ||
      this.notifications.length ||
      this.pending.size ||
      this.pendingCancels ||
      this.inbound.size ||
      this.awaitingSubscription.size ||
      this.transfers.size ||
      this.outgoingTransfers.size ||
      this.httpSending.size ||
      this.httpCredits.size ||
      [...this.ledgers.values()].some(
        (ledger) =>
          ledger.received.length ||
          ledger.sent.some((record) => record.forwarded) ||
          (ledger.kind !== LedgerClass.TINY && (ledger.sent.length || ledger.grantBytes)),
      ) ||
      [...this.trackLedgers.values()].some((track) =>
        [...track.ledgers.values()].some((ledger) => ledger.received.length || ledger.sent.length || ledger.grantBytes),
      ) ||
      [...this.subscriptions.values(), ...this.sendingSubscriptions.values()].some(
        (subscription) => subscription.hydrating || subscription.buffered.length,
      )
    )
      return undefined
    const trackLedgers: TrackLedgerState[] = [...this.trackLedgers.entries()].map(([trackID, track]) => ({
      trackID,
      ...(track.stalled ? { stalled: true } : {}),
      ledgers: [...track.ledgers.values()].map((ledger) => ({
        kind: ledger.kind,
        window: ledger.window,
        sentOrdinal: ledger.sentOrdinal,
        receivedOrdinal: ledger.receivedOrdinal,
        credited: ledger.credited,
        consumed: ledger.consumed,
        grantSent: ledger.grantSent,
      })),
    }))
    return {
      epoch: this.epoch,
      sourceEpoch: this.sourceEpoch,
      now: this.now,
      started: this.started,
      ...(this.tracksEnabled ? { tracks: true } : {}),
      ...(this.transferAbortNegotiated ? { transferAbort: true as const } : {}),
      ...(this.peerContract === undefined ? {} : { peerContract: this.peerContract }),
      ...(this.reportedContract === undefined ? {} : { reportedContract: this.reportedContract }),
      ledgers: [...this.ledgers.values()].map((ledger) => ({
        kind: ledger.kind,
        window: ledger.window,
        sent: ledger.sent.map((record) => ({ ...record })),
        sentOrdinal: ledger.sentOrdinal,
        receivedOrdinal: ledger.receivedOrdinal,
        credited: ledger.credited,
        consumed: ledger.consumed,
        grantSent: ledger.grantSent,
      })),
      ...(this.tracksEnabled && trackLedgers.length ? { trackLedgers } : {}),
      ...(this.tracksEnabled && this.trackRotations.some((item) => item !== undefined)
        ? { trackRotations: [...this.trackRotations], dataTurn: this.dataTurn }
        : {}),
      sendWindows: [...this.sendWindows],
      rates: this.rates.map((rate) => ({ ...rate })),
      lastEvent: this.lastEvent,
      lastBulk: this.lastBulk,
      ...(this.lastCreditClass !== undefined ? { lastCreditClass: this.lastCreditClass } : {}),
      ...(this.lastCreditTrack !== undefined ? { lastCreditTrack: this.lastCreditTrack } : {}),
      eventRun: this.eventRun,
      lastPing: this.lastPing,
      pingID: this.pingID,
      outstandingPing: this.outstandingPing,
      peerPing: this.peerPing,
      tinyReceiptSent: this.tinyReceiptSent,
      requestOrdinal: this.requestOrdinal,
      authority: this.authority,
      subscriptions: [...this.subscriptions],
      sendingSubscriptions: [...this.sendingSubscriptions],
      dropped: { ...this.dropped },
      eventTicket: this.eventTicket,
      queueOrder: this.queueOrder,
      relayClients: [...this.relayClients],
      relayIdentities: [...this.relayIdentities],
    }
  }

  static restore(options: Options, snapshot: ConnectionSnapshot): Connection {
    if (!(options.now >= snapshot.now)) throw new Error("monotonic time")
    const connection = new Connection({
      ...options,
      epoch: snapshot.epoch,
      sourceEpoch: snapshot.sourceEpoch,
      tracks: options.tracks ?? snapshot.tracks,
    })
    connection.resume(snapshot)
    return connection
  }

  private resume(snapshot: ConnectionSnapshot) {
    this.phase = "established"
    this.deadline = Infinity
    this.epoch = snapshot.epoch
    this.sourceEpoch = snapshot.sourceEpoch
    this.started = snapshot.started
    this.tracksEnabled = Boolean(this.options.tracks ?? snapshot.tracks)
    this.transferAbortNegotiated = snapshot.transferAbort === true
    this.peerContract = snapshot.peerContract
    this.reportedContract = snapshot.reportedContract
    this.readyHanded = true
    this.helloHanded = true
    for (const state of snapshot.ledgers) {
      const ledger = this.ledgers.get(state.kind)
      if (!ledger || (state.kind !== LedgerClass.TINY && state.sent.length)) throw new Error("ledger snapshot")
      ledger.window = state.window
      ledger.sent.push(...state.sent.map((record) => ({ ...record })))
      ledger.sentOrdinal = state.sentOrdinal
      ledger.receivedOrdinal = state.receivedOrdinal
      ledger.credited = state.credited
      ledger.consumed = state.consumed
      ledger.grantSent = state.grantSent
    }
    this.trackLedgers.clear()
    for (const track of snapshot.trackLedgers ?? []) {
      const ledgers = new Map<LedgerClass, Ledger>()
      for (const state of track.ledgers) {
        if (state.kind === LedgerClass.TINY || !this.ledgers.has(state.kind)) throw new Error("track ledger snapshot")
        const ledger = new Ledger(state.kind, state.window)
        ledger.sentOrdinal = state.sentOrdinal
        ledger.receivedOrdinal = state.receivedOrdinal
        ledger.credited = state.credited
        ledger.consumed = state.consumed
        ledger.grantSent = state.grantSent
        ledgers.set(state.kind, ledger)
      }
      this.trackLedgers.set(track.trackID, { ledgers, stalled: Boolean(track.stalled) })
    }
    this.dataTurn = snapshot.dataTurn ?? 0
    this.trackRotations = [
      snapshot.trackRotations?.[0],
      snapshot.trackRotations?.[1],
      snapshot.trackRotations?.[2],
      snapshot.trackRotations?.[3],
    ]
    this.sendWindows = new Map(snapshot.sendWindows)
    this.rates = snapshot.rates.map((rate) => ({ ...rate }))
    this.lastEvent = snapshot.lastEvent
    this.lastBulk = snapshot.lastBulk
    this.lastCreditClass = snapshot.lastCreditClass
    this.lastCreditTrack = snapshot.lastCreditTrack
    this.eventRun = snapshot.eventRun
    this.lastPing = snapshot.lastPing
    this.pingID = snapshot.pingID
    this.outstandingPing = snapshot.outstandingPing
    this.peerPing = snapshot.peerPing
    this.tinyReceiptSent = snapshot.tinyReceiptSent
    this.requestOrdinal = snapshot.requestOrdinal
    this.authority = snapshot.authority
    this.subscriptions = new Map(snapshot.subscriptions)
    this.sendingSubscriptions = new Map(snapshot.sendingSubscriptions)
    this.dropped = { ...snapshot.dropped }
    this.eventTicket = snapshot.eventTicket
    this.queueOrder = snapshot.queueOrder
    this.relayClients = new Map(snapshot.relayClients)
    this.relayIdentities = new Map(snapshot.relayIdentities)
    if (!this.reservation.reserve(this.retainedBytes)) throw new Error("reservation")
  }

  private hasTinyRoom(headroom: number, frameBytes = this.budgets.tinyFrameBytes): boolean {
    const ledger = this.ledgers.get(LedgerClass.TINY)!
    let count = ledger.sent.length
    let bytes = ledger.handedBytes
    for (const record of this.queue) {
      if (this.classify(record.frame) !== LedgerClass.TINY) continue
      count++
      bytes += record.bytes
    }
    const prepared = this.prepared?.record
    if (prepared && this.classify(prepared.frame) === LedgerClass.TINY) {
      count++
      bytes += prepared.bytes
    }
    const countLimit = this.budgets.tinyCount - Math.min(headroom, Math.max(0, this.budgets.tinyCount - 1))
    const reserved = Math.min(
      headroom,
      Math.max(0, Math.floor(this.budgets.tinyBytes / this.budgets.tinyFrameBytes) - 1),
    )
    return count < countLimit && bytes + frameBytes <= this.budgets.tinyBytes - reserved * this.budgets.tinyFrameBytes
  }

  private check(now: number): Decision[] {
    if (!Number.isFinite(now) || now < this.now) throw new Error("monotonic time")
    this.now = now
    if (this.phase === "closed") return []
    if (now >= this.deadline) return this.terminate(FailureCategory.INCOMPATIBLE, { deadline: "handshake" })
    if (
      [...this.ledgers.values()].some((ledger) => ledger.kind !== LedgerClass.TINY && ledger.stalled(now, this.budgets))
    )
      return this.terminate(FailureCategory.LIMIT, { deadline: "delivery" })
    if (
      [...this.httpSending.values()].some(
        (owner) => owner.handed[0] && now - owner.handed[0].time >= this.budgets.deliveryTimeoutMs,
      )
    )
      return this.terminate(FailureCategory.LIMIT, { deadline: "delivery" })
    return this.collectStalledTracks(now)
  }

  private collectStalledTracks(now: number): Decision[] {
    if (!this.tracksEnabled) return []
    const decisions: Decision[] = []
    for (const [trackID, track] of this.trackLedgers) {
      if (track.stalled) continue
      if ([...track.ledgers.values()].some((ledger) => ledger.stalled(now, this.budgets))) {
        track.stalled = true
        decisions.push({ type: "trackStalled", trackID })
      }
    }
    return decisions
  }

  close(category: FailureCategory = FailureCategory.EPOCH, closeCode?: number, reason?: string): Decision[] {
    return this.terminate(category, reason ? { reason } : {}, closeCode)
  }

  private terminate(category: FailureCategory, detail: CloseDetail, closeCode?: number): Decision[] {
    if (this.phase === "closed") return []
    const code = closeCode ?? (this.phase === "established" ? 1002 : 1008)
    const forwarded = [
      ...this.queue,
      ...(this.prepared ? [this.prepared.record] : []),
      ...[...this.ledgers.values()].flatMap((ledger) => ledger.sent),
      ...[...this.trackLedgers.values()].flatMap((track) => [...track.ledgers.values()].flatMap((ledger) => ledger.sent)),
    ]
      .filter((record) => record.forwarded)
      .map((record): Decision => ({ type: "eventBatchReleased", ticket: record.ticket!, consumed: false }))
    const httpReleased = [...this.httpSending.keys()].flatMap((id) => this.releaseHttpBulk(id))
    this.reservation.release(this.assetMetadataRetainedBytes + this.relayInterestRetainedBytes)
    this.phase = "closed"
    this.dynamicSendBytes = 0
    this.httpCredits.clear()
    this.incoming.forEach((token) => this.reservation.release(token.byteLength))
    this.incoming.clear()
    this.queue.forEach((record) => this.reservation.release(record.bytes))
    this.queue = []
    if (this.prepared) this.reservation.release(this.prepared.record.bytes)
    this.prepared = undefined
    this.ledgers.forEach((ledger) => {
      this.reservation.release(ledger.handedBytes + ledger.receivedBytes)
      ledger.sent.length = 0
      ledger.received.length = 0
    })
    this.trackLedgers.forEach((track) => {
      track.ledgers.forEach((ledger) => {
        this.reservation.release(ledger.handedBytes + ledger.receivedBytes)
        ledger.sent.length = 0
        ledger.received.length = 0
      })
    })
    this.trackLedgers.clear()
    this.trackRotations = [undefined, undefined, undefined, undefined]
    this.dataTurn = 0
    this.lastCreditClass = undefined
    this.lastCreditTrack = undefined
    const settled = [...this.pending].map(
      (entry): Decision => ({
        type: "settled",
        requestID: entry[0],
        status: entry[1].transmitted ? "unknown" : "unsent",
      }),
    )
    this.pending.clear()
    this.pendingCancels = 0
    this.deferredCancels = []
    this.inbound.clear()
    this.awaitingSubscription.clear()
    this.reservation.release(this.bulkRetainedBytes)
    this.transfers.clear()
    this.relayClients.clear()
    this.relayIdentities.clear()
    this.outgoingTransfers.clear()
    this.subscriptions.forEach((subscription) => this.clearHydration(subscription))
    this.subscriptions.clear()
    this.sendingSubscriptions.clear()
    return [
      ...httpReleased,
      ...forwarded,
      ...settled,
      { type: "closed", code, category, ...detail },
    ]
  }

  takeDecisions() {
    return this.notifications.splice(0)
  }

  updateAuthority(version: number, authorized: boolean, now: number, code: 4401 | 4403 = 4403): Decision[] {
    const decisions = this.check(now)
    if (!Number.isSafeInteger(version) || version <= this.authority) throw new Error("authority version")
    this.authority = version
    return authorized ? decisions : [...decisions, ...this.close(FailureCategory.DIRECTION, code)]
  }

  restart(now: number): Decision[] {
    const decisions = this.check(now)
    return [...decisions, ...this.close(FailureCategory.EPOCH, 1012)]
  }

  consume(kind: LedgerClass, ordinal: bigint, now: number): Decision[] {
    const decisions = this.advance(now)
    if (this.phase === "closed") return decisions
    const bytes = this.ledgers.get(kind)?.consume(ordinal, now)
    if (bytes === undefined) return this.close(FailureCategory.MALFORMED)
    this.reservation.release(bytes)
    return [...decisions, ...this.flushCredits(now)]
  }

  dynamicEventWindow(owned: number) {
    const kind = LedgerClass.EVENT
    const window = this.classWindowCap(kind)
    const remaining = window - this.dynamicSendBytes + owned
    const quantum = Math.min(1024, Math.floor(window / 4))
    const limit = Math.min(this.trackWindowCap(kind), Math.floor(window / 2), this.budgets.eventBatchBytes, this.budgets.serverFrameBytes)
    return { limit, target: Math.min(limit, Math.max(quantum, Math.floor(remaining / 2))) }
  }

  reserveDynamicSend(bytes: number): boolean {
    if (this.phase !== "established" || !this.tracksEnabled || !Number.isSafeInteger(bytes) || bytes < 1) return false
    const kind = LedgerClass.EVENT
    const prepared = this.prepared && this.classify(this.prepared.record.frame) === kind ? this.prepared.record.bytes : 0
    if (bytes > this.sendAvailable(kind) - prepared) return false
    this.dynamicSendBytes += bytes
    return true
  }

  releaseDynamicSend(bytes: number): void {
    if (this.phase === "closed") return
    if (!Number.isSafeInteger(bytes) || bytes < 0 || bytes > this.dynamicSendBytes) throw new Error("dynamic send reservation")
    this.dynamicSendBytes -= bytes
  }

  admitDynamicEvent(trackID: string, ordinal: bigint, bytes: number): boolean {
    if (this.phase !== "established" || !this.tracksEnabled || !trackID.startsWith("delivery:") ||
      !Number.isSafeInteger(bytes) || bytes < 1 || bytes > this.budgets.eventBatchBytes) return false
    const kind = LedgerClass.EVENT
    const ledger = this.trackLedgers.get(trackID)?.ledgers.get(kind)
    if (ordinal !== (ledger?.receivedOrdinal ?? 0n) + 1n ||
      bytes > this.trackWindowCap(kind) - (ledger?.outstandingBytes ?? 0) ||
      bytes > this.classWindowCap(kind) - this.totalOutstandingReceivedBytes(kind)) return false
    const target = ledger ?? this.ensureTrackLedger(trackID, kind)
    target.receivedOrdinal = ordinal
    target.received.push({ ordinal, charge: bytes, bytes: 0, time: this.now, consumed: false })
    return true
  }

  consumeTrack(
    trackID: string,
    kind: LedgerClass,
    ordinal: bigint | number,
    now: number,
    bytes?: number,
  ): Decision[] {
    const decisions = this.advance(now)
    if (this.phase === "closed") return decisions
    if (!trackID || kind === LedgerClass.TINY || !this.ledgers.has(kind)) return this.close(FailureCategory.MALFORMED)
    const ord =
      typeof ordinal === "bigint"
        ? ordinal
        : Number.isSafeInteger(ordinal) && ordinal >= 1
          ? BigInt(ordinal)
          : 0n
    if (ord < 1n) return this.close(FailureCategory.MALFORMED)
    const existing = this.trackLedgers.get(trackID)?.ledgers.get(kind)
    if (kind === LedgerClass.EVENT && trackID.startsWith("delivery:")) {
      if (ord <= (existing?.consumed ?? 0n)) return decisions
      if (ord > (existing?.receivedOrdinal ?? 0n) && !this.admitDynamicEvent(trackID, ord, bytes ?? 0))
        return [...decisions, { type: "trackStalled", trackID }]
      const ledger = this.ensureTrackLedger(trackID, kind)
      for (const item of ledger.received) {
        if (item.ordinal > ord) break
        if (item.consumed) continue
        item.consumed = true
        ledger.grantBytes += item.charge
      }
      ledger.consumed = ord
      ledger.grantTime ??= now
      return [...decisions, ...this.flushCredits(now)]
    }
    if (existing && existing.receivedOrdinal > 0n) {
      const freed = existing.consume(ord, now)
      if (freed === undefined) return this.close(FailureCategory.MALFORMED)
      this.reservation.release(freed)
      return [...decisions, ...this.flushCredits(now)]
    }
    if (!this.tracksEnabled) return this.close(FailureCategory.MALFORMED)
    const ledger = this.ensureTrackLedger(trackID, kind)
    if (ord > ledger.consumed) {
      ledger.consumed = ord
      ledger.grantBytes += bytes !== undefined && Number.isSafeInteger(bytes) && bytes > 0 ? bytes : 1
      ledger.grantTime ??= now
    }
    return [...decisions, ...this.flushCredits(now)]
  }

  resetTrack(trackID: string, now: number): Decision[] {
    if (this.phase === "closed") return []
    if (!Number.isFinite(now) || now < this.now) throw new Error("monotonic time")
    this.now = now
    const decisions: Decision[] = []
    if (trackID.startsWith("bulk/")) {
      const id = trackID.slice(5)
      const incoming = this.transfers.get(id)
      if ((incoming && !incoming.complete) || this.outgoingTransfers.has(id))
        decisions.push(...this.cancelTransfer(id, now))
    }
    const belongs = (record: Queued) => {
      const body = record.frame.body
      return record.trackID === trackID ||
        (body.case === "control" && body.value.kind.case === "credit" && body.value.kind.value.trackId === trackID)
    }
    let released = 0
    this.queue = this.queue.filter((record) => {
      if (!belongs(record)) return true
      released += record.bytes
      if (record.forwarded)
        decisions.push({ type: "eventBatchReleased", ticket: record.ticket!, consumed: false })
      return false
    })
    if (this.prepared && belongs(this.prepared.record)) {
      released += this.prepared.record.bytes
      if (this.prepared.record.forwarded)
        decisions.push({ type: "eventBatchReleased", ticket: this.prepared.record.ticket!, consumed: false })
      this.prepared = undefined
    }
    const track = this.trackLedgers.get(trackID)
    if (track) {
      for (const ledger of track.ledgers.values()) {
        released += ledger.handedBytes + ledger.receivedBytes
        for (const record of ledger.sent) {
          if (record.forwarded)
            decisions.push({ type: "eventBatchReleased", ticket: record.ticket!, consumed: false })
        }
      }
      this.trackLedgers.delete(trackID)
    }
    if (released > 0) this.reservation.release(released)
    return decisions
  }

  private consumeFor(trackID: string | undefined, kind: LedgerClass, ordinal: bigint, now: number): Decision[] {
    if (trackID !== undefined && kind !== LedgerClass.TINY) return this.consumeTrack(trackID, kind, ordinal, now)
    return this.consume(kind, ordinal, now)
  }

  ledger(kind: LedgerClass) {
    const ledger = this.ledgers.get(kind)!
    return {
      handedBytes: ledger.handedBytes,
      receivedBytes: ledger.receivedBytes,
      outstandingBytes: ledger.outstandingBytes,
      handedCount: ledger.sent.length,
      receivedCount: ledger.received.length,
      queuedBytes:
        this.queue
          .filter((record) => this.classify(record.frame) === kind)
          .reduce((total, record) => total + record.bytes, 0) +
        (this.prepared && this.classify(this.prepared.record.frame) === kind ? this.prepared.record.bytes : 0),
      sentOrdinal: ledger.sentOrdinal,
      receivedOrdinal: ledger.receivedOrdinal,
      consumed: ledger.consumed,
    }
  }

  private established(token: Incoming, frame: Frame, now: number): Decision[] {
    if (frame.revision !== 5) return this.close(FailureCategory.INCOMPATIBLE)
    if (!has(frame, "connectionEpoch") || frame.connectionEpoch !== this.epoch) return this.close(FailureCategory.EPOCH)
    const kind = this.classify(frame)
    if (!kind || !allowed(frame, this.options.peer)) return this.close(FailureCategory.DIRECTION)
    if (!boundedControl(frame)) return this.close(FailureCategory.MALFORMED)
    if (!has(frame, "ledger") || frame.ledger !== kind || !has(frame, "deliveryOrdinal"))
      return this.close(FailureCategory.MALFORMED)
    if (this.phase === "confirm") {
      if (
        !this.readyHanded ||
        !(frame.body.case === "request" || (frame.body.case === "control" && frame.body.value.kind.case === "ping"))
      )
        return this.close(FailureCategory.EPOCH)
      this.phase = "established"
      this.deadline = Infinity
      this.lastPing = now
    }
    const trackID = this.incomingTrackID(frame)
    const ledger =
      trackID !== undefined && kind !== LedgerClass.TINY
        ? this.ensureTrackLedger(trackID, kind)
        : this.ledgers.get(kind)!
    if (frame.deliveryOrdinal !== ledger.receivedOrdinal + 1n) return this.close(FailureCategory.MALFORMED)
    const classCap = this.classWindowCap(kind)
    const aggregateExceeded =
      this.tracksEnabled &&
      kind !== LedgerClass.TINY &&
      token.byteLength > classCap - this.totalOutstandingReceivedBytes(kind)
    const windowLimit = trackID !== undefined && kind !== LedgerClass.TINY ? this.trackWindowCap(kind) : ledger.window
    if (
      aggregateExceeded ||
      token.byteLength > windowLimit - ledger.outstandingBytes ||
      (kind === LedgerClass.TINY &&
        (token.byteLength > this.budgets.tinyFrameBytes ||
          ledger.receivedOrdinal - this.tinyReceiptSent >= BigInt(this.budgets.tinyCount))) ||
      !this.rate("receive", kind, token.byteLength, now)
    )
      return this.close(FailureCategory.LIMIT)
    if (has(frame, "tinyConsumedThrough")) {
      const tiny = this.ledgers.get(LedgerClass.TINY)!
      const receipt = frame.tinyConsumedThrough
      if (receipt < 0n) return this.close(FailureCategory.MALFORMED)
      if (!this.tracksEnabled || receipt >= tiny.credited) {
        const freed = tiny.credit(receipt, true)
        if (freed === undefined) return this.close(FailureCategory.MALFORMED)
        this.reservation.release(freed)
      }
    }
    this.incoming.delete(token)
    ledger.receivedOrdinal++
    ledger.received.push({
      ordinal: frame.deliveryOrdinal,
      bytes: token.byteLength,
      charge: token.byteLength,
      time: now,
      consumed: false,
    })
    if (frame.body.case === "streamEnd") {
      const subscriptionID = frame.body.value.subscriptionId
      const subscription = this.subscriptions.get(subscriptionID)
      if (!subscription && this.abandoned.delete(subscriptionID)) {
        const consumed = this.consumeFor(trackID, LedgerClass.EVENT, frame.deliveryOrdinal, now)
        this.dropped.events++
        return [...consumed, { type: "dropped", reason: "unknown" }]
      }
      if (!subscription || subscription.hydrating || subscription.invalidated || subscription.resyncRequired)
        return this.close(FailureCategory.MALFORMED)
      const decisions =
        this.options.role === PeerRole.RELAY ? [] : this.consumeFor(trackID, kind, frame.deliveryOrdinal, now)
      if (this.state === "closed") return decisions
      return [...decisions, ...this.releaseSubscription(subscriptionID, now), { type: "streamEnded", subscriptionID }]
    }
    if (frame.body.case === "eventBatch")
      return this.applyEvents(frame.body.value, frame.deliveryOrdinal, token.byteLength, now, trackID)
    if (frame.body.case === "request") {
      const request = frame.body.value
      const operation = this.options.operations.find((operation) => operation.operationId === request.operationId)
      if (
        !request.requestId ||
        !request.operationId ||
        !request.scope ||
        request.payload.length > this.budgets.inlineBytes ||
        this.inbound.has(request.requestId)
      )
        return this.close(FailureCategory.MALFORMED)
      if (
        this.inbound.size + [...this.awaitingSubscription.keys()].filter((key) => key.startsWith("sent:")).length >=
        this.budgets.pendingRequests
      )
        return this.close(FailureCategory.LIMIT)
      if (!operation || (this.remote && !request.scope.target.case))
        return this.remote
          ? this.rejectUnsupported(request, frame.deliveryOrdinal, now)
          : this.close(FailureCategory.MALFORMED)
      const validity = this.requestValidity(operation, request.scope, request.payload, this.options.peer)
      if (validity === "unsupported") return this.rejectUnsupported(request, frame.deliveryOrdinal, now)
      if (!validity) return this.close(FailureCategory.MALFORMED)
      this.inbound.set(request.requestId, { operation, scope: request.scope, transmitted: true })
      return [{ type: "dispatch", requestID: request.requestId, request, operation, ordinal: frame.deliveryOrdinal }]
    }
    if (frame.body.case === "result") {
      const result = frame.body.value
      const pending = this.pending.get(result.requestId)
      if (!pending) {
        if (
          !/^[1-9][0-9]*$/.test(result.requestId) ||
          result.requestId.length > 20 ||
          BigInt(result.requestId) > this.requestOrdinal
        )
          return this.close(FailureCategory.MALFORMED)
        const consumed = this.consume(kind, frame.deliveryOrdinal, now)
        this.dropped.results++
        return [...consumed, { type: "dropped", reason: "late" }]
      }
      const validity = pending.transmitted && this.validResult(result, pending.operation)
      const unreadable =
        validity === "unreadable" &&
        this.options.role === PeerRole.REMOTE_CLIENT &&
        pending.operation.streaming !== Streaming.EVENTS &&
        pending.operation.streaming !== Streaming.ASSET_BULK
      if (validity !== true && !unreadable) return this.close(FailureCategory.MALFORMED)
      if ([...this.transfers.values()].some((transfer) => transfer.start.requestId === result.requestId))
        return this.close(FailureCategory.MALFORMED)
      if (result.outcome.case === "assetMetadata") {
        if (pending.assetCount !== undefined) return this.close(FailureCategory.MALFORMED)
        const charge = this.options.role === PeerRole.RELAY ? 0 : token.byteLength
        if (charge && !this.reservation.reserve(charge)) return this.close(FailureCategory.LIMIT)
        pending.assetCount = result.outcome.value.byteCount
        pending.asset = this.options.role === PeerRole.RELAY ? undefined : result.outcome.value
        pending.assetCharge = charge
        return [
          ...(charge ? this.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, now) : []),
          {
            type: "assetMetadata",
            requestID: result.requestId,
            metadata: result.outcome.value,
            frame,
            ordinal: frame.deliveryOrdinal,
          },
        ]
      }
      this.reservation.release(pending.assetCharge ?? 0)
      this.pending.delete(result.requestId)
      if (pending.operation.streaming === Streaming.EVENTS && result.outcome.case === "success")
        this.awaitingSubscription.set(result.requestId, pending)
      return [
        {
          type: "settled",
          requestID: result.requestId,
          status: unreadable ? "unreadable" : result.outcome.case === "success" ? "success" : "rejected",
          settlement: result.settlement,
          payload: result.outcome.value,
        },
      ]
    }
    if (frame.body.case === "bulkStart" || frame.body.case === "bulkPiece" || frame.body.case === "bulkEnd")
      return this.applyBulk(frame, now, trackID)
    if (frame.body.case !== "control") return [{ type: "control", frame }]
    const control = frame.body.value.kind
    if (control.case === "failure") return this.close(control.value.category)
    if (control.case === "resyncRequired") {
      if (!control.value.scope) return this.close(FailureCategory.MALFORMED)
      this.subscriptions.forEach((subscription) => {
        if (!sameScope(subscription.scope, control.value.scope)) return
        this.clearHydration(subscription)
        subscription.invalidated = true
        subscription.resyncRequired = true
      })
      const consumed = this.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, now)
      return [
        ...consumed,
        {
          type: "resync",
          scope: control.value.scope,
          sourceEpoch: control.value.sourceEpoch,
          messageID: control.value.messageId || undefined,
        },
      ]
    }
    const forwarded: Decision[] = []
    if (control.case === "credit") {
      const hasTransfer = isFieldSet(control.value, CreditSchema.fields.find((field) => field.localName === "transferId")!)
      const hasTrack = isFieldSet(control.value, CreditSchema.fields.find((field) => field.localName === "trackId")!)
      if (control.value.ledger === LedgerClass.TINY || !this.ledgers.has(control.value.ledger) || (hasTransfer && hasTrack))
        return this.close(FailureCategory.MALFORMED)
      if (hasTransfer) {
        const owner = this.httpSending.get(control.value.transferId)
        if (
          control.value.ledger !== LedgerClass.BULK ||
          !owner ||
          control.value.consumedThrough <= owner.through ||
          !owner.handed.some((piece) => piece.index === control.value.consumedThrough)
        )
          return this.close(FailureCategory.MALFORMED)
        const released = owner.handed
          .filter((piece) => piece.index <= control.value.consumedThrough)
          .reduce((total, piece) => total + piece.bytes, 0)
        owner.handed = owner.handed.filter((piece) => piece.index > control.value.consumedThrough)
        owner.through = control.value.consumedThrough
        this.reservation.release(released)
        forwarded.push({
          type: "httpBulkReleased",
          transferID: control.value.transferId,
          through: owner.through,
          consumed: true,
        })
      }
      if (hasTrack) {
        if (!control.value.trackId || control.value.consumedThrough === 0n || !this.tracksEnabled)
          return this.close(FailureCategory.MALFORMED)
        const trackLedger = this.trackLedgers.get(control.value.trackId)?.ledgers.get(control.value.ledger)
        if (trackLedger && trackLedger.sentOrdinal > 0n) {
          const tickets = trackLedger.sent
            .filter((record) => record.forwarded && record.ordinal <= control.value.consumedThrough && !record.consumed)
            .map((record) => record.ticket!)
          const freed = trackLedger.credit(control.value.consumedThrough, false)
          if (freed === undefined) return this.close(FailureCategory.MALFORMED)
          this.reservation.release(freed)
          forwarded.push(...tickets.map((ticket): Decision => ({ type: "eventBatchReleased", ticket, consumed: true })))
        }
      }
      if (!hasTransfer && !hasTrack) {
        const ledger = this.ledgers.get(control.value.ledger)!
        const tickets = ledger.sent
          .filter((record) => record.forwarded && record.ordinal <= control.value.consumedThrough && !record.consumed)
          .map((record) => record.ticket!)
        const freed = ledger.credit(control.value.consumedThrough, false)
        if (freed === undefined) return this.close(FailureCategory.MALFORMED)
        this.reservation.release(freed)
        forwarded.push(...tickets.map((ticket): Decision => ({ type: "eventBatchReleased", ticket, consumed: true })))
      }
    }
    if (control.case === "ping" && control.value.id > this.peerPing) {
      this.peerPing = control.value.id
      this.pendingPong = control.value.id
    }
    if (control.case === "pong" && control.value.id === this.outstandingPing) this.outstandingPing = undefined
    const cancellations: Decision[] = []
    if (control.case === "cancel" && control.value.target.case === "requestId") {
      const requestID = control.value.target.value
      const pending = this.inbound.get(requestID)
      if (pending) {
        this.inbound.delete(requestID)
        this.removeQueued((frame) => frame.body.case === "result" && frame.body.value.requestId === requestID)
        this.outgoingTransfers.forEach((transfer, transferID) => {
          if (transfer.start.requestId !== requestID) return
          this.removeQueued((frame) => streamKey(frame) === transferID)
          this.outgoingTransfers.delete(transferID)
          cancellations.push(...this.releaseHttpBulk(transferID))
        })
        cancellations.push({
          type: "cancelled",
          requestID,
          mutation: pending.operation.mutation === MutationClass.MUTATION,
        })
      }
    }
    if (control.case === "cancel" && control.value.target.case === "transferId") {
      const transferID = control.value.target.value
      const transfer = this.outgoingTransfers.get(transferID)
      if (transfer) {
        this.removeQueued((frame) => streamKey(frame) === transferID)
        this.outgoingTransfers.delete(transferID)
        cancellations.push(...this.releaseHttpBulk(transferID))
        this.inbound.delete(transfer.start.requestId)
        cancellations.push({ type: "transferCancelled", transferID })
      }
    }
    if (kind === LedgerClass.TINY) {
      const bytes = ledger.consume(frame.deliveryOrdinal, now)!
      this.reservation.release(bytes)
      return [...cancellations, ...forwarded]
    }
    return [...forwarded, { type: "control", frame }]
  }

  private validRequest(operation: OperationDescriptor, scope: Scope | undefined, payload: Uint8Array, role: PeerRole) {
    return this.requestValidity(operation, scope, payload, role) === true
  }

  private get remote() {
    return this.options.role === PeerRole.RELAY || this.options.peer === PeerRole.RELAY
  }

  private requestValidity(
    operation: OperationDescriptor,
    scope: Scope | undefined,
    payload: Uint8Array,
    role: PeerRole,
  ) {
    const expected = scope?.target.case?.replace(/[A-Z]/g, (letter) => `_${letter}`).toUpperCase()
    if (
      !scope ||
      !operation.roles.includes(role) ||
      !(operation.roleScopes.find((rule) => rule.role === role)?.scopes ?? [operation.scope]).some(
        (kind) => ScopeKind[kind] === expected,
      ) ||
      payload.length > this.budgets.inlineBytes
    )
      return false
    try {
      ;(this.remote ? validateCompatible : validateBinary)(operation.requestType, payload)
      return true
    } catch (error) {
      return error instanceof UnsupportedVariant ? "unsupported" : false
    }
  }

  private rejectUnsupported(request: Request, ordinal: bigint, now: number): Decision[] {
    const body = {
      case: "result",
      value: create(ResultSchema, {
        requestId: request.requestId,
        operationId: request.operationId,
        settlement: Settlement.COMPLETED,
        outcome: {
          case: "error",
          value: create(TypedPayloadSchema, {
            typeName: Connector_ErrorSchema.typeName,
            payload: encodeStrict(
              Connector_ErrorSchema,
              create(Connector_ErrorSchema, {
                code: Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION,
                message: encodeLossless("Unsupported operation or request variant"),
              }),
            ),
          }),
        },
      }),
    } as const
    const consumed = this.consume(LedgerClass.NORMAL, ordinal, now)
    const bytes = encodeStrict(
      FrameSchema,
      create(FrameSchema, {
        revision: WireLimit.REVISION,
        connectionEpoch: this.epoch,
        ledger: LedgerClass.NORMAL,
        deliveryOrdinal: (1n << 64n) - 1n,
        tinyConsumedThrough: (1n << 64n) - 1n,
        body,
      }),
    ).length
    return [...consumed, ...this.queueFrame(body, bytes, now, false, false, true)]
  }

  private clearHydration(subscription: Subscription) {
    subscription.buffered.forEach((record) => this.reservation.release(record.bytes))
    subscription.buffered = []
  }

  private applyEvents(
    batch: EventBatch,
    ordinal: bigint,
    bytes: number,
    now: number,
    trackID?: string,
  ): Decision[] {
    if (!this.validEvents(batch)) return this.close(FailureCategory.MALFORMED)
    const subscription = this.subscriptions.get(batch.subscriptionId)
    if (!subscription) {
      const consumed = this.consumeFor(trackID, LedgerClass.EVENT, ordinal, now)
      this.dropped.events++
      return [...consumed, { type: "dropped", reason: "unknown" }]
    }
    if (!sameScope(subscription.scope, batch.scope)) return this.close(FailureCategory.DIRECTION)
    if (bytes > this.budgets.eventBatchBytes || batch.events.length > this.budgets.eventBatchCount)
      return this.close(FailureCategory.LIMIT)
    if (!subscription.hydrating && batch.sourceEpoch !== subscription.sourceEpoch) {
      this.clearHydration(subscription)
      subscription.resyncRequired = true
      const consumed = this.consumeFor(trackID, LedgerClass.EVENT, ordinal, now)
      return [
        ...consumed,
        {
          type: "resync",
          subscriptionID: batch.subscriptionId,
          scope: subscription.scope,
          sourceEpoch: batch.sourceEpoch,
        },
      ]
    }
    if (subscription.invalidated) {
      const consumed = this.consumeFor(trackID, LedgerClass.EVENT, ordinal, now)
      this.dropped.events++
      return [...consumed, { type: "dropped", reason: "late" }]
    }
    if (!subscription.hydrating) return [{ type: "events", subscriptionID: batch.subscriptionId, batch, ordinal }]
    const count = [...this.subscriptions.values()]
      .flatMap((subscription) => subscription.buffered)
      .reduce((total, record) => total + record.batch.events.length, 0)
    if (
      this.hydrationBytes + bytes > this.budgets.eventQueueBytes ||
      count + batch.events.length > this.budgets.eventQueueCount ||
      !this.reservation.reserve(bytes)
    ) {
      this.clearHydration(subscription)
      subscription.invalidated = true
      subscription.resyncRequired = true
      const consumed = this.consumeFor(trackID, LedgerClass.EVENT, ordinal, now)
      return [
        ...consumed,
        {
          type: "resync",
          subscriptionID: batch.subscriptionId,
          scope: subscription.scope,
          sourceEpoch: subscription.sourceEpoch,
        },
      ]
    }
    subscription.buffered.push({ batch, bytes })
    return this.consumeFor(trackID, LedgerClass.EVENT, ordinal, now)
  }

  private validEvents(batch: EventBatch, direction: "receive" | "send" = "receive") {
    const subscription = (direction === "receive" ? this.subscriptions : this.sendingSubscriptions).get(
      batch.subscriptionId,
    )
    return batch.events.every(
      (record) =>
        !!record.eventId &&
        !!record.event &&
        this.options.eventTypes.includes(record.event.typeName) &&
        (!subscription || subscription.eventTypes.includes(record.event.typeName)) &&
        validPayload(record.event.typeName, record.event.payload, this.remote),
    )
  }

  private validStart(start: BulkStart, operation: OperationDescriptor, assetCount?: bigint) {
    return (
      !!start.transferId &&
      start.operationId === operation.operationId &&
      start.typeName === operation.resultType &&
      ((operation.streaming === Streaming.TYPED_BULK && start.contentKind === ContentKind.TYPED_MESSAGE) ||
        (operation.streaming === Streaming.ASSET_BULK && start.contentKind === ContentKind.ASSET)) &&
      start.byteCount >= 0n &&
      start.byteCount <= BigInt(this.budgets.messageBytes) &&
      (start.chunkCount >= 1 || (start.contentKind === ContentKind.ASSET && start.byteCount === 0n)) &&
      start.chunkCount <= this.budgets.pieces &&
      start.byteCount <= BigInt(start.chunkCount * this.budgets.pieceBytes) &&
      (start.contentKind !== ContentKind.ASSET ||
        (assetCount === start.byteCount && start.chunkCount === Number((start.byteCount + 65535n) / 65536n)))
    )
  }

  private validateOutgoingBulk(frame: Frame) {
    if (frame.body.case === "bulkStart") {
      const start = frame.body.value
      const pending = this.inbound.get(start.requestId)
      if (
        !pending ||
        !this.validStart(start, pending.operation, pending.assetCount) ||
        this.outgoingTransfers.has(start.transferId) ||
        [...this.outgoingTransfers.values()].some((transfer) => transfer.start.requestId === start.requestId)
      )
        return FailureCategory.MALFORMED
      if (this.outgoingTransfers.size >= this.budgets.transfers) return FailureCategory.LIMIT
      this.outgoingTransfers.set(start.transferId, { start, index: 0, offset: 0n, complete: false })
      return undefined
    }
    if (frame.body.case !== "bulkPiece" && frame.body.case !== "bulkEnd") return FailureCategory.MALFORMED
    const transfer = this.outgoingTransfers.get(frame.body.value.transferId)
    if (!transfer || transfer.complete) return FailureCategory.MALFORMED
    if (frame.body.case === "bulkPiece") {
      if (this.httpSending.has(frame.body.value.transferId)) return FailureCategory.DIRECTION
      const piece = frame.body.value
      if (
        piece.index !== transfer.index ||
        piece.offset !== transfer.offset ||
        piece.data.length > this.budgets.pieceBytes ||
        transfer.index >= transfer.start.chunkCount ||
        transfer.offset + BigInt(piece.data.length) > transfer.start.byteCount ||
        (transfer.start.contentKind === ContentKind.ASSET &&
          piece.data.length !==
            Number(
              transfer.start.byteCount - transfer.offset < 65536n ? transfer.start.byteCount - transfer.offset : 65536n,
            ))
      )
        return FailureCategory.MALFORMED
      transfer.index++
      transfer.offset += BigInt(piece.data.length)
      return undefined
    }
    const outcome = frame.body.value.outcome
    if (
      frame.body.value.byteCount !== transfer.offset ||
      (this.httpSending.has(frame.body.value.transferId) && !this.httpBulkConsumed(frame.body.value.transferId)) ||
      (outcome.case === "success" &&
        (transfer.index !== transfer.start.chunkCount || transfer.offset !== transfer.start.byteCount)) ||
      (outcome.case === "error" &&
        outcome.value.typeName === Connector_ErrorSchema.typeName &&
        !this.options.operations
          .find((operation) => operation.operationId === transfer.start.operationId)
          ?.errorTypes.includes(outcome.value.typeName) &&
        !(this.options.role === PeerRole.RELAY && this.abortTerminal(outcome.value)))
    )
      return FailureCategory.MALFORMED
    transfer.complete = true
    return undefined
  }

  private applyBulk(frame: Frame, now: number, trackID?: string): Decision[] {
    if (frame.body.case === "bulkStart") {
      const start = frame.body.value
      const pending = this.pending.get(start.requestId)
      if (
        !pending?.transmitted ||
        !this.validStart(start, pending.operation, pending.assetCount) ||
        this.transfers.has(start.transferId) ||
        [...this.transfers.values()].some((transfer) => transfer.start.requestId === start.requestId)
      )
        return this.close(FailureCategory.MALFORMED)
      if (
        this.transfers.size >= this.budgets.transfers ||
        this.bulkRetainedBytes + Number(start.byteCount) > this.budgets.messageBytes
      )
        return this.close(FailureCategory.LIMIT)
      const assemble = this.options.role !== PeerRole.RELAY
      if (assemble && !this.reservation.reserve(Number(start.byteCount))) return this.close(FailureCategory.LIMIT)
      this.transfers.set(start.transferId, {
        start,
        index: 0,
        offset: 0n,
        complete: false,
        data: assemble ? new Uint8Array(Number(start.byteCount)) : undefined,
        metadata: pending.asset,
        assetCharge: pending.assetCharge,
        http: pending.http
          ? { ordinal: frame.deliveryOrdinal, bound: false, finished: false, ...(trackID ? { trackID } : {}) }
          : undefined,
      })
      pending.assetCharge = 0
      if (pending.http) {
        if (start.chunkCount !== Number((start.byteCount + 65535n) / 65536n))
          return this.close(FailureCategory.MALFORMED)
        return [{ type: "httpBulkStart", start, metadata: pending.asset }]
      }
      if (!assemble) return [{ type: "bulkForward", frame }]
      return this.consumeFor(trackID, LedgerClass.NORMAL, frame.deliveryOrdinal, now)
    }
    if (frame.body.case !== "bulkPiece" && frame.body.case !== "bulkEnd") return this.close(FailureCategory.MALFORMED)
    const transferID = frame.body.value.transferId
    const transfer = this.transfers.get(transferID)
    if (!transfer) {
      const consumed = this.consumeFor(trackID, frame.ledger, frame.deliveryOrdinal, now)
      this.dropped.transfers++
      return [...consumed, { type: "dropped", reason: "late" }]
    }
    if (transfer.complete) return this.close(FailureCategory.MALFORMED)
    if (frame.body.case === "bulkPiece") {
      if (transfer.http) return this.close(FailureCategory.DIRECTION)
      const piece = frame.body.value
      if (
        piece.index !== transfer.index ||
        piece.offset !== transfer.offset ||
        piece.data.length > this.budgets.pieceBytes ||
        transfer.index >= transfer.start.chunkCount ||
        transfer.offset + BigInt(piece.data.length) > transfer.start.byteCount ||
        (transfer.start.contentKind === ContentKind.ASSET &&
          piece.data.length !==
            Number(
              transfer.start.byteCount - transfer.offset < 65536n ? transfer.start.byteCount - transfer.offset : 65536n,
            ))
      )
        return this.close(FailureCategory.MALFORMED)
      transfer.index++
      transfer.offset += BigInt(piece.data.length)
      if (!transfer.data) return [{ type: "bulkForward", frame }]
      transfer.data.set(piece.data, Number(piece.offset))
      return this.consumeFor(trackID, LedgerClass.BULK, frame.deliveryOrdinal, now)
    }
    const pending = this.pending.get(transfer.start.requestId)!
    const end = frame.body.value
    if (
      end.byteCount !== transfer.offset ||
      (transfer.http && end.outcome.case === "success" && !transfer.http.finished) ||
      (end.outcome.case === "success" &&
        (transfer.offset !== transfer.start.byteCount || transfer.index !== transfer.start.chunkCount))
    )
      return this.close(FailureCategory.MALFORMED)
    if (
      end.outcome.case === "error" &&
      (!(
        pending.operation.errorTypes.includes(end.outcome.value.typeName) ||
        (this.options.role === PeerRole.REMOTE_CLIENT && this.abortTerminal(end.outcome.value))
      ) ||
        !validPayload(end.outcome.value.typeName, end.outcome.value.payload, this.remote))
    )
      return this.close(FailureCategory.MALFORMED)
    if (end.outcome.case !== "success" && end.outcome.case !== "error") return this.close(FailureCategory.MALFORMED)
    if (
      end.outcome.case === "success" &&
      transfer.start.contentKind === ContentKind.TYPED_MESSAGE &&
      transfer.data &&
      !validPayload(transfer.start.typeName, transfer.data, this.remote)
    )
      return this.close(FailureCategory.MALFORMED)
    if (transfer.data && transfer.start.contentKind === ContentKind.ASSET && !transfer.metadata?.metadata)
      return this.close(FailureCategory.MALFORMED)
    transfer.complete = true
    this.pending.delete(transfer.start.requestId)
    const decisions: Decision[] = [
      {
        type: "settled",
        requestID: transfer.start.requestId,
        status: end.outcome.case === "success" ? "success" : "rejected",
        settlement: pending.operation.settlement,
        payload:
          end.outcome.case === "error"
            ? end.outcome.value
            : transfer.data && transfer.start.contentKind === ContentKind.TYPED_MESSAGE
              ? create(TypedPayloadSchema, { typeName: transfer.start.typeName, payload: transfer.data })
              : transfer.metadata?.metadata,
      },
    ]
    if (!transfer.data) {
      this.transfers.delete(transferID)
      return [...decisions, { type: "bulkForward", frame }]
    }
    decisions.push(...this.consumeFor(trackID, LedgerClass.NORMAL, frame.deliveryOrdinal, now))
    if (end.outcome.case === "error") {
      this.releaseBulk(transferID)
      return decisions
    }
    if (!transfer.metadata?.metadata)
      return [...decisions, { type: "bulkComplete", transferID, data: transfer.data, start: transfer.start }]
    return [
      ...decisions,
      {
        type: "bulkComplete",
        transferID,
        data: transfer.data,
        start: transfer.start,
        metadata: transfer.metadata,
        result: transfer.metadata.metadata,
      },
    ]
  }

  private validResult(result: Result, operation: OperationDescriptor) {
    if (result.operationId !== operation.operationId) return false
    if (this.remote && remoteSettlement(result)) return true
    if (result.settlement !== operation.settlement) return false
    if (result.outcome.case === "assetMetadata") {
      if (operation.streaming !== Streaming.ASSET_BULK) return false
      try {
        validateAssetMetadata(
          result.outcome.value,
          operation.resultType,
          this.options.role === PeerRole.RELAY,
          this.remote,
        )
        return true
      } catch {
        return false
      }
    }
    if (operation.streaming === Streaming.ASSET_BULK && result.outcome.case === "success") return false
    const payload = result.outcome.value
    if (
      result.operationId !== operation.operationId ||
      result.settlement !== operation.settlement ||
      !payload ||
      payload.payload.length > this.budgets.inlineBytes ||
      (result.outcome.case === "success"
        ? payload.typeName !== operation.resultType
        : result.outcome.case !== "error" || !operation.errorTypes.includes(payload.typeName))
    )
      return false
    return validPayload(payload.typeName, payload.payload, this.remote) || "unreadable"
  }

  private removeQueued(predicate: (frame: Frame) => boolean) {
    this.queue = this.queue.filter((record) => {
      if (!predicate(record.frame)) return true
      if (record.forwarded)
        this.notifications.push({ type: "eventBatchReleased", ticket: record.ticket!, consumed: false })
      this.reservation.release(record.bytes)
      return false
    })
    if (!this.prepared || !predicate(this.prepared.record.frame)) return
    if (this.prepared.record.forwarded)
      this.notifications.push({ type: "eventBatchReleased", ticket: this.prepared.record.ticket!, consumed: false })
    this.reservation.release(this.prepared.record.bytes)
    this.prepared = undefined
  }

  private pongDeadline(): number | undefined {
    return this.outstandingPing === undefined ? undefined : this.lastPing + this.budgets.deliveryTimeoutMs
  }

  private pingDue(): number | undefined {
    if (this.phase !== "established" || this.outstandingPing !== undefined || !this.hasTinyRoom(tinyPingHeadroom))
      return undefined
    const tiny = this.ledgers.get(LedgerClass.TINY)!
    const queued = this.queue.filter((record) => this.classify(record.frame) === LedgerClass.TINY)
    const prepared = this.prepared?.record.frame
    const isPing = (frame: Frame) => frame.body.case === "control" && frame.body.value.kind.case === "ping"
    if ((prepared && isPing(prepared)) || queued.some((record) => isPing(record.frame))) return undefined
    const threshold = Math.max(2, Math.floor(this.budgets.tinyCount / 2))
    if (
      !queued.length &&
      (!prepared || this.classify(prepared) !== LedgerClass.TINY) &&
      (tiny.consumed - this.tinyReceiptSent >= BigInt(threshold) ||
        tiny.sent.length >= threshold ||
        (tiny.sent.length >= 2 && tiny.handedBytes >= this.budgets.tinyBytes / 2))
    )
      return this.now
    return this.options.role === PeerRole.RELAY ? undefined : this.lastPing + (this.idlePingInterval ?? this.budgets.pingIntervalMs)
  }

  private deferCancel(target: { case: "requestId"; value: string } | { case: "transferId"; value: string }, now: number) {
    this.pendingCancels++
    this.deferredCancels.push({
      case: "control",
      value: create(ControlSchema, { kind: { case: "cancel", value: create(CancelSchema, { target }) } }),
    })
    return this.flushCancels(now)
  }

  private flushCancels(now: number) {
    const decisions: Decision[] = []
    while (this.deferredCancels.length && this.hasTinyRoom(tinyDataHeadroom)) {
      const body = this.deferredCancels.shift()!
      decisions.push(...this.queueFrame(body, this.budgets.tinyFrameBytes, now, false, true))
    }
    return decisions
  }

  private flushPong(now: number): Decision[] {
    if (this.pendingPong === undefined || !this.hasTinyRoom(tinyPongHeadroom)) return []
    const before = this.queue.length
    const decisions = this.queueFrame(
      {
        case: "control",
        value: create(ControlSchema, { kind: { case: "pong", value: create(PongSchema, { id: this.pendingPong }) } }),
      },
      this.budgets.tinyFrameBytes,
      now,
      false,
      true,
    )
    if (this.queue.length > before) this.pendingPong = undefined
    return decisions
  }

  private ping(now: number): Decision[] {
    const before = this.queue.length
    const id = this.pingID + 1n
    if (id >= 1n << 64n) return this.close(FailureCategory.LIMIT)
    const decisions = this.queueFrame(
      {
        case: "control",
        value: create(ControlSchema, {
          kind: { case: "ping", value: create(PingSchema, { id }) },
        }),
      },
      this.budgets.tinyFrameBytes,
      now,
      false,
      true,
    )
    if (this.queue.length === before) return decisions
    this.pingID = id
    return decisions
  }

  private flushCredits(now: number): Decision[] {
    const decisions: Decision[] = []
    const baseOrder = [LedgerClass.NORMAL, LedgerClass.EVENT, LedgerClass.BULK] as const
    const startClass =
      this.lastCreditClass !== undefined
        ? (baseOrder.findIndex((kind) => kind === this.lastCreditClass) + 1) % baseOrder.length
        : 0
    for (const kind of [...baseOrder.slice(startClass), ...baseOrder.slice(0, startClass)]) {
      const ledger = this.ledgers.get(kind)
      if (!ledger) continue
      const threshold = this.creditThreshold(ledger.kind, false)
      if (
        ledger.consumed === ledger.grantSent ||
        !ledger.grantBytes ||
        (ledger.grantBytes < threshold && now - ledger.grantTime! < this.budgets.creditDelayMs)
      )
        continue
      if (this.creditDeferred(now).deferred) return decisions
      const before = this.queue.length
      decisions.push(
        ...this.queueFrame(
          {
            case: "control",
            value: create(ControlSchema, {
              kind: {
                case: "credit",
                value: create(CreditSchema, { ledger: ledger.kind, consumedThrough: ledger.consumed }),
              },
            }),
          },
          this.budgets.tinyFrameBytes,
          now,
          false,
          true,
        ),
      )
      if (this.phase === "closed") return decisions
      if (this.queue.length === before) return decisions
      ledger.grantSent = ledger.consumed
      ledger.grantBytes = 0
      ledger.grantTime = undefined
      this.lastCreditClass = kind
    }
    if (this.tracksEnabled) {
      const eventThreshold = this.trackEventCreditThreshold()
      const trackIDs = [...this.trackLedgers.keys()].sort((left, right) => (left < right ? -1 : left > right ? 1 : 0))
      const startTrack =
        this.lastCreditTrack !== undefined ? trackIDs.findIndex((trackID) => trackID > this.lastCreditTrack!) : 0
      const offset = startTrack === -1 ? 0 : startTrack
      for (const trackID of [...trackIDs.slice(offset), ...trackIDs.slice(0, offset)]) {
        const track = this.trackLedgers.get(trackID)
        if (!track) continue
        for (const ledger of track.ledgers.values()) {
          const threshold = ledger.kind === LedgerClass.EVENT ? eventThreshold : this.creditThreshold(ledger.kind, true)
          if (
            ledger.kind === LedgerClass.TINY ||
            ledger.consumed === ledger.grantSent ||
            !ledger.grantBytes ||
            (ledger.grantBytes < threshold && now - ledger.grantTime! < this.budgets.creditDelayMs)
          )
            continue
          if (this.creditDeferred(now).deferred) return decisions
          const before = this.queue.length
          decisions.push(
            ...this.queueFrame(
              {
                case: "control",
                value: create(ControlSchema, {
                  kind: {
                    case: "credit",
                    value: create(CreditSchema, {
                      ledger: ledger.kind,
                      consumedThrough: ledger.consumed,
                      trackId: trackID,
                    }),
                  },
                }),
              },
              this.budgets.tinyFrameBytes,
              now,
              false,
              true,
            ),
          )
          if (this.phase === "closed") return decisions
          if (this.queue.length === before) return decisions
          ledger.grantSent = ledger.consumed
          ledger.grantBytes = 0
          ledger.grantTime = undefined
          this.lastCreditTrack = trackID
        }
      }
    }
    return decisions
  }

  private frameOperation(frame: Frame) {
    if (frame.body.case === "request") return this.pending.get(frame.body.value.requestId)?.operation
    if (frame.body.case === "result") return this.inbound.get(frame.body.value.requestId)?.operation
    return undefined
  }

  private mutationLane(frame: Frame) {
    if (frame.body.case !== "request") return undefined
    const operation = this.frameOperation(frame)
    if (operation?.mutation !== MutationClass.MUTATION) return undefined
    const lane = mutationLane(frame.body.value.scope)
    return lane !== null && independentSessionDecision(operation.diagnosticName) ? `decision:${lane}` : lane
  }

  private pick(now: number) {
    const eligible = (record: Queued) => {
      const kind = this.classify(record.frame)
      if (!kind) return true
      const lane = this.mutationLane(record.frame)
      if (lane !== undefined && this.queue.some((earlier) => earlier.order < record.order && this.mutationLane(earlier.frame) === lane))
        return false
      if (record.frame.body.case === "bulkStart") {
        const declared = [...this.outgoingTransfers.values()].reduce(
          (bytes, transfer) => bytes + (transfer.startHanded === undefined ? 0n : transfer.start.byteCount),
          0n,
        )
        if (declared + record.frame.body.value.byteCount > BigInt(this.budgets.messageBytes)) return false
      }
      if (record.frame.body.case === "bulkPiece" || record.frame.body.case === "bulkEnd") {
        if (this.outgoingTransfers.get(record.frame.body.value.transferId)?.startHanded === undefined) return false
      }
      if (record.frame.body.case === "streamEnd") {
        const subscription = this.sendingSubscriptions.get(record.frame.body.value.subscriptionId)!
        if (
          this.queue.some(
            (other) =>
              (other.eventFence === undefined || other.order < record.order) &&
              other.frame.body.case === "control" &&
              other.frame.body.value.kind.case === "resyncRequired" &&
              sameScope(subscription.scope, other.frame.body.value.kind.value.scope),
          ) ||
          this.ledgers
            .get(LedgerClass.NORMAL)!
            .sent.some((other) => other.resyncScope && sameScope(subscription.scope, other.resyncScope))
        )
          return false
      }
      if (
        record.eventFence !== undefined &&
        record.frame.body.case === "control" &&
        record.frame.body.value.kind.case === "resyncRequired"
      ) {
        const scope = record.frame.body.value.kind.value.scope
        if (
          this.queue.some(
            (other) =>
              other.order < record.order &&
              other.frame.body.case === "streamEnd" &&
              sameScope(this.sendingSubscriptions.get(other.frame.body.value.subscriptionId)!.scope, scope),
          )
        )
          return false
      }
      if (
        record.eventFence !== undefined &&
        (this.queue.some(
          (other) => other.key === record.eventKey && other.ticket !== undefined && other.ticket <= record.eventFence!,
        ) ||
          this.ledgers
            .get(LedgerClass.EVENT)!
            .sent.some(
              (other) =>
                other.key === record.eventKey && other.ticket !== undefined && other.ticket <= record.eventFence!,
            ) ||
          [...this.trackLedgers.values()].some((track) =>
            track.ledgers
              .get(LedgerClass.EVENT)
              ?.sent.some(
                (other) =>
                  other.key === record.eventKey && other.ticket !== undefined && other.ticket <= record.eventFence!,
              ),
          ))
      )
        return false
      if (
        record.frame.body.case === "bulkEnd" &&
        this.queue.some(
          (other) =>
            other !== record &&
            streamKey(other.frame) === streamKey(record.frame) &&
            other.frame.body.case !== "bulkEnd",
        )
      )
        return false
      const smooth =
        kind === LedgerClass.NORMAL &&
        ((op) => !op || requestPriority(op.diagnosticName) === "ordinary")(this.frameOperation(record.frame))
      if ((kind === LedgerClass.NORMAL || kind === LedgerClass.TINY) && this.sendRateRelease(kind, 0, now, smooth) !== undefined)
        return false
      if (record.available > now) return false
      const httpBulk = kind === LedgerClass.BULK ? this.httpHandedBytes : 0
      if (record.trackID !== undefined && kind !== LedgerClass.TINY) {
        const track = this.trackLedgers.get(record.trackID)
        if (track?.stalled) return false
        const trackLedger = track?.ledgers.get(kind)
        const trackAvail = trackLedger ? trackLedger.window - trackLedger.handedBytes : this.trackWindowCap(kind)
        const aggAvail = this.sendAvailable(kind) - httpBulk
        return record.bytes <= trackAvail && record.bytes <= aggAvail
      }
      if (
        this.tracksEnabled &&
        kind !== LedgerClass.TINY &&
        record.bytes > this.sendAvailable(kind) - httpBulk
      )
        return false
      return record.bytes <= this.sendWindows.get(kind)! - this.ledgers.get(kind)!.handedBytes - httpBulk
    }
    const tiny = this.queue.findIndex((record) => this.classify(record.frame) === LedgerClass.TINY && eligible(record))
    if (tiny >= 0) return tiny
    let normal = -1
    let rank = Infinity
    let ordinaryFixed = false
    for (const [index, record] of this.queue.entries()) {
      const kind = this.classify(record.frame)
      if ((kind && (kind !== LedgerClass.NORMAL || record.priority !== 0)) || !eligible(record)) continue
      const operation = this.frameOperation(record.frame)
      if (!operation) return normal < 0 ? index : normal
      const priority = requestPriority(operation.diagnosticName)
      if (priority === "ordinary" && ordinaryFixed) continue
      const candidate = this.requestTurns.rank(priority)
      const barrier = this.mutationLane(record.frame) === null
      const preferred = priority === "ordinary" && !barrier && (operation.mutation === MutationClass.READ) === (this.readStreak < 4)
      if (candidate < rank || (candidate === rank && preferred)) {
        rank = candidate
        normal = index
      }
      if (priority === "ordinary" && (preferred || barrier)) ordinaryFixed = true
    }
    if (normal >= 0) return normal
    if (this.tracksEnabled) return this.selectTracks(eligible)
    const event = this.rotate(LedgerClass.EVENT, this.lastEvent, eligible)
    const bulk = this.rotate(LedgerClass.BULK, this.lastBulk, eligible)
    return event >= 0 && (bulk < 0 || this.eventRun < this.budgets.eventToBulkRatio) ? event : bulk
  }

  private selectTracks(eligible: (record: Queued) => boolean) {
    const preferred = dataTurns[this.dataTurn]
    const order = preferred === 3 ? [3, 1, 2] : preferred === 2 ? [2, 1, 3] : [1, 2, 3]
    for (const priority of order) {
      const heads = new Map<string, { order: bigint; index: number }>()
      for (let index = 0; index < this.queue.length; index++) {
        const record = this.queue[index]!
        if (record.priority !== priority || record.trackID === undefined) continue
        const current = heads.get(record.trackID)
        if (!current || record.order < current.order) heads.set(record.trackID, { order: record.order, index })
      }
      const candidates = [...heads.entries()]
        .filter(([, head]) => eligible(this.queue[head.index]!))
        .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
      if (!candidates.length) continue
      const previous = this.trackRotations[priority]
      if (previous !== undefined) {
        const next = candidates.find(([trackID]) => trackID > previous)
        if (next) return next[1].index
      }
      return candidates[0]![1].index
    }
    return -1
  }

  private rotate(kind: LedgerClass, last: string, eligible: (record: Queued) => boolean) {
    const heads = new Map<string, number>()
    for (const [index, record] of this.queue.entries()) {
      if (this.classify(record.frame) !== kind || heads.has(record.key)) continue
      heads.set(record.key, index)
    }
    const ready = [...heads.entries()].filter(([, index]) => eligible(this.queue[index]!))
    if (!ready.length) return -1
    if (!last) return ready[0]![1]
    ready.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
    return (ready.find(([key]) => key > last) ?? ready[0]!)[1]
  }

  private classify(frame: Frame) {
    if (frame.body.case === "hello" || frame.body.case === "ready") return undefined
    if (frame.body.case === "eventBatch" || frame.body.case === "streamEnd") return LedgerClass.EVENT
    if (frame.body.case === "bulkPiece") return LedgerClass.BULK
    if (
      frame.body.case === "control" &&
      ["ping", "pong", "credit", "cancel"].includes(frame.body.value.kind.case ?? "")
    )
      return LedgerClass.TINY
    if (["request", "result", "control", "bulkStart", "bulkEnd"].includes(frame.body.case ?? ""))
      return LedgerClass.NORMAL
    return undefined
  }

  private eventBulkBytes() {
    return (
      this.queue.reduce(
        (total, record) =>
          [LedgerClass.EVENT, LedgerClass.BULK].includes(this.classify(record.frame)!) ? total + record.bytes : total,
        0,
      ) +
      (this.prepared && [LedgerClass.EVENT, LedgerClass.BULK].includes(this.classify(this.prepared.record.frame)!)
        ? this.prepared.record.bytes
        : 0) +
      this.totalHandedBytes(LedgerClass.EVENT) +
      this.totalHandedBytes(LedgerClass.BULK) +
      this.httpHandedBytes
    )
  }

  private classWindowCap(kind: LedgerClass) {
    return this.sendWindows.get(kind)!
  }

  private trackWindowCap(kind: LedgerClass) {
    if (kind === LedgerClass.NORMAL) return this.sendWindows.get(LedgerClass.NORMAL)!
    if (kind === LedgerClass.EVENT)
      return Math.min(this.budgets.trackEventWindowBytes, this.sendWindows.get(LedgerClass.EVENT)!)
    if (kind === LedgerClass.BULK)
      return Math.min(this.budgets.trackBulkWindowBytes, this.sendWindows.get(LedgerClass.BULK)!)
    return 0
  }

  private trackEventCreditThreshold() {
    const kind = LedgerClass.EVENT
    const remaining = this.classWindowCap(kind) - this.totalOutstandingReceivedBytes(kind)
    return Math.min(this.budgets.creditBytes, Math.max(1, Math.floor(remaining / 2)))
  }

  private creditThreshold(kind: LedgerClass, track: boolean) {
    const base = this.budgets.creditBytes
    if (kind !== LedgerClass.BULK) return base
    const window = track ? this.trackWindowCap(LedgerClass.BULK) : this.sendWindows.get(LedgerClass.BULK)!
    const pieceCap = this.budgets.pieceBytes + 256
    const maxPieces = Math.floor(window / pieceCap)
    const targetPieces = maxPieces >= 4 ? Math.max(Math.floor(maxPieces / 2) + 1, 3) : maxPieces
    return Math.max(base, targetPieces * this.budgets.pieceBytes)
  }

  private sendAvailable(kind: LedgerClass) {
    const dynamic = kind === LedgerClass.EVENT ? this.dynamicSendBytes : 0
    return this.classWindowCap(kind) - this.totalHandedBytes(kind) - dynamic
  }

  private totalHandedBytes(kind: LedgerClass) {
    const base = this.ledgers.get(kind)!.handedBytes
    if (kind === LedgerClass.TINY) return base
    return [...this.trackLedgers.values()].reduce(
      (total, track) => total + (track.ledgers.get(kind)?.handedBytes ?? 0),
      base,
    )
  }

  private totalOutstandingReceivedBytes(kind: LedgerClass) {
    const base = this.ledgers.get(kind)!.outstandingBytes
    if (kind === LedgerClass.TINY) return base
    return [...this.trackLedgers.values()].reduce(
      (total, track) => total + (track.ledgers.get(kind)?.outstandingBytes ?? 0),
      base,
    )
  }

  private ensureTrackLedger(trackID: string, kind: LedgerClass) {
    const existing = this.trackLedgers.get(trackID)
    const track = existing ?? { ledgers: new Map<LedgerClass, Ledger>(), stalled: false }
    if (!existing) this.trackLedgers.set(trackID, track)
    const ledger = track.ledgers.get(kind)
    if (ledger) return ledger
    const created = new Ledger(kind, this.trackWindowCap(kind))
    track.ledgers.set(kind, created)
    return created
  }

  private hasHandedBulkStart(transferID: string, ordinal: bigint) {
    if (this.tracksEnabled)
      return (
        this.trackLedgers
          .get(`bulk/${transferID}`)
          ?.ledgers.get(LedgerClass.NORMAL)
          ?.sent.some((record) => record.ordinal === ordinal) ?? false
      )
    return this.ledgers.get(LedgerClass.NORMAL)!.sent.some((record) => record.ordinal === ordinal)
  }

  private frameTrackAndPriority(frame: Frame): { trackID?: string; priority: number } {
    if (!this.tracksEnabled) return { priority: 0 }
    if (frame.body.case === "bulkStart" || frame.body.case === "bulkPiece" || frame.body.case === "bulkEnd")
      return { trackID: `bulk/${frame.body.value.transferId}`, priority: 3 }
    if (frame.body.case === "eventBatch") {
      const batch = frame.body.value
      const isLog = this.sendingSubscriptions.get(batch.subscriptionId)?.isLog === true
      return {
        trackID: subscriptionTrackID(batch.scope, batch.subscriptionId, isLog),
        priority: eventBatchPriority(batch, isLog),
      }
    }
    if (frame.body.case === "streamEnd") {
      const subscription = this.sendingSubscriptions.get(frame.body.value.subscriptionId)
      return subscription
        ? {
            trackID: subscriptionTrackID(subscription.scope, frame.body.value.subscriptionId, subscription.isLog === true),
            priority: 1,
          }
        : { priority: 1 }
    }
    return { priority: 0 }
  }

  private incomingTrackID(frame: Frame): string | undefined {
    if (!this.tracksEnabled) return undefined
    if (frame.body.case === "bulkStart" || frame.body.case === "bulkPiece" || frame.body.case === "bulkEnd")
      return `bulk/${frame.body.value.transferId}`
    if (frame.body.case === "eventBatch") {
      const batch = frame.body.value
      const isLog = (this.subscriptions.get(batch.subscriptionId) ?? this.abandoned.get(batch.subscriptionId))?.isLog === true
      return subscriptionTrackID(batch.scope, batch.subscriptionId, isLog)
    }
    if (frame.body.case === "streamEnd") {
      const subscription =
        this.subscriptions.get(frame.body.value.subscriptionId) ?? this.abandoned.get(frame.body.value.subscriptionId)
      return subscription
        ? subscriptionTrackID(subscription.scope, frame.body.value.subscriptionId, subscription.isLog === true)
        : undefined
    }
    return undefined
  }

  private subscriptionKey(subscriptionID: string) {
    const scope = this.sendingSubscriptions.get(subscriptionID)!.scope
    return scope.target.case === "session" ? scope.target.value : subscriptionID
  }

  private rateCap(kind: LedgerClass, incoming: boolean) {
    if (kind === LedgerClass.TINY) return this.budgets.tinyRate
    const role = incoming ? this.options.peer : this.options.role
    return role === PeerRole.LOCAL_CLIENT || role === PeerRole.REMOTE_CLIENT
      ? this.budgets.clientRate
      : this.budgets.agentRate
  }

  private sendRateWindow() {
    const window = this.budgets.rateWindowMs
    return window + Math.floor(window / 4)
  }

  private sendRateRelease(kind: LedgerClass, reserved: number, now = this.now, smooth = true): number | undefined {
    if (kind !== LedgerClass.TINY && kind !== LedgerClass.NORMAL) return undefined
    const window = this.sendRateWindow()
    const tiny = kind === LedgerClass.TINY
    const live = this.rates.filter(
      (record) => record.direction === "send" && record.tiny === tiny && now - record.time < window,
    )
    const cap = Math.max(0, this.rateCap(kind, false) - reserved)
    if (cap === 0) return undefined
    if (live.length >= cap) {
      const oldest = live[live.length - cap]
      return oldest === undefined ? undefined : oldest.time + window
    }
    const burst = this.budgets.pendingRequests
    if (!tiny && smooth && this.options.role === PeerRole.LOCAL_CLIENT && live.length >= burst) {
      const last = live[live.length - 1]!.time
      const gap = live.reduce((longest, start, index) => {
        const sent = live.length - index
        if (sent < burst) return longest
        const remaining = window - (last - start.time)
        return Math.max(longest, Math.ceil(remaining / (cap - sent + 1)))
      }, 0)
      return last + gap > now ? last + gap : undefined
    }
    if (tiny && live.reduce((total, record) => total + record.bytes, 0) + this.budgets.tinyFrameBytes > this.budgets.tinyRateBytes) {
      const oldest = live[0]
      return oldest === undefined ? undefined : oldest.time + window
    }
    return undefined
  }

  private creditDeferred(now = this.now): { deferred: boolean; at?: number } {
    let queued = 0
    for (const record of this.queue) {
      if (this.classify(record.frame) === LedgerClass.TINY) queued++
    }
    if (this.prepared && this.classify(this.prepared.record.frame) === LedgerClass.TINY) queued++
    const reserved = queued + Math.min(this.budgets.tinyCount, Math.floor(this.budgets.tinyRate / 4))
    if (reserved >= this.rateCap(LedgerClass.TINY, false))
      return { deferred: true, at: this.sendRateRelease(LedgerClass.TINY, 0, now) }
    const at = this.sendRateRelease(LedgerClass.TINY, reserved, now)
    return at === undefined ? { deferred: false } : { deferred: true, at }
  }

  private rate(direction: "send" | "receive", kind: LedgerClass, bytes: number, now: number) {
    if (kind !== LedgerClass.TINY && kind !== LedgerClass.NORMAL) return true
    const sendWindow = this.sendRateWindow()
    this.rates = this.rates.filter(
      (record) => now - record.time < (record.direction === "receive" ? this.budgets.rateWindowMs : sendWindow),
    )
    const tiny = kind === LedgerClass.TINY
    const records = this.rates.filter((record) => record.direction === direction && record.tiny === tiny)
    const limit = this.rateCap(kind, direction === "receive")
    if (
      records.length >= limit ||
      (tiny && records.reduce((total, record) => total + record.bytes, 0) + bytes > this.budgets.tinyRateBytes)
    )
      return false
    this.rates.push({ direction, tiny, bytes, time: now })
    return true
  }

  private releaseIncoming(token: Incoming) {
    if (!this.incoming.delete(token)) throw new Error("incoming reservation")
    this.reservation.release(token.byteLength)
  }

  private frameCap(sender: PeerRole) {
    return sender === PeerRole.AGENT ||
      (sender !== this.options.role
        ? [PeerRole.LOCAL_CLIENT, PeerRole.REMOTE_CLIENT].includes(this.options.role)
        : [PeerRole.LOCAL_CLIENT, PeerRole.REMOTE_CLIENT].includes(this.options.peer))
      ? this.budgets.serverFrameBytes
      : this.budgets.clientFrameBytes
  }

  private windows() {
    return create(ReceiveWindowsSchema, {
      normalBytes: BigInt(this.ledgers.get(LedgerClass.NORMAL)!.window),
      eventBytes: BigInt(this.ledgers.get(LedgerClass.EVENT)!.window),
      bulkBytes: BigInt(this.ledgers.get(LedgerClass.BULK)!.window),
    })
  }

  private validWindows(windows: ReturnType<Connection["windows"]>) {
    return (
      windows.normalBytes > 0n &&
      windows.normalBytes <= BigInt(defaultBudgets.normalWindowBytes) &&
      windows.eventBytes > 0n &&
      windows.eventBytes <= BigInt(defaultBudgets.eventWindowBytes) &&
      windows.bulkBytes > 0n &&
      windows.bulkBytes <= BigInt(defaultBudgets.bulkWindowBytes)
    )
  }
}

function digest(contract: string = CONTRACT_DIGEST) {
  return Uint8Array.from(contract.match(/../g)!, (byte) => Number.parseInt(byte, 16))
}

function hex(bytes: Uint8Array) {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("")
}

function logDigestMismatch(digest: Uint8Array) {
  const peerDigest = hex(digest)
  if (peerDigest !== CONTRACT_DIGEST)
    console.warn("Contract digest differs", { localDigest: CONTRACT_DIGEST, peerDigest })
}

const transferAbortCodes: ReadonlySet<Connector_Error_code> = new Set([
  Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE,
  Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN,
])

export const remoteSettlementCodes: ReadonlySet<Connector_Error_code> = new Set([
  Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION,
  Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE,
  Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN,
])

function remoteSettlement(result: Result) {
  if (
    result.settlement !== Settlement.COMPLETED ||
    result.outcome.case !== "error" ||
    result.outcome.value.typeName !== Connector_ErrorSchema.typeName
  )
    return false
  try {
    return remoteSettlementCodes.has(decodeCompatible(Connector_ErrorSchema, result.outcome.value.payload).code)
  } catch {
    return false
  }
}

function has(frame: Frame, name: string) {
  return isFieldSet(frame, FrameSchema.fields.find((field) => field.localName === name)!)
}

function allowed(frame: Frame, role: PeerRole) {
  const name =
    frame.body.case === "control"
      ? frame.body.value.kind.case === "failure"
        ? "protocolFailure"
        : frame.body.value.kind.case
      : frame.body.case
  if (!name) return false
  const key = `${name.replace(/[A-Z]/g, (letter) => `_${letter}`).toUpperCase()}_SENDERS`
  const mask = Object.entries(SenderMask).find((entry) => entry[0] === key)?.[1]
  return typeof mask === "number" && !!(mask & (1 << (role - 1)))
}

function streamKey(frame: Frame) {
  if (frame.body.case === "eventBatch") {
    const scope = frame.body.value.scope?.target
    return scope?.case === "session" ? scope.value : frame.body.value.subscriptionId
  }
  if (frame.body.case === "bulkPiece" || frame.body.case === "bulkStart" || frame.body.case === "bulkEnd")
    return frame.body.value.transferId
  return ""
}

function validPayload(name: string, payload: Uint8Array, compatible = false) {
  try {
    ;(compatible ? validateCompatible : validateBinary)(name, payload)
    return true
  } catch {
    return false
  }
}

function subscriptionTrackID(scope: Scope | undefined, subscriptionID: string, isLog: boolean) {
  if (scope?.target.case === "machine") return "index"
  if (scope?.target.case === "session")
    return isLog ? `session/${scope.target.value}/log/${subscriptionID}` : `session/${scope.target.value}/live`
  return `global/${subscriptionID}`
}

function eventBatchPriority(batch: EventBatch, isLog: boolean) {
  if (isLog || batch.scope?.target.case === "machine") return 1
  if (batch.events.length > 0 && batch.events.every(isEphemeralDelta)) return 2
  return 1
}

function isEphemeralDelta(record: EventRecord) {
  if (record.durable) return false
  if (record.event?.typeName === "ycoding.v5.PublicEvent") {
    const tag = firstWireTag(record.event.payload)
    return tag === 42 || tag === 45 || tag === 48 || tag === 51 || tag === 58
  }
  return true
}

function firstWireTag(bytes: Uint8Array): number | undefined {
  let value = 0n
  const limit = Math.min(bytes.length, 10)
  for (let index = 0; index < limit; index++) {
    const byte = bytes[index]!
    value |= BigInt(byte & 0x7f) << BigInt(index * 7)
    if ((byte & 0x80) === 0) return Number(value >> 3n)
  }
  return undefined
}
