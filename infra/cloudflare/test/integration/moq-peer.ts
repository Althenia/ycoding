import type { WebSocketOptions } from "bun"
import { FrameSchema, LedgerClass, PeerRole, ResultSchema, TypedPayloadSchema, WireLimit, create, encodeStrict, operations } from "../../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../../apps/shared/src/protocol/v5"
import { Connection } from "../../../../apps/shared/src/protocol/v5/connection"
import type { Decision, Options } from "../../../../apps/shared/src/protocol/v5/connection"
import { MOQ_SUBPROTOCOL, MoqCarrier, type MoqTrackEvent } from "../../../../apps/shared/src/protocol/v5/moq"
import { createRemoteConnection, frameReservation, handoffBinary, receiveBinary, remoteEventTypes } from "../../../../apps/shared/src/remote/index"

const NativeSocket = WebSocket as typeof WebSocket & { new (url: string, options: WebSocketOptions): WebSocket }

/**
 * A synthetic runtime connector or browser on a relay MoQ leg: the v5 Connection starts after the
 * draft-16 session is ready, and every Frame travels as one MoQ object over QMux WebSocket.
 */
export class MoqPeer {
  readonly connection: Connection
  readonly socket: WebSocket
  readonly carrier: MoqCarrier
  readonly queue: { frame?: Frame; decision: Decision }[] = []
  readonly raw: Frame[] = []
  readonly ready: Promise<void>
  readonly closed: Promise<{ code: number; reason: string }>
  readonly failures: Error[] = []
  onTrack?: (event: MoqTrackEvent) => void
  readonly moqCloses: { code?: number; reason: string }[] = []
  private readonly watchers = new Set<() => void>()
  private readonly timer: ReturnType<typeof setInterval>
  private started = false

  constructor(
    url: string,
    headers: Record<string, string>,
    role: PeerRole.AGENT | PeerRole.REMOTE_CLIENT,
    budgets?: Options["budgets"],
    private readonly hello?: (frame: Frame) => Frame,
  ) {
    this.connection =
      role === PeerRole.REMOTE_CLIENT
        ? createRemoteConnection({ now: performance.now(), budgets })
        : new Connection({ role, peer: PeerRole.RELAY, operations, eventTypes: remoteEventTypes, now: performance.now(), budgets })
    this.carrier = MoqCarrier.create({
      side: "initiator",
      maxIncomingFrameBytes: role === PeerRole.AGENT ? WireLimit.CLIENT_FRAME_BYTES : WireLimit.SERVER_FRAME_BYTES,
    })
    this.socket = new NativeSocket(url, { headers: { ...headers, "sec-websocket-protocol": MOQ_SUBPROTOCOL } })
    this.socket.binaryType = "arraybuffer"
    this.ready = new Promise((resolve, reject) => {
      this.socket.addEventListener(
        "open",
        () => {
          if (this.socket.protocol !== MOQ_SUBPROTOCOL) reject(new Error("The relay did not select the MoQ subprotocol"))
          this.transmit(this.carrier.start())
        },
        { once: true },
      )
      this.socket.addEventListener("error", () => reject(new Error("Peer socket failed")), { once: true })
      this.socket.addEventListener(
        "close",
        () => {
          if (this.connection.state !== "established") reject(new Error("Peer closed before Ready"))
        },
        { once: true },
      )
      this.watchers.add(() => {
        if (this.connection.state === "established") resolve()
      })
    })
    void this.ready.catch(() => undefined)
    this.closed = new Promise((resolve) =>
      this.socket.addEventListener(
        "close",
        (event) => {
          this.collect(this.connection.restart(performance.now()))
          clearInterval(this.timer)
          resolve({ code: event.code, reason: event.reason })
          this.notify()
        },
        { once: true },
      ),
    )
    this.socket.addEventListener("message", (event) => {
      try {
        if (!(event.data instanceof ArrayBuffer)) throw new Error("Relay sent a text message")
        const received = this.carrier.receive(new Uint8Array(event.data))
        this.transmit(received.send)
        if (received.ready && !this.started) this.start()
        for (const bytes of received.frames) this.receive(bytes)
        for (const track of received.events) this.onTrack?.(track)
        if (received.failure) this.failures.push(new Error(`MoQ carrier ${received.failure} failure`))
        if (received.close) this.moqCloses.push(received.close)
        this.flush()
        this.notify()
      } catch (error) {
        this.failures.push(error instanceof Error ? error : new Error("Peer failure"))
        this.socket.close(1012, "EPOCH")
        this.notify()
      }
    })
    this.timer = setInterval(() => {
      this.collect(this.connection.advance(performance.now()))
      this.flush()
      this.notify()
    }, 25)
  }

