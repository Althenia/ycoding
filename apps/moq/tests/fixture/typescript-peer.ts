import { MOQ_SUBPROTOCOL, MoqCarrier } from "../../../../../packages/protocol/src/v5/moq"
import type { MoqReceive } from "../../../../../packages/protocol/src/v5/moq"

const [mode, target, count, code] = process.argv.slice(2)
const frames = Number(count)
const closeCode = Number(code)
const limit = 1 << 20

function say(line: string) {
  process.stdout.write(`${line}\n`)
}

function apply(socket: { send(data: Uint8Array): unknown }, received: MoqReceive) {
  for (const record of received.send) socket.send(record)
  if (received.failure) say(`FAILURE ${received.failure}`)
  if (received.close) say(`CLOSE ${received.close.code ?? "none"} ${received.close.reason}`)
}

if (mode === "listen") {
  let carrier: MoqCarrier | undefined
  let echoed = 0
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request, server) {
      if (request.headers.get("sec-websocket-protocol") !== MOQ_SUBPROTOCOL) return new Response(null, { status: 400 })
      if (server.upgrade(request, { headers: { "sec-websocket-protocol": MOQ_SUBPROTOCOL } })) return undefined
      return new Response(null, { status: 500 })
    },
    websocket: {
      open(socket) {
        carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: limit })
        for (const record of carrier.start()) socket.send(record)
      },
      message(socket, message) {
        if (!carrier || typeof message === "string") return say("FAILURE text")
        const received = carrier.receive(new Uint8Array(message))
        apply(socket, received)
        for (const frame of received.frames) {
          if (echoed === frames) {
            say(`ECHOED ${echoed}`)
            for (const record of carrier.close(closeCode, "fixture close")) socket.send(record)
            setTimeout(() => socket.close(closeCode, "fixture close"), 250)
            return
          }
          for (const record of carrier.send(frame)) socket.send(record)
          echoed++
        }
      },
      close() {
        say("DONE")
        server.stop()
      },
    },
  })
  say(`LISTENING ${server.port}`)
} else {
  const socket = new WebSocket(target!, [MOQ_SUBPROTOCOL])
  socket.binaryType = "arraybuffer"
  const carrier = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: limit })
  let sent = false
  let received = 0
  socket.addEventListener("open", () => {
    if (socket.protocol !== MOQ_SUBPROTOCOL) return say("FAILURE subprotocol")
    for (const record of carrier.start()) socket.send(record)
  })
  socket.addEventListener("message", (event) => {
    const result = carrier.receive(new Uint8Array(event.data as ArrayBuffer))
    apply(socket, result)
    if (result.ready && !sent) {
      sent = true
      say("READY")
      for (let index = 0; index < frames; index++) {
        const frame = new Uint8Array(1 + (index % 300)).fill(index % 251)
        for (const record of carrier.send(frame)) socket.send(record)
      }
    }
    for (const frame of result.frames) {
      if (frame.length !== 1 + (received % 300) || frame[0] !== received % 251) say(`MISMATCH ${received}`)
      received++
      if (received === frames) {
        say(`ECHOED ${received}`)
        for (const record of carrier.close(closeCode, "fixture close")) socket.send(record)
        setTimeout(() => socket.close(closeCode, "fixture close"), 250)
      }
    }
  })
  socket.addEventListener("close", () => {
    say("DONE")
    process.exit(0)
  })
}
