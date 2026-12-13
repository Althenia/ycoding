import { Database } from "bun:sqlite"
import {
  Connection,
  ControlSchema,
  FailureCategory,
  FrameSchema,
  LedgerClass,
  MOQ_SUBPROTOCOL,
  MoqCarrier,
  PeerRole,
  RemoteWebSocketPath,
  WireLimit,
  create,
  decodeStrict,
  remoteDescriptors,
  relayDescriptors,
  remoteEventTypes,
  remotePayloadCodecs,
  type Decision,
} from "@ycoding-ai/remote"
import { createRelay, type RelayConnection, type RelayDeps } from "../../../infra/cloudflare/src/relay/binary-core"
import { createNoticeStore, type NoticeStore } from "../../../infra/cloudflare/src/relay/notice-store"
import { createNoticeStorage } from "../../../infra/cloudflare/test/notice-storage"
import type { RelayRequestView } from "../src/remote/wire-views"
import { fixtureResult, logReadResult, waitFor } from "./relay-double"
import { BinarySocket, fixtureSourceEpoch } from "./wire-peer"
import type { MoqReceiveResult } from "../../shared/src/protocol/v5/moq"

type Dispatch = Extract<Decision, { type: "dispatch" }>
type ControlKind = NonNullable<Parameters<typeof create<typeof ControlSchema>>[1]>["kind"]
/**
 * A v5 result value in the shape `fixtureResult` maps onto the generated codec, or `"silent"` to never reply.
 * A `session.log` answer is `{ data: events }`, streamed on the log subscription and closed with `log.synced`.
 */
type AgentAnswer = (request: RelayRequestView) => unknown
type Leg = {
  readonly identity: RelayConnection
  readonly carrier: MoqCarrier
  readonly transmit: (message: Uint8Array) => void
  readonly hangUp: (code: number | undefined, reason: string) => void
  handed: Promise<void>
}

type RelayCoreOptions = {
  readonly answer: AgentAnswer
  readonly ownerID?: string
  readonly deviceID?: string
  readonly notices?: NoticeStore
  readonly notifyPush?: RelayDeps["notifyPush"]
}

function createAgentPeer(now: () => number, handler: BinarySocket["handler"]) {
  return new BinarySocket(
    now,
    handler,
    fixtureSourceEpoch,
    new Connection({
      role: PeerRole.AGENT,
      peer: PeerRole.RELAY,
      now: now(),
      operations: [
        ...new Map(
          [...remoteDescriptors, ...relayDescriptors].map((operation) => [operation.operationId, operation]),
        ).values(),
      ],
      eventTypes: remoteEventTypes,
    }),
    { side: "initiator" },
  )
}

/**
 * Runs the production v5 relay core (`binary-core.ts`) between real browser WebSockets and an in-process runtime
 * connector. Every leg terminates MoQ in a responder carrier and hands decoded Frames, track events and track
 * frames to the core in the order `BinaryRelayAdapter.webSocketMessage` does.
 */
