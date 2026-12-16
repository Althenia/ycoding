import { Database } from "bun:sqlite"
import { expect, jest, mock } from "bun:test"
import { EmptySchema, LedgerClass, PeerRole, ScopeSchema, WireLimit, create, encodeStrict, operations, type Frame, type OperationDescriptor } from "../../../../apps/shared/src/protocol/v5"
import type { Decision } from "../../../../apps/shared/src/protocol/v5/connection"
import {
  MoqCarrier,
  type MoqMode,
  type MoqTrackEvent,
  type MoqTrackFrame,
} from "../../../../apps/shared/src/protocol/v5/moq"
import { Connection, frameReservation, handoffBinary, receiveBinary, remoteEventTypes } from "../../../../apps/shared/src/remote/index"
import type { WorkerEnv } from "../../src/env"
import type { RelayDeps } from "../../src/relay/binary-core"
import { createNoticeStorage } from "../notice-storage"

/** The only subprotocol a v5 relay socket negotiates (`specs/moq-transport.md`). */
export const moqSubprotocol = "qmux-01.moqt-16"

mock.module("cloudflare:workers", () => ({
  DurableObject: class {
    constructor(readonly ctx: DurableObjectState, readonly env: WorkerEnv) {}
  },
}))

const { DeviceRelay } = await import("../../src/relay/durable-object")

export type DeviceFixture = Awaited<ReturnType<typeof device>>
export type DevicePeer = ReturnType<DeviceFixture["peer"]>

/** Runs the production v5 Durable Object with in-memory storage and fake timers. */
export async function withDevice(run: (fixture: DeviceFixture) => Promise<void>) {
  const db = new Database(":memory:")
  const original = globalThis.WebSocketPair
  const originalResponsePair = globalThis.WebSocketRequestResponsePair
  jest.useFakeTimers()
  jest.setSystemTime(new Date(1_000_000))
  try {
    await run(await device(db))
  } finally {
    globalThis.WebSocketPair = original
    globalThis.WebSocketRequestResponsePair = originalResponsePair
    jest.useRealTimers()
    db.close()
  }
}

