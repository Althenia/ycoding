import { EventEmitter } from "node:events"
import { Connection } from "@ycoding-ai/protocol/v5/connection"
import {
  PeerRole,
  operations,
  encodeStrict,
  FrameSchema,
  decodeStrict,
  PublicEventSchema,
  SessionLogItemSchema,
  WireLimit,
} from "@ycoding-ai/protocol/v5"
import { MOQ_SUBPROTOCOL, MoqCarrier } from "@ycoding-ai/protocol/v5/moq"

const server = new Connection({
  role: PeerRole.SERVER,
  peer: PeerRole.LOCAL_CLIENT,
  operations,
  eventTypes: [PublicEventSchema.typeName, SessionLogItemSchema.typeName],
  now: 0,
  epoch: "synthetic-connection",
  sourceEpoch: "synthetic-source",
})
export const sockets: WebSocket[] = []
export class WebSocket extends EventEmitter {
  closed = false
  paused = false
  protocol = ""
  readonly carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  constructor(_url: unknown, protocols: readonly string[]) {
    super()
    sockets.push(this)
    queueMicrotask(() => {
      this.protocol = protocols.includes(MOQ_SUBPROTOCOL) ? MOQ_SUBPROTOCOL : ""
      this.deliver(this.carrier.start())
      this.emit("open")
    })
  }
  send(bytes: Uint8Array, _options: unknown, callback: (cause?: Error) => void) {
    const received = this.carrier.receive(bytes)
    if (received.failure) throw new Error("Fixture carrier failed")
    this.deliver(received.send)
    for (const hello of received.frames) {
      const reservation = server.admitIncoming(hello.length)
      if (!reservation) throw new Error("Fixture Hello was not admitted")
      server.acceptIncoming(reservation, decodeStrict(FrameSchema, hello), 0)
      const ready = server.prepareHandoff(0)
      if (!ready) throw new Error("Fixture Ready was not prepared")
      const payload = encodeStrict(FrameSchema, ready.frame)
      server.handoff(ready, payload.length, 0)
      this.deliver(this.carrier.send(payload))
    }
    callback()
  }
  deliver(messages: readonly Uint8Array[]) {
    for (const message of messages) queueMicrotask(() => this.emit("message", Buffer.from(message), true))
  }
  pause() {
    this.paused = true
  }
  resume() {
    this.paused = false
  }
  terminate() {
    if (this.closed) return
    this.closed = true
    this.emit("close")
  }
}