export async function startRelayCore(options: RelayCoreOptions) {
  const ownerID = options.ownerID ?? "usr_test"
  const deviceID = options.deviceID ?? "dev_test"
  const credentialExpiresAt = Date.now() + 600_000
  const legs = new Map<string, Leg>()
  const closes: { readonly role: RelayConnection["role"]; readonly code: number; readonly reason: string }[] = []
  const failures: unknown[] = []
  const clientFrames: number[] = []
  const holds: { readonly operationID: number; readonly release: Promise<void> }[] = []
  const agentInbound = new Set<Promise<void>>()
  let protocolTimer: ReturnType<typeof setTimeout> | undefined
  let protocolDeadline: number | undefined
  let open = true

  const transmit = (connectionID: string, messages: readonly Uint8Array[]) => {
    const leg = legs.get(connectionID)
    if (leg) for (const message of messages) leg.transmit(message)
  }
  const armProtocolTimer = () => {
    const deadline = open ? relay.nextProtocolDeadline() : undefined
    if (deadline === protocolDeadline) return
    if (protocolTimer !== undefined) clearTimeout(protocolTimer)
    protocolDeadline = deadline
    protocolTimer =
      deadline === undefined
        ? undefined
        : setTimeout(() => {
            protocolDeadline = undefined
            protocolTimer = undefined
            relay.sweep()
          }, Math.max(0, Math.ceil(deadline - performance.now())))
  }
  const closeLeg = (connectionID: string, code: number | undefined, reason: string) => {
    const leg = legs.get(connectionID)
    if (!leg) return
    legs.delete(connectionID)
    if (code !== undefined) for (const message of leg.carrier.close(code, reason)) leg.transmit(message)
    leg.hangUp(code, reason)
  }
  const relay = createRelay({
    now: () => Date.now(),
    monotonic: () => performance.now(),
    newID: () => crypto.randomUUID(),
    scheduleProtocol: armProtocolTimer,
    send: (connectionID, bytes) => transmit(connectionID, legs.get(connectionID)?.carrier.send(bytes) ?? []),
    sendTrack: (connectionID, requestID, bytes, sendOptions) => {
      const leg = legs.get(connectionID)
      if (!leg || leg.carrier.ended) return false
      transmit(connectionID, leg.carrier.sendOnTrack(requestID, bytes, sendOptions))
      return true
    },
    subscribeTrack: (connectionID, track) => {
      const leg = legs.get(connectionID)
      if (!leg || leg.carrier.ended) return undefined
      const subscribed = leg.carrier.subscribe(track, true)
      transmit(connectionID, subscribed.send)
      return subscribed.requestID
    },
    unsubscribeTrack: (connectionID, requestID) =>
      transmit(connectionID, legs.get(connectionID)?.carrier.unsubscribe(requestID) ?? []),
    acceptTrack: (connectionID, requestID, priority) =>
      transmit(connectionID, legs.get(connectionID)?.carrier.acceptSubscribe(requestID, priority) ?? []),
    rejectTrack: (connectionID, requestID, code, reason) =>
      transmit(connectionID, legs.get(connectionID)?.carrier.rejectSubscribe(requestID, code, reason) ?? []),
    publishDone: (connectionID, requestID, code, reason) =>
      transmit(connectionID, legs.get(connectionID)?.carrier.publishDone(requestID, code, reason) ?? []),
    resetSubgroup: (connectionID, requestID, subgroup, code) =>
      transmit(connectionID, legs.get(connectionID)?.carrier.resetSubgroup(requestID, subgroup, code) ?? []),
    finishSubgroup: (connectionID, requestID, subgroup) =>
      transmit(connectionID, legs.get(connectionID)?.carrier.finishSubgroup(requestID, subgroup) ?? []),
    trackPendingBytes: (connectionID, requestID) => legs.get(connectionID)?.carrier.trackQueuedBytes(requestID) ?? 0,
    close: (connectionID, code, reason) => {
      const role = legs.get(connectionID)?.identity.role
      if (role) closes.push({ role, code, reason })
      closeLeg(connectionID, code, reason)
    },
    notices: options.notices ?? createNoticeStore(createNoticeStorage(new Database(":memory:"))),
    authorizeClientCommand: async () => ({ ok: true, ownerID }),
    authorizeAgentCommand: async () => ({ ok: true, ownerID }),
    loadOfflineCheck: async () => undefined,
    saveOfflineCheck: async () => undefined,
    notifyPush: options.notifyPush,
  })

  const handle = async (connectionID: string, message: Uint8Array | string) => {
    const leg = legs.get(connectionID)
    if (!leg) return
    const identity = leg.identity
    try {
      const received: MoqReceiveResult =
        typeof message === "string"
          ? { send: [], frames: [], trackFrames: [], events: [], ready: leg.carrier.ready, failure: "protocol" }
          : leg.carrier.receive(message)
      for (const bytes of received.send) leg.transmit(bytes)
      if (received.ready && received.mode) relay.setPeerMode(connectionID, received.mode)
      const frames = identity.role === "client" ? received.frames.map((bytes) => decodeStrict(FrameSchema, bytes)) : []
      for (const frame of frames)
        if (frame.ledger === LedgerClass.NORMAL && frame.body.case !== "hello") clientFrames.push(performance.now())
      const held = frames.flatMap((frame) => {
        const body = frame.body
        return body.case === "request"
          ? holds.filter((hold) => hold.operationID === body.value.operationId).map((hold) => hold.release)
          : []
      })
      const handed = leg.handed.then(() => Promise.all(held)).then(() => undefined)
      leg.handed = handed
      await handed
      const cancelled = new Set(
        received.events.filter((event) => event.type === "unsubscribe").map((event) => event.requestID),
      )
      const replies = received.events.filter((event) => event.type === "subscribeOk" || event.type === "subscribeError")
      const others = received.events.filter(
        (event) =>
          event.type !== "subscribeOk" &&
          event.type !== "subscribeError" &&
          !(event.type === "subscribe" && cancelled.has(event.requestID)),
      )
      await Promise.all([
        ...received.frames.map((frame) =>
          identity.role === "agent"
            ? relay.handleAgentMessage(connectionID, frame.slice().buffer)
            : relay.handleClientMessage(connectionID, frame.slice().buffer),
        ),
        ...replies.map((event) => relay.handleTrackEvent(connectionID, event)),
        ...received.trackFrames.map((frame) => relay.handleTrackFrame(connectionID, frame)),
        ...others.map((event) => relay.handleTrackEvent(connectionID, event)),
      ])
      if (received.failure)
        relay.fail(connectionID, received.failure === "limit" ? FailureCategory.LIMIT : FailureCategory.MALFORMED)
      else if (received.close) {
        closeLeg(connectionID, received.close.code, received.close.reason)
        if (identity.role === "agent") await relay.agentClosed(identity, received.close.code ?? 1005)
        else relay.detach(connectionID, received.close.code ?? 1005)
      }
    } catch (error) {
      failures.push(error)
      closes.push({ role: identity.role, code: 1012, reason: "EPOCH:message-failed" })
      closeLeg(connectionID, 1012, "EPOCH:message-failed")
      relay.detach(connectionID)
    }
  }
  /** Resolves once the core has handled the message; its push deliveries settle afterwards, as in the adapter. */
  const receive = (connectionID: string, message: Uint8Array | string) => {
    const handled = handle(connectionID, message)
    void handled.then(async () => {
      await relay.settleDeliveries()
      armProtocolTimer()
    })
    return handled
  }

  const agentRequests: RelayRequestView[] = []
  const answered = async (request: RelayRequestView, dispatch: Dispatch) => {
    const value = await options.answer(request)
    if (value === "silent" || agent.cancelled.has(dispatch.requestID) || agent.connection.state === "closed") return
    if (request.operation === "session.log.read") {
      agent.result(dispatch, logReadResult(value, request.input))
      return
    }
    if (request.operation !== "session.log") {
      agent.result(dispatch, fixtureResult(request.operation, value, request.sessionID))
      return
    }
    const events = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
    const subscription = `log-${dispatch.requestID}`
    agent.result(dispatch, { subscription_id: subscription })
    agent.log(
      request.sessionID!,
      subscription,
      Array.isArray(events) ? events : [],
      typeof request.input?.after === "number" ? request.input.after : 0,
    )
  }
  const agent = createAgentPeer(
    () => performance.now(),
    (request, dispatch) => {
      agentRequests.push(request)
      void answered(request, dispatch).catch((error: unknown) => failures.push(error))
    },
  )
  const agentIdentity: RelayConnection = {
    connectionID: "agent",
    role: "agent",
    ownerID,
    deviceID,
    browserSessionID: "agent",
    credentialExpiresAt,
  }
  const agentCarrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.SERVER_FRAME_BYTES, mode: "auto" })
  legs.set("agent", {
    identity: agentIdentity,
    carrier: agentCarrier,
    handed: Promise.resolve(),
    transmit: (message) => {
      const copy = message.slice().buffer
      queueMicrotask(() => agent.accept(copy))
    },
    hangUp: (code, reason) => queueMicrotask(() => agent.close(code, reason)),
  })
  agent.message = (data) => {
    const bytes = typeof data === "string" ? data : new Uint8Array(data)
    const delivery = Promise.resolve().then(() => receive("agent", bytes))
    agentInbound.add(delivery)
    void delivery.finally(() => agentInbound.delete(delivery))
  }
  transmit("agent", agentCarrier.start())
  await relay.attach(agentIdentity)
  agent.open()
  await waitFor(() => agent.connection.state === "established" || failures.length > 0, 5_000)
  if (failures.length > 0) throw failures[0]
  const agentTick = setInterval(() => {
    if (agent.connection.state === "closed") return
    const closed = agent.connection.advance(performance.now()).find((decision) => decision.type === "closed")
    if (closed) failures.push(new Error(`Fixture agent closed: ${closed.category}`))
    agent.flush()
  }, 25)

  const server = Bun.serve<{ readonly id: string; readonly browser: string }>({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request, self) {
      const url = new URL(request.url)
      if (url.pathname === "/api/me")
        return Response.json({
          user: { id: ownerID },
          session: { expiresAt: credentialExpiresAt },
          devices: [{ id: deviceID, name: "Test machine", status: "active", online: true, createdAt: 1 }],
        })
      if (url.pathname !== RemoteWebSocketPath.client) return new Response("Not found", { status: 404 })
      if (request.headers.get("sec-websocket-protocol") !== MOQ_SUBPROTOCOL)
        return new Response("The MoQ subprotocol is required", { status: 400 })
      const data = { id: crypto.randomUUID(), browser: url.searchParams.get("browser") ?? "browser_test" }
      if (self.upgrade(request, { data, headers: { "Sec-WebSocket-Protocol": MOQ_SUBPROTOCOL } })) return undefined
      return new Response("WebSocket upgrade required", { status: 426 })
    },
    websocket: {
      async open(socket) {
        const identity: RelayConnection = {
          connectionID: socket.data.id,
          role: "client",
          ownerID,
          deviceID,
          browserSessionID: socket.data.browser,
          credentialExpiresAt,
        }
        const carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES, mode: "auto" })
        legs.set(identity.connectionID, {
          identity,
          carrier,
          handed: Promise.resolve(),
          transmit: (message) => {
            if (socket.readyState === 1) socket.send(message)
          },
          hangUp: (code, reason) => socket.close(code, reason),
        })
        transmit(identity.connectionID, carrier.start())
        await relay.attach(identity)
        armProtocolTimer()
      },
      message(socket, raw) {
        return receive(socket.data.id, typeof raw === "string" ? raw : new Uint8Array(raw))
      },
      close(socket, code) {
        legs.delete(socket.data.id)
        relay.detach(socket.data.id, code)
        armProtocolTimer()
      },
    },
  })

  const settleAgent = async () => {
    while (agentInbound.size) await Promise.all(agentInbound)
  }
  return {
    relay,
    agent,
    agentRequests,
    closes,
    failures,
    clientFrames,
    httpURL: `http://127.0.0.1:${server.port}`,
    wsURL: (browser?: string) =>
      `ws://127.0.0.1:${server.port}${RemoteWebSocketPath.client}${browser === undefined ? "" : `?browser=${encodeURIComponent(browser)}`}`,
    /** Sends one Control frame from the runtime connector and resolves once the relay core has handled it. */
    control: async (kind: ControlKind) => {
      agent.control(kind)
      await settleAgent()
    },
    status: async (running: readonly string[], attention: readonly string[]) => {
      agent.control({ case: "status", value: { running: [...running], attention: [...attention] } })
      await settleAgent()
    },
    invalidate: async () => {
      agent.control({ case: "inventoryInvalidated", value: {} })
      await settleAgent()
    },
    /** Holds every browser Frame from the first request for `operation` onward until the release runs. */
    hold: (operation: string) => {
      const operationID = remotePayloadCodecs.get(operation)!.operation.operationId
      const gate = Promise.withResolvers<void>()
      const hold = { operationID, release: gate.promise }
      holds.push(hold)
      return () => {
        holds.splice(holds.indexOf(hold), 1)
        gate.resolve()
      }
    },
    /** Ends every browser leg as a transport loss, without a v5 close. */
    drop: () => {
      for (const leg of legs.values()) if (leg.identity.role === "client") leg.hangUp(1012, "Connection interrupted")
    },
    stop: async () => {
      open = false
      clearInterval(agentTick)
      if (protocolTimer !== undefined) clearTimeout(protocolTimer)
      await server.stop(true)
    },
  }
}

/** The largest number of Normal-ledger Frames, Hello excluded, the relay received from browsers in any one rate window. */
export function peakClientRate(arrivals: readonly number[]) {
  const windowMs: number = WireLimit.RATE_WINDOW_MS
  return arrivals.reduce(
    (peak, at, index) => Math.max(peak, arrivals.slice(index).filter((other) => other - at < windowMs).length),
    0,
  )
}
