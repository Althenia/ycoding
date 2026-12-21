import { DurableObject } from "cloudflare:workers"
import { randomToken } from "../auth/crypto"
import { RemoteCloseCode, RemoteLimits, isSessionID, parseAgentMessage, parsePreviewInput, parsePreviewOrigins, type RemotePriorityMode } from "../../../../apps/shared/src/remote/index"
import { createD1AuthStore } from "../auth/d1-store"
import { createAuthService } from "../auth/service"
import type { WorkerEnv } from "../env"
import { createD1PushStore } from "../push/d1-store"
import { sendPush, sendPushToOwner } from "../push/send"
import { createNoticeStore } from "./notice-store"
import { createQuotaClaims, parseQuotaClaimRequest, parseQuotaReservation, type QuotaClaimRequest } from "./quota-claims"
import { createRelay, type RelayAuthority, type RelayConnection, type RelayDeps } from "./core"
import { BinaryRelayAdapter, binaryRelaySocketTag, jsonRelaySocketTag, moqAttachmentSocketTag } from "./binary-adapter"
import { readBoundedText } from "../http"
import { PreviewRelayError, createPreviewRelay } from "./preview"
import { previewDirectoryName } from "../preview/directory-store"

type Attachment = {
  readonly connectionID: string
  readonly role: "agent" | "client"
  readonly ownerID: string
  readonly deviceID: string
  readonly browserSessionID: string
  readonly credentialExpiresAt: number
  readonly subscriptions: readonly string[]
  readonly noticesSubscribed: boolean
  readonly priority: RemotePriorityMode
  readonly pending: readonly { readonly relayID: string; readonly clientID: string }[]
  readonly preview?: boolean
}

const webSocketOpen = 1
/** Revocation and expiry are re-validated at least this often during event delivery. */
const authorityTtlMs = 5_000
const heartbeatRequest = '{"type":"ping"}'
const heartbeatResponse = '{"type":"pong"}'
const streamIdleTimeoutMs = 30_000
const previewMaxBodyBytes = RemoteLimits.maxClientMessageChars

type MessageStream = {
  readonly resolve: (response: Response) => void
  readonly controller: ReadableStreamDefaultController<Uint8Array>
  readonly body: ReadableStream<Uint8Array>
  readonly signal: AbortSignal
  readonly abort: () => void
  timeout: ReturnType<typeof setTimeout>
  started: boolean
}

export class DeviceRelay extends DurableObject<WorkerEnv> {
  readonly #adapter: JsonRelayAdapter | BinaryRelayAdapter

  constructor(ctx: DurableObjectState, env: WorkerEnv) {
    super(ctx, env)
    const service = createAuthService(createD1AuthStore(env.DB))
    const name = ctx.id.name
    const binary = name === undefined
      ? ctx.getWebSockets(binaryRelaySocketTag).length > 0 || ctx.getWebSockets(moqAttachmentSocketTag).length > 0
      : name.startsWith("v5:")
    const delivery = relayDelivery(ctx, env, binary ? 5 : undefined)
    this.#adapter = binary
      ? new BinaryRelayAdapter(ctx, env.DEVICE_RELAY, service, delivery)
      : new JsonRelayAdapter(ctx, env, service, delivery)
  }

  override fetch(request: Request): Promise<Response> {
    return this.#adapter.fetch(request)
  }

  override webSocketMessage(socket: WebSocket, message: string | ArrayBuffer): Promise<void> {
    return this.#adapter.webSocketMessage(socket, message)
  }

  override webSocketClose(socket: WebSocket, code: number): Promise<void> {
    return this.#adapter.webSocketClose(socket, code)
  }

  override webSocketError(socket: WebSocket): Promise<void> {
    return this.#adapter.webSocketClose(socket, 1006)
  }

  override alarm(): Promise<void> {
    return this.#adapter.alarm()
  }
}

