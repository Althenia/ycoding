import { expect, test } from "bun:test"
import { create } from "@bufbuild/protobuf"
import { BulkPieceSchema, FrameSchema, LedgerClass, WireLimit } from "../src/generated/v5/index.js"
import { encodeStrict } from "@ycoding-ai/protocol/v5"
import { MOQ_SUBPROTOCOL, MoqCarrier } from "@ycoding-ai/protocol/v5/moq"

// Built from test/moq-interop (moq-net 0.3.24 over qmux 0.5.4); see that crate's Cargo.toml.
const probe = process.env.YCODING_MOQ_INTEROP_PROBE

if (!probe) console.warn("Skipping MoQ interop: set YCODING_MOQ_INTEROP_PROBE to the built moq-interop binary")

function frame(ordinal: number, size: number) {
  return encodeStrict(
    FrameSchema,
    create(FrameSchema, {
      revision: 5,
      connectionEpoch: "connection-1",
      deliveryOrdinal: BigInt(ordinal),
      ledger: LedgerClass.BULK,
      body: {
        case: "bulkPiece",
        value: create(BulkPieceSchema, {
          transferId: "transfer-1",
          index: ordinal,
          offset: 0n,
          data: Uint8Array.from({ length: size }, (_, index) => (ordinal * 7 + index) % 251),
        }),
      },
    }),
  )
}

function lines(stream: ReadableStream<Uint8Array>) {
  const decoder = new TextDecoder()
  const reader = stream.getReader()
  const seen: string[] = []
  const state = { buffered: "" }
  const until = async (match: (line: string) => boolean): Promise<string> => {
    const found = seen.find(match)
    if (found) return found
    const next = await reader.read()
    if (next.done) throw new Error(`probe ended before expected output: ${seen.join(" | ")}`)
    state.buffered += decoder.decode(next.value, { stream: true })
    const parts = state.buffered.split("\n")
    state.buffered = parts.pop() ?? ""
    seen.push(...parts)
    return until(match)
  }
  return until
}

function restoreWhenIdle(carrier: MoqCarrier) {
  const state = JSON.parse(JSON.stringify(carrier.snapshot()))
  expect(JSON.stringify(state).length).toBeLessThan(1_024)
  try {
    return MoqCarrier.restore(state, { maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  } catch {
    return carrier
  }
}

test.skipIf(!probe)(
  "TypeScript initiator exchanges frames and a coded close with a moq-net responder",
  async () => {
    const child = Bun.spawn([probe ?? "", "listen"], { stdout: "pipe", stderr: "inherit" })
    const output = lines(child.stdout)
    const port = Number((await output((line) => line.startsWith("LISTENING "))).split(" ")[1])
    const sizes = [1, 100, 16_382, 40_000, 120_000, 7]
    // 60 frames move about 3.5 MiB each way, past qmux's 1 MiB connection and 256 KiB stream windows.
    const frames = Array.from({ length: 60 }, (_, index) => frame(index, sizes[index % sizes.length]))
    const carrier = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: WireLimit.SERVER_FRAME_BYTES })
    const socket = new WebSocket(`ws://127.0.0.1:${port}/moq/v5/local`, MOQ_SUBPROTOCOL)
    socket.binaryType = "arraybuffer"
    const echoed: Uint8Array[] = []
    const done = Promise.withResolvers<void>()
    const transmit = (messages: readonly Uint8Array<ArrayBuffer>[]) =>
      messages.forEach((message) => socket.send(message))
    socket.addEventListener("open", () => {
      expect(socket.protocol).toBe(MOQ_SUBPROTOCOL)
      transmit(carrier.start())
    })
    socket.addEventListener("message", (event) => {
      if (!(event.data instanceof ArrayBuffer)) return done.reject(new Error("text message"))
      const ready = carrier.ready
      const result = carrier.receive(new Uint8Array(event.data))
      if (result.failure || result.close) return done.reject(new Error(`carrier ended: ${JSON.stringify(result)}`))
      transmit(result.send)
      if (!ready && result.ready) frames.forEach((bytes) => transmit(carrier.send(bytes)))
      echoed.push(...result.frames)
      if (echoed.length === frames.length) done.resolve()
    })
    socket.addEventListener("close", () => done.reject(new Error("socket closed early")))
    await done.promise
    expect(echoed).toEqual(frames)
    transmit(carrier.close(4409, "conflict"))
    // qmux 0.5.4 reports a bare transport close when the WebSocket close frame races the CONNECTION_CLOSE record.
    await Bun.sleep(250)
    socket.close(4409, "conflict")
    expect(await output((line) => line.startsWith("CLOSED "))).toStartWith("CLOSED app 4409 after 60 frames")
    expect(await child.exited).toBe(0)
  },
  30_000,
)

test.skipIf(!probe)(
  "moq-net initiator exchanges frames and a coded close with a TypeScript responder",
  async () => {
    const closed = Promise.withResolvers<{ code?: number; reason: string }>()
    const state = {
      carrier: MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES }),
      echoed: 0,
      restored: 0,
    }
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      fetch(request, server) {
        const offered = (request.headers.get("sec-websocket-protocol") ?? "").split(",").map((value) => value.trim())
        if (!offered.includes(MOQ_SUBPROTOCOL)) return new Response("protocol", { status: 400 })
        if (server.upgrade(request, { headers: { "Sec-WebSocket-Protocol": MOQ_SUBPROTOCOL } })) return undefined
        return new Response("upgrade", { status: 400 })
      },
      websocket: {
        open(socket) {
          state.carrier.start().forEach((message) => socket.send(message))
        },
        message(socket, data) {
          if (typeof data === "string") return closed.reject(new Error("text message"))
          const result = state.carrier.receive(new Uint8Array(data))
          if (result.close) return closed.resolve(result.close)
          if (result.failure) return closed.reject(new Error(`carrier failure ${result.failure}`))
          result.send.forEach((message) => socket.send(message))
          result.frames.forEach((bytes) => state.carrier.send(bytes).forEach((message) => socket.send(message)))
          state.echoed += result.frames.length
          const restored = restoreWhenIdle(state.carrier)
          state.restored += restored === state.carrier ? 0 : 1
          state.carrier = restored
        },
      },
    })
    const child = Bun.spawn([probe ?? "", "dial", `ws://127.0.0.1:${server.port}/moq/v5/local`, "60", "4409"], {
      stdout: "pipe",
      stderr: "inherit",
    })
    const output = lines(child.stdout)
    expect(await output((line) => line.startsWith("ECHOED "))).toBe("ECHOED 60")
    expect(await closed.promise).toEqual({ code: 4409, reason: "app code=4409" })
    expect(state.echoed).toBe(60)
    expect(state.restored).toBeGreaterThan(0)
    expect(await child.exited).toBe(0)
    await server.stop(true)
  },
  30_000,
)
