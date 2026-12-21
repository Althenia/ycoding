import { FailureCategory, WireLimit } from "../../../../apps/shared/src/protocol/v5"
import { RemoteWebSocketPath } from "../../../../apps/shared/src/remote/index"
import {
  MOQ_SUBPROTOCOL,
  MoqCarrier,
  type MoqCarrierState,
  type MoqReceiveResult,
} from "../../../../apps/shared/src/protocol/v5/moq"
import { randomToken } from "../auth/crypto"
import type { AuthService } from "../auth/service"
import {
  createRelay,
  type DeviceSnapshot,
  type PeerSnapshot,
  type RelayAuthority,
  type RelayConnection,
  type RelayDeps,
} from "./binary-core"
import { createMoqAttachmentWire, moqAttachmentProtocol } from "./moq-attachment-wire"

export const jsonRelaySocketTag = "v4"
export const binaryRelaySocketTag = "v5"
export const moqAttachmentSocketTag = "v5-moq-attachment"

type RelayDelivery = Pick<RelayDeps, "notices" | "loadOfflineCheck" | "saveOfflineCheck" | "notifyPush" | "quota">
type RelayState = { identity: RelayConnection; generation?: number; device?: DeviceSnapshot; peer?: PeerSnapshot }
type Attachment = RelayState & { carrier: MoqCarrierState }

const persistRetryMs = 1_000
/** Workerd rejects a `serializeAttachment` value whose V8 serialization exceeds 16 KiB. */
export const attachmentLimitBytes = 16_384
/**
 * Delay between a carrier's QMux close and the WebSocket close. A peer that reads the WebSocket close in the
 * same tick as the QMux close can lose the v5 code, so the WebSocket closes after the peer has read it.
 */
export const closeDelayMs = 250

export class BinaryRelayAdapter {
  #relay: ReturnType<typeof createRelay>
  readonly #attached = new Map<string, RelayConnection>()
  readonly #carriers = new Map<string, MoqCarrier>()
  readonly #saved = new Map<string, RelayState>()
  readonly #closing = new WeakSet<WebSocket>()
  readonly #losing = new Set<string>()
  readonly #attachments = new Map<string, { wire: ReturnType<typeof createMoqAttachmentWire>; abort: AbortController }>()
  readonly #dirty = new Set<string>()
  #deferPersist = 0
  #settlePending = false
  #protocolTimer?: ReturnType<typeof setTimeout>
  #protocolDeadline?: number
  #alarmAt?: number | null
  #closeEpoch = 0
  #generation = 0
  #resumable?: boolean