type RelayDelivery = Pick<RelayDeps, "notices" | "loadOfflineCheck" | "saveOfflineCheck" | "notifyPush" | "quota">

function relayDelivery(ctx: DurableObjectState, env: WorkerEnv, relayProtocol?: 5): RelayDelivery {
  return {
    notices: createNoticeStore({
      sql: ctx.storage.sql,
      kv: ctx.storage.kv,
      transactionSync: (operation) => ctx.storage.transactionSync(operation),
    }),
    loadOfflineCheck: () => ctx.storage.get("offlineCheck"),
    saveOfflineCheck: async (check) => {
      if (check === undefined) await ctx.storage.delete("offlineCheck")
      else await ctx.storage.put("offlineCheck", check)
    },
    notifyPush: (accountID, event) => {
      const publicKey = env.VAPID_PUBLIC_KEY
      const privateKey = env.VAPID_PRIVATE_KEY
      const subject = env.VAPID_SUBJECT
      if (!publicKey || !privateKey || !subject) {
        console.info(JSON.stringify({ component: "web-push", category: event.category, host: "none", targetCount: 0, errorClass: "configuration_missing" }))
        return Promise.resolve([])
      }
      return sendPushToOwner({ store: createD1PushStore(env.DB), accountID, event, relayProtocol,
        publicKey, privateKey, subject, now: Date.now, fetch: (input, init) => globalThis.fetch(input, init) }).catch((cause: unknown) => {
        console.error(JSON.stringify({ component: "web-push", category: event.category, host: "unknown", targetCount: null, errorClass: "dispatch_error" }))
        throw cause
      })
    },
    quota: {
      subscriptions: async (ownerID) => vapidKeys(env) === undefined ? [] : createD1PushStore(env.DB).list(ownerID),
      reserve: async (ownerID, key, until, members) => {
        const reservation = parseQuotaReservation(await claimQuota(env, ownerID, { op: "reserve", key, until, members }))
        if (reservation === undefined) throw new Error("Quota claim coordinator answered an invalid reservation")
        return reservation
      },
      release: async (ownerID, key, members) => { await claimQuota(env, ownerID, { op: "release", key, members }) },
      push: async (_ownerID, event, subscriptions) => {
        const keys = vapidKeys(env)
        if (keys === undefined) return []
        return sendPush({ store: createD1PushStore(env.DB), event, subscriptions, relayProtocol, ...keys, now: Date.now, fetch: (input, init) => globalThis.fetch(input, init) })
      },
    },
  }
}

class JsonRelayAdapter {
  readonly #messageStreams = new Map<string, MessageStream>()
  readonly #quotaClaims: ReturnType<typeof createQuotaClaims>
  readonly #preview: ReturnType<typeof createPreviewRelay>
  readonly #relay: ReturnType<typeof createRelay>
  readonly #attached = new Set<string>()
  readonly #namespace: DurableObjectNamespace
  #closeEpoch = 0
  #lastDeadline: number | undefined

