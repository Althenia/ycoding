import {
  create,
  encodeStrict,
  decodeCompatible,
  decodeLossless,
  encodeLossless,
  FrameSchema,
  EventRecordSchema,
  TrackEventFragmentSchema,
  ControlSchema,
  ResultSchema,
  ScopeSchema,
  TypedPayloadSchema,
  BulkEndSchema,
  Connector_ErrorSchema,
  Connector_Error_code,
  ConnectorNoticeBeforeSchema,
  ConnectorNoticeIDsSchema,
  ConnectorNoticePageSchema,
  ConnectorNoticeSettlementSchema,
  NoticeSchema,
  NoticeRecordSchema,
  PresentationSchema,
  NoticeCategory,
  MutationClass,
  LedgerClass,
  FailureCategory,
  Settlement,
  PeerRole,
  AttentionNeed,
  Streaming,
  WireLimit,
  SubscriptionSnapshotSchema,
  PrioritySchema,
  PriorityMode,
  StreamEndSchema,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  event_unsubscribe_RequestSchema,
  event_unsubscribe_ResultSchema,
  session_log_ResultSchema,
  session_message_RequestSchema,
  session_attachment_read_RequestSchema,
  QuotaPaceResultSchema,
  QuotaPaceStatus,
  operations,
  CONTRACT_DIGEST,
} from "../../../../apps/shared/src/protocol/v5"
import type { Frame, Notice, Presentation, Scope, OperationDescriptor, BulkStart, QuotaPace } from "../../../../apps/shared/src/protocol/v5"
import type { ConnectionSnapshot, Decision } from "../../../../apps/shared/src/protocol/v5/connection"
import { Connection, ReservationBudget, defaultBudgets } from "../../../../apps/shared/src/protocol/v5/connection"
import {
  MOQ_PUBLISH_DONE_GOING_AWAY,
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
  MOQ_PUBLISH_DONE_TRACK_ENDED,
  MOQ_PUBLISH_DONE_UNAUTHORIZED,
  MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
  MOQ_REQUEST_ERROR_NOT_SUPPORTED,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
  MOQ_RESET_DELIVERY_TIMEOUT,
  type MoqActiveMode,
  type MoqTrackEvent,
  type MoqTrackFrame,
} from "../../../../apps/shared/src/protocol/v5/moq"
import {
  RelayLimits,
  RemoteLimits,
  RemoteProtocolVersion,
  isSessionID,
  noticeSequence,
  quotaKey,
  quotaFromWire,
  quotaToWire,
  createRelayConnection,
  receiveBinary,
  frameReservation,
  remoteEventTypes,
} from "../../../../apps/shared/src/remote/index"
import { noticeAudience } from "../../../../apps/shared/src/remote/index"
import type { RemoteNotice, RemoteAlertDetail, RemoteQuota } from "../../../../apps/shared/src/remote/index"
import type { NoticeEvent, NoticeStore } from "./notice-store"
import type { PushEvent, PushOutcome, QuotaPushEvent } from "../push/send"
import type { PushSubscription } from "../push/store"
import type { QuotaReservation } from "./quota-claims"
import { admitContentRead, authorizeRelayPeer, pendingBulkStart, relayPeerAlive, relayPeerCurrent } from "./read-admission"
import type { RelayAuthority, RelayConnection, TrackRecordChecks } from "./read-admission"
import { createVoiceTracks } from "./voice-tracks"

export type { RelayAuthority, RelayConnection } from "./read-admission"
/**
 * One bounded, non-identifying relay diagnostic. `connection` is the relay-assigned v5 connection epoch of that
 * leg: the browser and the runtime connector each see their own leg's epoch in Ready, so these records join the
 * browser report and the runtime log. Records never carry owner, device, Session, workspace or payload data.
 */
export type RelayDiagnostic =
  | { readonly event: "voice.ended"; readonly code: number; readonly reason: string; readonly uptimeMs: number }
  | {
      readonly event: "peer.established"
      readonly role: RelayConnection["role"]
      readonly connection: string
      readonly mode: MoqActiveMode | "pending"
      readonly revision: 5
      readonly contract: string
    }
  | {
      readonly event: "peer.closed"
      readonly role: RelayConnection["role"]
      readonly connection?: string
      readonly initiator: "relay" | "peer"
      readonly stage: string
      readonly code: number
      readonly reason: string
      readonly established: boolean
      readonly uptimeMs: number
    }
  | {
      readonly event: "request.forwarded"
      readonly operation: TracedOperation
      readonly client: string
      readonly clientRequest: string
      readonly agent: string
      readonly agentRequest: string
    }
  | {
      readonly event: "request.settled"
      readonly operation: TracedOperation
      readonly client: string
      readonly clientRequest: string
      readonly agent?: string
      readonly agentRequest?: string
      readonly outcome: "success" | "error" | "cancelled"
      readonly errorType?: string
      readonly elapsedMs: number
    }
  | {
      readonly event: "request.failed"
      readonly operation: string
      readonly client: string
      readonly clientRequest: string
      readonly stage: string
      readonly code: "agent_unavailable" | "outcome_unknown"
    }
type TracedOperation = "session.create" | "session.get" | "session.list" | "session.snapshot" | "workspace.list"
const tracedOperations: readonly TracedOperation[] = [
  "session.create",
  "session.get",
  "session.list",
  "session.snapshot",
  "workspace.list",
]
function traced(operation: OperationDescriptor): TracedOperation | undefined {
  return tracedOperations.find((name) => name === operation.diagnosticName)
}
export type PeerSnapshot = {
  readonly connectionID: string
  readonly mode?: MoqActiveMode
  readonly seenAt: number
  readonly notices: boolean
  readonly hidden?: boolean
  readonly toldHidden?: boolean
  readonly subscriptions: [string, Peer["subscriptions"] extends Map<string, infer V> ? V : never][]
  readonly connection: ConnectionSnapshot
}
export type LiveTrackSnapshot = {
  readonly track: string
  readonly sessionID?: string
  readonly upstream:
    | Readonly<TrackPublisher>
    | { readonly mode: "legacy"; readonly subscriptionID: string; readonly epoch: string }
  readonly browsers: [string, {
    readonly requestID: number
    readonly receiptID?: string
    readonly sent?: bigint
    readonly resetDeltas?: number[]
  }][]
}
export type DeviceSnapshot = {
  readonly sourceEpoch: string
  readonly computerContract?: string
  readonly identity?: { ownerID: string; deviceID: string }
  readonly statusBytes?: Uint8Array
  readonly backendEpochs: [string, { epoch: string; bytes: number }][]
  readonly acceptedInterests: [string, Scope][]
  readonly liveTracks?: LiveTrackSnapshot[]
  readonly pushWindow: number
  readonly pushCount: number
  readonly summarized: PushEvent["category"][]
  readonly peers: string[]
}
export type RelaySnapshot = { readonly device: DeviceSnapshot; readonly peers: PeerSnapshot[] }
export type OfflineCheck = { readonly ownerID: string; readonly deviceID: string; readonly closedAt: number }
export type QuotaDelivery = {
  readonly subscriptions: (ownerID: string) => Promise<readonly PushSubscription[]>
  readonly reserve: (
    ownerID: string,
    key: string,
    until: number,
    members: readonly string[],
  ) => Promise<QuotaReservation>
  readonly release: (ownerID: string, key: string, members: readonly string[]) => Promise<void>
  readonly push: (
    ownerID: string,
    event: QuotaPushEvent,
    subscriptions: readonly PushSubscription[],
  ) => Promise<readonly PushOutcome[]>
}
export type RelayDeps = {
  readonly now: () => number
  readonly monotonic: () => number
  readonly newID: () => string
  readonly send: (connectionID: string, message: Uint8Array) => void
  readonly close: (connectionID: string, code: number, reason: string) => void
  readonly notices: NoticeStore
  readonly authorizeClientCommand: (sessionID: string, deviceID: string) => Promise<RelayAuthority>
  readonly authorizeAgentCommand: (deviceID: string) => Promise<RelayAuthority>
  readonly loadOfflineCheck: () => Promise<OfflineCheck | undefined>
  readonly saveOfflineCheck: (check: OfflineCheck | undefined) => Promise<void>
  readonly scheduleProtocol?: () => void
  readonly notifyPush?: (ownerID: string, event: PushEvent) => Promise<readonly PushOutcome[]>
  readonly quota?: QuotaDelivery
  readonly sendTrack?: (
    connectionID: string,
    requestID: number,
    bytes: Uint8Array,
    options?: { readonly subgroup?: number; readonly priority?: number },
  ) => boolean
  readonly subscribeTrack?: (connectionID: string, track: string) => number | undefined
  readonly unsubscribeTrack?: (connectionID: string, requestID: number) => void
  readonly acceptTrack?: (connectionID: string, requestID: number, priority?: number) => void
  readonly rejectTrack?: (connectionID: string, requestID: number, code: number, reason: string) => void
  readonly publishDone?: (connectionID: string, requestID: number, code: number, reason: string) => void
  readonly resetSubgroup?: (connectionID: string, requestID: number, subgroup: number, code?: number) => void
  readonly finishSubgroup?: (connectionID: string, requestID: number, subgroup: number) => void
  readonly trackPendingBytes?: (connectionID: string, requestID: number) => number
  readonly diagnostic?: (record: RelayDiagnostic) => void
}
type TrackPublisher = {
  readonly mode: "tracks"
  readonly agentRequestID: number
  receiptID?: string
  received?: bigint
  fragmentOpen?: boolean
  fragmentOrdinal?: bigint
}
type LiveTrackUpstream =
  | TrackPublisher
  | { readonly mode: "legacy"; readonly agentRequestID?: string; readonly subscriptionID?: string; readonly epoch?: string }
const maxResetDeltasPerBrowserTrack = 16
const maxSubscriptions: number = WireLimit.SUBSCRIPTIONS
const maxTrackFrameBytes: number = WireLimit.SERVER_FRAME_BYTES
const maxPendingBytes: number = WireLimit.EVENT_WINDOW_BYTES
const maxPieceBytes: number = WireLimit.BULK_PIECE_BYTES
const maxRecordBytes: number = WireLimit.BULK_MESSAGE_BYTES
type BrowserSubscribe = Extract<MoqTrackEvent, { type: "subscribe" }>
type FanoutReceipt = {
  readonly ordinal: bigint
  readonly bytes: number
  waiting: number
  consumed: boolean
  legacy?: Peer
}
type DeliveryLedger = {
  sent: bigint
  bytes: number
  sourceBytes: number
  waitingSince?: number
  readonly pending: { bytes: number; since: number; receipt?: FanoutReceipt }[]
  readonly queued: QueuedDelivery[]
}
type DeliveryPiece = { bytes: Uint8Array; last: boolean }
type QueuedDelivery = {
  readonly frame: Frame
  readonly receipt: FanoutReceipt
  window?: ReturnType<Connection["dynamicEventWindow"]>
  pieces?: Generator<DeliveryPiece, undefined>
  next?: DeliveryPiece
}
type LiveTrackBrowser = {
  readonly requestID: number
  readonly receiptID?: string
  stalledSince?: number
  resetDeltas?: number[]
}
type LiveTrack = {
  readonly track: string
  readonly sessionID?: string
  state: "pending" | "active"
  upstream?: LiveTrackUpstream
  receipts?: FanoutReceipt[]
  readonly pendingBrowsers: Map<string, LiveTrackBrowser>
  readonly browsers: Map<string, LiveTrackBrowser>
}
type PeerSubscription = {
  scope: Scope
  epoch: string
  operation: OperationDescriptor
  requestID: string
  accepted?: boolean
  orphaned?: boolean
  resyncNotified?: boolean
}
export type Peer = {
  identity: RelayConnection
  connection: Connection
  mode?: MoqActiveMode
  seenAt: number
  attachedAt: number
  notices: boolean
  hidden?: boolean
  toldHidden?: boolean
  requests: Map<string, Admission>
  subscriptions: Map<string, PeerSubscription>
  outgoingBulk: Set<string>
  trackDeliveries: Map<string, DeliveryLedger>
  lastDelivery?: string
  resuming?: Promise<void>
}
type Admission = {
  peer: Peer
  dispatch: Extract<Decision, { type: "dispatch" }>
  cancelled: boolean
  lane?: string
  held?: boolean
  parked?: () => void
  agentID?: string
  agent?: Peer
  transferID?: string
  clientTransferID?: string
  interest?: boolean
  withdrawal?: { id: string; owner?: PeerSubscription }
  subscription?: { id: string; scope: Scope; epoch: string }
  start?: BulkStart
  mime?: string
  forwardedAt?: number
}
type Forward = {
  from: Peer
  fromTrackID?: string
  ledger: LedgerClass
  ordinal: bigint
  to: Peer
  key: string
  since: number
  consumed?: boolean
  requestID?: string
  handed?: bigint
  handedLedger?: LedgerClass
  handedTrackID?: string
  ticket?: bigint
  httpIndex?: bigint
}
type HttpRead = {
  admission: Admission
  controller: ReadableStreamDefaultController<Uint8Array>
  signal: AbortSignal
  abort: () => void
  onFailure?: () => void
  closed: boolean
  bodyEnded: boolean
}

