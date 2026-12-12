import assert from "node:assert/strict"
import { expect, test } from "bun:test"
import { createRemoteTransport } from "../../../apps/web/src/remote/transport"
import type { RemoteRequestTiming } from "../../../apps/web/src/remote/transport"
import {
  BulkEndSchema,
  BulkPieceSchema,
  BulkStartSchema,
  ContentKind,
  FrameSchema,
  LedgerClass,
  ResultSchema,
  create,
  decodeLossless,
  decodeStrict,
  encodeAssetMetadata,
  encodeLossless,
  session_attachment_read_RequestSchema,
  session_attachment_read_ResultSchema,
  WireLimit,
} from "../../../apps/shared/src/protocol/v5"
import { MOQ_SUBPROTOCOL, MoqCarrier, type MoqActiveMode } from "../../../apps/shared/src/protocol/v5/moq"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import { frameReservation, RemoteWebSocketPath } from "../../../apps/shared/src/remote/index"
import { createMoqAttachmentWire, moqAttachmentProtocol } from "../src/relay/moq-attachment-wire"
import { harness } from "./support/relay"

/** The browser's v5 relay socket, terminated by a responder MoQ carrier exactly as the relay Worker does. */
class LocalSocket extends EventTarget {
  readyState = 0
  binaryType = "arraybuffer"
  readonly protocol = MOQ_SUBPROTOCOL
  readonly sent: Frame["body"][] = []
  readonly received: Frame["body"][] = []
  holdTerminal = false
  heldTerminal?: Uint8Array
  readonly #carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  // The relay starts its carrier when it accepts the upgrade, before the browser sees the socket open.
  readonly #outbox: Uint8Array[] = this.#carrier.start()
  #delivering = false

  constructor(
    readonly id: string,
    private readonly ingress: (id: string, data: ArrayBuffer) => void,
    private readonly onMode: (id: string, mode: MoqActiveMode) => void,
  ) {
    super()
  }

  open() {
    this.readyState = 1
    this.dispatchEvent(new Event("open"))
    this.#deliver([])
  }

  send(message: Uint8Array) {
    assert.equal(this.readyState, 1)
    const received = this.#carrier.receive(Uint8Array.from(message))
    assert.equal(received.failure, undefined)
    if (received.ready && received.mode) this.onMode(this.id, received.mode)
    for (const bytes of received.frames) {
      this.sent.push(decodeStrict(FrameSchema, bytes).body)
      this.ingress(this.id, Uint8Array.from(bytes).buffer)
    }
    this.#deliver(received.send)
  }

  receive(bytes: Uint8Array) {
    if (this.readyState !== 1) return
    const body = decodeStrict(FrameSchema, bytes).body
    if (this.holdTerminal && body.case === "bulkEnd") {
      assert.equal(this.heldTerminal, undefined)
      this.heldTerminal = bytes
      return
    }
    this.received.push(body)
    this.#deliver(this.#carrier.send(bytes))
  }

  close(code = 1000, reason = "") {
    this.readyState = 3
    this.dispatchEvent(new CloseEvent("close", { code, reason }))
  }

  // Carrier output reaches the browser in order and never re-entrantly, as WebSocket messages do.
  #deliver(messages: readonly Uint8Array[]) {
    this.#outbox.push(...messages)
    if (this.#delivering) return
    this.#delivering = true
    try {
      for (let message = this.#outbox.shift(); message; message = this.#outbox.shift())
        if (this.readyState === 1) this.dispatchEvent(new MessageEvent("message", { data: Uint8Array.from(message).buffer }))
    } finally {
      this.#delivering = false
    }
  }
}

class AttachmentSocket extends EventTarget {
  readyState = 0
  binaryType = "arraybuffer"
  receive?: (data: ArrayBuffer) => void

  constructor(readonly protocol: string) {
    super()
  }

  open() {
    this.readyState = 1
    this.dispatchEvent(new Event("open"))
  }

  send(bytes: Uint8Array) {
    const data = Uint8Array.from(bytes).buffer
    queueMicrotask(() => {
      if (this.readyState === 1) this.receive?.(data)
    })
  }

  message(bytes: Uint8Array) {
    const data = Uint8Array.from(bytes).buffer
    queueMicrotask(() => {
      if (this.readyState === 1) this.dispatchEvent(new MessageEvent("message", { data }))
    })
  }