  constructor(
    private readonly ctx: DurableObjectState,
    env: WorkerEnv,
    service: ReturnType<typeof createAuthService>,
    private readonly delivery: RelayDelivery,
  ) {
    this.#namespace = env.DEVICE_RELAY
    this.#quotaClaims = createQuotaClaims(ctx.storage.kv, Date.now)
    this.#preview = createPreviewRelay({
      origins: parsePreviewOrigins(env.PREVIEW_ORIGINS),
      directory: {
        allocate: (input) => env.PREVIEW_DIRECTORY.getByName(previewDirectoryName).allocate(input),
        register: (input) => env.PREVIEW_DIRECTORY.getByName(previewDirectoryName).register(input),
        revoke: (input) => env.PREVIEW_DIRECTORY.getByName(previewDirectoryName).revoke(input),
      },
      send: (agentID, frame) => {
        const socket = this.#socketFor(agentID)
        if (!socket || socket.readyState !== webSocketOpen) throw new Error("Agent socket is not open")
        socket.send(frame)
      },
      persist: (agentID, enabled) => this.#patchAttachment(agentID, (current) => ({ ...current, preview: enabled })),
      authorizeDevice: async (agent) => {
        const outcome = await service.authorizeAgentCommand(agent.deviceID)
        return outcome.ok && outcome.value.userID === agent.ownerID
      },
    })
    this.#relay = createRelay({
      ...delivery,
      now: () => Date.now(),
      newID: () => randomToken(9),
      send: (connectionID, message) => {
        if (this.#messageStreams.has(connectionID)) { this.#streamFrame(connectionID, message); return }
        const socket = this.#socketFor(connectionID)
        if (socket && socket.readyState === webSocketOpen) socket.send(message)
      },
      close: (connectionID, code, reason) => {
        this.#releasePreview(connectionID)
        if (this.#messageStreams.has(connectionID)) { this.#finishMessageStream(connectionID, code === 4401 ? 401 : code === 4403 ? 403 : 503); return }
        this.#socketFor(connectionID)?.close(code, reason)
      },
      saveSubscriptions: (connectionID, subscriptions) =>
        this.#patchAttachment(connectionID, (attachment) => ({ ...attachment, subscriptions })),
      savePending: (connectionID, pending) => this.#patchAttachment(connectionID, (attachment) => ({ ...attachment, pending })),
      loadStatus: () => this.ctx.storage.get("lastStatus"),
      saveStatus: (status) => this.ctx.storage.put("lastStatus", status),
      savePriority: (connectionID, priority) =>
        this.#patchAttachment(connectionID, (attachment) => ({ ...attachment, priority })),
      saveNoticeSubscription: (connectionID, noticesSubscribed) =>
        this.#patchAttachment(connectionID, (attachment) => ({ ...attachment, noticesSubscribed })),
      authorizeClientCommand: async (sessionID, deviceID) =>
        toAuthority(await service.authorizeClientCommand(sessionID, deviceID)),
      authorizeAgentCommand: async (deviceID) => toAuthority(await service.authorizeAgentCommand(deviceID)),
      authorityTtlMs: authorityTtlMs,
      agentHeartbeatAt: (connectionID) => {
        const socket = this.#socketFor(connectionID)
        return socket === undefined ? undefined : this.ctx.getWebSocketAutoResponseTimestamp(socket)?.getTime()
      },
    })
    // Heartbeats are answered by the runtime so an idle connection never wakes the object.
    this.ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair(heartbeatRequest, heartbeatResponse))
    this.ctx.blockConcurrencyWhile(() => this.#restoreConnections())
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url)
    if (url.pathname === "/_ycoding/preview") return this.#forwardPreview(request)
    if (url.pathname.startsWith("/_ycoding/")) return this.#internal(url, request)

    const trusted = trustedConnection(request)
    const protocol = request.headers.get("x-ycoding-protocol")
    if (
      !trusted ||
      (protocol !== null && protocol !== "4") ||
      !this.#matchesDevice(trusted.ownerID, trusted.deviceID)
    ) return new Response("Invalid relay connection", { status: 400 })
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket")
      return new Response("WebSocket upgrade required", { status: 426 })

    const pair = new WebSocketPair()
    const attachment: Attachment = {
      ...trusted,
      connectionID: crypto.randomUUID(),
      subscriptions: [],
      noticesSubscribed: false,
      priority: "interactive",
      pending: [],
    }
    const closeEpoch = this.#closeEpoch
    pair[1].serializeAttachment(attachment)
    this.ctx.acceptWebSocket(pair[1], [jsonRelaySocketTag, attachment.role, attachment.connectionID])
    this.#attached.add(attachment.connectionID)
    await this.#relay.attach(toConnection(attachment))
    if (this.#closeEpoch !== closeEpoch) {
      this.#attached.delete(attachment.connectionID)
      if (attachment.role === "agent") await this.#releasePreview(attachment.connectionID)
      this.#relay.closeDevice()
      if (pair[1].readyState === webSocketOpen) pair[1].close(RemoteCloseCode.unauthorized, "Device is no longer authorized")
      await this.#armAlarm()
      return new Response("Device is no longer authorized", { status: 401 })
    }
    if (attachment.role === "agent" && pair[1].readyState === webSocketOpen && this.#relay.agentConnected()) {
      this.#preview.setAgent({ agentID: attachment.connectionID, ownerID: attachment.ownerID, deviceID: attachment.deviceID })
    }
    await this.#armAlarm()
    return new Response(null, { status: 101, webSocket: pair[0] })
  }

  async webSocketMessage(socket: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (this.#isBinarySocket(socket)) return
    const attachment = readAttachment(socket)
    if (!attachment) {
      socket.close(1003, "Connection metadata is missing")
      return
    }
    if (!this.#matchesDevice(attachment.ownerID, attachment.deviceID)) return
    if (typeof message !== "string") {
      socket.close(1003, "Binary frames are not supported")
      return
    }
    await this.#restoreConnections()
    const preview = attachment.role === "agent" ? await this.#preview.route(attachment.connectionID, message) : "core"
    if (preview === "invalid" || preview === "violation") {
      socket.close(preview === "invalid" ? RemoteCloseCode.unsupported : RemoteCloseCode.policyViolation, "Frame is not valid for this connection")
      return
    }
    if (preview === "handled") return
    if (attachment.role === "agent") await this.#relay.handleAgentMessage(attachment.connectionID, message)
    else await this.#relay.handleClientMessage(attachment.connectionID, message)
    if (this.#attached.has(attachment.connectionID)) await this.#armAlarm()
    await this.#relay.settleDeliveries()
  }

  async webSocketClose(socket: WebSocket): Promise<void> {
    if (this.#isBinarySocket(socket)) return
    const attachment = readAttachment(socket)
    if (!attachment || !this.#matchesDevice(attachment.ownerID, attachment.deviceID)) return
    this.#attached.delete(attachment.connectionID)
    if (attachment.role === "agent") await this.#releasePreview(attachment.connectionID)
    if (attachment.role === "agent") await this.#relay.agentClosed(toConnection(attachment))
    else this.#relay.detach(attachment.connectionID)
    await this.#armAlarm()
  }

  async alarm(): Promise<void> {
    await this.#restoreConnections()
    this.#relay.sweep()
    await this.#relay.confirmOffline()
    await this.#armAlarm()
    await this.#relay.settleDeliveries()
  }

  async #forwardPreview(request: Request): Promise<Response> {
    if (request.headers.get("x-ycoding-internal") !== "1") return new Response("Not found", { status: 404 })
    if (request.method !== "POST") return transportError(405, "invalid_message", "Preview forwarding accepts POST only")
    const ownerID = request.headers.get("x-ycoding-owner")
    const deviceID = request.headers.get("x-ycoding-device")
    if (!ownerID || !deviceID || !this.#matchesDevice(ownerID, deviceID)) return transportError(400, "invalid_message", "Trusted device headers are missing")
    if (Number(request.headers.get("content-length") ?? 0) > previewMaxBodyBytes) return transportError(413, "message_too_large", "Request exceeds the frame bound")
    const body = await readBoundedText(request.body, previewMaxBodyBytes).catch(() => null)
    if (body === null || body === undefined) return transportError(400, "invalid_message", "Request body could not be read")
    const input = parsePreviewForward(body)
    if (input === undefined) return transportError(400, "invalid_message", "Request is not a valid preview forward")
    await this.#restoreConnections()
    return this.#preview.request({ ownerID, deviceID, input, signal: request.signal }).then(
      (result) => new Response(JSON.stringify(result), { headers: { "content-type": "application/json", "cache-control": "no-store" } }),
      (error: unknown) => error instanceof PreviewRelayError
        ? transportError(error.status, "agent_unavailable", error.message)
        : transportError(502, "internal_error", "Preview forwarding failed"),
    )
  }

  #releasePreview(agentID: string): Promise<void> {
    const agent = this.#preview.clearAgent(agentID)
    return agent === undefined ? Promise.resolve() : this.#preview.purge(agent).catch(() => undefined)
  }

  async #internal(url: URL, request: Request): Promise<Response> {
    if (request.headers.get("x-ycoding-internal") !== "1") return new Response("Not found", { status: 404 })
    if (url.pathname === "/_ycoding/quota") return this.#answerQuotaClaim(request)
    await this.#restoreConnections()
    if (url.pathname === "/_ycoding/stream-message" || url.pathname === "/_ycoding/stream-attachment")
      return this.#streamContent(request, url.pathname === "/_ycoding/stream-message")
    if (url.pathname === "/_ycoding/close-device") {
      if (!this.#matchesTargetHeaders(request)) return new Response("Invalid relay target", { status: 400 })
      this.#closeEpoch += 1
      this.#relay.closeDevice()
      for (const socket of this.#jsonSockets()) {
        const attachment = readAttachment(socket)
        if (!attachment || !this.#matchesDevice(attachment.ownerID, attachment.deviceID)) continue
        this.#attached.delete(attachment.connectionID)
        if (socket.readyState === webSocketOpen) socket.close(RemoteCloseCode.unauthorized, "Device is no longer authorized")
      }
      await this.ctx.storage.delete("lastStatus")
      this.delivery.notices.clear()
      await this.#armAlarm()
      return new Response(null, { status: 204 })
    }
    if (url.pathname === "/_ycoding/presence")
      return new Response(JSON.stringify({ online: this.#relay.agentConnected() }), {
        headers: { "content-type": "application/json", "cache-control": "no-store" },
      })
    if (url.pathname === "/_ycoding/revoke-session") {
      if (!this.#matchesTargetHeaders(request)) return new Response("Invalid relay target", { status: 400 })
      const sessionID = request.headers.get("x-ycoding-target-session")
      if (sessionID === null || sessionID.length === 0) return new Response(null, { status: 204 })
      await this.#relay.revokeSession(sessionID)
      await this.#armAlarm()
      return new Response(null, { status: 204 })
    }
    return new Response("Not found", { status: 404 })
  }

  async #answerQuotaClaim(request: Request): Promise<Response> {
    const claim = parseQuotaClaimRequest(await request.json().catch(() => undefined))
    if (claim === undefined) return new Response("Invalid quota claim", { status: 400 })
    if (claim.op === "release") {
      this.#quotaClaims.release(claim.key, claim.members)
      return Response.json({})
    }
    return Response.json(this.#quotaClaims.reserve(claim.key, claim.until, claim.members))
  }

  async #streamContent(request: Request, message: boolean): Promise<Response> {
    if (request.signal.aborted) return new Response(null, { status: 503 })
    const sessionID = request.headers.get("x-ycoding-target-session") ?? ""
    const item = request.headers.get(message ? "x-ycoding-target-message" : "x-ycoding-target-digest") ?? ""
    const ownerID = request.headers.get("x-ycoding-owner") ?? ""
    const deviceID = request.headers.get("x-ycoding-device") ?? ""
    const browserSessionID = request.headers.get("x-ycoding-browser-session") ?? ""
    const expiresAt = Number(request.headers.get("x-ycoding-credential-expires-at"))
    if (!isSessionID(sessionID) || sessionID.length > 128 || !/^[A-Za-z0-9_-]{1,128}$/.test(ownerID) ||
      !/^[A-Za-z0-9_-]{1,64}$/.test(deviceID) || browserSessionID.length === 0 || !Number.isSafeInteger(expiresAt) ||
      !this.#matchesDevice(ownerID, deviceID) ||
      (message ? !/^msg_[A-Za-z0-9_-]+$/.test(item) || item.length > 128 : !/^[0-9a-f]{64}$/.test(item)))
      return new Response("Invalid stream target", { status: 400 })
    if (!this.#relay.agentConnected()) return new Response("Local agent unavailable", { status: 503 })
    const connectionID = `http_${crypto.randomUUID()}`
    let controller!: ReadableStreamDefaultController<Uint8Array>
    const body = new ReadableStream<Uint8Array>({
      start: (value) => { controller = value },
      cancel: () => { this.#finishMessageStream(connectionID, 503, true) },
    })
    let resolve!: (response: Response) => void
    const ready = new Promise<Response>((settle) => { resolve = settle })
    const abort = () => this.#finishMessageStream(connectionID, 503)
    const timeout = setTimeout(abort, streamIdleTimeoutMs)
    this.#messageStreams.set(connectionID, { resolve, controller, body, signal: request.signal, abort, timeout, started: false })
    request.signal.addEventListener("abort", abort, { once: true })
    try {
      await this.#relay.attach({ connectionID, role: "client", ownerID, deviceID, browserSessionID,
        credentialExpiresAt: expiresAt, subscriptions: [], noticesSubscribed: false, pending: [] })
      if (!this.#messageStreams.has(connectionID)) return ready
      await this.#relay.handleClientMessage(connectionID, JSON.stringify({ type: "request", id: "stream", sessionID,
        operation: message ? "session.message.stream" : "session.attachment.read", input: message ? { messageID: item } : { digest: item } }))
    } catch {
      this.#finishMessageStream(connectionID, 503)
    }
    return ready
  }

  #streamFrame(connectionID: string, raw: string): void {
    const parsed = parseAgentMessage(raw)
    if (!parsed.ok || parsed.value.type !== "response") return
    const state = this.#messageStreams.get(connectionID)
    if (!state) return
    clearTimeout(state.timeout)
    state.timeout = setTimeout(state.abort, streamIdleTimeoutMs)
    const response = parsed.value
    if (!response.ok) {
      const status = response.error.code === "not_found" || response.error.code === "session_not_allowed" ? 404
        : response.error.code === "invalid_message" ? 400
        : response.error.code === "message_too_large" ? 413 : 503
      this.#finishMessageStream(connectionID, status, false, response.error.code)
      return
    }
    if (response.chunk && typeof response.value !== "string") { this.#finishMessageStream(connectionID, 503); return }
    if (!state.started) {
      state.started = true
      state.resolve(new Response(state.body, { status: 200, headers: { "content-type": "application/json", "cache-control": "no-store" } }))
    }
    const text = response.chunk ? response.value : JSON.stringify(response.value)
    state.controller.enqueue(new TextEncoder().encode(String(text)))
    if (!response.chunk || response.chunk.last) this.#finishMessageStream(connectionID)
  }

  #finishMessageStream(connectionID: string, status = 200, cancelled = false, code?: string): void {
    const state = this.#messageStreams.get(connectionID)
    if (!state) return
    this.#messageStreams.delete(connectionID)
    clearTimeout(state.timeout)
    state.signal.removeEventListener("abort", state.abort)
    this.#relay.detach(connectionID)
    if (!state.started) state.resolve(new Response(code === undefined ? null : JSON.stringify({ error: { code } }), {
      status, headers: code === undefined ? undefined : { "content-type": "application/json", "cache-control": "no-store" },
    }))
    if (state.started && status === 200) state.controller.close()
    if (state.started && status !== 200 && !cancelled) state.controller.error(new Error("Remote stream did not complete"))
  }

  async #restoreConnections(): Promise<void> {
    const restored = this.#jsonSockets().flatMap((socket) => {
      const attachment = readAttachment(socket)
      if (!attachment || !this.#matchesDevice(attachment.ownerID, attachment.deviceID) || this.#attached.has(attachment.connectionID)) return []
      this.#attached.add(attachment.connectionID)
      return [{ socket, attachment }]
    })
    await this.#relay.restore(restored.map((entry) => toConnection(entry.attachment)))
    if (!this.#relay.agentConnected()) return
    const agents = restored.filter((entry) => entry.attachment.role === "agent" && entry.socket.readyState === webSocketOpen)
    for (const entry of agents) {
      this.#preview.setAgent({ agentID: entry.attachment.connectionID, ownerID: entry.attachment.ownerID, deviceID: entry.attachment.deviceID }, entry.attachment.preview === true)
    }
  }

  #matchesDevice(ownerID: string, deviceID: string): boolean {
    return this.#namespace.idFromName(`${ownerID}:${deviceID}`).equals(this.ctx.id)
  }

  #matchesTargetHeaders(request: Request): boolean {
    if (this.ctx.id.name?.startsWith("v5:")) return false
    const owner = request.headers.get("x-ycoding-owner")
    const device = request.headers.get("x-ycoding-device")
    if (owner === null && device === null) return true
    return owner !== null && owner.length > 0 && device !== null && device.length > 0 && this.#matchesDevice(owner, device)
  }

  #isBinarySocket(socket: WebSocket): boolean {
    return (
      this.ctx.getWebSockets(binaryRelaySocketTag).includes(socket) ||
      this.ctx.getWebSockets(moqAttachmentSocketTag).includes(socket)
    )
  }

  #jsonSockets(): WebSocket[] {
    const excluded = new Set([
      ...this.ctx.getWebSockets(binaryRelaySocketTag),
      ...this.ctx.getWebSockets(moqAttachmentSocketTag),
    ])
    return this.ctx.getWebSockets().filter((socket) => !excluded.has(socket))
  }

  #socketFor(connectionID: string): WebSocket | undefined {
    const excluded = new Set([
      ...this.ctx.getWebSockets(binaryRelaySocketTag),
      ...this.ctx.getWebSockets(moqAttachmentSocketTag),
    ])
    for (const socket of this.ctx.getWebSockets(connectionID)) {
      if (excluded.has(socket)) continue
      const attachment = readAttachment(socket)
      if (attachment?.connectionID === connectionID && this.#matchesDevice(attachment.ownerID, attachment.deviceID)) return socket
    }
    for (const socket of this.#jsonSockets()) {
      const attachment = readAttachment(socket)
      if (attachment?.connectionID === connectionID && this.#matchesDevice(attachment.ownerID, attachment.deviceID)) return socket
    }
    return undefined
  }

  #patchAttachment(connectionID: string, patch: (attachment: Attachment) => Attachment): void {
    const socket = this.#socketFor(connectionID)
    const attachment = socket ? readAttachment(socket) : undefined
    if (socket && attachment) socket.serializeAttachment(patch(attachment))
  }

  async #armAlarm(): Promise<void> {
    const deadline = this.#relay.nextDeadline()
    if (deadline === this.#lastDeadline) return
    this.#lastDeadline = deadline
    if (deadline === undefined) await this.ctx.storage.deleteAlarm()
    else await this.ctx.storage.setAlarm(deadline)
  }
}