  flush() {
    if (!this.started || this.socket.readyState !== 1 || this.connection.state === "closed") return
    this.collect(handoffBinary(this.connection, (bytes) => this.transmit(this.carrier.send(bytes)), performance.now()))
  }

  send(body: Frame["body"]) {
    this.collect(this.connection.enqueue(body, frameReservation(body), performance.now()))
    this.flush()
  }

  result(dispatch: Extract<Decision, { type: "dispatch" }>, payload: Uint8Array) {
    this.send({
      case: "result",
      value: create(ResultSchema, {
        requestId: dispatch.requestID,
        operationId: dispatch.operation.operationId,
        settlement: dispatch.operation.settlement,
        outcome: { case: "success", value: create(TypedPayloadSchema, { typeName: dispatch.operation.resultType, payload }) },
      }),
    })
  }

  async next<Type extends Decision["type"]>(type: Type): Promise<Extract<Decision, { type: Type }>> {
    await this.wait(() => this.queue.some((item) => item.decision.type === type))
    const index = this.queue.findIndex((item) => item.decision.type === type)
    return this.queue.splice(index, 1)[0]!.decision as Extract<Decision, { type: Type }>
  }

  wait(predicate: () => boolean, timeout = 10_000): Promise<void> {
    if (predicate()) return Promise.resolve()
    return new Promise((resolve, reject) => {
      const finish = () => {
        if (this.failures.length) {
          clearTimeout(timer)
          this.watchers.delete(finish)
          reject(this.failures[0])
          return
        }
        if (!predicate()) return
        clearTimeout(timer)
        this.watchers.delete(finish)
        resolve()
      }
      const timer = setTimeout(() => {
        this.watchers.delete(finish)
        reject(new Error("Peer condition timed out"))
      }, timeout)
      this.watchers.add(finish)
    })
  }

  stop(code = 1000, reason = "EPOCH") {
    clearInterval(this.timer)
    if (this.socket.readyState !== 1) return
    this.transmit(this.carrier.close(code, reason))
    this.socket.close(code, reason)
  }

  consumeEvents(decision: Extract<Decision, { type: "events" }>, log = false) {
    const target = decision.batch.scope?.target
    const trackID =
      target?.case === "session"
        ? log
          ? `session/${target.value}/log/${decision.batch.subscriptionId}`
          : `session/${target.value}/live`
        : "index"
    this.collect(
      this.connection.tracks
        ? this.connection.consumeTrack(trackID, LedgerClass.EVENT, decision.ordinal!, performance.now())
        : this.connection.consume(LedgerClass.EVENT, decision.ordinal!, performance.now()),
    )
    this.flush()
  }

  private start() {
    this.started = true
    if (this.carrier.mode) this.connection.setTracks(this.carrier.mode === "tracks")
    this.collect(this.connection.start(performance.now()))
    if (!this.hello) return
    const prepared = this.connection.prepareHandoff(performance.now())!
    const bytes = encodeStrict(FrameSchema, this.hello(prepared.frame))
    this.connection.handoff(prepared, encodeStrict(FrameSchema, prepared.frame).length, performance.now())
    this.transmit(this.carrier.send(bytes))
  }

  private receive(bytes: Uint8Array) {
    const incoming = receiveBinary(this.connection, bytes.slice().buffer, performance.now())
    if (incoming.frame) this.raw.push(incoming.frame)
    if (this.raw.length > 256) this.raw.shift()
    this.collect(incoming.decisions, incoming.frame)
    if (
      !incoming.decisions.some((decision) => decision.type === "assetMetadata" || decision.type === "resync") &&
      incoming.frame &&
      ["request", "result", "control"].includes(incoming.frame.body.case ?? "") &&
      incoming.frame.ledger === LedgerClass.NORMAL &&
      this.connection.state !== "closed"
    )
      this.collect(this.connection.consume(LedgerClass.NORMAL, incoming.frame.deliveryOrdinal, performance.now()))
  }

  private transmit(messages: readonly Uint8Array<ArrayBuffer>[]) {
    if (this.socket.readyState !== 1) return
    for (const message of messages) this.socket.send(message)
  }

  private collect(decisions: readonly Decision[], frame?: Frame) {
    for (const decision of decisions) {
      if (decision.type === "closed") {
        this.stop(decision.code, "LIMIT")
        continue
      }
      if (decision.type === "ready") continue
      this.queue.push({ frame, decision })
      if (this.queue.length > 128) {
        this.failures.push(new Error("Test consumer queue exhausted"))
        this.stop()
        break
      }
    }
  }

  private notify() {
    for (const callback of this.watchers) callback()
  }
}