export function createRelay(deps: RelayDeps) {
  const budget = new ReservationBudget(RelayLimits.applicationBytes)
  let sourceEpoch = deps.newID()
  let computerContract: string | undefined
  const peers = new Map<string, Peer>()
  const agentRequests = new Map<string, Admission>()
  const trackAgentRequests = new Map<string, string>()
  const liveTracks = new Map<string, LiveTrack>()
  const agentTrackByRequestID = new Map<number, string>()
  const pendingAuthSubscribes = new Set<string>()
  const acceptedLogSubscriptions = new Set<string>()
  const forwards = new Set<Forward>()
  const heldInputs = new Set<string>()
  const lanes = new Map<string, Promise<void>>()
  const deliveries = new Set<Promise<void>>()
  const trackFanouts = new Set<Promise<void>>()
  const backendEpochs = new Map<string, { epoch: string; bytes: number }>()
  const acceptedInterests = new Map<string, Scope>()
  const httpReads = new Map<Admission, HttpRead>()
  const bulkWaiters = new Set<() => void>()
  const agentWaiters = new Set<() => void>()
  const holding = new Set<Admission>()
  const admissionTasks = new Map<Admission, Promise<void>>()
  let agent: Peer | undefined
  let identity: { ownerID: string; deviceID: string } | undefined
  let statusBytes: Uint8Array | undefined
  let offline: OfflineCheck | undefined
  let offlineLoaded = false
  let offlineUnsaved = false
  let noticeFault = deps.notices.unavailable()
  let pushWindow = deps.monotonic()
  let pushCount = 0
  const summarized = new Set<PushEvent["category"]>()
  const authority = { peers, deps, drop }
  const voice = createVoiceTracks({
    deps, budget, peers, alive, authorize, diagnose, inLane,
    agent: () => agent,
    available: (client) => browserTrackCount(client) < maxSubscriptions && unionTrackCount() < maxSubscriptions,
  })

  function alive(peer: Peer) {
    return relayPeerAlive(peers, peer)
  }
  function alivePeer(connectionID: string) {
    const peer = peers.get(connectionID)
    return peer !== undefined && alive(peer)
  }
  function reserveTrackSlot(count: number) {
    return budget.reserve(count * RelayLimits.forwardingMetadataBytes)
  }
  function releaseTrackSlot(count: number) {
    if (count > 0) budget.release(count * RelayLimits.forwardingMetadataBytes)
  }
  function deliverySlots(browser: Peer) {
    let slots = browser.connection.budgets.eventQueueCount
    for (const active of browser.trackDeliveries.values()) slots -= active.pending.length + active.queued.length
    return slots
  }
  function queueDelivery(browser: Peer, id: string, frame: Frame, receipt: FanoutReceipt) {
    const ledger: DeliveryLedger = browser.trackDeliveries.get(id) ?? { sent: 0n, bytes: 0, sourceBytes: 0, pending: [], queued: [] }
    if (ledger.sourceBytes + receipt.bytes > browser.connection.budgets.trackEventWindowBytes ||
        deliverySlots(browser) <= 0 || !budget.reserve(deliveryReservation(receipt.bytes))) return false
    receipt.waiting++
    ledger.sourceBytes += receipt.bytes
    ledger.queued.push({ frame, receipt })
    browser.trackDeliveries.set(id, ledger)
    return true
  }
  function deliveryReservation(size: number) {
    return RelayLimits.forwardingMetadataBytes + size * 3
  }
  function drainDelivery(browser: Peer, track: LiveTrack, downstream: LiveTrackBrowser) {
    const id = downstream.receiptID
    const ledger = id && browser.trackDeliveries.get(id)
    if (!id || !ledger) return false
    const input = ledger.queued[0]
    if (!input) return false
    const connectionID = browser.identity.connectionID
    input.window ??= browser.connection.dynamicEventWindow(ledger.bytes)
    input.pieces ??= deliveryPieces(input.frame, browser.connection.connectionEpoch, id, ledger.sent + 1n, input.window)
    input.next ??= input.pieces.next().value
    const piece = input.next
    if (!piece) {
      deps.publishDone?.(connectionID, downstream.requestID, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "event exceeds delivery window")
      removeBrowserFromLiveTrack(track, connectionID, downstream.requestID)
      pruneLiveTrackIfEmpty(track)
      return false
    }
    const size = piece.bytes.byteLength
    if ((deps.trackPendingBytes?.(connectionID, downstream.requestID) ?? 0) + size > maxPendingBytes) {
      evictSlowTrackBrowser(track, connectionID, downstream)
      pruneLiveTrackIfEmpty(track)
      return false
    }
    if (ledger.bytes + size > Math.max(input.window.target, size) || (!piece.last && deliverySlots(browser) <= 0) ||
        !browser.connection.reserveDynamicSend(size)) {
      ledger.waitingSince ??= deps.monotonic()
      return false
    }
    if (!reserveTrackSlot(1)) {
      browser.connection.releaseDynamicSend(size)
      evictSlowTrackBrowser(track, connectionID, downstream)
      pruneLiveTrackIfEmpty(track)
      return false
    }
    if (!deps.sendTrack?.(connectionID, downstream.requestID, piece.bytes, { subgroup: 0, priority: 1 })) {
      browser.connection.releaseDynamicSend(size)
      releaseTrackSlot(1)
      removeBrowserFromLiveTrack(track, connectionID, downstream.requestID)
      pruneLiveTrackIfEmpty(track)
      return false
    }
    ledger.sent++
    ledger.waitingSince = undefined
    ledger.bytes += size
    ledger.pending.push({ bytes: size, since: deps.monotonic(), receipt: piece.last ? input.receipt : undefined })
    browser.lastDelivery = id
    input.next = undefined
    if (piece.last) {
      ledger.queued.shift()
      budget.release(deliveryReservation(input.receipt.bytes))
    }
    return true
  }
  function currentRoute(source: Peer, browser: Peer) {
    return source === agent && relayPeerCurrent(source, authority) && relayPeerCurrent(browser, authority)
  }
  async function resumeDeliveries(browser: Peer) {
    if (!alive(browser) || ![...browser.trackDeliveries.values()].some((ledger) => ledger.queued.length)) return
    const source = agent
    if (!source) return
    const [sourceOk, browserOk] = await Promise.all([authorize(source), authorize(browser)])
    if (!sourceOk || !browserOk || !currentRoute(source, browser)) return
    const connectionID = browser.identity.connectionID
    const ready = [...liveTracks.values()].flatMap((track) => {
      const downstream = track.browsers.get(connectionID)
      return downstream?.receiptID ? [{ track, downstream }] : []
    })
    const skip = ready.findIndex((entry) => entry.downstream.receiptID === browser.lastDelivery) + 1
    ready.push(...ready.splice(0, skip))
    while (ready.length) {
      const current = ready.shift()!
      if (drainDelivery(browser, current.track, current.downstream)) ready.push(current)
    }
  }
  function settleDelivery(receipt: FanoutReceipt, consumed: boolean) {
    receipt.waiting--
    receipt.consumed ||= consumed
    if (!receipt.legacy || (!receipt.consumed && receipt.waiting > 0)) return
    const peer = receipt.legacy
    receipt.legacy = undefined
    finishEvent(peer, receipt.ordinal)
  }
  function creditDelivery(browser: Peer, ledger: DeliveryLedger, through: bigint) {
    const credited = ledger.sent - BigInt(ledger.pending.length)
    if (through <= credited || through > ledger.sent) return false
    const released = ledger.pending.splice(0, Number(through - credited))
    const bytes = released.reduce((sum, item) => sum + item.bytes, 0)
    ledger.bytes -= bytes
    browser.connection.releaseDynamicSend(bytes)
    releaseTrackSlot(released.length)
    for (const item of released) {
      if (!item.receipt) continue
      ledger.sourceBytes -= item.receipt.bytes
      settleDelivery(item.receipt, true)
    }
    return true
  }
  function releaseDelivery(browserID: string, downstream: LiveTrackBrowser) {
    if (!downstream.receiptID) return
    const browser = peers.get(browserID)
    const ledger = browser?.trackDeliveries.get(downstream.receiptID)
    if (!browser || !ledger) return
    browser.trackDeliveries.delete(downstream.receiptID)
    if (ledger.bytes) browser.connection.releaseDynamicSend(ledger.bytes)
    releaseTrackSlot(ledger.pending.length)
    for (const item of ledger.pending) if (item.receipt) settleDelivery(item.receipt, false)
    for (const input of ledger.queued) {
      budget.release(deliveryReservation(input.receipt.bytes))
      settleDelivery(input.receipt, false)
    }
    if (ledger.bytes && !browser.resuming && [...browser.trackDeliveries.values()].some((active) => active.queued.length)) {
      const resume = Promise.resolve().then(() => resumeDeliveries(browser)).finally(() => {
        browser.resuming = undefined
        deliveries.delete(resume)
        flushAll()
      })
      browser.resuming = resume
      deliveries.add(resume)
    }
  }
  function deleteLiveTrack(trackKey: string) {
    const entry = liveTracks.get(trackKey)
    if (!entry) return
    liveTracks.delete(trackKey)
    if (entry.upstream?.mode === "tracks") {
      agentTrackByRequestID.delete(entry.upstream.agentRequestID)
      if (agent && alive(agent))
        decisions(agent, agent.connection.resetTrack(entry.upstream.receiptID ?? entry.track, deps.monotonic()))
    }
    if (entry.upstream?.mode === "legacy" && entry.upstream.agentRequestID)
      trackAgentRequests.delete(entry.upstream.agentRequestID)
    const slots = 1 + entry.pendingBrowsers.size + entry.browsers.size + (entry.receipts?.length ?? 0)
    for (const [browserID, downstream] of entry.browsers) releaseDelivery(browserID, downstream)
    entry.pendingBrowsers.clear()
    entry.browsers.clear()
    releaseTrackSlot(slots)
  }
  function removeBrowserFromLiveTrack(entry: LiveTrack, connectionID: string, requestID?: number) {
    const pending = entry.pendingBrowsers.get(connectionID)
    if (pending && (requestID === undefined || pending.requestID === requestID)) {
      entry.pendingBrowsers.delete(connectionID)
      releaseTrackSlot(1)
      return true
    }
    const active = entry.browsers.get(connectionID)
    if (active && (requestID === undefined || active.requestID === requestID)) {
      entry.browsers.delete(connectionID)
      releaseTrackSlot(1)
      releaseDelivery(connectionID, active)
      return true
    }
    return false
  }
  function pruneLiveTrackIfEmpty(entry: LiveTrack) {
    if (liveTracks.get(entry.track) !== entry || entry.browsers.size > 0) return
    if (entry.pendingBrowsers.size && entry.state === "pending") return
    if (entry.upstream?.mode === "tracks" && agent && alive(agent)) {
      deps.unsubscribeTrack?.(agent.identity.connectionID, entry.upstream.agentRequestID)
      for (const [connectionID, pending] of entry.pendingBrowsers) {
        const peer = peers.get(connectionID)
        if (!peer || !alive(peer)) continue
        const authKey = `${connectionID}:${pending.requestID}`
        pendingAuthSubscribes.add(authKey)
        const event: BrowserSubscribe = { type: "subscribe", track: entry.track, requestID: pending.requestID, receiptID: pending.receiptID }
        const rejoin = resumeTrackSubscribe(peer, event, authKey).finally(() => deliveries.delete(rejoin))
        deliveries.add(rejoin)
      }
    }
    if (entry.upstream?.mode === "legacy" && entry.upstream.agentRequestID && agent && alive(agent))
      decisions(agent, agent.connection.cancel(entry.upstream.agentRequestID, deps.monotonic()))
    deleteLiveTrack(entry.track)
  }
  function trackStallTimeoutMs() {
    return (agent?.connection.budgets.deliveryTimeoutMs ?? defaultBudgets.deliveryTimeoutMs) / 2
  }
  function trackStallStart(browserID: string, downstream: LiveTrackBrowser) {
    const pending = deps.trackPendingBytes?.(browserID, downstream.requestID) ?? 0
    downstream.stalledSince = pending === 0 ? undefined : downstream.stalledSince ?? deps.monotonic()
    const ledger = downstream.receiptID ? peers.get(browserID)?.trackDeliveries.get(downstream.receiptID) : undefined
    return Math.min(downstream.stalledSince ?? Infinity, ledger?.pending[0]?.since ?? Infinity, ledger?.waitingSince ?? Infinity)
  }
  function incompleteDelivery(track: LiveTrack, browser: Peer, active: LiveTrackBrowser) {
    return (track.upstream?.mode === "tracks" && track.upstream.fragmentOpen === true) ||
      Boolean(active.receiptID && browser.trackDeliveries.get(active.receiptID)?.queued.length)
  }
  function endTrackBrowsers(liveTrack: LiveTrack, code: number, reason: string) {
    for (const [browserID, active] of liveTrack.browsers) {
      const browser = peers.get(browserID)
      if (!browser || !alive(browser)) continue
      if (code === MOQ_PUBLISH_DONE_TRACK_ENDED && incompleteDelivery(liveTrack, browser, active)) {
        deps.publishDone?.(browserID, active.requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "incomplete delivery")
        continue
      }
      deps.publishDone?.(browserID, active.requestID, code, reason)
      if (!active.receiptID) decisions(browser, browser.connection.resetTrack(liveTrack.track, deps.monotonic()))
    }
  }
  function evictSlowTrackBrowser(liveTrack: LiveTrack, browserID: string, downstream: LiveTrackBrowser) {
    const browser = peers.get(browserID)
    const wasLegacy = liveTrack.upstream?.mode === "legacy"
    if (browser && alive(browser)) {
      deps.publishDone?.(browserID, downstream.requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
      if (!downstream.receiptID) decisions(browser, browser.connection.resetTrack(liveTrack.track, deps.monotonic()))
    }
    removeBrowserFromLiveTrack(liveTrack, browserID, downstream.requestID)
    if (wasLegacy && browser && alive(browser)) sendInterestSnapshot(browser)
  }
  function browserTrackCount(peer: Peer) {
    const keys = new Set<string>(interestSessions(peer).map((sessionID) => `session/${sessionID}/live`))
    for (const entry of liveTracks.values())
      if (entry.browsers.has(peer.identity.connectionID) || entry.pendingBrowsers.has(peer.identity.connectionID))
        keys.add(entry.track)
    return keys.size + voice.count(peer)
  }
  function unionTrackCount() {
    const keys = new Set<string>(liveTracks.keys())
    for (const peer of peers.values()) {
      if (peer.identity.role !== "client") continue
      for (const sessionID of interestSessions(peer)) keys.add(`session/${sessionID}/live`)
    }
    return keys.size + voice.count()
  }
  function incomingFrameTrackID(peer: Peer, frame: Frame): string | undefined {
    if (!peer.connection.tracks) return undefined
    if (frame.body.case === "bulkStart" || frame.body.case === "bulkPiece" || frame.body.case === "bulkEnd")
      return `bulk/${frame.body.value.transferId}`
    if (frame.body.case === "eventBatch")
      return wireTrackID(
        frame.body.value.scope,
        frame.body.value.subscriptionId,
        acceptedLogSubscriptions.has(frame.body.value.subscriptionId),
      )
    if (frame.body.case === "streamEnd") {
      const scope = acceptedInterests.get(frame.body.value.subscriptionId)
      return scope
        ? wireTrackID(scope, frame.body.value.subscriptionId, acceptedLogSubscriptions.has(frame.body.value.subscriptionId))
        : undefined
    }
    return undefined
  }
  function diagnose(record: RelayDiagnostic) {
    try {
      deps.diagnostic?.(record)
    } catch {
      return
    }
  }
  function settleTrace(admission: Admission, outcome: "success" | "error" | "cancelled", errorType?: string) {
    const operation = traced(admission.dispatch.operation)
    if (!operation) return
    diagnose({
      event: "request.settled",
      operation,
      client: admission.peer.connection.connectionEpoch,
      clientRequest: admission.dispatch.requestID,
      ...(admission.agent && admission.agentID !== undefined
        ? { agent: admission.agent.connection.connectionEpoch, agentRequest: admission.agentID }
        : {}),
      outcome,
      ...(errorType === undefined ? {} : { errorType }),
      elapsedMs: Math.max(0, Math.round(deps.monotonic() - (admission.forwardedAt ?? deps.monotonic()))),
    })
  }
  function decisions(peer: Peer, entries: readonly Decision[], stage = "connection") {
    for (const entry of entries) {
      if (entry.type === "eventBatchReleased") {
        for (const forward of forwards)
          if (forward.to === peer && forward.ticket === entry.ticket) releaseForward(forward)
      }
      if (entry.type === "trackStalled") {
        if (alive(peer)) {
          const resetDecisions = peer.connection.resetTrack(entry.trackID, deps.monotonic())
          for (const forward of [...forwards])
            if (forward.to === peer && forward.handedTrackID === entry.trackID) releaseForward(forward)
          decisions(peer, resetDecisions)
        }
        continue
      }
      if (entry.type === "closed")
        drop(
          peer,
          entry.code,
          entry.reason ?? FailureCategory[entry.category],
          entry.deadline ? `${entry.deadline}-timeout` : stage,
        )
      if (entry.type === "httpBulkReleased") {
        for (const forward of forwards)
          if (
            forward.to === peer &&
            forward.key.startsWith(`http:${entry.transferID}:`) &&
            forward.httpIndex !== undefined &&
            forward.httpIndex <= entry.through
          )
            releaseForward(forward)
        notifyBulk()
      }
    }
  }
  function consume(peer: Peer, ledger: LedgerClass, ordinal: bigint, trackID?: string) {
    if (!alive(peer)) return
    const out =
      trackID !== undefined && ledger !== LedgerClass.TINY
        ? peer.connection.consumeTrack(trackID, ledger, ordinal, deps.monotonic())
        : peer.connection.consume(ledger, ordinal, deps.monotonic())
    decisions(peer, out)
  }
  function releaseForward(forward: Forward) {
    if (!forwards.delete(forward)) return
    budget.release(RelayLimits.forwardingMetadataBytes)
    if (
      !forward.consumed &&
      !heldInputs.has(inputKey(forward.from, forward.ledger, forward.ordinal, forward.fromTrackID)) &&
      ![...forwards].some(
        (item) =>
          item.from === forward.from &&
          item.fromTrackID === forward.fromTrackID &&
          item.ledger === forward.ledger &&
          item.ordinal === forward.ordinal,
      )
    )
      consume(forward.from, forward.ledger, forward.ordinal, forward.fromTrackID)
    notifyBulk()
  }
  function receipts() {
    for (const track of liveTracks.values()) {
      const pending = track.receipts
      if (!pending?.length || track.upstream?.mode !== "tracks" || !agent || !alive(agent)) continue
      let count = 0
      let bytes = 0
      for (const receipt of pending) {
        if (!receipt.consumed && receipt.waiting > 0) break
        count++
        bytes += receipt.bytes
      }
      const through = pending[count - 1]?.ordinal
      if (through === undefined) continue
      pending.splice(0, count)
      releaseTrackSlot(count)
      decisions(agent, agent.connection.consumeTrack(
        track.upstream.receiptID ?? track.track, LedgerClass.EVENT, through, deps.monotonic(), bytes,
      ))
    }
    for (const forward of forwards) {
      if (!alive(forward.to)) {
        releaseForward(forward)
        continue
      }
      if (forward.handed === undefined || forward.handedLedger === undefined) continue
      if (forward.ticket !== undefined || forward.handedTrackID !== undefined) continue
      const ledger = forward.to.connection.ledger(forward.handedLedger)
      if (forward.handed <= ledger.sentOrdinal - BigInt(ledger.handedCount)) releaseForward(forward)
    }
  }
  function flush(peer: Peer) {
    if (!alive(peer)) return
    const entries: Decision[] = []
    while (alive(peer)) {
      const now = deps.monotonic()
      const prepared = peer.connection.prepareHandoff(now)
      entries.push(...peer.connection.takeDecisions())
      if (!prepared) break
      if (!peer.connection.reservation.reserve(prepared.reservedBytes)) {
        peer.connection.abortPrepared(prepared)
        entries.push(...peer.connection.close(FailureCategory.LIMIT))
        break
      }
      try {
        const frame = prepared.frame
        const bytes = encodeStrict(FrameSchema, frame)
        entries.push(...peer.connection.handoff(prepared, bytes.byteLength, now))
        if (peer.connection.state === "closed") break
        const key = frameKey(frame)
        const forward = [...forwards].find((item) => item.to === peer && item.key === key && item.handed === undefined)
        if (forward) {
          forward.handed = frame.deliveryOrdinal
          forward.handedLedger = frame.ledger
          forward.handedTrackID = prepared.trackID
        }
        if (frame.body.case === "result" && frame.body.value.outcome.case === "success") {
          const requestID = frame.body.value.requestId
          const subscription = [...peer.subscriptions].find(([, item]) => item.requestID === requestID)
          if (subscription) {
            decisions(
              peer,
              peer.connection.acceptSubscription(
                frame.body.value.requestId,
                subscription[0],
                subscription[1].scope,
                deps.monotonic(),
                "send",
                subscription[1].epoch,
              ),
            )
            subscription[1].accepted = true
            if (subscription[1].orphaned && alive(peer)) {
              peer.subscriptions.delete(subscription[0])
              budget.release(RelayLimits.forwardingMetadataBytes)
              queued(peer, { case: "streamEnd", value: create(StreamEndSchema, { subscriptionId: subscription[0] }) })
            }
          }
        }
        deps.send(peer.identity.connectionID, bytes)
        if (frame.body.case === "bulkEnd" && peer.outgoingBulk.delete(frame.body.value.transferId)) notifyBulk()
      } finally {
        peer.connection.reservation.release(prepared.reservedBytes)
      }
    }
    decisions(peer, entries)
  }
  async function loadOffline() {
    if (offlineLoaded) return
    const stored = await deps.loadOfflineCheck()
    if (offlineLoaded) return
    offline = stored
    offlineLoaded = true
  }
  function recordOffline(check: OfflineCheck | undefined) {
    offline = check
    offlineLoaded = true
    offlineUnsaved = true
  }
  async function persistOffline() {
    if (!offlineUnsaved) return
    const check = offline
    await deps.saveOfflineCheck(check)
    if (offline === check) offlineUnsaved = false
  }
  function reconnectWindowOpen() {
    return offline !== undefined && deps.now() < offline.closedAt + RemoteLimits.agentOfflineConfirmMs
  }
  function live(peer: Peer) {
    return (
      deps.now() < peer.identity.credentialExpiresAt &&
      deps.monotonic() - peer.seenAt < peer.connection.budgets.deliveryTimeoutMs
    )
  }
  function retireStaleAgent() {
    const current = agent
    if (!current || live(current)) return
    if (deps.now() >= current.identity.credentialExpiresAt) {
      drop(current, 4401, "DIRECTION", "agent-credential-expired")
      return
    }
    const lastSeen = deps.now() - (deps.monotonic() - current.seenAt)
    drop(current, 1012, "EPOCH", "agent-stale")
    recordOffline({ ownerID: current.identity.ownerID, deviceID: current.identity.deviceID, closedAt: lastSeen })
  }
  function wakeAgentWaiters() {
    const waiters = [...agentWaiters]
    agentWaiters.clear()
    for (const waiter of waiters) waiter()
  }
  async function resumeHeld() {
    const resumed = [...holding].flatMap((admission) => {
      const task = admissionTasks.get(admission)
      return task ? untilParked(admission, task) : []
    })
    wakeAgentWaiters()
    await Promise.all(resumed)
  }
  function untilParked(admission: Admission, task: Promise<void>) {
    const parked = new Promise<void>((resolve) => {
      admission.parked = resolve
    })
    return Promise.race([task, parked])
  }
  function park(admission: Admission) {
    for (const peer of peers.values())
      for (const item of peer.requests.values())
        if (item === admission || (admission.lane !== undefined && item.lane === admission.lane)) item.parked?.()
  }
  async function availableAgent(admission: Admission): Promise<{ agent: Peer } | { offlineAt: number } | undefined> {
    let window: OfflineCheck | undefined
    for (;;) {
      await loadOffline()
      retireStaleAgent()
      const current = agent
      if (current && current.connection.state === "established" && (admission.withdrawal || current.connection.requestSlots > 0))
        return { agent: current }
      if (!alive(admission.peer) || admission.cancelled) return undefined
      if (!current && !reconnectWindowOpen()) return { offlineAt: window?.closedAt ?? deps.now() }
      window = offline ?? window
      if (!admission.held) {
        admission.held = true
        consume(admission.peer, LedgerClass.NORMAL, admission.dispatch.ordinal)
      }
      holding.add(admission)
      park(admission)
      await new Promise<void>((resolve) => agentWaiters.add(resolve))
      holding.delete(admission)
    }
  }
  function holdDeadline(forward: Forward) {
    return forward.since + forward.from.connection.budgets.deliveryTimeoutMs / 2
  }
  function isolateSlowRecipients() {
    for (const forward of [...forwards]) {
      if (
        !forwards.has(forward) ||
        forward.consumed ||
        forward.from.identity.role !== "agent" ||
        !alive(forward.to) ||
        deps.monotonic() < holdDeadline(forward)
      )
        continue
      const transfer = forward.httpIndex === undefined ? undefined : forward.to.requests.get(forward.requestID ?? "")
      if (transfer) cancelHttp(transfer)
      else decisions(forward.to, forward.to.connection.close(FailureCategory.LIMIT, tryAgainLaterCloseCode), "slow-recipient")
    }
    const now = deps.monotonic()
    const timeout = trackStallTimeoutMs()
    for (const liveTrack of [...liveTracks.values()]) {
      for (const [browserID, downstream] of [...liveTrack.browsers]) {
        const browser = peers.get(browserID)
        if (!browser || !alive(browser)) {
          removeBrowserFromLiveTrack(liveTrack, browserID, downstream.requestID)
          continue
        }
        if (now - trackStallStart(browserID, downstream) >= timeout)
          evictSlowTrackBrowser(liveTrack, browserID, downstream)
      }
      pruneLiveTrackIfEmpty(liveTrack)
    }
  }

  function flushAll() {
    receipts()
    for (const peer of peers.values()) flush(peer)
    deps.scheduleProtocol?.()
  }
  function finish(admission: Admission) {
    if (!admission.peer.requests.delete(admission.dispatch.requestID)) return
    if (admission.agentID !== undefined) agentRequests.delete(admission.agentID)
    budget.release(RelayLimits.forwardingMetadataBytes)
  }
  function notifyBulk() {
    for (const waiter of bulkWaiters) waiter()
  }
  function waitBulk(predicate: () => boolean) {
    if (predicate()) return Promise.resolve()
    return new Promise<void>((resolve) => {
      const check = () => {
        if (!predicate()) return
        bulkWaiters.delete(check)
        resolve()
      }
      bulkWaiters.add(check)
    })
  }
  function stopHttp(admission: Admission, error?: Error) {
    const read = httpReads.get(admission)
    if (!read || read.closed) return
    read.closed = true
    httpReads.delete(admission)
    read.signal.removeEventListener("abort", read.abort)
    budget.release(RelayLimits.peerMetadataBytes)
    sealHttp(read, error)
    if (error) read.onFailure?.()
    notifyBulk()
  }
  function sealHttp(read: HttpRead, error?: Error) {
    if (read.bodyEnded) return
    read.bodyEnded = true
    if (error) read.controller.error(error)
    else read.controller.close()
  }
  function cancelHttp(admission: Admission) {
    if (admission.cancelled) return
    admission.cancelled = true
    stopHttp(admission, new Error("HTTP transfer cancelled"))
    if (admission.clientTransferID) {
      decisions(admission.peer, admission.peer.connection.cancelTransfer(admission.clientTransferID, deps.monotonic()))
      admission.peer.outgoingBulk.delete(admission.clientTransferID)
    }
    if (admission.agent && admission.agentID)
      decisions(admission.agent, admission.agent.connection.cancel(admission.agentID, deps.monotonic()))
    for (const forward of forwards)
      if (forward.to === admission.peer && forward.requestID === admission.dispatch.requestID) releaseForward(forward)
    finish(admission)
    notifyBulk()
    flushAll()
  }
  function interestSessions(peer: Peer) {
    return [
      ...new Set([
        ...[...peer.subscriptions.values()].flatMap((item) =>
          !item.orphaned && item.scope.target.case === "session" ? [item.scope.target.value] : [],
        ),
        ...[...peer.requests.values()].flatMap((item) =>
          item.interest && !item.cancelled && item.dispatch.request.scope?.target.case === "session"
            ? [item.dispatch.request.scope.target.value]
            : [],
        ),
        ...[...liveTracks.values()].flatMap((entry) =>
          entry.sessionID !== undefined &&
          entry.upstream?.mode === "legacy" &&
          (entry.browsers.has(peer.identity.connectionID) || entry.pendingBrowsers.has(peer.identity.connectionID))
            ? [entry.sessionID]
            : [],
        ),
      ]),
    ]
  }
  function sendInterestSnapshot(peer: Peer, released = false) {
    const current = agent
    if (!current || !alive(current) || current.connection.state !== "established") return
    const sessionIds = released ? [] : interestSessions(peer)
    const union = new Set(
      [...peers.values()]
        .filter((item) => item.identity.role === "client" && item !== peer)
        .flatMap(interestSessions)
        .concat(sessionIds),
    )
    if (sessionIds.length > maxSubscriptions || union.size > maxSubscriptions) {
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "interest-limit")
      return
    }
    queued(current, {
      case: "control",
      value: create(ControlSchema, {
        kind: {
          case: "subscriptionSnapshot",
          value: create(SubscriptionSnapshotSchema, { clientId: peer.identity.connectionID, sessionIds }),
        },
      }),
    })
    for (const [id, entry] of backendEpochs) {
      if (union.has(id)) continue
      budget.release(entry.bytes)
      backendEpochs.delete(id)
    }
    for (const [id, scope] of acceptedInterests) {
      if (scope.target.case === "session" && union.has(scope.target.value)) continue
      decisions(current, current.connection.releaseSubscription(id, deps.monotonic()))
      acceptedInterests.delete(id)
      acceptedLogSubscriptions.delete(id)
      budget.release(RelayLimits.forwardingMetadataBytes)
    }
  }
  function tellAgentVisibility() {
    const current = agent
    if (!current || !alive(current) || current.connection.state !== "established") return
    const clients = [...peers.values()].filter(
      (peer) => peer.identity.role === "client" && peer.connection.state === "established",
    )
    const hidden = clients.length > 0 && clients.every((peer) => peer.hidden)
    if ((current.toldHidden ?? false) === hidden) return
    current.toldHidden = hidden
    queued(current, {
      case: "control",
      value: create(ControlSchema, {
        kind: {
          case: "priority",
          value: create(PrioritySchema, { mode: hidden ? PriorityMode.BACKGROUND : PriorityMode.INTERACTIVE }),
        },
      }),
    })
  }
  function drop(peer: Peer, code: number, reason: string, stage: string, observed?: { readonly code: number }) {
    if (peers.get(peer.identity.connectionID) !== peer) return
    diagnose({
      event: "peer.closed",
      role: peer.identity.role,
      connection: peer.connection.connectionEpoch,
      initiator: observed ? "peer" : "relay",
      stage,
      code: observed?.code ?? code,
      reason: observed ? "PEER" : reason,
      established: peer.connection.state === "established",
      uptimeMs: Math.max(0, Math.round(deps.monotonic() - peer.attachedAt)),
    })
    if (peer.identity.role === "client") {
      for (const key of [...pendingAuthSubscribes])
        if (key.startsWith(`${peer.identity.connectionID}:`)) pendingAuthSubscribes.delete(key)
      for (const liveTrack of [...liveTracks.values()]) {
        if (removeBrowserFromLiveTrack(liveTrack, peer.identity.connectionID))
          pruneLiveTrackIfEmpty(liveTrack)
      }
      sendInterestSnapshot(peer, true)
    }
    budget.release(peer.subscriptions.size * RelayLimits.forwardingMetadataBytes)
    peer.subscriptions.clear()
    peers.delete(peer.identity.connectionID)
    if (peer.identity.role === "client") tellAgentVisibility()
    voice.drop(peer)
    peer.connection.close(FailureCategory.EPOCH, code)
    budget.release(RelayLimits.peerMetadataBytes)
    for (const admission of peer.requests.values()) {
      admission.cancelled = true
      settleTrace(admission, "cancelled")
      stopHttp(admission, new Error("HTTP owning connection closed"))
      if (admission.agent && alive(admission.agent) && admission.agentID !== undefined)
        decisions(admission.agent, admission.agent.connection.cancel(admission.agentID, deps.monotonic()))
      finish(admission)
    }
    const untransmitted = new Set(
      [...forwards].flatMap((forward) => (forward.to === peer && forward.handed === undefined ? [forward.key] : [])),
    )
    for (const forward of forwards) if (forward.from === peer || forward.to === peer) releaseForward(forward)
    deps.close(peer.identity.connectionID, code, /^[A-Z][A-Z_]{0,31}$/.test(reason) ? `${reason}:${stage}` : reason)
    if (agent === peer) {
      agent = undefined
      recordOffline({ ownerID: peer.identity.ownerID, deviceID: peer.identity.deviceID, closedAt: deps.now() })
      const lost = [...agentRequests.values()]
      agentRequests.clear()
      for (const admission of lost) {
        if (!alive(admission.peer) || admission.cancelled) continue
        if (httpReads.has(admission)) {
          cancelHttp(admission)
          continue
        }
        if (
          !failRequest(
            admission,
            admission.dispatch.operation.mutation === MutationClass.MUTATION &&
              !untransmitted.has(`request:${admission.agentID}`)
              ? Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN
              : Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE,
            "agent-lost",
          )
        )
          drop(admission.peer, 1012, "EPOCH", "agent-lost-transfer")
      }
      trackAgentRequests.clear()
      for (const liveTrack of [...liveTracks.values()]) {
        for (const [browserID, pending] of liveTrack.pendingBrowsers)
          if (alivePeer(browserID))
            deps.rejectTrack?.(browserID, pending.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "agent-lost")
        endTrackBrowsers(liveTrack, MOQ_PUBLISH_DONE_GOING_AWAY, "agent-lost")
        deleteLiveTrack(liveTrack.track)
      }
      for (const entry of backendEpochs.values()) budget.release(entry.bytes)
      backendEpochs.clear()
      budget.release(acceptedInterests.size * RelayLimits.forwardingMetadataBytes)
      acceptedInterests.clear()
      acceptedLogSubscriptions.clear()
      for (const client of [...peers.values()])
        if (client.identity.role === "client" && alive(client)) endSubscriptions(client, () => true)
    }
    notifyBulk()
    wakeAgentWaiters()
  }
  /** Ends a browser's matching subscriptions on its own connection; one whose Result is still queued ends right after it. */
  function endSubscriptions(client: Peer, matches: (subscription: PeerSubscription) => boolean) {
    for (const [id, subscription] of [...client.subscriptions]) {
      if (!matches(subscription)) continue
      if (subscription.accepted) {
        client.subscriptions.delete(id)
        budget.release(RelayLimits.forwardingMetadataBytes)
        queued(client, { case: "streamEnd", value: create(StreamEndSchema, { subscriptionId: id }) })
      } else {
        subscription.orphaned = true
      }
    }
  }
  function authorize(peer: Peer) {
    return authorizeRelayPeer(peer, authority)
  }
  async function authorizeBatch(candidates: Iterable<Peer>): Promise<Map<Peer, boolean>> {
    const unique = [...new Set(candidates)]
    const results = await Promise.all(unique.map(async (peer) => [peer, await authorize(peer)] as const))
    return new Map(results)
  }
  function queued(peer: Peer, body: Frame["body"]) {
    if (!alive(peer)) return false
    const copyReservation = WireLimit.SERVER_FRAME_BYTES + 256
    if (!budget.reserve(copyReservation)) {
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-copy")
      return false
    }
    try {
      decisions(peer, peer.connection.enqueue(body, frameReservation(body), deps.monotonic()))
    } finally {
      budget.release(copyReservation)
    }
    return alive(peer)
  }
  function forward(
    from: Peer,
    frame: Frame,
    to: Peer,
    body: Frame["body"],
    requestID?: string,
    fromTrackID = incomingFrameTrackID(from, frame),
  ) {
    if (!budget.reserve(RelayLimits.forwardingMetadataBytes)) {
      drop(to, tryAgainLaterCloseCode, "LIMIT", "budget-forward")
      if (
        !heldInputs.has(inputKey(from, frame.ledger, frame.deliveryOrdinal, fromTrackID)) &&
        ![...forwards].some(
          (item) =>
            item.from === from &&
            item.fromTrackID === fromTrackID &&
            item.ledger === frame.ledger &&
            item.ordinal === frame.deliveryOrdinal,
        )
      )
        consume(from, frame.ledger, frame.deliveryOrdinal, fromTrackID)
      return false
    }
    const record: Forward = {
      from,
      fromTrackID,
      ledger: frame.ledger,
      ordinal: frame.deliveryOrdinal,
      to,
      key: frameKey(create(FrameSchema, { body })),
      since: deps.monotonic(),
      requestID: requestID ?? (body.case === "result" ? body.value.requestId : undefined),
    }
    forwards.add(record)
    if (!queued(to, body)) {
      releaseForward(record)
      return false
    }
    return true
  }
  function reply(
    admission: Admission,
    typeName: string,
    payload: Uint8Array,
    error = false,
    settlement = admission.dispatch.operation.settlement,
  ) {
    const operation = admission.dispatch.operation
    queued(admission.peer, {
      case: "result",
      value: create(ResultSchema, {
        requestId: admission.dispatch.requestID,
        operationId: operation.operationId,
        settlement,
        outcome: { case: error ? "error" : "success", value: create(TypedPayloadSchema, { typeName, payload }) },
      }),
    })
    if (!admission.held && admission.agentID === undefined)
      consume(admission.peer, LedgerClass.NORMAL, admission.dispatch.ordinal)
    finish(admission)
  }
  function failRequest(
    admission: Admission,
    code:
      | Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE
      | Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN,
    stage: string,
  ) {
    const unknown = code === Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN
    const transferID = admission.clientTransferID
    const sent = transferID === undefined ? undefined : admission.peer.connection.outgoingTransferBytes(transferID)
    if (
      sent !== undefined &&
      !admission.peer.connection.transferAbort &&
      !admission.dispatch.operation.errorTypes.includes(Connector_ErrorSchema.typeName)
    )
      return false
    diagnose({
      event: "request.failed",
      operation: admission.dispatch.operation.diagnosticName,
      client: admission.peer.connection.connectionEpoch,
      clientRequest: admission.dispatch.requestID,
      stage,
      code: unknown ? "outcome_unknown" : "agent_unavailable",
    })
    settleTrace(admission, "error", Connector_ErrorSchema.typeName)
    const payload = encodeStrict(
      Connector_ErrorSchema,
      create(Connector_ErrorSchema, {
        code,
        message: encodeLossless(
          `${stage}: ${unknown ? "The machine disconnected after receiving this request" : "The machine could not take this request"}`,
        ),
      }),
    )
    if (sent === undefined) reply(admission, Connector_ErrorSchema.typeName, payload, true, Settlement.COMPLETED)
    else {
      queued(admission.peer, {
        case: "bulkEnd",
        value: create(BulkEndSchema, {
          transferId: transferID!,
          byteCount: sent,
          outcome: { case: "error", value: create(TypedPayloadSchema, { typeName: Connector_ErrorSchema.typeName, payload }) },
        }),
      })
      finish(admission)
    }
    if (admission.interest) sendInterestSnapshot(admission.peer)
    flush(admission.peer)
    return true
  }
  function noticeError(admission: Admission) {
    reply(
      admission,
      Connector_ErrorSchema.typeName,
      encodeStrict(
        Connector_ErrorSchema,
        create(Connector_ErrorSchema, {
          code: Connector_Error_code.CONNECTOR_ERROR_CODE_INTERNAL_ERROR,
          message: encodeLossless("Notification storage is unavailable"),
        }),
      ),
      true,
    )
  }
  function inLane<T>(key: string, operation: () => Promise<T>) {
    const current = (lanes.get(key) ?? Promise.resolve()).then(operation, operation)
    const settled = current.then(
      () => undefined,
      () => undefined,
    )
    lanes.set(key, settled)
    void settled.then(() => {
      if (lanes.get(key) === settled) lanes.delete(key)
    })
    return current
  }
  async function noticeToClients(notice: Notice) {
    await Promise.all(
      [...peers.values()]
        .filter((peer) => peer.notices)
        .map(async (peer) => {
          if (await authorize(peer))
            queued(peer, { case: "control", value: create(ControlSchema, { kind: { case: "notice", value: notice } }) })
        }),
    )
    flushAll()
  }
  async function answerNotice(admission: Admission) {
    if (!budget.reserve(32 * 1024)) {
      drop(admission.peer, tryAgainLaterCloseCode, "LIMIT", "budget-notice")
      return
    }
    try {
      const name = admission.dispatch.operation.diagnosticName
      if (name === "notice.list" || name === "notice.subscribe") {
        const before =
          name === "notice.list"
            ? decodeLossless(decodeCompatible(ConnectorNoticeBeforeSchema, admission.dispatch.request.payload).before!)
            : undefined
        const page = deps.notices.page(before ? noticeSequence(before) : undefined)
        if (name === "notice.subscribe") admission.peer.notices = true
        reply(
          admission,
          ConnectorNoticePageSchema.typeName,
          encodeStrict(
            ConnectorNoticePageSchema,
            create(ConnectorNoticePageSchema, {
              notice: added(page.notices, page.total),
              next: page.next,
              unavailable: noticeFault,
            }),
          ),
        )
        return
      }
      const notification =
        name === "notice.readAll"
          ? create(NoticeSchema, { kind: { case: "cleared", value: {} } })
          : (() => {
              const input = decodeCompatible(ConnectorNoticeIDsSchema, admission.dispatch.request.payload)
              const removed = deps.notices.remove(input.ids.flatMap((id) => noticeSequence(id) ?? []))
              return create(NoticeSchema, {
                kind: { case: "removed", value: { ids: [...removed.ids], total: BigInt(removed.total) } },
              })
            })()
      if (name === "notice.readAll") {
        deps.notices.clear()
        noticeFault = false
      }
      reply(
        admission,
        ConnectorNoticeSettlementSchema.typeName,
        encodeStrict(
          ConnectorNoticeSettlementSchema,
          create(ConnectorNoticeSettlementSchema, { data: {}, notification }),
        ),
      )
      await noticeToClients(notification)
    } catch {
      noticeFault = true
      noticeError(admission)
    } finally {
      budget.release(32 * 1024)
    }
  }
  async function admit(admission: Admission) {
    const peer = admission.peer
    if (!(await authorize(peer)) || admission.cancelled || !alive(peer)) {
      finish(admission)
      return
    }
    const operation = admission.dispatch.operation
    if (operation.diagnosticName.startsWith("notice.")) {
      await answerNotice(admission)
      return
    }
    for (;;) {
      const available = await availableAgent(admission)
      if (!available || !alive(peer) || admission.cancelled) {
        finish(admission)
        return
      }
      if (!("agent" in available)) {
        queued(peer, {
          case: "control",
          value: create(ControlSchema, {
            kind: {
              case: "notice",
              value: create(NoticeSchema, { kind: { case: "offline", value: { atMs: BigInt(available.offlineAt) } } }),
            },
          }),
        })
        if (alive(peer)) failRequest(admission, Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, "agent-unavailable")
        return
      }
      const current = available.agent
      if (!(await authorize(current)) || agent !== current) continue
      if (!alive(peer) || admission.cancelled) {
        finish(admission)
        return
      }
      if (forwardRequest(admission, current)) return
    }
  }
  function forwardRequest(admission: Admission, current: Peer) {
    const peer = admission.peer
    const operation = admission.dispatch.operation
    if (admission.withdrawal) {
      const id = admission.withdrawal.id
      const subscription = admission.withdrawal.owner
      if (
        admission.dispatch.request.scope?.target.case !== "session" ||
        (subscription && (subscription.scope.target.case !== "session" ||
          subscription.scope.target.value !== admission.dispatch.request.scope.target.value))
      ) {
        drop(peer, 4403, "DIRECTION", "subscription-scope")
        return true
      }
      // StreamEnd can retire this peer's interest while its unsubscribe is in flight.
      if (subscription && peer.subscriptions.get(id) === subscription) {
        peer.subscriptions.delete(id)
        budget.release(RelayLimits.forwardingMetadataBytes)
        decisions(peer, peer.connection.releaseSubscription(id, deps.monotonic(), "send"))
        decisions(peer, peer.connection.takeDecisions())
        sendInterestSnapshot(peer)
      }
      reply(
        admission,
        event_unsubscribe_ResultSchema.typeName,
        encodeStrict(event_unsubscribe_ResultSchema, create(event_unsubscribe_ResultSchema, { data: {} })),
      )
      return true
    }
    if (current.connection.requestSlots === 0) return false
    if (operation.streaming === Streaming.EVENTS) {
      const scope = admission.dispatch.request.scope
      if (scope?.target.case !== "session") {
        drop(peer, 4403, "DIRECTION", "subscription-scope")
        return true
      }
      if (operation.diagnosticName === "event.subscribe") {
        const target = decodeCompatible(event_subscribe_RequestSchema, admission.dispatch.request.payload).scope
        if (target?.target.case !== "session" || target.target.value !== scope.target.value) {
          drop(peer, 4403, "DIRECTION", "subscription-scope")
          return true
        }
      }
      admission.interest = true
      sendInterestSnapshot(peer)
      if (!alive(peer)) return true
    }
    if (!budget.reserve(RelayLimits.forwardingMetadataBytes)) {
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-forward")
      return true
    }
    const request = admission.dispatch.request
    const record: Forward = {
      from: peer,
      ledger: LedgerClass.NORMAL,
      ordinal: admission.dispatch.ordinal,
      to: current,
      key: "",
      since: deps.monotonic(),
      consumed: admission.held,
    }
    forwards.add(record)
    const copyReservation = WireLimit.CLIENT_FRAME_BYTES + 256
    if (!budget.reserve(copyReservation)) {
      releaseForward(record)
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-copy")
      return true
    }
    const reserved = frameReservation({ case: "request", value: { ...request, requestId: "18446744073709551615" } })
    budget.release(copyReservation)
    const outgoing = current.connection.request(
      request.operationId,
      request.scope!,
      request.payload,
      reserved,
      deps.monotonic(),
    )
    decisions(current, outgoing.decisions)
    if (!outgoing.requestID || !alive(current)) {
      releaseForward(record)
      admission.held = true
      if (!alive(current) || current.connection.state !== "established") return false
      failRequest(admission, Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, "agent-request-refused")
      return true
    }
    admission.agentID = outgoing.requestID
    admission.agent = current
    record.key = `request:${outgoing.requestID}`
    agentRequests.set(outgoing.requestID, admission)
    const tracedOperation = traced(operation)
    if (tracedOperation) {
      admission.forwardedAt = deps.monotonic()
      diagnose({
        event: "request.forwarded",
        operation: tracedOperation,
        client: peer.connection.connectionEpoch,
        clientRequest: admission.dispatch.requestID,
        agent: current.connection.connectionEpoch,
        agentRequest: outgoing.requestID,
      })
    }
    flushAll()
    return true
  }
  function rollPushWindow() {
    if (deps.monotonic() - pushWindow >= 60_000) {
      pushWindow = deps.monotonic()
      pushCount = 0
      summarized.clear()
    }
  }
  async function alerts(
    ownerID: string,
    events: readonly { event: Exclude<PushEvent, QuotaPushEvent>; presentation: Presentation }[],
  ) {
    rollPushWindow()
    for (const item of events) {
      const bounded = pushCount < 20
      const overflow = !bounded && !summarized.has(item.event.category)
      if (overflow) summarized.add(item.event.category)
      if (bounded) pushCount++
      const event: Exclude<PushEvent, QuotaPushEvent> =
        bounded || item.event.category === "machine-offline"
          ? item.event
          : { category: item.event.category, deviceID: item.event.deviceID, overflow: events.length }
      const reservation = 32 * 1024
      if (!budget.reserve(reservation)) {
        for (const peer of peers.values())
          if (peer.notices && peer.identity.ownerID === ownerID) drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-notice")
        continue
      }
      const delivery = Promise.resolve()
        .then(async () => {
          const outcomes =
            deps.notifyPush && (bounded || overflow) ? await deps.notifyPush(ownerID, event).catch(() => []) : []
          const presented = new Set<string>()
          const noticeCandidates = [...peers.values()].filter(
            (peer) =>
              peer.notices &&
              !outcomes.some(
                (outcome) => outcome.owner === peer.identity.browserSessionID && outcome.outcome === "accepted",
              ),
          )
          const noticeAuth = await authorizeBatch(noticeCandidates)
          for (const peer of noticeCandidates) {
            if (presented.has(peer.identity.browserSessionID) || !noticeAuth.get(peer)) continue
            presented.add(peer.identity.browserSessionID)
            queued(peer, {
              case: "control",
              value: create(ControlSchema, {
                kind: { case: "notice", value: { kind: { case: "present", value: { items: [item.presentation] } } } },
              }),
            })
          }
          flushAll()
        })
        .finally(() => {
          deliveries.delete(delivery)
          budget.release(reservation)
        })
      deliveries.add(delivery)
    }
  }
  async function recordNotices(
    owner: Peer,
    events: readonly NoticeEvent[],
    detailOf?: (sessionID: string) => RemoteAlertDetail,
    audienceOf?: (sessionID: string) => ReturnType<typeof addressedTo>,
  ) {
    const appended = deps.notices.append(events)
    const repeated = deps.notices.repeat(
      events.filter((event) => !appended.notices.some((notice) => notice.sessionID === event.sessionID)),
    )
    for (let start = 0; start < appended.notices.length; start += RemoteLimits.maxNoticeBatch)
      await noticeToClients(added(appended.notices.slice(start, start + RemoteLimits.maxNoticeBatch), appended.total))
    await alerts(
      owner.identity.ownerID,
      [...appended.notices, ...repeated].map((notice) => {
        const need = events.find((event) => event.sessionID === notice.sessionID)?.need
        const detail = {
          ...detailOf?.(notice.sessionID),
          ...(need === undefined ? {} : { need }),
          ...(repeated.includes(notice) ? { repeat: true as const } : {}),
        }
        return {
          event: {
            category: notice.category,
            sessionID: notice.sessionID,
            deviceID: owner.identity.deviceID,
            noticeID: notice.id,
            ...detail,
            ...audienceOf?.(notice.sessionID),
          },
          presentation: create(PresentationSchema, {
            kind: { case: "notice", value: { notice: noticeRecord(notice), detail: wireDetail(detail) } },
          }),
        }
      }),
    )
  }
  async function agentControl(peer: Peer, frame: Frame, byteLength: number) {
    if (frame.body.case !== "control" || !(await authorize(peer))) return
    const control = frame.body.value.kind
    const key = inputKey(peer, frame.ledger, frame.deliveryOrdinal)
    heldInputs.add(key)
    const materializationBytes =
      (control.case === "status"
        ? control.value.attention.length
        : control.case === "completions"
          ? control.value.items.length
          : control.case === "blocked"
            ? 1
            : 0) * 1024
    if (!budget.reserve(materializationBytes)) {
      heldInputs.delete(key)
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-materialize")
      return
    }
    try {
      if (control.case === "status") {
        const status = control.value
        if (!budget.reserve(byteLength)) {
          heldInputs.delete(key)
          drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-status")
          return
        }
        const prior = statusBytes ? decodeCompatible(ControlSchema, statusBytes).kind : undefined
        const oldAttention = prior?.case === "status" ? new Set(prior.value.attention) : undefined
        const bytes = encodeStrict(ControlSchema, frame.body.value)
        budget.release(byteLength - bytes.length)
        if (statusBytes) budget.release(statusBytes.length)
        statusBytes = bytes
        await Promise.all(
          [...peers.values()]
            .filter((client) => client.identity.role === "client" && client.connection.state === "established")
            .map(async (client) => {
              if (await authorize(client)) forward(peer, frame, client, frame.body)
            }),
        )
        flushAll()
        if (oldAttention)
          await recordNotices(
            peer,
            status.attention
              .filter((sessionID) => !oldAttention.has(sessionID))
              .map((sessionID): NoticeEvent => {
                const detail = status.details?.items.find((item) => item.sessionId === sessionID)
                return {
                  category: "approval-requested",
                  sessionID,
                  createdAt: deps.now(),
                  need: status.lost?.items.includes(sessionID)
                    ? "lost"
                    : status.failed?.items.includes(sessionID)
                      ? "failed"
                      : attentionNeed(detail?.need),
                }
              }),
            (sessionID) => {
              const title = status.details?.items.find((item) => item.sessionId === sessionID)?.title
              return title === undefined ? {} : { title: decodeLossless(title) }
            },
            (sessionID) => addressedTo(status.details?.items.find((item) => item.sessionId === sessionID)),
          )
        heldInputs.delete(key)
        if (![...forwards].some((entry) => entry.from === peer && entry.ordinal === frame.deliveryOrdinal))
          consume(peer, frame.ledger, frame.deliveryOrdinal)
        return
      }
      if (control.case === "completions") {
        if (
          control.value.items.some(
            (item) =>
              item.sequence > BigInt(Number.MAX_SAFE_INTEGER) ||
              item.createdMs > BigInt(Number.MAX_SAFE_INTEGER) ||
              item.createdMs < BigInt(Number.MIN_SAFE_INTEGER),
          )
        ) {
          heldInputs.delete(key)
          drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-materialize")
          return
        }
        const recorded = deps.notices.complete(
          control.value.items.map((item) => ({
            id: item.id,
            seq: Number(item.sequence),
            created: Number(item.createdMs),
            sessionID: item.sessionId,
          })),
          control.value.more,
        )
        for (let start = 0; start < recorded.notices.length; start += RemoteLimits.maxNoticeBatch)
          await noticeToClients(
            added(recorded.notices.slice(start, start + RemoteLimits.maxNoticeBatch), recorded.total),
          )
        await alerts(
          peer.identity.ownerID,
          recorded.notices.map((notice) => {
            const title = control.value.items.find((item) => item.sessionId === notice.sessionID)?.title
            const detail = title === undefined ? {} : { title: decodeLossless(title) }
            return {
              event: {
                category: notice.category,
                sessionID: notice.sessionID,
                deviceID: peer.identity.deviceID,
                noticeID: notice.id,
                ...detail,
                ...addressedTo(control.value.items.find((item) => item.sessionId === notice.sessionID)),
              },
              presentation: create(PresentationSchema, {
                kind: { case: "notice", value: { notice: noticeRecord(notice), detail: wireDetail(detail) } },
              }),
            }
          }),
        )
      }
      if (control.case === "blocked")
        await recordNotices(
          peer,
          [
            {
              category: "approval-requested",
              sessionID: control.value.sessionId,
              createdAt: deps.now(),
              need: "blocked",
            },
          ],
          () => (control.value.title === undefined ? {} : { title: decodeLossless(control.value.title) }),
        )
      if (control.case === "inventoryInvalidated")
        await Promise.all(
          [...peers.values()]
            .filter((client) => client.identity.role === "client" && client.connection.state === "established")
            .map(async (client) => {
              if (await authorize(client)) forward(peer, frame, client, frame.body)
            }),
        )
    } catch {
      noticeFault = true
      deps.notices.markUnavailable()
      await noticeToClients(create(NoticeSchema, { kind: { case: "unavailable", value: {} } }))
    } finally {
      budget.release(materializationBytes)
    }
    heldInputs.delete(key)
    if (![...forwards].some((entry) => entry.from === peer && entry.ordinal === frame.deliveryOrdinal))
      consume(peer, frame.ledger, frame.deliveryOrdinal)
  }
  async function forwardBulk(peer: Peer, frame: Frame, admission: Admission) {
    const fromTrackID = incomingFrameTrackID(peer, frame)
    if (frame.body.case !== "bulkStart") {
      await waitBulk(
        () =>
          admission.cancelled ||
          !alive(peer) ||
          !alive(admission.peer) ||
          !pendingBulkStart(forwards, admission) ||
          httpReads.has(admission),
      )
    }
    if (
      admission.cancelled ||
      admission.agent !== peer ||
      !(await authorize(peer)) ||
      !(await authorize(admission.peer))
    ) {
      consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
      return
    }
    if (!alive(peer) || !alive(admission.peer)) return
    if (frame.body.case === "bulkStart") {
      const browser = admission.peer
      const transferID = admission.clientTransferID!
      while (browser.outgoingBulk.size >= browser.connection.budgets.transfers) {
        await waitBulk(
          () => admission.cancelled || !alive(peer) || !alive(browser) || browser.outgoingBulk.size < browser.connection.budgets.transfers,
        )
        if (admission.cancelled || !(await authorize(peer)) || !(await authorize(browser))) {
          consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
          return
        }
      }
      browser.outgoingBulk.add(transferID)
      const forwarded = forward(
        peer,
        frame,
        browser,
        {
          case: "bulkStart",
          value: {
            ...frame.body.value,
            requestId: admission.dispatch.requestID,
            transferId: transferID,
          },
        },
        admission.dispatch.requestID,
      )
      if (!forwarded && browser.outgoingBulk.delete(transferID)) notifyBulk()
    }
    if (frame.body.case === "bulkPiece")
      if (httpReads.has(admission)) {
        const piece = frame.body.value
        for (;;) {
          await waitBulk(
            () =>
              admission.cancelled ||
              !alive(peer) ||
              !alive(admission.peer) ||
              admission.peer.connection.httpWindowAvailable >= piece.data.length,
          )
          if (admission.cancelled || !(await authorize(peer)) || !(await authorize(admission.peer))) {
            consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
            return
          }
          const read = httpReads.get(admission)
          if (!read || read.closed || admission.cancelled) {
            consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
            return
          }
          if (!budget.reserve(RelayLimits.forwardingMetadataBytes)) {
            drop(admission.peer, tryAgainLaterCloseCode, "LIMIT", "budget-subscription")
            consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
            return
          }
          const handed = admission.peer.connection.handoffHttpPiece(
            { ...piece, transferId: admission.clientTransferID! },
            deps.monotonic(),
          )
          decisions(admission.peer, handed.decisions)
          if (!handed.accepted) {
            budget.release(RelayLimits.forwardingMetadataBytes)
            if (!alive(admission.peer)) {
              consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
              return
            }
            continue
          }
          forwards.add({
            from: peer,
            fromTrackID,
            to: admission.peer,
            ledger: frame.ledger,
            ordinal: frame.deliveryOrdinal,
            key: `http:${admission.clientTransferID}:${piece.index}`,
            since: deps.monotonic(),
            httpIndex: BigInt(piece.index + 1),
            requestID: admission.dispatch.requestID,
          })
          read.controller.enqueue(piece.data.slice())
          deps.scheduleProtocol?.()
          return
        }
      } else
        forward(
          peer,
          frame,
          admission.peer,
          { case: "bulkPiece", value: { ...frame.body.value, transferId: admission.clientTransferID! } },
          admission.dispatch.requestID,
        )
    if (frame.body.case === "bulkEnd") {
      if (httpReads.has(admission)) {
        sealHttp(
          httpReads.get(admission)!,
          frame.body.value.outcome.case === "error" ? new Error("HTTP transfer failed") : undefined,
        )
        await waitBulk(
          () =>
            admission.cancelled ||
            !alive(peer) ||
            !alive(admission.peer) ||
            admission.peer.connection.httpBulkConsumed(admission.clientTransferID!),
        )
        if (admission.cancelled || !(await authorize(peer)) || !(await authorize(admission.peer))) {
          consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
          return
        }
        stopHttp(admission, frame.body.value.outcome.case === "error" ? new Error("HTTP transfer failed") : undefined)
      }
      forward(
        peer,
        frame,
        admission.peer,
        { case: "bulkEnd", value: { ...frame.body.value, transferId: admission.clientTransferID! } },
        admission.dispatch.requestID,
      )
      finish(admission)
    }
    flushAll()
  }
  /** The subscription a successful EVENTS Result names; a declined one still ends on the agent leg. */
  function resultSubscriptionID(result: Extract<Frame["body"], { case: "result" }>["value"]) {
    const outcome = result.outcome
    if (outcome.case !== "success") return undefined
    if (outcome.value.typeName === session_log_ResultSchema.typeName)
      return decodeLossless(decodeCompatible(session_log_ResultSchema, outcome.value.payload).subscriptionId!)
    if (outcome.value.typeName === event_subscribe_ResultSchema.typeName)
      return decodeLossless(decodeCompatible(event_subscribe_ResultSchema, outcome.value.payload).subscriptionId!)
    return undefined
  }
  function registerResult(peer: Peer, frame: Frame, admission: Admission) {
    const operation = admission.dispatch.operation
    if (
      frame.body.case === "result" &&
      operation.streaming === Streaming.EVENTS &&
      frame.body.value.outcome.case === "success"
    ) {
      const scope = admission.dispatch.request.scope!
      const id = resultSubscriptionID(frame.body.value)!
      if (scope.target.case !== "session") {
        peer.connection.abandonSubscription(admission.agentID!, id)
        drop(admission.peer, 4403, "DIRECTION", "subscription-scope")
        return
      }
      const epoch = backendEpochs.get(scope.target.value)?.epoch
      if (!epoch) {
        peer.connection.abandonSubscription(admission.agentID!, id)
        failRequest(admission, Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, "backend-epoch-missing")
        return
      }
      const charge = acceptedInterests.has(id) ? 0 : RelayLimits.forwardingMetadataBytes
      if (!budget.reserve(charge)) {
        peer.connection.abandonSubscription(admission.agentID!, id)
        drop(admission.peer, tryAgainLaterCloseCode, "LIMIT", "budget-subscription")
        return
      }
      decisions(
        peer,
        peer.connection.acceptSubscription(admission.agentID!, id, scope, deps.monotonic(), "receive", epoch),
      )
      if (!alive(peer)) {
        budget.release(charge)
        return
      }
      acceptedInterests.set(id, scope)
      if (operation.diagnosticName === "session.log") acceptedLogSubscriptions.add(id)
      admission.subscription = { id, scope, epoch }
    }
  }
  async function result(peer: Peer, frame: Frame, admission: Admission) {
    if (
      !(await authorize(peer)) ||
      !(await authorize(admission.peer)) ||
      admission.cancelled ||
      admission.peer.requests.get(admission.dispatch.requestID) !== admission ||
      frame.body.case !== "result"
    ) {
      consume(peer, frame.ledger, frame.deliveryOrdinal)
      return
    }
    const subscription = admission.subscription
    if (subscription) {
      if (!admission.peer.subscriptions.has(subscription.id) && !budget.reserve(RelayLimits.forwardingMetadataBytes)) {
        drop(admission.peer, tryAgainLaterCloseCode, "LIMIT", "budget-subscription")
        consume(peer, frame.ledger, frame.deliveryOrdinal)
        return
      }
      admission.peer.subscriptions.set(subscription.id, {
        scope: subscription.scope,
        epoch: subscription.epoch,
        operation: admission.dispatch.operation,
        requestID: admission.dispatch.requestID,
        ...(subscription.scope.target.case === "session" &&
        backendEpochs.get(subscription.scope.target.value)?.epoch !== subscription.epoch
          ? { orphaned: true }
          : {}),
      })
    }
    forward(peer, frame, admission.peer, {
      case: "result",
      value: { ...frame.body.value, requestId: admission.dispatch.requestID },
    })
    finish(admission)
    sendInterestSnapshot(admission.peer)
    flushAll()
  }
  function canonicalEpoch(peer: Peer, scope: Scope, epoch: string) {
    if (peer.identity.role !== "agent" || !alive(peer) || scope.target.case !== "session") return false
    const sessionID = scope.target.value
    if (![...peers.values()].some((item) => interestSessions(item).includes(sessionID))) return false
    const previous = backendEpochs.get(scope.target.value)
    if (previous && previous.epoch !== epoch) {
      const bytes = epoch.length * 3 + RelayLimits.forwardingMetadataBytes
      budget.release(previous.bytes)
      if (!budget.reserve(bytes)) {
        backendEpochs.delete(sessionID)
        drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-epoch")
        return false
      }
      backendEpochs.set(sessionID, { epoch, bytes })
      const affected = [...peers.values()].filter(
        (client) => client.identity.role === "client" && alive(client) && interestSessions(client).includes(sessionID),
      )
      const trackKey = `session/${sessionID}/live`
      const liveTrack = liveTracks.get(trackKey)
      if (liveTrack?.state === "active" && liveTrack.upstream?.mode === "legacy") {
        endTrackBrowsers(liveTrack, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "epoch changed")
        deleteLiveTrack(trackKey)
      }
      for (const client of affected)
        endSubscriptions(
          client,
          (subscription) => subscription.scope.target.case === "session" && subscription.scope.target.value === sessionID,
        )
      for (const client of affected) sendInterestSnapshot(client)
      return alive(peer)
    }
    if (previous) return true
    const bytes = epoch.length * 3 + RelayLimits.forwardingMetadataBytes
    if (!budget.reserve(bytes)) {
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-epoch")
      return false
    }
    backendEpochs.set(scope.target.value, { epoch, bytes })
    return true
  }
  async function fanOutTrackBytes(
    source: Peer, liveTrack: LiveTrack, subgroup: number, bytes: Uint8Array, frame: Frame | undefined,
    receipt?: FanoutReceipt, record?: TrackRecordChecks,
  ) {
    const priority = subgroup === 0 ? 1 : 2
    const targets: { readonly browserID: string; readonly downstream: LiveTrackBrowser; readonly browser: Peer }[] = []
    for (const [browserID, downstream] of [...liveTrack.browsers]) {
      const browser = peers.get(browserID)
      if (!browser || !alive(browser)) {
        removeBrowserFromLiveTrack(liveTrack, browserID, downstream.requestID)
        continue
      }
      targets.push({ browserID, downstream, browser })
    }
    await Promise.all(
      targets.map(async ({ browserID, downstream, browser }) => {
        if (!(await authorizeRelayPeer(browser, authority, record))) return
        if (!currentRoute(source, browser)) return
        if (liveTracks.get(liveTrack.track) !== liveTrack || liveTrack.browsers.get(browserID) !== downstream) return
        if (subgroup > 0 && (downstream.resetDeltas?.includes(subgroup) ||
            (downstream.resetDeltas?.length ?? 0) >= maxResetDeltasPerBrowserTrack)) return
        const pendingBefore = deps.trackPendingBytes?.(browserID, downstream.requestID) ?? 0
        const receiptID = downstream.receiptID
        if (subgroup > 0) {
          const outgoing = receiptID ? deliveryFrame(frame, browser.connection.connectionEpoch, receiptID) : bytes
          if (pendingBefore === 0 && outgoing) {
            deps.sendTrack?.(browserID, downstream.requestID, outgoing, { subgroup, priority })
            if (!deps.trackPendingBytes?.(browserID, downstream.requestID)) {
              flush(browser)
              return
            }
          }
          deps.resetSubgroup?.(browserID, downstream.requestID, subgroup, MOQ_RESET_DELIVERY_TIMEOUT)
          downstream.resetDeltas ??= []
          downstream.resetDeltas.push(subgroup)
          flush(browser)
          return
        }
        if (receiptID && (!frame || !receipt)) {
          deps.publishDone?.(browserID, downstream.requestID, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "invalid event batch")
          removeBrowserFromLiveTrack(liveTrack, browserID, downstream.requestID)
          return
        }
        if (!receiptID && pendingBefore + bytes.byteLength > maxPendingBytes) {
          evictSlowTrackBrowser(liveTrack, browserID, downstream)
          return
        }
        if (receiptID && frame && receipt) {
          if (!queueDelivery(browser, receiptID, frame, receipt)) {
            evictSlowTrackBrowser(liveTrack, browserID, downstream)
            return
          }
          while (drainDelivery(browser, liveTrack, downstream)) continue
        } else if (!deps.sendTrack?.(browserID, downstream.requestID, bytes, { subgroup, priority })) {
          return
        }
        const pendingAfter = deps.trackPendingBytes?.(browserID, downstream.requestID) ?? 0
        if (pendingAfter > maxPendingBytes) {
          evictSlowTrackBrowser(liveTrack, browserID, downstream)
          return
        }
        if (pendingAfter > 0) downstream.stalledSince ??= deps.monotonic()
        else downstream.stalledSince = undefined
        flush(browser)
      }),
    )
    pruneLiveTrackIfEmpty(liveTrack)
  }
  function settleLegacyTrackResult(peer: Peer, frame: Frame, requestID: string, trackKey: string) {
    consume(peer, frame.ledger, frame.deliveryOrdinal)
    const liveTrack = liveTracks.get(trackKey)
    if (
      !liveTrack ||
      liveTrack.upstream?.mode !== "legacy" ||
      liveTrack.upstream.agentRequestID !== requestID ||
      frame.body.case !== "result"
    )
      return
    const sessionID = liveTrack.sessionID
    if (!sessionID) return
    const rejectAll = (code: number, reason: string) => {
      const affected = [...liveTrack.pendingBrowsers.keys()]
        .map((browserID) => peers.get(browserID))
        .filter((item): item is Peer => item !== undefined && alive(item))
      for (const [browserID, pending] of liveTrack.pendingBrowsers)
        if (alivePeer(browserID)) deps.rejectTrack?.(browserID, pending.requestID, code, reason)
      deleteLiveTrack(trackKey)
      for (const browser of affected) if (alive(browser)) sendInterestSnapshot(browser)
    }
    if (frame.body.value.outcome.case !== "success") {
      let code: number = MOQ_REQUEST_ERROR_DOES_NOT_EXIST
      let reason = "subscription rejected"
      if (
        frame.body.value.outcome.case === "error" &&
        frame.body.value.outcome.value.typeName === Connector_ErrorSchema.typeName
      ) {
        try {
          const decoded = decodeCompatible(Connector_ErrorSchema, frame.body.value.outcome.value.payload)
          if (
            decoded.code === Connector_Error_code.CONNECTOR_ERROR_CODE_FORBIDDEN ||
            decoded.code === Connector_Error_code.CONNECTOR_ERROR_CODE_UNAUTHORIZED
          )
            code = MOQ_REQUEST_ERROR_UNAUTHORIZED
          if (decoded.message) reason = decodeLossless(decoded.message)
        } catch {
          code = MOQ_REQUEST_ERROR_DOES_NOT_EXIST
        }
      }
      rejectAll(code, reason)
      return
    }
    const epoch = backendEpochs.get(sessionID)?.epoch
    if (!epoch) {
      rejectAll(MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "missing epoch")
      return
    }
    const subscriptionID = decodeLossless(
      decodeCompatible(event_subscribe_ResultSchema, frame.body.value.outcome.value.payload).subscriptionId!,
    )
    const scope = create(ScopeSchema, { target: { case: "session", value: sessionID } })
    const charge = acceptedInterests.has(subscriptionID) ? 0 : RelayLimits.forwardingMetadataBytes
    if (!budget.reserve(charge)) {
      rejectAll(MOQ_REQUEST_ERROR_NOT_SUPPORTED, "limit")
      return
    }
    decisions(peer, peer.connection.acceptSubscription(requestID, subscriptionID, scope, deps.monotonic(), "receive", epoch))
    if (!alive(peer)) {
      budget.release(charge)
      return
    }
    acceptedInterests.set(subscriptionID, scope)
    liveTrack.state = "active"
    liveTrack.upstream = { mode: "legacy", subscriptionID, epoch }
    acceptPendingBrowsers(liveTrack)
  }
  async function events(peer: Peer, entry: Extract<Decision, { type: "events" }>, fromTrackID?: string) {
    if (!(await authorize(peer)) || entry.ordinal === undefined) return
    const key = inputKey(peer, LedgerClass.EVENT, entry.ordinal, fromTrackID)
    heldInputs.add(key)
    const candidates = [...peers.values()].flatMap((client) => {
      const accepted = client.subscriptions.get(entry.subscriptionID)
      return accepted?.epoch === entry.batch.sourceEpoch ? [{ client, accepted }] : []
    })
    const authorized = await authorizeBatch(candidates.map((item) => item.client))
    for (const { client, accepted } of candidates) {
      if (!authorized.get(client) || client.subscriptions.get(entry.subscriptionID) !== accepted) continue
      if (!budget.reserve(RelayLimits.forwardingMetadataBytes)) {
        drop(client, tryAgainLaterCloseCode, "LIMIT", "budget-subscription")
        continue
      }
      const record: Forward = {
        from: peer,
        fromTrackID,
        ledger: LedgerClass.EVENT,
        ordinal: entry.ordinal,
        to: client,
        key: `events:${entry.subscriptionID}`,
        since: deps.monotonic(),
      }
      forwards.add(record)
      const forwarded = client.connection.forwardEventBatch(entry.batch, deps.monotonic())
      record.ticket = forwarded.ticket
      decisions(client, forwarded.decisions)
      if (forwarded.ticket === undefined) releaseForward(record)
    }
    const target = entry.batch.scope?.target
    if (target?.case === "session") {
      const liveTrack = liveTracks.get(`session/${target.value}/live`)
      if (
        liveTrack &&
        liveTrack.state === "active" &&
        liveTrack.upstream?.mode === "legacy" &&
        liveTrack.upstream.subscriptionID === entry.subscriptionID &&
        liveTrack.upstream.epoch === entry.batch.sourceEpoch
      ) {
        const frame = create(FrameSchema, {
          revision: RemoteProtocolVersion,
          ledger: LedgerClass.EVENT,
          deliveryOrdinal: entry.ordinal,
          body: { case: "eventBatch", value: entry.batch },
        })
        const bytes = encodeStrict(FrameSchema, frame)
        const receipt: FanoutReceipt = { ordinal: entry.ordinal, bytes: bytes.byteLength, waiting: 0, consumed: false }
        await fanOutTrackBytes(peer, liveTrack, 0, bytes, frame, receipt)
        if (receipt.waiting > 0 && !receipt.consumed) {
          receipt.legacy = peer
          flushAll()
          return
        }
      }
    }
    finishEvent(peer, entry.ordinal, fromTrackID)
    flushAll()
  }
  function finishEvent(peer: Peer, ordinal: bigint, fromTrackID?: string) {
    heldInputs.delete(inputKey(peer, LedgerClass.EVENT, ordinal, fromTrackID))
    if (
      ![...forwards].some(
        (item) =>
          item.from === peer &&
          item.fromTrackID === fromTrackID &&
          item.ledger === LedgerClass.EVENT &&
          item.ordinal === ordinal,
      )
    )
      consume(peer, LedgerClass.EVENT, ordinal, fromTrackID)
  }
  async function quotaControl(peer: Peer, frame: Frame, pace: QuotaPace) {
    if (!(await authorize(peer))) return
    const quota = quotaFromWire(pace)
    if (!quota) {
      drop(peer, 1002, "MALFORMED", "quota-malformed")
      return
    }
    const quotaReservation = 32 * 1024
    if (!budget.reserve(quotaReservation)) {
      drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-quota")
      return
    }
    try {
      const status = await deliverQuota(peer, quota)
      if (agent === peer && alive(peer))
        queued(peer, {
          case: "control",
          value: create(ControlSchema, {
            kind: {
              case: "quotaPaceResult",
              value: create(QuotaPaceResultSchema, {
                quota: quotaToWire(quota),
                status: status === "settled" ? QuotaPaceStatus.SETTLED : QuotaPaceStatus.PENDING,
              }),
            },
          }),
        })
    } finally {
      budget.release(quotaReservation)
    }
    consume(peer, frame.ledger, frame.deliveryOrdinal)
    flushAll()
  }
  async function deliverQuota(peer: Peer, quota: RemoteQuota): Promise<"settled" | "pending"> {
    if (quota.resetAt <= deps.now()) return "settled"
    const delivery = deps.quota
    if (!delivery) return "pending"
    rollPushWindow()
    if (pushCount >= 20) return "pending"
    pushCount++
    const windowStart = pushWindow
    const refund = () => {
      if (pushWindow === windowStart && pushCount > 0) pushCount--
    }
    const ownerID = peer.identity.ownerID
    const subscriptions = await delivery.subscriptions(ownerID).catch(() => undefined)
    if (!subscriptions) {
      refund()
      return "pending"
    }
    const owned = new Set(subscriptions.map((subscription) => subscription.browserSessionID))
    const targets = subscriptions.filter((subscription) => subscription.categories["quota-pace"])
    const subscribed = [
      ...new Set([...peers.values()].filter((item) => item.notices).map((item) => item.identity.browserSessionID)),
    ]
    const viewers = subscribed.filter((browserSessionID) => !owned.has(browserSessionID))
    const key = quotaKey(quota)
    const claim = await delivery
      .reserve(ownerID, key, quota.resetAt + quotaClaimGraceMs, [
        ...subscribed.map(noticeMember),
        ...targets.map((subscription) => browserMember(subscription.browserSessionID)),
        ...viewers.map(browserMember),
      ])
      .catch(() => undefined)
    if (claim?.status !== "reserved") {
      refund()
      return "pending"
    }
    const granted = new Set(claim.granted)
    const pushed = targets.filter((subscription) => granted.has(browserMember(subscription.browserSessionID)))
    if (pushed.length === 0) refund()
    const wire = quotaToWire(quota)
    const noticed = new Set(subscribed.filter((browserSessionID) => granted.has(noticeMember(browserSessionID))))
    const presented = new Set(viewers.filter((browserSessionID) => granted.has(browserMember(browserSessionID))))
    const shown = new Set<string>()
    const quotaClients = Array.from(peers.values()).filter((client) => {
      if (!client.notices) return false
      const browserSessionID = client.identity.browserSessionID
      const present = presented.has(browserSessionID) && !shown.has(browserSessionID)
      return noticed.has(browserSessionID) || present
    })
    const quotaAuth = await authorizeBatch(quotaClients)
    for (const client of quotaClients) {
      if (!client.notices) continue
      const browserSessionID = client.identity.browserSessionID
      const present = presented.has(browserSessionID) && !shown.has(browserSessionID)
      if (!noticed.has(browserSessionID) && !present) continue
      if (!quotaAuth.get(client)) continue
      if (noticed.has(browserSessionID))
        queued(client, {
          case: "control",
          value: create(ControlSchema, {
            kind: {
              case: "notice",
              value: create(NoticeSchema, {
                kind: { case: "quotaPace", value: { quota: wire, at: BigInt(deps.now()) } },
              }),
            },
          }),
        })
      if (!present) continue
      shown.add(browserSessionID)
      queued(client, {
        case: "control",
        value: create(ControlSchema, {
          kind: {
            case: "notice",
            value: create(NoticeSchema, {
              kind: {
                case: "present",
                value: { items: [create(PresentationSchema, { kind: { case: "quotaPace", value: wire } })] },
              },
            }),
          },
        }),
      })
    }
    flushAll()
    if (pushed.length === 0) return "settled"
    const sent = await delivery
      .push(ownerID, { category: "quota-pace", deviceID: peer.identity.deviceID, ...quota }, pushed)
      .then(
        () => true,
        () => false,
      )
    if (sent) return "settled"
    refund()
    await delivery
      .release(
        ownerID,
        key,
        pushed.map((subscription) => browserMember(subscription.browserSessionID)),
      )
      .catch(() => undefined)
    return "pending"
  }
  /** A page told otherwise connects again, so it never treats the computer as speaking a contract it does not. */
  function adoptComputerContract(computer: Peer) {
    computerContract = computer.connection.peerContractDigest
    for (const client of peers.values())
      if (
        client.identity.role === "client" &&
        client.connection.reportedContractDigest !== undefined &&
        client.connection.reportedContractDigest !== computerContract
      )
        drop(client, 1012, "EPOCH", "computer-contract")
  }
  async function message(role: RelayConnection["role"], connectionID: string, data: string | ArrayBuffer) {
    const tasks = await inLane(ingressLane(connectionID), () => ingest(role, connectionID, data))
    await Promise.all(tasks)
    flushAll()
  }
  function ingressLane(connectionID: string) {
    return `${connectionID}:ingress`
  }
  async function ingest(role: RelayConnection["role"], connectionID: string, data: string | ArrayBuffer) {
    const tasks: Promise<void>[] = []
    const peer = peers.get(connectionID)
    if (!peer) return tasks
    if (peer.identity.role !== role) {
      drop(peer, 1002, "DIRECTION", "role-mismatch")
      return tasks
    }
    peer.seenAt = deps.monotonic()
    const established = peer.connection.state === "established"
    const received = receiveBinary(peer.connection, data, deps.monotonic())
    decisions(peer, received.decisions)
    if (!established && alive(peer) && peer.connection.state === "established")
      diagnose({
        event: "peer.established",
        role: peer.identity.role,
        connection: peer.connection.connectionEpoch,
        mode: peer.mode ?? "pending",
        revision: 5,
        contract: CONTRACT_DIGEST.slice(0, 12),
      })
    if (
      alive(peer) &&
      received.frame?.body.case === "control" &&
      received.frame.body.value.kind.case === "credit"
    ) {
      const credit = received.frame.body.value.kind.value
      const ledger = credit.trackId && peer.trackDeliveries.get(credit.trackId)
      const released = credit.trackId && !credit.trackId.startsWith("delivery:")
        ? [...forwards].filter((item) => item.to === peer && item.handedTrackID === credit.trackId &&
            item.handedLedger === credit.ledger && item.handed !== undefined && item.handed <= credit.consumedThrough)
        : []
      for (const item of released) releaseForward(item)
      if (credit.ledger === LedgerClass.EVENT && (ledger
        ? creditDelivery(peer, ledger, credit.consumedThrough)
        : released.length || received.decisions.some((entry) => entry.type === "eventBatchReleased" && entry.consumed)))
        tasks.push(resumeDeliveries(peer))
    }
    if (alive(peer)) {
      const body = received.frame?.body
      if (peer.identity.role === "client" && body?.case === "control" && body.value.kind.case === "priority")
        peer.hidden = body.value.kind.value.mode === PriorityMode.BACKGROUND
      tellAgentVisibility()
    }
    if (
      !established &&
      peer.identity.role === "client" &&
      peer.connection.state === "established" &&
      statusBytes
    ) {
      tasks.push(
        (async () => {
          if (statusBytes && (await authorize(peer)))
            queued(peer, { case: "control", value: decodeCompatible(ControlSchema, statusBytes) })
        })(),
      )
    }
    if (!established && agent === peer && peer.connection.state === "established") {
      adoptComputerContract(peer)
      tasks.push(resumeHeld())
    }
    receipts()
    for (const entry of received.decisions) {
      if (!alive(peer)) break
      if (entry.type === "dispatch") {
        if (peer.identity.role !== "client" || !budget.reserve(RelayLimits.forwardingMetadataBytes)) {
          drop(peer, tryAgainLaterCloseCode, "LIMIT", "dispatch-refused")
          break
        }
        const scope = entry.request.scope?.target
        const withdrawalID = entry.operation.diagnosticName === "event.unsubscribe"
          ? decodeCompatible(event_unsubscribe_RequestSchema, entry.request.payload).subscriptionId
          : undefined
        const lane = entry.operation.diagnosticName.startsWith("notice.")
          ? `${connectionID}:notice`
          : withdrawalID === undefined && entry.operation.mutation === MutationClass.MUTATION
            ? scope?.case === "session"
              ? `session:${scope.value}`
              : `${connectionID}:mutation`
            : undefined
        const admission: Admission = { peer, dispatch: entry, cancelled: false, lane }
        if (withdrawalID !== undefined) admission.withdrawal = { id: withdrawalID, owner: peer.subscriptions.get(withdrawalID) }
        peer.requests.set(entry.requestID, admission)
        const task = lane === undefined ? admit(admission) : inLane(lane, () => admit(admission))
        const forget = () => {
          admissionTasks.delete(admission)
        }
        admissionTasks.set(admission, task)
        void task.then(forget, forget)
        tasks.push(untilParked(admission, task))
      }
      if (entry.type === "cancelled") {
        for (const item of forwards)
          if (item.to === peer && item.requestID === entry.requestID && item.handed === undefined) releaseForward(item)
        const admission = peer.requests.get(entry.requestID)
        if (!admission) continue
        admission.cancelled = true
        if (admission.clientTransferID) peer.outgoingBulk.delete(admission.clientTransferID)
        stopHttp(admission, new Error("HTTP request cancelled"))
        if (admission.agent && admission.agentID !== undefined && (await authorize(peer)))
          decisions(admission.agent, admission.agent.connection.cancel(admission.agentID, deps.monotonic()))
        const forwarded = [...forwards].filter(
          (item) =>
            item.from === peer && item.ledger === LedgerClass.NORMAL && item.ordinal === admission.dispatch.ordinal,
        )
        if (!forwarded.length && admission.agentID === undefined && !admission.held)
          consume(peer, LedgerClass.NORMAL, admission.dispatch.ordinal)
        for (const item of forwarded) if (item.handed === undefined) releaseForward(item)
        finish(admission)
        sendInterestSnapshot(peer)
        notifyBulk()
        wakeAgentWaiters()
      }
      if (entry.type === "transferCancelled" && peer.identity.role === "client") {
        const admission = [...peer.requests.values()].find((item) => item.clientTransferID === entry.transferID)
        if (admission) cancelHttp(admission)
      }
      if (entry.type === "settled" && peer.identity.role === "agent" && received.frame?.body.case === "result") {
        const trackKey = trackAgentRequests.get(entry.requestID)
        if (trackKey !== undefined) {
          trackAgentRequests.delete(entry.requestID)
          settleLegacyTrackResult(peer, received.frame, entry.requestID, trackKey)
          continue
        }
        const admission = agentRequests.get(entry.requestID)
        if (
          !admission ||
          admission.agent !== peer ||
          admission.cancelled ||
          !alive(peer) ||
          admission.peer.requests.get(admission.dispatch.requestID) !== admission
        ) {
          peer.connection.abandonSubscription(entry.requestID, resultSubscriptionID(received.frame.body.value))
          consume(peer, received.frame.ledger, received.frame.deliveryOrdinal)
          continue
        }
        const frame = received.frame
        const scope = admission.dispatch.request.scope?.target
        if (frame.body.case === "result") {
          const outcome = frame.body.value.outcome
          settleTrace(
            admission,
            outcome.case === "success" ? "success" : "error",
            outcome.case !== "error"
              ? undefined
              : admission.dispatch.operation.errorTypes.includes(outcome.value.typeName)
                ? outcome.value.typeName
                : "other",
          )
        }
        registerResult(peer, frame, admission)
        tasks.push(
          admission.dispatch.operation.streaming === Streaming.EVENTS && scope?.case === "session"
            ? inLane(`${connectionID}:events:${scope.value}`, () => result(peer, frame, admission))
            : result(peer, frame, admission),
        )
      }
      if (entry.type === "assetMetadata") {
        const admission = agentRequests.get(entry.requestID)
        if (!admission || admission.agent !== peer) {
          consume(peer, entry.frame.ledger, entry.ordinal)
          continue
        }
        tasks.push(
          inLane(`${connectionID}:asset:${entry.requestID}`, async () => {
            if (!(await authorize(peer)) || !(await authorize(admission.peer)) || admission.cancelled) {
              consume(peer, entry.frame.ledger, entry.ordinal)
              return
            }
            if (entry.frame.body.case === "result")
              if (entry.frame.body.value.outcome.case === "assetMetadata") {
                admission.mime = decodeLossless(entry.frame.body.value.outcome.value.mime!)
                forward(peer, entry.frame, admission.peer, {
                  case: "result",
                  value: { ...entry.frame.body.value, requestId: admission.dispatch.requestID },
                })
              }
            flushAll()
          }),
        )
      }
      if (
        entry.type === "resync" &&
        received.frame?.body.case === "control" &&
        received.frame.body.value.kind.case === "resyncRequired" &&
        entry.scope.target.case === "session"
      ) {
        const scope = entry.scope
        const target = scope.target
        if (target.case === "session" && canonicalEpoch(peer, scope, entry.sourceEpoch)) {
          tasks.push(
            inLane(`${connectionID}:events:${target.value}`, async () => {
              if (!(await authorize(peer))) return
              if (!alive(peer) || backendEpochs.get(target.value)?.epoch !== entry.sourceEpoch) return
              const subscriptions = [...acceptedInterests]
                .filter(([, accepted]) => accepted.target.case === "session" && accepted.target.value === target.value)
                .map(([id]) => id)
              for (const id of subscriptions) {
                peer.connection.beginHydration(id)
                decisions(peer, peer.connection.completeHydration(id, entry.sourceEpoch, deps.monotonic()))
              }
              const resyncClients = [...peers.values()].filter(
                (client) =>
                  client.identity.role === "client" &&
                  client.connection.state === "established" &&
                  subscriptions.some((id) => {
                    const held = client.subscriptions.get(id)
                    return held !== undefined && !held.orphaned
                  }),
              )
              const resyncAuth = await authorizeBatch(resyncClients)
              for (const client of resyncClients) {
                if (!resyncAuth.get(client)) continue
                queued(client, received.frame!.body)
              }
            }),
          )
        }
      }
      if (entry.type === "events") {
        const fromTrackID = peer.connection.tracks
          ? wireTrackID(entry.batch.scope, entry.subscriptionID, acceptedLogSubscriptions.has(entry.subscriptionID))
          : undefined
        const target = entry.batch.scope?.target
        if (target?.case === "session")
          tasks.push(inLane(`${connectionID}:events:${target.value}`, () => events(peer, entry, fromTrackID)))
      }
      if (entry.type === "resync" && received.frame?.body.case === "eventBatch" && entry.scope.target.case === "session") {
        const sessionID = entry.scope.target.value
        const subscriptionID = received.frame.body.value.subscriptionId
        const sourceEpoch = backendEpochs.get(sessionID)?.epoch
        if (!sourceEpoch) continue
        tasks.push(inLane(`${connectionID}:events:${sessionID}`, async () => {
          if (!(await authorize(peer)) || backendEpochs.get(sessionID)?.epoch !== sourceEpoch) return
          const body: Frame["body"] = {
            case: "control",
            value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope: entry.scope, sourceEpoch } } }),
          }
          const liveTrack = liveTracks.get(`session/${sessionID}/live`)
          if (liveTrack?.upstream?.mode === "legacy" && liveTrack.upstream.subscriptionID === subscriptionID) {
            const browsers = [...liveTrack.browsers]
            for (const [browserID, browser] of browsers) {
              if (alivePeer(browserID)) deps.publishDone?.(browserID, browser.requestID, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "source resync")
            }
            deleteLiveTrack(liveTrack.track)
            for (const [browserID] of browsers) {
              const browser = peers.get(browserID)
              if (browser && alive(browser)) sendInterestSnapshot(browser)
            }
          }
          const batchResyncClients = [...peers.values()].filter((client) => {
            const held = client.subscriptions.get(subscriptionID)
            return held !== undefined && !held.orphaned && !held.resyncNotified
          })
          const batchResyncAuth = await authorizeBatch(batchResyncClients)
          for (const client of batchResyncClients) {
            const held = client.subscriptions.get(subscriptionID)
            if (!held || held.orphaned || held.resyncNotified || !batchResyncAuth.get(client)) continue
            if (client.subscriptions.get(subscriptionID) !== held) continue
            held.resyncNotified = true
            queued(client, body)
          }
        }))
      }
      if (entry.type === "streamEnded" && received.frame?.body.case === "streamEnd") {
        const frame = received.frame
        const scope = acceptedInterests.get(entry.subscriptionID)
        const isLog = acceptedLogSubscriptions.has(entry.subscriptionID)
        const fromTrackID = peer.connection.tracks && scope ? wireTrackID(scope, entry.subscriptionID, isLog) : undefined
        if (acceptedInterests.delete(entry.subscriptionID)) budget.release(RelayLimits.forwardingMetadataBytes)
        acceptedLogSubscriptions.delete(entry.subscriptionID)
        const target = scope?.target
        if (target?.case === "session")
          tasks.push(
            inLane(`${connectionID}:events:${target.value}`, async () => {
              if (!(await authorize(peer))) return
              const key = inputKey(peer, LedgerClass.EVENT, frame.deliveryOrdinal, fromTrackID)
              heldInputs.add(key)
              const streamEndClients = [...peers.values()].flatMap((client) => {
                const held = client.subscriptions.get(entry.subscriptionID)
                return held ? [{ client, held }] : []
              })
              const streamEndAuth = await authorizeBatch(streamEndClients.map((item) => item.client))
              for (const { client, held } of streamEndClients) {
                if (!streamEndAuth.get(client) || client.subscriptions.get(entry.subscriptionID) !== held) continue
                forward(peer, frame, client, frame.body, undefined, fromTrackID)
                client.subscriptions.delete(entry.subscriptionID)
                budget.release(RelayLimits.forwardingMetadataBytes)
                sendInterestSnapshot(client)
              }
              const trackKey = `session/${target.value}/live`
              const liveTrack = liveTracks.get(trackKey)
              if (
                liveTrack &&
                liveTrack.upstream?.mode === "legacy" &&
                liveTrack.upstream.subscriptionID === entry.subscriptionID
              ) {
                const affected = [...liveTrack.browsers.keys()]
                  .map((browserID) => peers.get(browserID))
                  .filter((item): item is Peer => item !== undefined && alive(item))
                endTrackBrowsers(liveTrack, MOQ_PUBLISH_DONE_TRACK_ENDED, "stream ended")
                deleteLiveTrack(trackKey)
                for (const browser of affected) if (alive(browser)) sendInterestSnapshot(browser)
              }
              heldInputs.delete(key)
              if (
                ![...forwards].some(
                  (item) =>
                    item.from === peer &&
                    item.fromTrackID === fromTrackID &&
                    item.ledger === LedgerClass.EVENT &&
                    item.ordinal === frame.deliveryOrdinal,
                )
              )
                consume(peer, LedgerClass.EVENT, frame.deliveryOrdinal, fromTrackID)
              flushAll()
            }),
          )
      }
      if (entry.type === "bulkForward") {
        const frame = entry.frame
        const fromTrackID = incomingFrameTrackID(peer, frame)
        const admission =
          frame.body.case === "bulkStart"
            ? agentRequests.get(frame.body.value.requestId)
            : [...agentRequests.values()].find(
                (item) =>
                  item.transferID ===
                  (frame.body.case === "bulkPiece" || frame.body.case === "bulkEnd"
                    ? frame.body.value.transferId
                    : undefined),
              )
        if (!admission || admission.agent !== peer) {
          consume(peer, frame.ledger, frame.deliveryOrdinal, fromTrackID)
          continue
        }
        if (frame.body.case === "bulkStart") {
          admission.transferID = frame.body.value.transferId
          admission.clientTransferID = deps.newID()
          admission.start = frame.body.value
        }
        tasks.push(inLane(`${connectionID}:asset:${admission.agentID}`, () => forwardBulk(peer, frame, admission)))
      }
      if (entry.type === "control" && received.frame) {
        if (peer.identity.role === "agent") {
          const frame = received.frame
          const kind = frame.body.case === "control" ? frame.body.value.kind : undefined
          if (kind?.case === "mcpState") {
            drop(peer, 1002, "DIRECTION", "mcp-state")
            continue
          }
          if (!budget.reserve(RelayLimits.forwardingMetadataBytes)) {
            drop(peer, tryAgainLaterCloseCode, "LIMIT", "budget-forward")
            continue
          }
          const byteLength = typeof data === "string" ? 0 : data.byteLength
          tasks.push(
            (kind?.case === "quotaPace"
              ? inLane(`${connectionID}:quota`, () => quotaControl(peer, frame, kind.value))
              : inLane(`${connectionID}:control`, () => agentControl(peer, frame, byteLength))
            ).finally(() => budget.release(RelayLimits.forwardingMetadataBytes)),
          )
        } else {
          const clientFrame = received.frame
          tasks.push(
            (async () => {
              if (await authorize(peer)) consume(peer, clientFrame.ledger, clientFrame.deliveryOrdinal)
            })(),
          )
        }
      }
    }
    if (peer === agent && holding.size && peer.connection.requestSlots > 0) wakeAgentWaiters()
    flushAll()
    return tasks
  }

  async function handleBrowserSubscribe(peer: Peer, event: BrowserSubscribe) {
    const requestID = event.requestID
    const track = event.track
    const downstream = { requestID, receiptID: event.receiptID }
    const connectionID = peer.identity.connectionID
    const parsed = parseTrackName(track)
    if (!parsed) {
      deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
      return
    }
    const authKey = `${connectionID}:${requestID}`
    pendingAuthSubscribes.add(authKey)
    const authorized = await authorize(peer)
    if (!authorized) {
      pendingAuthSubscribes.delete(authKey)
      return
    }
    if (!pendingAuthSubscribes.has(authKey) || !alive(peer)) {
      pendingAuthSubscribes.delete(authKey)
      return
    }
    await loadOffline()
    retireStaleAgent()
    const current = agent
    if (!current || !alive(current) || current.connection.state !== "established") {
      if (!current && !reconnectWindowOpen()) {
        pendingAuthSubscribes.delete(authKey)
        deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "agent-unavailable")
        return
      }
      void holdTrackSubscribe(peer, event, authKey)
      return
    }
    const agentAuthorized = await authorize(current)
    if (!pendingAuthSubscribes.has(authKey) || !alive(peer)) {
      pendingAuthSubscribes.delete(authKey)
      return
    }
    if (!agentAuthorized || agent !== current || !alive(current) || current.connection.state !== "established") {
      void holdTrackSubscribe(peer, event, authKey)
      return
    }
    pendingAuthSubscribes.delete(authKey)
    const previous = liveTracks.get(track)
    const replacing = previous?.browsers.get(connectionID)
    if (previous?.upstream?.mode === "tracks" && previous.browsers.size === 1 && replacing &&
        (previous.upstream.fragmentOpen || (replacing.receiptID && peer.trackDeliveries.get(replacing.receiptID)?.sourceBytes))) {
      deps.publishDone?.(connectionID, replacing.requestID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "superseded")
      removeBrowserFromLiveTrack(previous, connectionID, replacing.requestID)
      pruneLiveTrackIfEmpty(previous)
    }
    const existing = liveTracks.get(track)
    const alreadyMember = existing !== undefined && (existing.browsers.has(connectionID) || existing.pendingBrowsers.has(connectionID))
    if (!alreadyMember && (browserTrackCount(peer) + 1 > maxSubscriptions || (!existing && unionTrackCount() + 1 > maxSubscriptions))) {
      deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "subscription limit")
      return
    }
    if (existing) {
      const prevPending = existing.pendingBrowsers.get(connectionID)
      if (prevPending) {
        deps.rejectTrack?.(connectionID, prevPending.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "superseded")
        existing.pendingBrowsers.set(connectionID, downstream)
        return
      }
      const prevActive = existing.browsers.get(connectionID)
      if (prevActive) {
        const code = incompleteDelivery(existing, peer, prevActive) ? MOQ_PUBLISH_DONE_TOO_FAR_BEHIND : MOQ_PUBLISH_DONE_TRACK_ENDED
        deps.publishDone?.(connectionID, prevActive.requestID, code, "superseded")
        existing.browsers.delete(connectionID)
        releaseDelivery(connectionID, prevActive)
      }
      if (!prevActive && !reserveTrackSlot(1)) {
        deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "limit")
        return
      }
      if (existing.state === "active" && !(existing.upstream?.mode === "tracks" && existing.upstream.fragmentOpen)) {
        existing.browsers.set(connectionID, downstream)
        deps.acceptTrack?.(connectionID, requestID, 1)
        if (existing.upstream?.mode === "legacy") {
          sendInterestSnapshot(peer)
          flushAll()
        }
        return
      }
      existing.pendingBrowsers.set(connectionID, downstream)
      if (existing.upstream?.mode === "legacy") {
        sendInterestSnapshot(peer)
        flushAll()
      }
      return
    }
    if (current.mode === "tracks") {
      if (!reserveTrackSlot(2)) {
        deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "limit")
        return
      }
      const agentRequestID = deps.subscribeTrack?.(current.identity.connectionID, track)
      if (agentRequestID === undefined) {
        releaseTrackSlot(2)
        deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "agent-unavailable")
        return
      }
      const liveTrack: LiveTrack = {
        track,
        ...(parsed.kind === "session" ? { sessionID: parsed.sessionID } : {}),
        state: "pending",
        upstream: { mode: "tracks", agentRequestID },
        pendingBrowsers: new Map([[connectionID, downstream]]),
        browsers: new Map(),
      }
      liveTracks.set(track, liveTrack)
      agentTrackByRequestID.set(agentRequestID, track)
      return
    }
    if (parsed.kind !== "session") {
      deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
      return
    }
    if (!reserveTrackSlot(2)) {
      deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_NOT_SUPPORTED, "limit")
      return
    }
    const liveTrack: LiveTrack = {
      track,
      sessionID: parsed.sessionID,
      state: "pending",
      upstream: { mode: "legacy" },
      pendingBrowsers: new Map([[connectionID, downstream]]),
      browsers: new Map(),
    }
    liveTracks.set(track, liveTrack)
    sendInterestSnapshot(peer)
    if (!alive(peer)) {
      removeBrowserFromLiveTrack(liveTrack, connectionID, requestID)
      pruneLiveTrackIfEmpty(liveTrack)
      return
    }
    const operation = operations.find((item) => item.diagnosticName === "event.subscribe")
    if (!operation) {
      deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not supported")
      deleteLiveTrack(track)
      sendInterestSnapshot(peer)
      return
    }
    const scope = create(ScopeSchema, { target: { case: "session", value: parsed.sessionID } })
    const payload = encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope }))
    const reserved = frameReservation({
      case: "request",
      value: {
        $typeName: "ycoding.v5.Request",
        requestId: "18446744073709551615",
        operationId: operation.operationId,
        scope,
        payload,
      },
    })
    const outgoing = current.connection.request(operation.operationId, scope, payload, reserved, deps.monotonic())
    decisions(current, outgoing.decisions)
    if (!outgoing.requestID || !alive(current)) {
      deps.rejectTrack?.(connectionID, requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "agent-request-refused")
      deleteLiveTrack(track)
      if (alive(peer)) sendInterestSnapshot(peer)
      return
    }
    liveTrack.upstream = { mode: "legacy", agentRequestID: outgoing.requestID }
    trackAgentRequests.set(outgoing.requestID, track)
    flushAll()
  }

  async function holdTrackSubscribe(peer: Peer, event: BrowserSubscribe, authKey: string) {
    for (;;) {
      if (!pendingAuthSubscribes.has(authKey) || !alive(peer)) {
        pendingAuthSubscribes.delete(authKey)
        return
      }
      retireStaleAgent()
      const current = agent
      if (current && alive(current) && current.connection.state === "established") break
      if (!current && !reconnectWindowOpen()) {
        pendingAuthSubscribes.delete(authKey)
        deps.rejectTrack?.(peer.identity.connectionID, event.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "agent-unavailable")
        return
      }
      await new Promise<void>((resolve) => agentWaiters.add(resolve))
    }
    await resumeTrackSubscribe(peer, event, authKey)
  }
  async function resumeTrackSubscribe(peer: Peer, event: BrowserSubscribe, authKey: string) {
    await inLane(ingressLane(peer.identity.connectionID), async () => {
      if (pendingAuthSubscribes.has(authKey) && alive(peer)) await handleBrowserSubscribe(peer, event)
    })
    flushAll()
  }
  function acceptPendingBrowsers(liveTrack: LiveTrack) {
    for (const [browserID, pending] of liveTrack.pendingBrowsers) {
      liveTrack.pendingBrowsers.delete(browserID)
      if (!alivePeer(browserID)) {
        releaseTrackSlot(1)
        continue
      }
      liveTrack.browsers.set(browserID, pending)
      deps.acceptTrack?.(browserID, pending.requestID, 1)
    }
    pruneLiveTrackIfEmpty(liveTrack)
  }
  async function receiveTrackEvent(connectionID: string, event: MoqTrackEvent) {
    const peer = peers.get(connectionID)
    if (!peer) return
    if (event.type === "unsubscribe") pendingAuthSubscribes.delete(`${connectionID}:${event.requestID}`)
    if (!alive(peer)) return
    peer.seenAt = deps.monotonic()
    if (event.type === "subscribe") {
      if (peer.identity.role !== "client") {
        deps.rejectTrack?.(connectionID, event.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
        return
      }
      await handleBrowserSubscribe(peer, event)
      return
    }
    if (event.type === "unsubscribe") {
      if (peer.identity.role !== "client") return
      const liveTrack =
        liveTracks.get(event.track) ??
        [...liveTracks.values()].find(
          (entry) =>
            entry.browsers.get(connectionID)?.requestID === event.requestID ||
            entry.pendingBrowsers.get(connectionID)?.requestID === event.requestID,
        )
      if (!liveTrack) return
      const wasLegacy = liveTrack.upstream?.mode === "legacy"
      const downstream = liveTrack.browsers.get(connectionID) ?? liveTrack.pendingBrowsers.get(connectionID)
      if (removeBrowserFromLiveTrack(liveTrack, connectionID, event.requestID)) {
        if (!downstream?.receiptID) decisions(peer, peer.connection.resetTrack(liveTrack.track, deps.monotonic()))
        pruneLiveTrackIfEmpty(liveTrack)
        if (wasLegacy && alive(peer)) sendInterestSnapshot(peer)
        flushAll()
      }
      return
    }
    if (peer !== agent) return
    const trackKey = agentTrackByRequestID.get(event.requestID)
    const liveTrack = trackKey ? liveTracks.get(trackKey) : undefined
    if (event.type === "subscribeOk") {
      if (!liveTrack || liveTrack.upstream?.mode !== "tracks" || liveTrack.upstream.agentRequestID !== event.requestID) {
        deps.unsubscribeTrack?.(connectionID, event.requestID)
        return
      }
      liveTrack.state = "active"
      acceptPendingBrowsers(liveTrack)
      flushAll()
      return
    }
    if (event.type === "subscribeError") {
      if (!liveTrack) return
      for (const [browserID, pending] of liveTrack.pendingBrowsers)
        if (alivePeer(browserID)) deps.rejectTrack?.(browserID, pending.requestID, event.code, event.reason)
      endTrackBrowsers(liveTrack, MOQ_PUBLISH_DONE_INTERNAL_ERROR, event.reason)
      deleteLiveTrack(liveTrack.track)
      flushAll()
      return
    }
    if (event.type === "publishDone") {
      if (!liveTrack) return
      for (const [browserID, pending] of liveTrack.pendingBrowsers)
        if (alivePeer(browserID))
          deps.rejectTrack?.(
            browserID,
            pending.requestID,
            event.code === MOQ_PUBLISH_DONE_UNAUTHORIZED
              ? MOQ_REQUEST_ERROR_UNAUTHORIZED
              : MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
            event.reason,
          )
      endTrackBrowsers(liveTrack, event.code, event.reason)
      deleteLiveTrack(liveTrack.track)
      flushAll()
      return
    }
    if (event.type === "subgroupReset" || event.type === "subgroupEnded") {
      if (event.subgroup < 1 || !liveTrack || liveTrack.state !== "active") return
      for (const [browserID, active] of liveTrack.browsers) {
        if (!alivePeer(browserID)) continue
        if (active.resetDeltas?.includes(event.subgroup)) {
          active.resetDeltas = active.resetDeltas.filter((id) => id !== event.subgroup)
          continue
        }
        if (event.type === "subgroupReset")
          deps.resetSubgroup?.(browserID, active.requestID, event.subgroup, event.code)
        else deps.finishSubgroup?.(browserID, active.requestID, event.subgroup)
      }
      return
    }
    if (event.type === "trackFailed") {
      if (!liveTrack) return
      deps.unsubscribeTrack?.(connectionID, event.requestID)
      for (const [browserID, pending] of liveTrack.pendingBrowsers)
        if (alivePeer(browserID)) deps.rejectTrack?.(browserID, pending.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "track failed")
      endTrackBrowsers(liveTrack, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "track failed")
      deleteLiveTrack(liveTrack.track)
      flushAll()
    }
  }
  async function receiveTrackFrame(
    connectionID: string,
    trackFrame: MoqTrackFrame,
    record: TrackRecordChecks | undefined,
  ): Promise<{ readonly delivery: Promise<void> } | undefined> {
    const peer = peers.get(connectionID)
    if (!peer || peer !== agent || !alive(peer)) return undefined
    peer.seenAt = deps.monotonic()
    if (!(await authorizeRelayPeer(peer, authority, record))) return undefined
    const trackKey = agentTrackByRequestID.get(trackFrame.requestID)
    const liveTrack = trackKey ? liveTracks.get(trackKey) : undefined
    if (!liveTrack || liveTrack.state !== "active" || liveTrack.upstream?.mode !== "tracks") return undefined
    const upstream = liveTrack.upstream
    const fail = async () => {
      await receiveTrackEvent(connectionID, { type: "trackFailed", requestID: trackFrame.requestID, track: liveTrack.track })
      return undefined
    }
    if (trackFrame.bytes.byteLength > maxTrackFrameBytes) {
      if (trackFrame.subgroup === 0) return fail()
      return undefined
    }
    const reliable = trackFrame.subgroup === 0
    const decoded = reliable || [...liveTrack.browsers.values()].some((item) => item.receiptID)
      ? decodeTrackFrame(trackFrame.bytes)
      : undefined
    const frame = decoded?.frame
    const batch = frame?.body.case === "eventBatch" ? frame.body.value : undefined
    const keyed = batch?.subscriptionId.startsWith("delivery:")
    const key = `delivery:${trackFrame.wireRequestID ?? trackFrame.requestID}`
    if (reliable && (frame || upstream.received !== undefined) && frame?.deliveryOrdinal !== (upstream.received ?? 0n) + 1n)
      return fail()
    if (reliable && (keyed || upstream.receiptID?.startsWith("delivery:"))) {
      if (
        !frame || batch?.subscriptionId !== key || (upstream.receiptID && upstream.receiptID !== key) ||
        frame.revision !== RemoteProtocolVersion || frame.ledger !== LedgerClass.EVENT ||
        frame.connectionEpoch !== peer.connection.connectionEpoch ||
        wireTrackID(batch.scope, key, false) !== liveTrack.track
      ) return fail()
    }
    const receipt = reliable && frame && frame.deliveryOrdinal > 0n
      ? { ordinal: frame.deliveryOrdinal, bytes: trackFrame.bytes.byteLength, waiting: 1, consumed: false }
      : undefined
    if (receipt) {
      if ((liveTrack.receipts?.length ?? 0) >= peer.connection.budgets.eventQueueCount) return fail()
      upstream.receiptID = keyed ? key : liveTrack.track
      if (keyed && !peer.connection.admitDynamicEvent(key, receipt.ordinal, receipt.bytes)) return fail()
      upstream.received = receipt.ordinal
      if (!reserveTrackSlot(1)) return fail()
      liveTrack.receipts ??= []
      liveTrack.receipts.push(receipt)
    }
    const legacyBytes = keyed && frame && batch && [...liveTrack.browsers.values()].some((browser) => !browser.receiptID)
      ? encodeStrict(FrameSchema, { ...frame, body: { case: "eventBatch", value: { ...batch, subscriptionId: `track:${liveTrack.track}` } } })
      : trackFrame.bytes
    if (reliable && decoded?.fragmentOpen) {
      upstream.fragmentOpen = true
      upstream.fragmentOrdinal = receipt?.ordinal ?? frame?.deliveryOrdinal
    }
    const closingFragment = Boolean(receipt && upstream.fragmentOpen && !decoded?.fragmentOpen)
    const delivery = inLane(`${connectionID}:track:${liveTrack.track}`, async () => {
      try {
        if (liveTracks.get(liveTrack.track) === liveTrack && peer === agent && alive(peer)) {
          await fanOutTrackBytes(peer, liveTrack, trackFrame.subgroup, legacyBytes, frame, receipt, record)
          if (
            closingFragment &&
            peer === agent &&
            alive(peer) &&
            liveTracks.get(liveTrack.track) === liveTrack &&
            (upstream.fragmentOrdinal ?? 0n) < receipt!.ordinal
          ) {
            upstream.fragmentOpen = undefined
            acceptPendingBrowsers(liveTrack)
          }
        }
      } finally {
        if (receipt) settleDelivery(receipt, false)
      }
    })
    trackFanouts.add(delivery)
    void delivery.finally(() => trackFanouts.delete(delivery))
    return { delivery }
  }

  return {
    reservation: budget,
    setPeerMode(connectionID: string, mode: MoqActiveMode) {
      const peer = peers.get(connectionID)
      if (!peer || !alive(peer) || peer.mode !== undefined) return
      peer.mode = mode
      peer.connection.setTracks(mode === "tracks")
    },
    handleTrackEvent: (connectionID: string, event: MoqTrackEvent) =>
      event.track.startsWith("voice/")
        ? voice.event(connectionID, event)
        : inLane(ingressLane(connectionID), () => receiveTrackEvent(connectionID, event)),
    async handleTrackFrame(connectionID: string, ...frames: MoqTrackFrame[]) {
      const record: TrackRecordChecks | undefined = frames.length > 1 ? new Map() : undefined
      await Promise.all(frames.map(async (frame) => {
        if (frame.track.startsWith("voice/")) return voice.frame(connectionID, frame)
        const queued = await inLane(ingressLane(connectionID), () => receiveTrackFrame(connectionID, frame, record))
        if (queued) await queued.delivery
        flushAll()
      }))
    },
    snapshot(): RelaySnapshot | undefined {
      if (
        voice.count() ||
        agentRequests.size ||
        trackAgentRequests.size ||
        pendingAuthSubscribes.size ||
        forwards.size ||
        heldInputs.size ||
        httpReads.size ||
        deliveries.size ||
        trackFanouts.size
      )
        return undefined
      const savedLiveTracks: LiveTrackSnapshot[] = []
      for (const liveTrack of liveTracks.values()) {
        if (liveTrack.state !== "active" || liveTrack.pendingBrowsers.size > 0 || liveTrack.receipts?.length || !liveTrack.upstream) return undefined
        const upstream: LiveTrackSnapshot["upstream"] | undefined =
          liveTrack.upstream.mode === "tracks"
            ? { ...liveTrack.upstream }
            : liveTrack.upstream.subscriptionID && liveTrack.upstream.epoch
              ? { mode: "legacy", subscriptionID: liveTrack.upstream.subscriptionID, epoch: liveTrack.upstream.epoch }
              : undefined
        if (!upstream) return undefined
        const browsers: LiveTrackSnapshot["browsers"] = []
        for (const [browserID, browser] of liveTrack.browsers) {
          const pending = deps.trackPendingBytes?.(browserID, browser.requestID) ?? 0
          const ledger = browser.receiptID ? peers.get(browserID)?.trackDeliveries.get(browser.receiptID) : undefined
          if (pending === 0) browser.stalledSince = undefined
          if (pending > 0 || browser.stalledSince !== undefined || ledger?.pending.length || ledger?.queued.length) return undefined
          browsers.push([browserID, {
            requestID: browser.requestID,
            ...(browser.receiptID ? { receiptID: browser.receiptID, sent: ledger?.sent ?? 0n } : {}),
            ...(browser.resetDeltas?.length ? { resetDeltas: [...browser.resetDeltas] } : {}),
          }])
        }
        savedLiveTracks.push({
          track: liveTrack.track,
          ...(liveTrack.sessionID !== undefined ? { sessionID: liveTrack.sessionID } : {}),
          upstream,
          browsers,
        })
      }
      const saved: PeerSnapshot[] = []
      for (const peer of peers.values()) {
        const connection = peer.requests.size || peer.outgoingBulk.size ? undefined : peer.connection.snapshot()
        if (!connection) return undefined
        saved.push({
          connectionID: peer.identity.connectionID,
          ...(peer.mode !== undefined ? { mode: peer.mode } : {}),
          seenAt: peer.seenAt,
          notices: peer.notices,
          ...(peer.hidden !== undefined ? { hidden: peer.hidden } : {}),
          ...(peer.toldHidden !== undefined ? { toldHidden: peer.toldHidden } : {}),
          subscriptions: [...peer.subscriptions].map(([id, item]) => [
            id,
            { scope: item.scope, epoch: item.epoch, operation: item.operation, requestID: item.requestID,
              ...(item.resyncNotified ? { resyncNotified: true } : {}) },
          ]),
          connection,
        })
      }
      return {
        device: {
          sourceEpoch,
          computerContract,
          identity,
          statusBytes,
          backendEpochs: [...backendEpochs],
          acceptedInterests: [...acceptedInterests],
          ...(savedLiveTracks.length > 0 ? { liveTracks: savedLiveTracks } : {}),
          pushWindow,
          pushCount,
          summarized: [...summarized],
          peers: saved.map((peer) => peer.connectionID),
        },
        peers: saved,
      }
    },
    resume(device: DeviceSnapshot, restored: readonly { identity: RelayConnection; peer: PeerSnapshot }[]) {
      if (peers.size || restored.length !== device.peers.length) throw new Error("relay snapshot")
      const reserve = (bytes: number) => {
        if (!budget.reserve(bytes)) throw new Error("relay snapshot reservation")
      }
      sourceEpoch = device.sourceEpoch
      computerContract = device.computerContract
      identity = device.identity
      if (device.statusBytes) reserve(device.statusBytes.length)
      statusBytes = device.statusBytes
      for (const [id, entry] of device.backendEpochs) {
        reserve(entry.bytes)
        backendEpochs.set(id, entry)
      }
      for (const [id, scope] of device.acceptedInterests) {
        reserve(RelayLimits.forwardingMetadataBytes)
        acceptedInterests.set(id, scope)
      }
      pushWindow = device.pushWindow
      pushCount = device.pushCount
      for (const category of device.summarized) summarized.add(category)
      for (const { identity: connection, peer: saved } of restored) {
        if (connection.connectionID !== saved.connectionID || !device.peers.includes(saved.connectionID))
          throw new Error("relay snapshot")
        reserve(RelayLimits.peerMetadataBytes + saved.subscriptions.length * RelayLimits.forwardingMetadataBytes)
        const peer: Peer = {
          identity: connection,
          connection: Connection.restore(
            {
              role: PeerRole.RELAY,
              peer: connection.role === "agent" ? PeerRole.AGENT : PeerRole.REMOTE_CLIENT,
              operations,
              eventTypes: remoteEventTypes,
              now: deps.monotonic(),
              reservation: budget,
            },
            saved.connection,
          ),
          ...(saved.mode !== undefined ? { mode: saved.mode } : {}),
          seenAt: saved.seenAt,
          attachedAt: deps.monotonic(),
          notices: saved.notices,
          ...(saved.hidden !== undefined ? { hidden: saved.hidden } : {}),
          ...(saved.toldHidden !== undefined ? { toldHidden: saved.toldHidden } : {}),
          requests: new Map(),
          subscriptions: new Map(saved.subscriptions.map(([id, item]) => [id, { ...item, accepted: true }])),
          outgoingBulk: new Set(),
          trackDeliveries: new Map(),
        }
        for (const [id, item] of saved.subscriptions)
          if (item.operation.diagnosticName === "session.log") acceptedLogSubscriptions.add(id)
        peers.set(connection.connectionID, peer)
        if (connection.role === "agent") agent = peer
      }
      for (const savedTrack of device.liveTracks ?? []) {
        if (!parseTrackName(savedTrack.track)) throw new Error("relay snapshot")
        reserve((1 + savedTrack.browsers.length) * RelayLimits.forwardingMetadataBytes)
        const liveTrack: LiveTrack = {
          track: savedTrack.track,
          ...(savedTrack.sessionID !== undefined ? { sessionID: savedTrack.sessionID } : {}),
          state: "active",
          upstream: { ...savedTrack.upstream },
          pendingBrowsers: new Map(),
          browsers: new Map(savedTrack.browsers.map(([browserID, item]) => [browserID, {
            requestID: item.requestID, receiptID: item.receiptID, resetDeltas: item.resetDeltas?.slice(),
          }])),
        }
        for (const [browserID, item] of savedTrack.browsers) {
          if (!item.receiptID) continue
          const browser = peers.get(browserID)
          if (!browser || browser.identity.role !== "client" || browser.trackDeliveries.has(item.receiptID) ||
              item.receiptID !== `delivery:${item.requestID}` || typeof item.sent !== "bigint" || item.sent < 0n)
            throw new Error("relay snapshot")
          browser.trackDeliveries.set(item.receiptID, { sent: item.sent, bytes: 0, sourceBytes: 0, pending: [], queued: [] })
        }
        liveTracks.set(savedTrack.track, liveTrack)
        if (savedTrack.upstream.mode === "tracks")
          agentTrackByRequestID.set(savedTrack.upstream.agentRequestID, savedTrack.track)
      }
      if (agent) {
        offline = undefined
        offlineLoaded = true
      }
    },
    connection: (connectionID: string) => peers.get(connectionID)?.connection,
    readContent(request: Request, message: boolean, onFailure?: () => void) {
      return admitContentRead(
        request,
        message,
        authority,
        httpReads,
        forwards,
        (admission, message) => {
          const messageParams = message
            ? decodeCompatible(session_message_RequestSchema, admission.dispatch.request.payload).params
            : undefined
          const attachmentParams = message
            ? undefined
            : decodeCompatible(session_attachment_read_RequestSchema, admission.dispatch.request.payload).params
          return {
            target: decodeLossless(messageParams ? messageParams.messageID! : attachmentParams!.digest!),
            sessionID: decodeLossless((messageParams ?? attachmentParams)!.sessionID!),
          }
        },
        ({ peer, admission, start, epoch, transferID }) => {
          if (!budget.reserve(RelayLimits.peerMetadataBytes))
            return new Response("HTTP reservation exceeded", { status: 503 })
          decisions(peer, peer.connection.attachHttpBulk(transferID, deps.monotonic()))
          if (!alive(peer)) {
            budget.release(RelayLimits.peerMetadataBytes)
            return new Response(null, { status: 503 })
          }
          let controller!: ReadableStreamDefaultController<Uint8Array>
          const body = new ReadableStream<Uint8Array>({
            start(value) {
              controller = value
            },
            cancel() {
              cancelHttp(admission)
            },
          })
          const abort = () => cancelHttp(admission)
          httpReads.set(admission, {
            admission,
            controller,
            signal: request.signal,
            abort,
            onFailure,
            closed: false,
            bodyEnded: false,
          })
          request.signal.addEventListener("abort", abort, { once: true })
          notifyBulk()
          return new Response(body, {
            headers: {
              "content-type": admission.mime ?? "application/x-protobuf",
              "content-length": String(start.byteCount),
              "cache-control": "no-store, no-transform",
              "content-encoding": "identity",
              "x-ycoding-connection-epoch": epoch,
              "x-ycoding-transfer-id": transferID,
            },
          })
        },
      )
    },
    agentConnected: () => agent !== undefined && agent.connection.state === "established" && live(agent),
    async online() {
      await loadOffline()
      retireStaleAgent()
      return (agent !== undefined && alive(agent)) || reconnectWindowOpen()
    },
    async attach(connection: RelayConnection) {
      const refuse = (code: number, reason: string, stage: string) => {
        diagnose({ event: "peer.closed", role: connection.role, initiator: "relay", stage, code, reason, established: false, uptimeMs: 0 })
        deps.close(connection.connectionID, code, reason)
      }
      if (identity && (identity.ownerID !== connection.ownerID || identity.deviceID !== connection.deviceID)) {
        refuse(4403, "DIRECTION", "attach-owner-mismatch")
        return
      }
      if (peers.has(connection.connectionID)) return
      if (
        (connection.role === "client" &&
          [...peers.values()].filter((peer) => peer.identity.role === "client").length >= RelayLimits.browserPeers) ||
        !budget.reserve(RelayLimits.peerMetadataBytes)
      ) {
        refuse(tryAgainLaterCloseCode, "LIMIT", "attach-limit")
        return
      }
      identity ??= { ownerID: connection.ownerID, deviceID: connection.deviceID }
      const peer: Peer = {
        identity: connection,
        connection: createRelayConnection(
          connection.role === "agent" ? PeerRole.AGENT : PeerRole.REMOTE_CLIENT,
          deps.newID(),
          sourceEpoch,
          deps.monotonic(),
          budget,
          connection.role === "client" ? () => computerContract ?? CONTRACT_DIGEST : undefined,
        ),
        seenAt: deps.monotonic(),
        attachedAt: deps.monotonic(),
        notices: false,
        requests: new Map(),
        subscriptions: new Map(),
        outgoingBulk: new Set(),
        trackDeliveries: new Map(),
      }
      peers.set(connection.connectionID, peer)
      if (!(await authorize(peer))) return
      if (connection.role === "agent") {
        if (agent && live(agent)) {
          drop(peer, 4409, "DIRECTION", "agent-conflict")
          return
        }
        if (agent) drop(agent, 1012, "EPOCH", "agent-replaced")
        agent = peer
        recordOffline(undefined)
        await persistOffline()
        flushAll()
      }
    },
    handleClientMessage: (connectionID: string, data: string | ArrayBuffer) => message("client", connectionID, data),
    handleAgentMessage: (connectionID: string, data: string | ArrayBuffer) => message("agent", connectionID, data),
    /** Closes a peer whose carrier failed with the v5 application-protocol close for its lifecycle state. */
    fail(connectionID: string, category: FailureCategory.MALFORMED | FailureCategory.LIMIT) {
      const peer = peers.get(connectionID)
      if (peer) decisions(peer, peer.connection.close(category), "carrier")
      flushAll()
    },
    /** Releases a peer whose socket closed; `code` is the close code the peer's socket or carrier reported. */
    detach(connectionID: string, code = 1005) {
      const peer = peers.get(connectionID)
      if (peer) drop(peer, 1000, "EPOCH", "peer-closed", { code })
      flushAll()
    },
    async agentClosed(connection: RelayConnection, code = 1005) {
      const peer = peers.get(connection.connectionID)
      if (!peer || agent !== peer) return
      drop(peer, 1012, "EPOCH", "peer-closed", { code })
      await persistOffline()
      flushAll()
    },
    renewAgent(expiresAt: number): RelayConnection | undefined {
      if (!agent || !alive(agent)) return undefined
      if (!Number.isSafeInteger(expiresAt) || expiresAt <= agent.identity.credentialExpiresAt) return undefined
      agent.identity = { ...agent.identity, credentialExpiresAt: expiresAt }
      return agent.identity
    },
    async revokeSession(sessionID: string) {
      for (const peer of peers.values()) if (peer.identity.browserSessionID === sessionID) drop(peer, 4401, "DIRECTION", "session-revoked")
      flushAll()
    },
    closeDevice() {
      for (const peer of peers.values()) drop(peer, 4403, "DIRECTION", "device-closed")
      if (statusBytes) budget.release(statusBytes.length)
      statusBytes = undefined
      computerContract = undefined
    },
    sweep() {
      voice.sweep(deps.monotonic())
      for (const peer of peers.values()) {
        if (deps.now() >= peer.identity.credentialExpiresAt) drop(peer, 4401, "DIRECTION", "credential-expired")
        else decisions(peer, peer.connection.advance(deps.monotonic()))
      }
      isolateSlowRecipients()
      flushAll()
    },
    nextProtocolDeadline() {
      let deadline = voice.deadline()
      for (const peer of peers.values()) deadline = Math.min(deadline, peer.connection.nextDeadline() ?? Infinity)
      for (const forward of forwards)
        if (!forward.consumed && forward.from.identity.role === "agent") deadline = Math.min(deadline, holdDeadline(forward))
      const timeout = trackStallTimeoutMs()
      for (const liveTrack of liveTracks.values())
        for (const [browserID, downstream] of liveTrack.browsers)
          deadline = Math.min(deadline, trackStallStart(browserID, downstream) + timeout)
      return deadline === Infinity ? undefined : deadline
    },
    async nextAlarm() {
      await loadOffline()
      await persistOffline()
      let deadline = offline ? offline.closedAt + RemoteLimits.agentOfflineConfirmMs : Infinity
      for (const peer of peers.values()) deadline = Math.min(deadline, peer.identity.credentialExpiresAt)
      return deadline === Infinity ? undefined : deadline
    },
    async confirmOffline() {
      await loadOffline()
      const check = offline
      if (!check || agent || deps.now() < check.closedAt + RemoteLimits.agentOfflineConfirmMs) return
      const authority = await deps.authorizeAgentCommand(check.deviceID)
      if (offline !== check || agent) return
      recordOffline(undefined)
      await persistOffline()
      if (!authority.ok || authority.ownerID !== check.ownerID) {
        await resumeHeld()
        return
      }
      await noticeToClients(
        create(NoticeSchema, { kind: { case: "offline", value: { atMs: BigInt(check.closedAt) } } }),
      )
      await alerts(check.ownerID, [
        {
          event: { category: "machine-offline", deviceID: check.deviceID, offlineAt: check.closedAt },
          presentation: {
            $typeName: "ycoding.v5.Presentation",
            kind: { case: "offline", value: { $typeName: "ycoding.v5.Offline", atMs: BigInt(check.closedAt) } },
          },
        },
      ])
      await resumeHeld()
      flushAll()
    },
    async settleDeliveries() {
      while (deliveries.size) await Promise.all(deliveries)
      flushAll()
    },
  }
}