function trustedConnection(request: Request): Omit<Attachment, "connectionID" | "subscriptions" | "noticesSubscribed" | "priority" | "pending"> | undefined {
  const role = request.headers.get("x-ycoding-role")
  const ownerID = request.headers.get("x-ycoding-owner")
  const deviceID = request.headers.get("x-ycoding-device")
  const browserSessionID = request.headers.get("x-ycoding-browser-session")
  const credentialExpiresAt = Number(request.headers.get("x-ycoding-credential-expires-at") ?? "0")
  if (role !== "agent" && role !== "client") return undefined
  if (ownerID === null || ownerID.length === 0 || ownerID.length > 64) return undefined
  if (deviceID === null || deviceID.length === 0 || deviceID.length > 64) return undefined
  if (browserSessionID === null || browserSessionID.length === 0 || browserSessionID.length > 64) return undefined
  if (!Number.isFinite(credentialExpiresAt) || credentialExpiresAt <= 0) return undefined
  return { role, ownerID, deviceID, browserSessionID, credentialExpiresAt }
}

function toConnection(attachment: Attachment): RelayConnection {
  return {
    connectionID: attachment.connectionID,
    role: attachment.role,
    ownerID: attachment.ownerID,
    deviceID: attachment.deviceID,
    browserSessionID: attachment.browserSessionID,
    credentialExpiresAt: attachment.credentialExpiresAt,
    subscriptions: attachment.subscriptions,
    noticesSubscribed: attachment.noticesSubscribed,
    priority: attachment.priority,
    pending: attachment.pending,
  }
}