  constructor(
    private readonly ctx: DurableObjectState,
    private readonly namespace: DurableObjectNamespace,
    private readonly service: AuthService,
    private readonly delivery: RelayDelivery,
  ) {
    this.#relay = this.#createRelay()
    this.ctx.setWebSocketAutoResponse()
    const restored = this.#resume()
    const sockets = new Set(restored.values())
    for (const socket of this.#v5Sockets()) {
      if (sockets.has(socket)) continue
      const identity = readAttachment(socket)?.identity
      if (identity && !this.#matchesDevice(identity.ownerID, identity.deviceID)) continue
      closeSocket(socket, 1012, "EPOCH:relay-restarted")
    }
    for (const socket of this.ctx.getWebSockets(moqAttachmentSocketTag))
      if (!sockets.has(socket)) closeSocket(socket, 1012, "EPOCH:relay-restarted")
    for (const [connectionID, socket] of restored)
      if (!this.#carriers.has(connectionID)) this.#failSocket(socket, connectionID, "carrier-restore-failed")
    this.#armProtocolTimer()
  }

  #createRelay(): ReturnType<typeof createRelay> {
    const { delivery, service } = this
    return createRelay({
      ...delivery,
      now: () => Date.now(),
      monotonic: () => performance.now(),
      scheduleProtocol: () => this.#settle(),
      newID: () => randomToken(24),
      diagnostic: (record) => console.info(JSON.stringify({ component: "relay-v5", ...record })),
      send: (connectionID, bytes) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) {
          this.#lost(connectionID)
          return
        }
        // The carrier queues Frames until its subscription is accepted; handing a Frame to it is not consumption.
        this.#transmit(socket, connectionID, carrier.send(bytes))
      },
      sendTrack: (connectionID, requestID, bytes, options) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier || carrier.ended) {
          this.#lost(connectionID)
          return false
        }
        return this.#transmit(socket, connectionID, carrier.sendOnTrack(requestID, bytes, options))
      },
      subscribeTrack: (connectionID, track) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier || carrier.ended) return undefined
        const subscribed = carrier.subscribe(track, !track.startsWith("voice/"))
        return this.#transmit(socket, connectionID, subscribed.send) ? subscribed.requestID : undefined
      },
      unsubscribeTrack: (connectionID, requestID) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) return
        this.#transmit(socket, connectionID, carrier.unsubscribe(requestID))
      },
      acceptTrack: (connectionID, requestID, priority) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) return
        this.#transmit(socket, connectionID, carrier.acceptSubscribe(requestID, priority))
      },
      rejectTrack: (connectionID, requestID, code, reason) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) return
        this.#transmit(socket, connectionID, carrier.rejectSubscribe(requestID, code, reason))
      },
      publishDone: (connectionID, requestID, code, reason) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) return
        this.#transmit(socket, connectionID, carrier.publishDone(requestID, code, reason))
      },
      resetSubgroup: (connectionID, requestID, subgroup, code) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) return
        this.#transmit(socket, connectionID, carrier.resetSubgroup(requestID, subgroup, code))
      },
      finishSubgroup: (connectionID, requestID, subgroup) => {
        const socket = this.#socketFor(connectionID)
        const carrier = this.#carriers.get(connectionID)
        if (socket?.readyState !== WebSocket.OPEN || !carrier) return
        this.#transmit(socket, connectionID, carrier.finishSubgroup(requestID, subgroup))
      },
      trackPendingBytes: (connectionID, requestID) => {
        const carrier = this.#carriers.get(connectionID)
        return carrier ? carrier.trackQueuedBytes(requestID) : 0
      },
      close: (connectionID, code, reason) => {
        const socket = this.#socketFor(connectionID)
        if (socket) this.#close(socket, connectionID, code, reason)
      },
      authorizeClientCommand: async (sessionID, deviceID) =>
        toAuthority(await service.authorizeClientCommand(sessionID, deviceID)),
      authorizeAgentCommand: async (deviceID) => toAuthority(await service.authorizeAgentCommand(deviceID)),
    })
  }

  #resume(): Map<string, WebSocket> {
    const saved = this.#v5Sockets()
      .map((socket) => ({ socket, attachment: readAttachment(socket) }))
      .filter(({ attachment }) => attachment !== undefined && this.#matchesDevice(attachment.identity.ownerID, attachment.identity.deviceID))
    const latest = saved.reduce<Attachment | undefined>((best, { attachment }) => {
      if (!attachment?.device) return best
      if (!best) return attachment
      return (attachment.generation ?? -1) > (best.generation ?? -1) ? attachment : best
    }, undefined)
    const device = latest?.device
    if (!device) return new Map()
    const restored = saved.flatMap(({ socket, attachment }) =>
      attachment?.peer && attachment.generation === latest.generation && device.peers.includes(attachment.identity.connectionID)
        ? [{ socket, identity: attachment.identity, peer: attachment.peer, carrier: attachment.carrier }]
        : [],
    )
    if (restored.length !== device.peers.length) return new Map()
    try {
      this.#relay.resume(device, restored)
    } catch (error) {
      console.error("v5 relay snapshot could not be restored", error)
      this.#relay = this.#createRelay()
      return new Map()
    }
    for (const entry of restored) {
      this.#attached.set(entry.identity.connectionID, entry.identity)
      this.#saved.set(entry.identity.connectionID, { identity: entry.identity, generation: latest.generation, device, peer: entry.peer })
      // A carrier that cannot continue (pending partial input or inconsistent state) closes its socket with 1012.
      const carrier = restoreCarrier(entry.carrier, entry.identity.role)
      if (carrier) this.#carriers.set(entry.identity.connectionID, carrier)
    }
    this.#generation = latest.generation ?? 0
    this.#resumable = true
    return new Map(restored.map((entry) => [entry.identity.connectionID, entry.socket]))
  }

  async fetch(request: Request): Promise<Response> {
    const { pathname } = new URL(request.url)
    if (pathname.startsWith("/_ycoding/")) return this.#internal(pathname, request)
    if (pathname !== RemoteWebSocketPath.agent && pathname !== RemoteWebSocketPath.client)
      return new Response("Not found", { status: 404 })
    const trusted = trustedConnection(request)
    if (
      !trusted ||
      request.headers.get("x-ycoding-protocol") !== "5" ||
      pathname !== RemoteWebSocketPath[trusted.role] ||
      !this.#matchesDevice(trusted.ownerID, trusted.deviceID)
    ) return new Response("Invalid relay connection", { status: 400 })
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket")
      return new Response("WebSocket upgrade required", { status: 426 })
    if (request.headers.get("sec-websocket-protocol") !== MOQ_SUBPROTOCOL)
      return new Response("The MoQ subprotocol is required", { status: 400 })

    const pair = new WebSocketPair()
    const identity = { ...trusted, connectionID: crypto.randomUUID() }
    const carrier = MoqCarrier.create({
      side: "responder",
      maxIncomingFrameBytes: incomingFrameBytes(identity.role),
      mode: "auto",
    })
    const closeEpoch = this.#closeEpoch
    pair[1].serializeAttachment({ identity, carrier: carrier.snapshot() } satisfies Attachment)
    this.ctx.acceptWebSocket(pair[1], [binaryRelaySocketTag, identity.role, identity.connectionID])
    this.#attached.set(identity.connectionID, identity)
    this.#carriers.set(identity.connectionID, carrier)
    this.#saved.set(identity.connectionID, { identity })
    this.#beginBatch()
    try {
      if (!this.#transmit(pair[1], identity.connectionID, carrier.start())) throw new Error("Relay transport failed during upgrade")
      if (identity.role === "agent") {
        for (const prior of this.#attached.values()) {
          if (prior.role !== "agent" || prior === identity) continue
          if (this.#socketFor(prior.connectionID)?.readyState !== WebSocket.OPEN) await this.#closed(prior, 1006)
        }
      }
      await this.#relay.attach(identity)
      if (this.#closeEpoch !== closeEpoch) {
        this.#evictSocket(pair[1], identity.connectionID, 4403, "DIRECTION:device-closed")
        closeSocket(pair[1], 4403, "DIRECTION:device-closed")
        this.#settle()
        await this.#armAlarm()
        return new Response("Device is no longer authorized", { status: 401 })
      }
      this.#settle()
      await this.#armAlarm()
    } catch (error) {
      this.#failSocket(pair[1], identity.connectionID, "attach-failed")
      throw error
    } finally {
      this.#endBatch()
    }
    return new Response(null, { status: 101, webSocket: pair[0], headers: { "sec-websocket-protocol": MOQ_SUBPROTOCOL } })
  }

  async webSocketMessage(socket: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (this.ctx.getWebSockets(jsonRelaySocketTag).includes(socket)) return
    const attachment = this.#attachmentID(socket)
    if (attachment !== undefined) {
      const transfer = this.#attachments.get(attachment)
      if (transfer) transfer.wire.receive(message)
      else closeSocket(socket, 1012, "EPOCH:transfer-missing")
      return
    }
    if (this.#closing.has(socket)) return
    const identity = this.#identity(socket)
    const carrier = identity && this.#carriers.get(identity.connectionID)
    if (!identity || !carrier) {
      closeSocket(socket, 1012, "EPOCH:carrier-missing")
      return
    }
    const connectionID = identity.connectionID
    this.#beginBatch()
    try {
      const received: MoqReceiveResult = typeof message === "string"
        ? { send: [], frames: [], trackFrames: [], events: [], ready: carrier.ready, failure: "protocol" }
        : carrier.receive(new Uint8Array(message))
      if (!this.#transmit(socket, connectionID, received.send)) return
      if (received.ready && received.mode) this.#relay.setPeerMode(connectionID, received.mode)
      const cancelledSubscribes = new Set(
        received.events.filter((event) => event.type === "unsubscribe").map((event) => event.requestID),
      )
      const replies = received.events.filter((event) => event.type === "subscribeOk" || event.type === "subscribeError")
      const others = received.events.filter(
        (event) =>
          event.type !== "subscribeOk" &&
          event.type !== "subscribeError" &&
          !(event.type === "subscribe" && cancelledSubscribes.has(event.requestID)),
      )
      const handled = this.#attached.has(connectionID)
        ? [
            ...received.frames.map((frame) =>
              identity.role === "agent"
                ? this.#relay.handleAgentMessage(connectionID, frame.slice().buffer)
                : this.#relay.handleClientMessage(connectionID, frame.slice().buffer),
            ),
            ...replies.map((event) => this.#relay.handleTrackEvent(connectionID, event)),
            ...received.trackFrames.map((trackFrame) => this.#relay.handleTrackFrame(connectionID, trackFrame)),
            ...others.map((event) => this.#relay.handleTrackEvent(connectionID, event)),
          ]
        : []
      await Promise.all(handled)
      if (received.failure)
        this.#relay.fail(connectionID, received.failure === "limit" ? FailureCategory.LIMIT : FailureCategory.MALFORMED)
      else if (received.close) {
        if (received.close.code === undefined) closeSocket(socket, undefined, received.close.reason)
        else this.#close(socket, connectionID, received.close.code, received.close.reason)
        await this.#closed(identity, received.close.code ?? 1005)
      }
    } catch {
      this.#failSocket(socket, connectionID, "message-failed")
    } finally {
      try {
        await this.#armAlarm()
        await this.#relay.settleDeliveries()
      } finally {
        this.#settle()
        this.#endBatch()
      }
    }
  }

  async webSocketClose(socket: WebSocket, code = 1005): Promise<void> {
    if (this.ctx.getWebSockets(jsonRelaySocketTag).includes(socket)) return
    const attachment = this.#attachmentID(socket)
    if (attachment !== undefined) {
      const transfer = this.#attachments.get(attachment)
      if (transfer) {
        this.#attachments.delete(attachment)
        if (!transfer.wire.finished) transfer.abort.abort()
        transfer.wire.close()
        this.#settle()
        await this.#armAlarm()
      }
      return
    }
    const identity = this.#identity(socket)
    if (!identity) return
    await this.#closed(identity, code)
    this.#settle()
    await this.#armAlarm()
  }

  async #closed(identity: RelayConnection, code: number): Promise<void> {
    if (!this.#attached.delete(identity.connectionID)) return
    this.#carriers.delete(identity.connectionID)
    this.#saved.delete(identity.connectionID)
    this.#dirty.delete(identity.connectionID)
    if (identity.role === "agent") await this.#relay.agentClosed(identity, code)
    else this.#relay.detach(identity.connectionID, code)
  }

  async alarm(): Promise<void> {
    this.#alarmAt = undefined
    this.#beginBatch()
    try {
      this.#relay.sweep()
      await this.#relay.confirmOffline()
      await this.#armAlarm()
      await this.#relay.settleDeliveries()
      this.#settle()
    } finally {
      this.#endBatch()
    }
  }

  async #internal(pathname: string, request: Request): Promise<Response> {
    if (request.headers.get("x-ycoding-internal") !== "1") return new Response("Not found", { status: 404 })
    switch (pathname) {
      case "/_ycoding/v5/presence": {
        const online = await this.#relay.online()
        this.#settle()
        await this.#armAlarm()
        return Response.json({ online }, { headers: { "cache-control": "no-store" } })
      }
      case "/_ycoding/v5/moq-attachment":
        return this.#attachMoq(request)
      case "/_ycoding/v5/stream-message":
      case "/_ycoding/v5/stream-attachment": {
        const owner = request.headers.get("x-ycoding-owner")
        const device = request.headers.get("x-ycoding-device")
        if (!owner || !device || !this.#matchesDevice(owner, device))
          return new Response("Invalid stream target", { status: 400 })
        const response = await this.#relay.readContent(request, pathname === "/_ycoding/v5/stream-message")
        await this.#armAlarm()
        if (response.status !== 200) return response
        const length = response.headers.get("content-length")
        if (!response.body || length === null || !/^[0-9]+$/.test(length)) {
          await response.body?.cancel()
          throw new Error("HTTP bulk declaration is missing or invalid")
        }
        const fixed = new FixedLengthStream(BigInt(length))
        this.ctx.waitUntil(response.body.pipeTo(fixed.writable))
        const headers = new Headers(response.headers)
        headers.set("content-encoding", "identity")
        headers.set("cache-control", "no-store, no-transform")
        return new Response(fixed.readable, { status: response.status, headers, encodeBody: "manual" })
      }
      case "/_ycoding/v5/close-device":
        if (!this.#matchesTargetHeaders(request)) return new Response("Invalid relay target", { status: 400 })
        this.#closeEpoch += 1
        this.#relay.closeDevice()
        for (const socket of this.#v5Sockets()) {
          const identity = readAttachment(socket)?.identity
          if (!identity || !this.#matchesDevice(identity.ownerID, identity.deviceID)) continue
          this.#evictSocket(socket, identity.connectionID, 4403, "DIRECTION:device-closed")
        }
        for (const [id, transfer] of Array.from(this.#attachments)) {
          this.#attachments.delete(id)
          if (!transfer.wire.finished) transfer.abort.abort()
          transfer.wire.close()
        }
        this.#settle()
        this.delivery.notices.clear()
        break
      case "/_ycoding/v5/revoke-session": {
        if (!this.#matchesTargetHeaders(request)) return new Response("Invalid relay target", { status: 400 })
        const sessionID = request.headers.get("x-ycoding-target-session")
        if (sessionID) await this.#relay.revokeSession(sessionID)
        break
      }
      case "/_ycoding/v5/renew-agent": {
        const owner = request.headers.get("x-ycoding-owner")
        const device = request.headers.get("x-ycoding-device")
        const expiresAt = Number(request.headers.get("x-ycoding-credential-expires-at"))
        if (
          !owner ||
          !device ||
          !this.namespace.idFromName(`v5:${owner}:${device}`).equals(this.ctx.id) ||
          !Number.isSafeInteger(expiresAt) ||
          expiresAt <= 0
        )
          return new Response("Invalid agent renewal", { status: 400 })
        const updated = this.#relay.renewAgent(expiresAt)
        if (updated) {
          this.#attached.set(updated.connectionID, updated)
          const saved = this.#saved.get(updated.connectionID)
          if (saved) this.#saved.set(updated.connectionID, { ...saved, identity: updated })
        }
        break
      }
      default:
        return new Response("Not found", { status: 404 })
    }
    this.#settle()
    await this.#armAlarm()
    return new Response(null, { status: 204 })
  }

  async #attachMoq(request: Request): Promise<Response> {
    const owner = request.headers.get("x-ycoding-owner")
    const device = request.headers.get("x-ycoding-device")
    const track = request.headers.get("x-ycoding-transfer-id")
    if (request.method !== "GET" || !owner || !device || !track || !this.namespace.idFromName(`v5:${owner}:${device}`).equals(this.ctx.id) ||
      request.headers.get("upgrade")?.toLowerCase() !== "websocket" ||
      request.headers.get("sec-websocket-protocol") !== moqAttachmentProtocol)
      return new Response("Invalid attachment upgrade", { status: 400 })

    const pair = new WebSocketPair()
    const abort = new AbortController()
    const response = await this.#relay.readContent(new Request(request, { signal: abort.signal }), false,
      () => closeSocket(pair[1], 1012, "TRANSFER:read-failed"))
    if (response.status !== 200) return response
    const body = response.body!
    const id = crypto.randomUUID()
    const wire = createMoqAttachmentWire({ socket: pair[1], namespace: "ycoding/attachment", track, open: () => Promise.resolve(body) })
    try {
      pair[1].serializeAttachment(id)
      this.ctx.acceptWebSocket(pair[1], [moqAttachmentSocketTag])
      this.#attachments.set(id, { wire, abort })
      this.#settle()
      wire.start()
      return new Response(null, { status: 101, webSocket: pair[0], headers: { "sec-websocket-protocol": moqAttachmentProtocol } })
    } catch (error) {
      this.#attachments.delete(id)
      abort.abort()
      wire.close()
      closeSocket(pair[1], 1012, "TRANSFER:open-failed")
      throw error
    }
  }

  #attachmentID(socket: WebSocket): string | undefined {
    const attachment: unknown = socket.deserializeAttachment()
    return typeof attachment === "string" ? attachment : undefined
  }

  #identity(socket: WebSocket): RelayConnection | undefined {
    const connectionID = readAttachment(socket)?.identity.connectionID
    return connectionID === undefined ? undefined : this.#attached.get(connectionID)
  }

  #matchesDevice(ownerID: string, deviceID: string): boolean {
    return this.namespace.idFromName(`v5:${ownerID}:${deviceID}`).equals(this.ctx.id)
  }

  #matchesTargetHeaders(request: Request): boolean {
    if (this.ctx.id.name !== undefined && !this.ctx.id.name.startsWith("v5:")) return false
    const owner = request.headers.get("x-ycoding-owner")
    const device = request.headers.get("x-ycoding-device")
    if (owner === null && device === null) return true
    return owner !== null && owner.length > 0 && device !== null && device.length > 0 && this.#matchesDevice(owner, device)
  }

  #v5Sockets(): WebSocket[] {
    const excluded = new Set(this.ctx.getWebSockets(jsonRelaySocketTag))
    return this.ctx.getWebSockets(binaryRelaySocketTag).filter((socket) => !excluded.has(socket))
  }

  #socketFor(connectionID: string): WebSocket | undefined {
    const allowed = new Set(this.#v5Sockets())
    for (const socket of this.ctx.getWebSockets(connectionID)) {
      if (!allowed.has(socket)) continue
      const identity = readAttachment(socket)?.identity
      if (identity?.connectionID === connectionID && this.#matchesDevice(identity.ownerID, identity.deviceID)) return socket
    }
    return undefined
  }

  /**
   * A socket leaves `getWebSockets` before Workerd runs its close event. A Frame for that peer settles it as a
   * lost transport on its own turn; it never faults the handler whose message produced the Frame.
   */
  #lost(connectionID: string): void {
    const identity = this.#attached.get(connectionID)
    if (!identity || this.#losing.has(connectionID)) return
    this.#losing.add(connectionID)
    this.#carriers.delete(connectionID)
    this.ctx.waitUntil(
      Promise.resolve().then(async () => {
        try {
          await this.#closed(identity, 1006)
          this.#settle()
          await this.#armAlarm()
        } finally {
          this.#losing.delete(connectionID)
        }
      }),
    )
  }

  #failSocket(socket: WebSocket, connectionID: string, stage: string): void {
    this.#evictSocket(socket, connectionID, 1012, `EPOCH:${stage}`)
  }

  #evictSocket(socket: WebSocket, connectionID: string, code: number, reason: string, detachCode?: number): void {
    this.#close(socket, connectionID, code, reason)
    this.#attached.delete(connectionID)
    this.#carriers.delete(connectionID)
    this.#saved.delete(connectionID)
    this.#dirty.delete(connectionID)
    this.#relay.detach(connectionID, detachCode)
  }

  /** Sends the carrier's QMux close for a v5 close code, then closes the WebSocket with that code. */
  #close(socket: WebSocket, connectionID: string, code: number, reason: string): void {
    if (this.#closing.has(socket)) return
    const carrier = this.#carriers.get(connectionID)
    if (!carrier || socket.readyState !== WebSocket.OPEN) {
      closeSocket(socket, code, reason)
      return
    }
    this.#closing.add(socket)
    try {
      this.#transmit(socket, connectionID, carrier.close(code, reason))
    } finally {
      this.#carriers.delete(connectionID)
      this.ctx.waitUntil(
        new Promise<void>((resolve) => {
          setTimeout(() => {
            closeSocket(socket, code, reason)
            resolve()
          }, closeDelayMs)
        }),
      )
    }
  }

  #transmit(socket: WebSocket, connectionID: string, messages: readonly Uint8Array[]): boolean {
    try {
      for (const message of messages) socket.send(message)
    } catch {
      this.#lost(connectionID)
      if (!this.#closing.has(socket)) {
        this.#closing.add(socket)
        try {
          closeSocket(socket, 1012, "EPOCH:socket-send-failed")
        } catch {
          return false
        }
      }
      return false
    }
    if (!messages.length || this.#closing.has(socket)) return true
    if (this.#deferPersist > 0) this.#dirty.add(connectionID)
    else this.#store(socket, connectionID)
    return true
  }

  #beginBatch(): void {
    this.#deferPersist += 1
  }

  #endBatch(): void {
    this.#deferPersist = Math.max(0, this.#deferPersist - 1)
    if (this.#deferPersist > 0) return
    if (this.#settlePending) {
      this.#settlePending = false
      this.#settle()
      return
    }
    if (!this.#dirty.size) return
    const dirty = [...this.#dirty]
    this.#dirty.clear()
    for (const connectionID of dirty) {
      const socket = this.#socketFor(connectionID)
      if (socket?.readyState === WebSocket.OPEN) this.#store(socket, connectionID)
    }
  }

  /**
   * Rewrites one socket's attachment with its current carrier state and returns whether `state` fit beside it.
   * Without room for the relay snapshot the socket keeps only its identity and carrier; without room for
   * those it fails closed.
   */
  #store(socket: WebSocket, connectionID: string, state = this.#saved.get(connectionID)): boolean {
    const carrier = this.#carriers.get(connectionID)
    if (!carrier || !state) return false
    const snapshot = carrier.snapshot()
    for (const saved of state.peer ? [state, { identity: state.identity }] : [state]) {
      const attachment = { ...saved, carrier: snapshot } satisfies Attachment
      if (attachmentBytes(attachment) > attachmentLimitBytes) continue
      try {
        socket.serializeAttachment(attachment)
      } catch {
        continue
      }
      this.#saved.set(connectionID, saved)
      return saved === state
    }
    console.error("v5 carrier state exceeds the WebSocket attachment limit")
    this.#evictSocket(socket, connectionID, 1012, "LIMIT:carrier-state", 1012)
    return false
  }

  async #armAlarm(): Promise<void> {
    const deadline = await this.#relay.nextAlarm() ?? null
    this.#alarmAt ??= await this.ctx.storage.getAlarm()
    if (deadline === this.#alarmAt) return
    this.#alarmAt = deadline
    try {
      if (deadline === null) await this.ctx.storage.deleteAlarm()
      else await this.ctx.storage.setAlarm(deadline)
    } catch (error) {
      if (this.#alarmAt === deadline) this.#alarmAt = undefined
      throw error
    }
  }

  #settle(): void {
    if (this.#deferPersist > 0) {
      this.#settlePending = true
      return
    }
    this.#persist()
    this.#armProtocolTimer()
  }

  #persist(): void {
    this.#dirty.clear()
    const sockets = this.#v5Sockets()
      .filter((socket) => socket.readyState === WebSocket.OPEN)
      .flatMap((socket) => {
        const identity = this.#identity(socket)
        return identity && this.#matchesDevice(identity.ownerID, identity.deviceID) ? [{ socket, identity }] : []
      })
    // A carrier with partial input, blocked output or Frames queued before the peer subscribed cannot be
    // restored, so it is in-progress work: the retry timer keeps the object awake until it drains.
    const pending = sockets.some(({ identity }) => this.#carriers.get(identity.connectionID)?.snapshot().pending)
    const snapshot = pending ? undefined : this.#relay.snapshot()
    if (snapshot) {
      const generation = ++this.#generation
      const stored = sockets.map(({ socket, identity }) => {
        const peer = snapshot.peers.find((entry) => entry.connectionID === identity.connectionID)
        const state = peer ? { identity, generation, device: snapshot.device, peer } : { identity }
        return this.#store(socket, identity.connectionID, state) || !peer
      })
      if (stored.every(Boolean)) {
        this.#resumable = true
        return
      }
      console.error("v5 relay snapshot exceeds the WebSocket attachment limit")
    }
    this.#resumable = false
    for (const { socket, identity } of sockets) this.#store(socket, identity.connectionID, { identity })
  }

  #armProtocolTimer(): void {
    let deadline = this.#relay.nextProtocolDeadline()
    if (this.#resumable === false) {
      const retry = performance.now() + persistRetryMs
      const pending = this.#protocolDeadline !== undefined && this.#protocolDeadline <= retry ? this.#protocolDeadline : retry
      deadline = Math.min(deadline ?? Infinity, pending)
    }
    if (deadline === this.#protocolDeadline) return
    if (this.#protocolTimer !== undefined) clearTimeout(this.#protocolTimer)
    this.#protocolDeadline = deadline
    this.#protocolTimer = deadline === undefined ? undefined : setTimeout(() => {
      this.#protocolDeadline = undefined
      this.#protocolTimer = undefined
      this.#relay.sweep()
      this.ctx.waitUntil(Promise.all([this.#armAlarm(), this.#relay.settleDeliveries()]))
    }, Math.max(0, Math.ceil(deadline - performance.now())))
  }
}

function readAttachment(socket: WebSocket): Attachment | undefined {
  const value: unknown = socket.deserializeAttachment()
  if (typeof value !== "object" || value === null || !("identity" in value)) return undefined
  const identity: unknown = value.identity
  if (
    typeof identity !== "object" || identity === null ||
    !("connectionID" in identity) || typeof identity.connectionID !== "string" ||
    !("ownerID" in identity) || typeof identity.ownerID !== "string" ||
    !("deviceID" in identity) || typeof identity.deviceID !== "string"
  ) return undefined
  return value as Attachment
}

function safeCloseCode(code: number): number {
  if (
    !Number.isInteger(code) ||
    code < 1000 ||
    code > 4999 ||
    code === 1004 ||
    code === 1005 ||
    code === 1006 ||
    code === 1015
  )
    return 1000
  return code
}

function clampCloseReason(reason: string): string {
  const bytes = new TextEncoder().encode(reason)
  if (bytes.byteLength <= 123) return reason
  let end = 123
  while (end > 0 && (bytes[end]! & 0xc0) === 0x80) end--
  return new TextDecoder().decode(bytes.subarray(0, end))
}

function closeSocket(socket: WebSocket, code: number | undefined, reason: string): void {
  if (socket.readyState !== WebSocket.OPEN && socket.readyState !== WebSocket.CLOSING) return
  if (code === undefined) {
    try {
      socket.close()
    } catch {
      return
    }
    return
  }
  const normalized = safeCloseCode(code)
  const clamped = clampCloseReason(reason)
  try {
    socket.close(normalized, clamped)
  } catch {
    try {
      socket.close(1000, clamped)
    } catch {
      try {
        socket.close()
      } catch {
        return
      }
    }
  }
}

function incomingFrameBytes(role: RelayConnection["role"]): number {
  return role === "agent" ? WireLimit.SERVER_FRAME_BYTES : WireLimit.CLIENT_FRAME_BYTES
}

function restoreCarrier(state: MoqCarrierState | undefined, role: RelayConnection["role"]): MoqCarrier | undefined {
  if (state === undefined) return undefined
  try {
    return MoqCarrier.restore(state, { maxIncomingFrameBytes: incomingFrameBytes(role) })
  } catch (error) {
    console.error("v5 carrier state could not be restored", error)
    return undefined
  }
}

/**
 * Upper bound of the V8 structured-clone bytes `serializeAttachment` stores for `value`: version header,
 * one tag per value, varint lengths, raw string and buffer bytes, and dense arrays and plain objects.
 */
export function attachmentBytes(value: unknown): number {
  return 2 + cloneBytes(value)
}

function cloneBytes(value: unknown): number {
  if (value === undefined || value === null || typeof value === "boolean") return 1
  if (typeof value === "number")
    return Number.isInteger(value) && Math.abs(value) < 2 ** 30 ? 1 + varintBytes(Math.abs(value) * 2) : 9
  if (typeof value === "bigint") {
    const bytes = value === 0n ? 0 : Math.ceil((value < 0n ? -value : value).toString(16).length / 16) * 8
    return 1 + varintBytes(bytes * 2) + bytes
  }
  if (typeof value === "string") {
    const bytes = /^[\u0000-\u00ff]*$/.test(value) ? value.length : value.length * 2 + 1
    return 1 + varintBytes(bytes) + bytes
  }
  if (ArrayBuffer.isView(value))
    return 1 + varintBytes(value.buffer.byteLength) + value.buffer.byteLength + 2 + varintBytes(value.byteOffset) +
      varintBytes(value.byteLength) + 1
  if (Array.isArray(value))
    return 1 + varintBytes(value.length) * 2 + 2 + value.reduce((sum: number, item: unknown) => sum + cloneBytes(item), 0)
  if (typeof value === "object") {
    const entries = Object.entries(value)
    return 2 + varintBytes(entries.length) + entries.reduce((sum, [key, item]) => sum + cloneBytes(key) + cloneBytes(item), 0)
  }
  throw new Error("Attachment value cannot be cloned")
}

function varintBytes(value: number): number {
  return value < 128 ? 1 : 1 + varintBytes(Math.floor(value / 128))
}

function trustedConnection(request: Request): Omit<RelayConnection, "connectionID"> | undefined {
  const role = request.headers.get("x-ycoding-role")
  const ownerID = request.headers.get("x-ycoding-owner")
  const deviceID = request.headers.get("x-ycoding-device")
  const browserSessionID = request.headers.get("x-ycoding-browser-session")
  const credentialExpiresAt = Number(request.headers.get("x-ycoding-credential-expires-at"))
  if (role !== "agent" && role !== "client") return undefined
  if (
    !ownerID || !deviceID || !browserSessionID ||
    [ownerID, deviceID, browserSessionID].some((id) => !/^[A-Za-z0-9_-]{1,64}$/.test(id)) ||
    !Number.isSafeInteger(credentialExpiresAt) || credentialExpiresAt <= 0
  ) return undefined
  return { role, ownerID, deviceID, browserSessionID, credentialExpiresAt }
}

function toAuthority(outcome: Awaited<ReturnType<AuthService["authorizeClientCommand"]>>): RelayAuthority {
  return outcome.ok ? { ok: true, ownerID: outcome.value.userID } : { ok: false, reason: outcome.reason }
}