const quotaClaimGraceMs = 120_000
const tryAgainLaterCloseCode = 1013
function browserMember(browserSessionID: string) {
  return `browser:${browserSessionID}`
}
function noticeMember(browserSessionID: string) {
  return `notice:${browserSessionID}`
}
function frameKey(frame: Frame) {
  const body = frame.body
  if (body.case === "request" || body.case === "result") return `${body.case}:${body.value.requestId}`
  if (body.case === "bulkStart" || body.case === "bulkEnd") return `${body.case}:${body.value.transferId}`
  if (body.case === "bulkPiece") return `${body.case}:${body.value.transferId}:${body.value.index}`
  if (body.case === "streamEnd") return `${body.case}:${body.value.subscriptionId}`
  if (body.case === "control") return `control:${body.value.kind.case}`
  return body.case ?? ""
}
function inputKey(peer: Peer, ledger: LedgerClass, ordinal: bigint, trackID?: string) {
  return `${peer.identity.connectionID}:${trackID ?? ""}:${ledger}:${ordinal}`
}
function parseTrackName(track: string): { readonly kind: "session"; readonly sessionID: string } | { readonly kind: "index" } | undefined {
  if (track === "index") return { kind: "index" }
  if (!track.startsWith("session/") || !track.endsWith("/live")) return undefined
  const sessionID = track.slice("session/".length, -"/live".length)
  if (!isSessionID(sessionID) || sessionID.length > 128) return undefined
  return { kind: "session", sessionID }
}
function wireTrackID(scope: Scope | undefined, subscriptionID: string, isLog: boolean) {
  if (scope?.target.case === "machine") return "index"
  if (scope?.target.case === "session")
    return isLog ? `session/${scope.target.value}/log/${subscriptionID}` : `session/${scope.target.value}/live`
  return `global/${subscriptionID}`
}
function decodeTrackFrame(bytes: Uint8Array) {
  try {
    const frame = decodeCompatible(FrameSchema, bytes)
    if (frame.body.case === "eventBatch") {
      for (const record of frame.body.value.events) {
        if (record.event?.typeName !== TrackEventFragmentSchema.typeName) continue
        const piece = decodeCompatible(TrackEventFragmentSchema, record.event.payload)
        if (frame.body.value.events.length !== 1 || record.durable || !piece.data.length || piece.data.length > maxPieceBytes ||
            piece.totalBytes > maxRecordBytes || piece.offset + piece.data.length > piece.totalBytes) return undefined
        return { frame, fragmentOpen: piece.offset + piece.data.length < piece.totalBytes }
      }
    }
    return { frame, fragmentOpen: false }
  } catch {
    return undefined
  }
}
function* deliveryPieces(frame: Frame, epoch: string, id: string, ordinal: bigint, window: ReturnType<Connection["dynamicEventWindow"]>): Generator<DeliveryPiece, undefined> {
  if (frame.body.case !== "eventBatch" || !frame.body.value.events.length) return
  let cap = window.target
  const whole = deliveryFrame(frame, epoch, id, ordinal)
  if (whole && whole.length <= cap) {
    yield { bytes: whole, last: true }
    return
  }
  const batch = frame.body.value
  for (const [index, record] of batch.events.entries()) {
    if (!record.event) return
    const last = index === batch.events.length - 1
    const single = (item: typeof record) => deliveryFrame({
      ...frame, body: { case: "eventBatch", value: { ...batch, events: [item] } },
    }, epoch, id, ordinal)
    if (batch.events.length > 1) {
      const bytes = single(record)
      if (bytes && bytes.length <= cap) {
        yield { bytes, last }
        ordinal++
        continue
      }
    }
    const fragment = record.event.typeName === TrackEventFragmentSchema.typeName
      ? decodeCompatible(TrackEventFragmentSchema, record.event.payload) : undefined
    const data = fragment?.data ?? encodeStrict(EventRecordSchema, record)
    const totalBytes = fragment?.totalBytes ?? data.length
    if (!data.length || totalBytes > maxRecordBytes) return
    let offset = 0
    let pieceCap = Math.min(maxPieceBytes, cap)
    while (offset < data.length) {
      let count = Math.min(data.length - offset, pieceCap)
      for (;;) {
        if (count <= 0) return
        const piece = create(TrackEventFragmentSchema, {
          totalBytes, offset: (fragment?.offset ?? 0) + offset, data: data.subarray(offset, offset + count),
        })
        const bytes = single(create(EventRecordSchema, {
          eventId: record.eventId, createdMs: record.createdMs,
          event: { typeName: TrackEventFragmentSchema.typeName, payload: encodeStrict(TrackEventFragmentSchema, piece) },
        }))
        if (!bytes) return
        if (bytes.length <= cap) {
          pieceCap = count
          offset += count
          yield { bytes, last: last && offset === data.length }
          ordinal++
          break
        }
        if (count <= 1) {
          if (cap === window.limit) return
          if (!index && !offset && whole && whole.length <= window.limit) {
            yield { bytes: whole, last: true }
            return
          }
          cap = window.limit
          count = Math.min(data.length - offset, maxPieceBytes, cap)
          continue
        }
        count = Math.max(1, count - (bytes.length - cap))
      }
    }
  }
}
function deliveryFrame(frame: Frame | undefined, connectionEpoch: string, subscriptionId: string, deliveryOrdinal?: bigint) {
  if (frame?.body.case !== "eventBatch" || frame.revision !== RemoteProtocolVersion || frame.ledger !== LedgerClass.EVENT)
    return undefined
  const bytes = encodeStrict(FrameSchema, create(FrameSchema, {
    revision: frame.revision,
    connectionEpoch,
    ledger: LedgerClass.EVENT,
    deliveryOrdinal,
    body: { case: "eventBatch", value: { ...frame.body.value, subscriptionId } },
  }))
  return bytes.byteLength <= maxTrackFrameBytes ? bytes : undefined
}
function noticeRecord(notice: RemoteNotice) {
  return create(NoticeRecordSchema, {
    id: notice.id,
    sessionId: notice.sessionID,
    createdMs: BigInt(notice.createdAt),
    category:
      notice.category === "agent-completed" ? NoticeCategory.AGENT_COMPLETED : NoticeCategory.APPROVAL_REQUESTED,
  })
}
function added(notices: readonly RemoteNotice[], total: number) {
  return create(NoticeSchema, {
    kind: { case: "added", value: { notices: notices.map(noticeRecord), total: BigInt(total) } },
  })
}
function attentionNeed(need: AttentionNeed | undefined): RemoteAlertDetail["need"] {
  return need === undefined
    ? undefined
    : (
        {
          [AttentionNeed.PERMISSION]: "permission",
          [AttentionNeed.QUESTION]: "question",
          [AttentionNeed.REVIEW]: "review",
          [AttentionNeed.FAILED]: "failed",
          [AttentionNeed.BLOCKED]: "blocked",
        } as const
      )[need]
}
function addressedTo(item: { readonly audience?: { readonly muted: boolean; readonly excludedSubscriptionIds: readonly string[] } } | undefined) {
  return noticeAudience(item?.audience && { muted: item.audience.muted, excludedSubscriptionIds: [...item.audience.excludedSubscriptionIds] })
}
function wireDetail(detail: RemoteAlertDetail) {
  return {
    title: detail.title === undefined ? undefined : encodeLossless(detail.title),
    need:
      detail.need === undefined || detail.need === "lost"
        ? undefined
        : {
            permission: AttentionNeed.PERMISSION,
            question: AttentionNeed.QUESTION,
            review: AttentionNeed.REVIEW,
            failed: AttentionNeed.FAILED,
            blocked: AttentionNeed.BLOCKED,
          }[detail.need],
    repeat: detail.repeat,
  }
}