function readAttachment(socket: WebSocket): Attachment | undefined {
  const value: unknown = socket.deserializeAttachment()
  if (!isRecord(value)) return undefined
  const record = value
  if (typeof record.connectionID !== "string" || record.connectionID.length === 0) return undefined
  if (record.role !== "agent" && record.role !== "client") return undefined
  if (typeof record.ownerID !== "string" || typeof record.deviceID !== "string") return undefined
  if (typeof record.browserSessionID !== "string" || typeof record.credentialExpiresAt !== "number") return undefined
  return {
    connectionID: record.connectionID,
    role: record.role,
    ownerID: record.ownerID,
    deviceID: record.deviceID,
    browserSessionID: record.browserSessionID,
    credentialExpiresAt: record.credentialExpiresAt,
    subscriptions: Array.isArray(record.subscriptions) ? record.subscriptions.filter(isString) : [],
    noticesSubscribed: record.noticesSubscribed === true,
    priority: record.priority === "background" ? "background" : "interactive",
    pending: Array.isArray(record.pending) ? record.pending.filter(isPending) : [],
    ...(record.preview === true ? { preview: true } : {}),
  }
}

function parsePreviewForward(body: string): ReturnType<typeof parsePreviewInput> {
  try {
    return parsePreviewInput(JSON.parse(body))
  } catch {
    return undefined
  }
}