  close(code = 1000) {
    if (this.readyState === 3) return
    this.readyState = 3
    this.dispatchEvent(new CloseEvent("close", { code }))
  }
}

test.each(["HTTP", "draft-16"] as const)(
  "Web attachment retry uses a fresh relay binding after an interrupted %s body",
  async (carrier) => {
    const sessionID = "ses_1"
    const digest = "a".repeat(64)
    const bytes = new Uint8Array(65537).map((_, index) => index % 251)
    const sockets: LocalSocket[] = []
    const attachmentSockets: AttachmentSocket[] = []
    const timings: RemoteRequestTiming[] = []
    const reads: { request: Request; signal: AbortSignal; response: Response }[] = []
    const timers = new Map<() => void, number>()
    let ingress = Promise.resolve()
    let reconnects = 0
    const h = await harness({
      send(id, data) {
        const socket = sockets.find((socket) => socket.id === id)
        if (socket) queueMicrotask(() => socket.receive(data))
      },
    })
    const agent = await h.attach("agent", "agent")
    const transport = createRemoteTransport({
      url: `wss://relay.invalid${RemoteWebSocketPath.client}`,
      revision: () => "device",
      admit: () => true,
      random: () => 0,
      now: h.now,
      schedule(callback, delay) {
        timers.set(callback, h.now() + delay)
        return () => timers.delete(callback)
      },
      handlers: {
        onRequestTiming: (timing) => timings.push(timing),
        onReconnect: () => {
          reconnects++
        },
      },
      createSocket(_url, protocol) {
        expect(protocol).toBe(MOQ_SUBPROTOCOL)
        const socket = new LocalSocket(
          `web-${sockets.length + 1}`,
          (id, data) => {
            ingress = ingress.then(() => h.relay.handleClientMessage(id, data))
          },
          (id, mode) => {
            ingress = ingress.then(() => {
              h.relay.setPeerMode(id, mode)
            })
          },
        )
        sockets.push(socket)
        return socket as unknown as WebSocket
      },
      createAttachmentSocket(url, protocol) {
        expect(protocol).toBe(moqAttachmentProtocol)
        const socket = new AttachmentSocket(protocol)
        const abort = new AbortController()
        attachmentSockets.push(socket)
        ingress = ingress.then(async () => {
          const response = await openBinding(new URL(url), abort.signal, () => socket.close(1012))
          assert(response.status === 200 && response.body)
          const body = response.body
          const wire = createMoqAttachmentWire({
            namespace: "ycoding/attachment",
            track: new URL(url).searchParams.get("transferID")!,
            socket: {
              send: (data) => {
                assert(data instanceof Uint8Array)
                socket.message(data)
              },
              close: (code) => socket.close(code),
            },
            open: async () => body,
          })
          socket.receive = (data) => wire.receive(data)
          socket.addEventListener(
            "close",
            () => {
              if (!wire.finished) abort.abort()
              wire.close()
            },
            { once: true },
          )
          socket.open()
          wire.start()
        })
        return socket as unknown as WebSocket
      },
    })

    async function drain() {
      for (let turn = 0; turn < 16; turn++) {
        const sent = ingress
        await sent
        await new Promise<void>((resolve) => setImmediate(resolve))
        if (sent === ingress) return
      }
      throw new Error("Browser and relay frames did not drain")
    }

    function advance(ms: number) {
      h.at(h.now() + ms)
      for (const [callback, due] of Array.from(timers)) {
        if (due <= h.now() && timers.delete(callback)) callback()
      }
      h.relay.sweep()
    }

    async function openSocket(socket: LocalSocket) {
      await h.relay.attach({
        connectionID: socket.id,
        role: "client",
        ownerID: "owner",
        deviceID: "device",
        browserSessionID: "browser",
        credentialExpiresAt: 1_000_000,
      })
      socket.open()
      await drain()
      expect(transport.status().kind).toBe("open")
      expect(socket.sent.filter((frame) => frame.case === "hello")).toHaveLength(1)
    }

    async function openBinding(url: URL, signal: AbortSignal, onFailure?: () => void) {
      const [, device, session, item] =
        /^\/api\/remote\/devices\/([^/]+)\/sessions\/([^/]+)\/attachments\/([^/]+)$/.exec(url.pathname) ?? []
      assert(device && session && item)
      expect(url.protocol).toBe(carrier === "draft-16" ? "wss:" : "https:")
      expect(url.hostname).toBe("relay.invalid")
      expect([device, session, item]).toEqual(["device", sessionID, digest])
      expect([...url.searchParams.keys()].sort()).toEqual(["connectionEpoch", "requestID", "transferID"])
      const request = new Request(url, {
        signal,
        headers: {
          "x-ycoding-owner": "owner",
          "x-ycoding-device": device,
          "x-ycoding-browser-session": "browser",
          "x-ycoding-target-session": session,
          "x-ycoding-target-digest": item,
          "x-ycoding-connection-epoch": url.searchParams.get("connectionEpoch")!,
          "x-ycoding-request-id": url.searchParams.get("requestID")!,
          "x-ycoding-transfer-id": url.searchParams.get("transferID")!,
        },
      })
      const response = await h.relay.readContent(request, false, onFailure)
      reads.push({ request, signal, response })
      return response
    }

    function read() {
      return transport.request("session.attachment.read", {
        sessionID,
        input: { digest },
        ...(carrier === "draft-16"
          ? { moqAttachment: { deviceID: "device" } }
          : {
              httpBulk: {
                deviceID: "device",
                fetch(path, init) {
                  assert(init?.signal)
                  return openBinding(new URL(path, "https://relay.invalid"), init.signal)
                },
              },
            }),
      })
    }

    function send(body: Frame["body"]) {
      agent.enqueue(body, frameReservation(body), h.now())
      return h.send("agent")
    }

    async function declare(socket: LocalSocket, index: number) {
      await drain()
      const dispatches = h
        .receive("agent")
        .flatMap(({ decisions }) => decisions.filter((item) => item.type === "dispatch"))
      expect(dispatches).toHaveLength(1)
      const dispatch = dispatches[0]
      assert(dispatch)
      expect(dispatch.operation.diagnosticName).toBe("session.attachment.read")
      expect(dispatch.request.scope?.target).toEqual({ case: "session", value: sessionID })
      const params = decodeStrict(session_attachment_read_RequestSchema, dispatch.request.payload).params!
      expect([decodeLossless(params.sessionID!), decodeLossless(params.digest!)]).toEqual([sessionID, digest])
      agent.consume(LedgerClass.NORMAL, dispatch.ordinal, h.now())
      const operation = dispatch.operation
      const agentTransferID = `agent-transfer-${index}`
      await send({
        case: "result",
        value: create(ResultSchema, {
          requestId: dispatch.requestID,
          operationId: operation.operationId,
          settlement: operation.settlement,
          outcome: {
            case: "assetMetadata",
            value: encodeAssetMetadata(
              session_attachment_read_ResultSchema,
              create(session_attachment_read_ResultSchema, {
                data: { mime: encodeLossless("image/png"), bytes: BigInt(bytes.length) },
              }),
            ),
          },
        }),
      })
      await send({
        case: "bulkStart",
        value: create(BulkStartSchema, {
          requestId: dispatch.requestID,
          transferId: agentTransferID,
          operationId: operation.operationId,
          typeName: operation.resultType,
          contentKind: ContentKind.ASSET,
          byteCount: BigInt(bytes.length),
          chunkCount: 2,
        }),
      })
      await drain()
      const requests = socket.sent.filter((frame) => frame.case === "request")
      const starts = socket.received.filter((frame) => frame.case === "bulkStart")
      expect(requests).toHaveLength(1)
      expect(starts).toHaveLength(1)
      expect(reads).toHaveLength(index)
      const binding = reads[index - 1]
      assert(binding)
      const { request, response, signal } = binding
      const selectors = new URL(request.url).searchParams
      const epoch = h.relay.connection(socket.id)!.connectionEpoch
      const [start] = starts
      const [sent] = requests
      assert(start && sent)
      const transferID = start.value.transferId
      expect(Object.fromEntries(selectors)).toEqual({
        connectionEpoch: epoch,
        requestID: sent.value.requestId,
        transferID,
      })
      expect(response.status).toBe(200)
      expect(response.headers.get("content-length")).toBe("65537")
      expect(signal.aborted).toBe(false)
      return { epoch, transferID, agentTransferID, request, signal, response }
    }

    function piece(transferId: string, index: number) {
      const offset = index * 65536
      return send({
        case: "bulkPiece",
        value: create(BulkPieceSchema, {
          transferId,
          index,
          offset: BigInt(offset),
          data: bytes.subarray(offset, offset + 65536),
        }),
      })
    }

    try {
      transport.connect()
      const first = sockets[0]
      assert(first)
      await openSocket(first)
      const interrupted = read()
      const old = await declare(first, 1)
      await piece(old.agentTransferID, 0)
      await drain()
      expect(
        first.sent.flatMap((frame) => {
          if (frame.case !== "control" || frame.value.kind.case !== "credit") return []
          const credit = frame.value.kind.value
          return credit.transferId === old.transferID ? [credit.consumedThrough] : []
        }),
      ).toEqual([1n])
      expect(timings).toHaveLength(0)
      expect(first.received.some((frame) => frame.case === "bulkEnd")).toBe(false)

      const pendingWrite = carrier === "draft-16" ? transport.request("session.interrupt", { sessionID }) : undefined
      if (pendingWrite) {
        await drain()
        const dispatches = h
          .receive("agent")
          .flatMap(({ decisions }) => decisions.filter((item) => item.type === "dispatch"))
        expect(dispatches.map(({ operation }) => operation.diagnosticName)).toEqual(["session.interrupt"])
        attachmentSockets[0]?.close(1006)
        await drain()
      }
      h.relay.detach(first.id)
      first.close(1006, "connection lost")
      expect(await interrupted).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
      expect(old.signal.aborted).toBe(true)
      await drain()
      if (pendingWrite) expect(await pendingWrite).toMatchObject({ status: "unknown" })
      if (carrier === "HTTP")
        await assert.rejects(old.response.body!.getReader().read(), /HTTP owning connection closed/)
      const reconnect = transport.status()
      assert(reconnect.kind === "reconnecting")
      advance(reconnect.delayMs)
      expect(sockets).toHaveLength(2)
      const second = sockets[1]
      assert(second)
      await openSocket(second)
      expect(reconnects).toBe(1)
      expect(second.sent.filter((frame) => frame.case === "request")).toHaveLength(0)
      expect(
        h.receive("agent").flatMap(({ decisions }) => decisions.filter((item) => item.type === "dispatch")),
      ).toHaveLength(0)
      expect(reads).toHaveLength(1)
      const stale = await h.relay.readContent(new Request(old.request.url, { headers: old.request.headers }), false)
      expect(stale.status).toBe(409)

      second.holdTerminal = true
      const retried = read()
      const fresh = await declare(second, 2)
      expect(fresh.epoch).not.toBe(old.epoch)
      expect(fresh.transferID).not.toBe(old.transferID)
      advance(25)
      await drain()
      await piece(fresh.agentTransferID, 0)
      await drain()
      await piece(fresh.agentTransferID, 1)
      const terminal = send({
        case: "bulkEnd",
        value: create(BulkEndSchema, {
          transferId: fresh.agentTransferID,
          byteCount: BigInt(bytes.length),
          outcome: { case: "success", value: {} },
        }),
      })
      await drain()
      assert(second.heldTerminal)
      expect(
        timings.filter(({ operation }) => operation === "session.attachment.read").map(({ outcome }) => outcome),
      ).toEqual(["unknown"])
      if (carrier === "draft-16") expect(attachmentSockets.map(({ readyState }) => readyState)).toEqual([3, 3])
      second.holdTerminal = false
      second.receive(second.heldTerminal)
      expect(
        timings.filter(({ operation }) => operation === "session.attachment.read").map(({ outcome }) => outcome),
      ).toEqual(["unknown", "ok"])
      await terminal
      const outcome = await retried
      assert(outcome.status === "ok", `Retry settled as ${outcome.status}`)
      const asset = outcome.value
      assert(typeof asset === "object" && asset && "release" in asset && typeof asset.release === "function")
      try {
        expect(asset).toMatchObject({ mime: "image/png", data: bytes })
        expect(
          second.received
            .filter((frame) => frame.case === "bulkEnd")
            .map(({ value }) => [value.transferId, value.byteCount, value.outcome.case]),
        ).toEqual([[fresh.transferID, BigInt(bytes.length), "success"]])
        expect(sockets.flatMap(({ sent }) => sent.filter((frame) => frame.case === "request"))).toHaveLength(
          pendingWrite ? 3 : 2,
        )
        expect(reads).toHaveLength(2)
      } finally {
        asset.release()
      }
    } finally {
      transport.close()
      h.relay.closeDevice()
      expect(timers.size).toBe(0)
      expect(h.relay.reservation.used).toBe(0)
    }
  },
)