async function device(db: Database) {
  let alarm: number | undefined
  let alarms = 0
  let alarmWrites = 0
  let inbound = 0
  const closed: number[] = []
  const controls: string[] = []
  const notices: string[] = []
  const quotaResults: number[] = []
  const claims: { name: string; method: string; path: string; op: unknown }[] = []
  const sockets = new Map<WebSocket, readonly string[]>()
  let nextSocket: WebSocket
  globalThis.WebSocketPair = class {
    0 = nextSocket
    1 = nextSocket
  } as typeof WebSocketPair
  globalThis.WebSocketRequestResponsePair = class {
    constructor(readonly request: string, readonly response: string) {}
  }
  const id = { name: "v5:owner:device", equals: (other: { name: string }) => other.name === id.name }
  let offline: Awaited<ReturnType<RelayDeps["loadOfflineCheck"]>>
  let confirmations = 0
  let disconnected = false
  let heldRead: { sessionID: string; wait: () => Promise<void> } | undefined
  let deviceActive = false
  let autoResponse: WebSocketRequestResponsePair | undefined
  const ctx = {
    id,
    acceptWebSocket: (socket: WebSocket, tags: string[]) => { sockets.set(socket, tags) },
    getWebSockets: (tag?: string) => [...sockets].filter(([, tags]) => !tag || tags.includes(tag)).map(([socket]) => socket),
    setWebSocketAutoResponse: (pair?: WebSocketRequestResponsePair) => { autoResponse = pair },
    blockConcurrencyWhile: (operation: () => Promise<unknown>) => operation(),
    waitUntil: (_work: Promise<unknown>) => undefined,
    storage: {
      ...createNoticeStorage(db),
      get: async () => offline,
      put: async (_key: string, check: typeof offline) => { offline = check },
      delete: async () => { offline = undefined },
      setAlarm: async (at: number) => { alarm = at; alarmWrites++ },
      deleteAlarm: async () => { alarm = undefined },
      getAlarm: async () => alarm ?? null,
    },
  }
  const publicKey = JSON.stringify({ kty: "EC", crv: "P-256", x: "A".repeat(43), y: "A".repeat(43) })
  const lookups = { browser: 0, device: 0 }
  const lookup = async (query: string, name: string) => {
    const browser = query === "SELECT id, user_id, created_at, expires_at, revoked_at FROM browser_session WHERE id = ?"
    if (!browser && query !== "SELECT id, user_id, name, alias, public_key_jwk, key_algorithm, created_at, last_seen_at, revoked_at FROM device WHERE id = ?")
      throw new Error("Unexpected relay D1 operation")
    lookups[browser ? "browser" : "device"]++
    if (disconnected) {
      confirmations++
      if (!deviceActive) return { results: [], meta: { rows_read: 0, rows_written: 0 } }
    }
    if (browser && heldRead?.sessionID === name) {
      const read = heldRead
      heldRead = undefined
      await read.wait()
    }
    const row = browser
      ? { id: name, user_id: "owner", created_at: Date.now(), expires_at: Date.now() + 7_200_000, revoked_at: null }
      : { id: "device", user_id: "owner", name: "Device", alias: null, public_key_jwk: publicKey,
          created_at: Date.now(), last_seen_at: null, revoked_at: null }
    return { results: [row], meta: { rows_read: 1, rows_written: 0 } }
  }
  const env = {
    DEVICE_RELAY: {
      idFromName: () => id,
      getByName: (name: string) => ({
        fetch: async (request: Request) => {
          const body: unknown = await request.json()
          claims.push({ name, method: request.method, path: new URL(request.url).pathname,
            op: body && typeof body === "object" && "op" in body ? body.op : undefined })
          return Response.json({ status: "reserved", granted: [] })
        },
      }),
    },
    DB: { prepare: (query: string) => ({ bind: (name: string) => ({ all: () => lookup(query, name) }) }) },
  } as unknown as WorkerEnv
  const createRelay = (name = id.name) => new DeviceRelay({ ...ctx, id: { ...id, name } } as unknown as DurableObjectState, env)
  let adapter = createRelay()

  /** One runtime connector or browser leg: a v5 Connection whose Frames travel as MoQ objects over QMux. */
  function peer(
    role: "agent" | "client",
    browserSessionID = role === "agent" ? "device" : "browser",
    descriptors: readonly OperationDescriptor[] = operations,
    mode: MoqMode = "auto",
    eventWindowBytes: number = WireLimit.EVENT_WINDOW_BYTES,
  ) {
    const output: Uint8Array[] = []
    const frames: Frame[] = []
    const trackFrames: MoqTrackFrame[] = []
    const trackEvents: MoqTrackEvent[] = []
    const decisions: Decision[] = []
    const closes: { code: number; reason: string }[] = []
    const attachments: unknown[] = []
    let attachment: unknown
    let handshake = true
    let started = false
    const socket = {
      readyState: WebSocket.OPEN,
      serializeAttachment: (value: unknown) => {
        attachment = structuredClone(value)
        attachments.push(attachment)
      },
      deserializeAttachment: () => structuredClone(attachment),
      send: (bytes: Uint8Array) => { output.push(Uint8Array.from(bytes)) },
      close: (code: number, reason: string) => {
        if (socket.readyState === WebSocket.CLOSED) return
        closed.push(code)
        closes.push({ code, reason })
        socket.readyState = WebSocket.CLOSED
      },
    } as unknown as WebSocket & { readyState: number }
    const connection = new Connection({ role: role === "agent" ? PeerRole.AGENT : PeerRole.REMOTE_CLIENT, peer: PeerRole.RELAY,
      operations: [...descriptors], eventTypes: remoteEventTypes, now: performance.now(), budgets: { eventWindowBytes } })
    const carrier = MoqCarrier.create({
      side: "initiator",
      maxIncomingFrameBytes: role === "agent" ? WireLimit.CLIENT_FRAME_BYTES : WireLimit.SERVER_FRAME_BYTES,
      mode,
    })
    const moq = { closes: [] as { code?: number; reason: string }[], failures: [] as string[] }

    async function deliver(messages: readonly (Uint8Array | string)[]) {
      for (const message of messages) {
        if (socket.readyState !== WebSocket.OPEN) return
        inbound++
        await adapter.webSocketMessage(socket, typeof message === "string" ? message : message.slice().buffer)
      }
    }
    async function exchange() {
      const clock = performance.now()
      const replies: Uint8Array[] = []
      for (const message of output.splice(0)) {
        const received = carrier.receive(message)
        replies.push(...received.send)
        if (received.close) moq.closes.push(received.close)
        if (received.failure) moq.failures.push(received.failure)
        trackFrames.push(...received.trackFrames)
        trackEvents.push(...received.events)
        if (handshake && !started && carrier.ready) {
          started = true
          if (carrier.mode) connection.setTracks(carrier.mode === "tracks")
          connection.start(clock)
        }
        for (const bytes of received.frames) {
          const incoming = receiveBinary(connection, bytes.slice().buffer, clock)
          decisions.push(...incoming.decisions)
          const frame = incoming.frame
          if (!frame) continue
          frames.push(frame)
          if ((frame.body.case === "result" || frame.body.case === "request") && frame.ledger === LedgerClass.NORMAL)
            decisions.push(...connection.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, clock))
          if (frame.body.case !== "control" || !frame.body.value.kind.case) continue
          if (frame.ledger === LedgerClass.NORMAL) connection.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, clock)
          const control = frame.body.value.kind
          controls.push(control.case)
          if (control.case === "notice" && control.value.kind.case) notices.push(control.value.kind.case)
          if (control.case === "quotaPaceResult") quotaResults.push(control.value.status)
        }
      }
      if (started && connection.state !== "closed") decisions.push(...connection.advance(clock))
      if (connection.state !== "closed")
        decisions.push(...handoffBinary(connection, (bytes) => replies.push(...carrier.send(bytes)), clock))
      await deliver(replies)
    }
    return {
      role,
      connection,
      carrier,
      socket,
      frames,
      trackFrames,
      trackEvents,
      decisions,
      closes,
      moq,
      attachments,
      attachment: () => structuredClone(attachment),
      output: () => output,
      exchange,
      deliver,
      async deliverInterleaved(messages: readonly Uint8Array[]) {
        inbound += messages.length
        await Promise.all(messages.map((message) => adapter.webSocketMessage(socket, message.slice().buffer)))
      },
      async subscribeTrack(track: string) {
        const subscribed = carrier.subscribe(track)
        await deliver(subscribed.send)
        return subscribed.requestID
      },
      unsubscribeTrack(requestID: number) {
        return deliver(carrier.unsubscribe(requestID))
      },
      acceptTrack(requestID: number, priority = 1) {
        return deliver(carrier.acceptSubscribe(requestID, priority))
      },
      rejectTrack(requestID: number, code: number, reason: string) {
        return deliver(carrier.rejectSubscribe(requestID, code, reason))
      },
      sendOnTrack(requestID: number, bytes: Uint8Array, options?: { readonly subgroup?: number; readonly priority?: number }) {
        return deliver(carrier.sendOnTrack(requestID, bytes, options))
      },
      resetSubgroup(requestID: number, subgroup: number, code?: number) {
        return deliver(carrier.resetSubgroup(requestID, subgroup, code))
      },
      finishSubgroup(requestID: number, subgroup: number) {
        return deliver(carrier.finishSubgroup(requestID, subgroup))
      },
      publishDone(requestID: number, code: number, reason: string) {
        return deliver(carrier.publishDone(requestID, code, reason))
      },
      async settle(rounds = 8) {
        for (let round = 0; round < rounds; round++) await exchange()
      },
      send(kind: Frame["body"]) {
        expect(connection.enqueue(kind, frameReservation(kind), performance.now())).toEqual([])
        return exchange()
      },
      async subscribeNotices() {
        const operation = operations.find((item) => item.diagnosticName === "notice.subscribe")!
        connection.request(operation.operationId, create(ScopeSchema, { target: { case: "machine", value: {} } }),
          encodeStrict(EmptySchema, create(EmptySchema)), 512, performance.now())
        await exchange()
        await exchange()
      },
      async upgrade(lifetime: number, protocol: string | null = moqSubprotocol) {
        nextSocket = socket
        return adapter.fetch(new Request(`https://relay.internal/moq/v5/${role}`, {
          headers: { upgrade: "websocket", "x-ycoding-protocol": "5", "x-ycoding-role": role,
            "x-ycoding-owner": "owner", "x-ycoding-device": "device", "x-ycoding-browser-session": browserSessionID,
            "x-ycoding-credential-expires-at": String(Date.now() + lifetime),
            ...(protocol === null ? {} : { "sec-websocket-protocol": protocol }) },
        }))
      },
      /** Upgrades the socket on its MoQ route; with `handshake` the v5 machine starts once the carrier is ready. */
      async open(lifetime: number, options: { readonly handshake?: boolean; readonly protocol?: string | null } = {}) {
        handshake = options.handshake ?? true
        const response = await this.upgrade(lifetime, options.protocol)
        if (response.status !== 101) return response
        expect(response.headers.get("sec-websocket-protocol")).toBe(moqSubprotocol)
        await deliver(carrier.start())
        for (let round = 0; round < 8 && connection.state !== "established" && socket.readyState === WebSocket.OPEN; round++)
          await exchange()
        if (!handshake) return response
        expect(connection.state).toBe("established")
        await exchange()
        return response
      },
      /** Removes the socket from `getWebSockets` without running its close event, as Workerd does before it delivers one. */
      vanish() {
        sockets.delete(socket)
        socket.readyState = WebSocket.CLOSED
      },
      async disconnect(options: { readonly deviceStaysActive?: boolean; readonly wake?: boolean } = {}) {
        sockets.delete(socket)
        disconnected = true
        deviceActive = options.deviceStaysActive === true
        socket.readyState = WebSocket.CLOSED
        await adapter.webSocketClose(socket)
        if (options.wake !== false) adapter = createRelay()
      },
    }
  }
  return {
    lookups,
    peer,
    agent: peer("agent"),
    client: peer("client"),
    closed,
    controls,
    notices,
    quotaResults,
    claims,
    sockets: () => [...sockets.keys()],
    autoResponse: () => autoResponse,
    createRelay,
    fetch: (request: Request) => adapter.fetch(request),
    /** Reconstructs the Durable Object over the same sockets, as Workerd does after hibernation. */
    hibernate() {
      adapter = createRelay()
    },
    alarms: () => alarms,
    alarmWrites: () => alarmWrites,
    inbound: () => inbound,
    holdNextBrowserRead(sessionID: string) {
      const entered = Promise.withResolvers<void>()
      const release = Promise.withResolvers<void>()
      heldRead = { sessionID, wait: () => { entered.resolve(); return release.promise } }
      return { entered: entered.promise, release: release.resolve }
    },
    confirmations: () => confirmations,
    async advance(ms: number) {
      const end = Date.now() + ms
      while (alarm !== undefined && alarm <= end) {
        if (++alarms > 1) throw new Error("Device exceeded one Durable Object alarm in the simulation")
        jest.advanceTimersByTime(alarm - Date.now())
        alarm = undefined
        await adapter.alarm()
      }
      jest.advanceTimersByTime(end - Date.now())
    },
  }
}