function isString(value: unknown): value is string {
  return typeof value === "string"
}

function isPending(value: unknown): value is { relayID: string; clientID: string } {
  if (!isRecord(value)) return false
  return typeof value.relayID === "string" && typeof value.clientID === "string"
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function transportError(status: number, code: string, message: string): Response {
  return new Response(JSON.stringify({ error: { code, message } }), {
    status,
    headers: { "content-type": "application/json", "cache-control": "no-store" },
  })
}

function vapidKeys(env: WorkerEnv): { readonly publicKey: string; readonly privateKey: string; readonly subject: string } | undefined {
  const publicKey = env.VAPID_PUBLIC_KEY
  const privateKey = env.VAPID_PRIVATE_KEY
  const subject = env.VAPID_SUBJECT
  return publicKey && privateKey && subject ? { publicKey, privateKey, subject } : undefined
}

async function claimQuota(env: WorkerEnv, ownerID: string, claim: QuotaClaimRequest): Promise<unknown> {
  const response = await env.DEVICE_RELAY.getByName(`${ownerID}:quota`).fetch(new Request("https://relay.internal/_ycoding/quota", {
    method: "POST", headers: { "x-ycoding-internal": "1", "content-type": "application/json" }, body: JSON.stringify(claim) }))
  if (!response.ok) throw new Error("Quota claim coordinator is unavailable")
  return response.json()
}

function toAuthority(outcome: { readonly ok: true } | { readonly ok: false; readonly reason: string }): RelayAuthority {
  return outcome.ok ? { ok: true } : { ok: false, reason: outcome.reason }
}
