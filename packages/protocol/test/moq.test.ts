import { expect, test } from "bun:test"
import { create } from "@bufbuild/protobuf"
import { BulkPieceSchema, FrameSchema, LedgerClass, WireLimit } from "../src/generated/v5/index.js"
import { decodeStrict, encodeStrict } from "@ycoding-ai/protocol/v5"
import {
  MOQ_RECORD_BYTES,
  MOQ_SUBPROTOCOL,
  MoqCarrier,
  type MoqReceive,
  type MoqSide,
} from "@ycoding-ai/protocol/v5/moq"

const utf8 = new TextEncoder()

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
          data: Uint8Array.from({ length: size }, (_, index) => (ordinal + index) % 251),
        }),
      },
    }),
  )
}

type Endpoint = {
  readonly carrier: MoqCarrier
  inbox: Uint8Array[]
  readonly frames: Uint8Array[]
  readonly results: MoqReceive[]
}

function endpoint(side: MoqSide, maxIncomingFrameBytes?: number): Endpoint {
  return {
    carrier: MoqCarrier.create({
      side,
      maxIncomingFrameBytes:
        maxIncomingFrameBytes ?? (side === "initiator" ? WireLimit.SERVER_FRAME_BYTES : WireLimit.CLIENT_FRAME_BYTES),
    }),
    inbox: [],
    frames: [],
    results: [],
  }
}

function connect(options: { responderLimit?: number } = {}) {
  const initiator = endpoint("initiator")
  const responder = endpoint("responder", options.responderLimit)
  responder.inbox.push(...initiator.carrier.start())
  initiator.inbox.push(...responder.carrier.start())
  return { initiator, responder }
}

function deliver(to: Endpoint, from: Endpoint, count = Infinity) {
  const messages = to.inbox.splice(0, count)
  messages.forEach((message) => {
    expect(message.length).toBeGreaterThan(0)
    expect(message.length).toBeLessThanOrEqual(MOQ_RECORD_BYTES)
    const result = to.carrier.receive(message)
    to.results.push(result)
    to.frames.push(...result.frames)
    from.inbox.push(...result.send)
  })
  return messages.length
}

function settle(link: { initiator: Endpoint; responder: Endpoint }) {
  for (let round = 0; round < 10_000; round++) {
    const moved = deliver(link.responder, link.initiator) + deliver(link.initiator, link.responder)
    if (moved === 0) return
  }
  throw new Error("link did not settle")
}

function failures(point: Endpoint) {
  return point.results.flatMap((result) => (result.failure ? [result.failure] : []))
}

test("subprotocol names QMux draft 01 carrying MoQ Transport draft 16", () => {
  expect(MOQ_SUBPROTOCOL).toBe("qmux-01.moqt-16")
})

test("initiator and responder round-trip encoded v5 frames in both directions", () => {
  const link = connect()
  settle(link)
  expect(link.initiator.carrier.ready).toBe(true)
  expect(link.responder.carrier.ready).toBe(true)
  expect(link.initiator.results.some((result) => result.ready)).toBe(true)
  const upward = [frame(1, 1), frame(2, 20_000), frame(3, 120_000)]
  const downward = [frame(4, 3), frame(5, 900_000), frame(6, 40_000)]
  upward.forEach((bytes) => link.responder.inbox.push(...link.initiator.carrier.send(bytes)))
  downward.forEach((bytes) => link.initiator.inbox.push(...link.responder.carrier.send(bytes)))
  settle(link)
  expect(link.responder.frames).toEqual(upward)
  expect(link.initiator.frames).toEqual(downward)
  expect(link.initiator.frames.map((bytes) => decodeStrict(FrameSchema, bytes).deliveryOrdinal)).toEqual([4n, 5n, 6n])
  expect(failures(link.initiator)).toEqual([])
  expect(failures(link.responder)).toEqual([])
})

test("frames produced before both subscriptions are accepted are delivered in order", () => {
  const initiator = endpoint("initiator")
  const responder = endpoint("responder")
  expect(initiator.carrier.send(frame(1, 10))).toEqual([])
  expect(responder.carrier.send(frame(2, 10))).toEqual([])
  responder.inbox.push(...initiator.carrier.start())
  expect(initiator.carrier.send(frame(3, 30_000))).toEqual([])
  initiator.inbox.push(...responder.carrier.start())
  expect(responder.carrier.send(frame(4, 10))).toEqual([])
  const link = { initiator, responder }
  deliver(responder, initiator)
  expect(responder.carrier.send(frame(5, 10))).toEqual([])
  settle(link)
  expect(responder.frames).toEqual([frame(1, 10), frame(3, 30_000)])
  expect(initiator.frames).toEqual([frame(2, 10), frame(4, 10), frame(5, 10)])
  expect(initiator.carrier.ready && responder.carrier.ready).toBe(true)
})

test("large frames span many records and flow control keeps long transfers moving", () => {
  const link = connect()
  settle(link)
  const frames = Array.from({ length: 12 }, (_, index) => frame(index, WireLimit.SERVER_FRAME_BYTES - 64))
  frames.forEach((bytes) => link.initiator.inbox.push(...link.responder.carrier.send(bytes)))
  expect(link.initiator.inbox.length).toBeLessThan(12 * 70)
  settle(link)
  expect(link.initiator.frames).toEqual(frames)
  expect(link.initiator.results.length).toBeGreaterThan(12 * 64)
})

test("an object length above the frame cap fails with limit before the payload arrives", () => {
  const link = connect({ responderLimit: 1_000 })
  settle(link)
  link.responder.inbox.push(...link.initiator.carrier.send(frame(1, 50_000)))
  expect(link.responder.inbox.length).toBeGreaterThan(2)
  const first = link.responder.carrier.receive(link.responder.inbox[0])
  expect(first.failure).toBe("limit")
  expect(first.frames).toEqual([])
  expect(link.responder.carrier.receive(link.responder.inbox[1])).toEqual({ send: [], frames: [], ready: true })
})

test("a declared object length far beyond the cap is rejected without allocation", () => {
  const peer = rawResponder()
  const subscribed = peer.subscribed()
  const result = subscribed.receive(
    peer.stream(3, 0, join(Uint8Array.of(0x10), varint(9), Uint8Array.of(0, 0, 0), varint(2 ** 40))),
  )
  expect(result.failure).toBe("limit")
})

test("responder snapshot restores mid-stream and stays compact after 10,000 frames", () => {
  const link = connect()
  settle(link)
  Array.from({ length: 10_000 }, (_, index) => index).forEach((index) => {
    link.initiator.inbox.push(...link.responder.carrier.send(frame(index, 40)))
    link.responder.inbox.push(...link.initiator.carrier.send(frame(index + 10_000, 40)))
    if (index % 100 === 99) settle(link)
  })
  settle(link)
  expect(link.initiator.frames.length).toBe(10_000)
  expect(link.responder.frames.length).toBe(10_000)
  const json = JSON.stringify(link.responder.carrier.snapshot())
  expect(json.length).toBeLessThan(1_024)
  expect(JSON.stringify(link.initiator.carrier.snapshot()).length).toBeLessThan(1_024)
  const restored = {
    ...link.responder,
    carrier: MoqCarrier.restore(JSON.parse(json), { maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES }),
  }
  expect(restored.carrier.ready).toBe(true)
  expect(restored.carrier.side).toBe("responder")
  const next = { initiator: link.initiator, responder: restored }
  next.initiator.inbox.push(...restored.carrier.send(frame(20_000, 70_000)))
  next.responder.inbox.push(...next.initiator.carrier.send(frame(20_001, 70_000)))
  settle(next)
  expect(link.initiator.frames.at(-1)).toEqual(frame(20_000, 70_000))
  expect(restored.frames.at(-1)).toEqual(frame(20_001, 70_000))
  expect(failures(link.initiator)).toEqual([])
  expect(failures(restored)).toEqual([])
})

test("restore refuses pending partial input and inconsistent state", () => {
  const link = connect()
  settle(link)
  link.responder.inbox.push(...link.initiator.carrier.send(frame(1, 50_000)))
  deliver(link.responder, link.initiator, 1)
  const pending = JSON.parse(JSON.stringify(link.responder.carrier.snapshot()))
  expect(pending.pending).toBe(true)
  expect(() => MoqCarrier.restore(pending, { maxIncomingFrameBytes: 1 << 20 })).toThrow()
  settle(link)
  const clean = link.responder.carrier.snapshot()
  expect(clean.pending).toBe(false)
  expect(() => MoqCarrier.restore(clean, { maxIncomingFrameBytes: 1 << 20 })).not.toThrow()
  expect(() =>
    MoqCarrier.restore({ ...clean, counters: clean.counters.slice(1) }, { maxIncomingFrameBytes: 1 << 20 }),
  ).toThrow()
  expect(() =>
    MoqCarrier.restore(
      { ...clean, counters: clean.counters.map((value, index) => (index === 1 ? 1e12 : value)) },
      { maxIncomingFrameBytes: 1 << 20 },
    ),
  ).toThrow()
  expect(() =>
    MoqCarrier.restore(JSON.parse(JSON.stringify({ ...clean, v: 2 })), { maxIncomingFrameBytes: 1 << 20 }),
  ).toThrow()
  const queued = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: 1 << 20 })
  expect(queued.send(frame(2, 30))).toEqual([])
  expect(queued.snapshot().pending).toBe(true)
  expect(() => MoqCarrier.restore(queued.snapshot(), { maxIncomingFrameBytes: 1 << 20 })).toThrow()
})

test("close codes map to application close codes plus 64 in both directions", () => {
  const link = connect()
  settle(link)
  const [record] = link.initiator.carrier.close(4409, "conflict")
  expect(link.initiator.carrier.close(1000, "again")).toEqual([])
  expect(link.responder.carrier.receive(record).close).toEqual({ code: 4409, reason: "conflict" })
  const other = connect()
  settle(other)
  const closing = other.responder.carrier.close(1002, "protocol")
  const received = other.initiator.carrier.receive(closing[0])
  expect(received.close).toEqual({ code: 1002, reason: "protocol" })
  expect(received.send).toEqual([])
  const raw = connect()
  settle(raw)
  expect(raw.initiator.carrier.receive(join(varint(0x1d), varint(7), varint(0))).close).toEqual({ reason: "" })
  const transport = connect()
  settle(transport)
  expect(
    transport.initiator.carrier.receive(join(varint(0x1c), varint(4409 + 64), varint(0), varint(1), utf8.encode("x")))
      .close,
  ).toEqual({ reason: "x" })
})

test("foreign track and namespace requests are refused without closing the session", () => {
  const peer = rawInitiator()
  const responder = peer.carrier
  const control = [
    message(0x03, join(varint(0), tuple("ycoding", "v5"), sized(utf8.encode("other")), varint(0))),
    message(0x03, join(varint(2), tuple("ycoding", "x"), sized(utf8.encode("responder")), varint(0))),
    message(0x06, join(varint(4), tuple("elsewhere"), varint(0))),
    message(0x06, join(varint(6), tuple("ycoding", "v5"), varint(0))),
    message(0x16, join(varint(8), varint(1))),
    message(
      0x03,
      join(varint(10), tuple("ycoding", "v5"), sized(utf8.encode("responder")), varint(1), varint(0x10), varint(1)),
    ),
  ]
  const result = responder.receive(peer.control(join(...control)))
  expect(result.failure).toBeUndefined()
  const namespace = responder.receive(
    peer.stream(4, 0, message(0x11, join(varint(12), tuple("ycoding"), varint(1), varint(0)))),
  )
  const refused = responder.receive(
    peer.stream(8, 0, message(0x11, join(varint(14), tuple("other"), varint(1), varint(0)))),
  )
  const output = parse([...result.send, ...namespace.send, ...refused.send])
  const replies = messages(output.streams.get(0) ?? new Uint8Array(0))
  expect(replies.map((reply) => [reply.type, reply.fields[0], reply.fields[1]])).toEqual([
    [0x05, 0, 0x10],
    [0x05, 2, 0x10],
    [0x05, 4, 0x10],
    [0x07, 6, 0],
    [0x05, 8, 0x03],
    [0x04, 10, 10],
  ])
  expect(messages(output.streams.get(4) ?? new Uint8Array(0)).map((reply) => reply.type)).toEqual([0x07, 0x08])
  expect(output.streams.get(4)?.slice(-7)).toEqual(join(Uint8Array.of(0x08, 0, 4), tuple("v5")))
  expect(output.fins).toContain(8)
  expect(output.fins).not.toContain(4)
  const sent = parse(responder.send(frame(1, 10)))
  expect(join(output.streams.get(3) ?? new Uint8Array(0), sent.streams.get(3) ?? new Uint8Array(0))).toEqual(
    join(Uint8Array.of(0x10), varint(10), Uint8Array.of(0, 0, 0), varint(frame(1, 10).length), frame(1, 10)),
  )
  expect(responder.ready).toBe(false)
})

test("request IDs and peer streams are replenished as the peer consumes them", () => {
  const peer = rawInitiator()
  const fetches = Array.from({ length: 60 }, (_, index) =>
    peer.carrier.receive(peer.control(message(0x16, join(varint(index * 2), varint(1))))),
  )
  expect(fetches.map((result) => result.failure)).toEqual(fetches.map(() => undefined))
  const control = messages(parse(fetches.flatMap((result) => result.send)).streams.get(0) ?? new Uint8Array(0))
  expect(control.filter((entry) => entry.type === 0x05).map((entry) => entry.fields)).toEqual(
    Array.from({ length: 60 }, (_, index) => [index * 2, 0x03]),
  )
  const grants = control.filter((entry) => entry.type === 0x15).map((entry) => entry.fields[0])
  expect(grants.length).toBeGreaterThan(3)
  expect(grants.at(-1)).toBeGreaterThan(118)
  const streams = Array.from({ length: 40 }, (_, index) =>
    peer.carrier.receive(
      peer.stream(
        4 * (index + 1),
        0,
        message(0x11, join(varint(120 + index * 2), tuple("ycoding", "v5"), varint(1), varint(0))),
      ),
    ),
  )
  expect(streams.map((result) => result.failure)).toEqual(streams.map(() => undefined))
  const opened = parse(streams.flatMap((result) => result.send))
  expect(opened.limits.filter(([type]) => type === 0x12).at(-1)?.[1]).toBeGreaterThan(40)
  expect(
    Array.from({ length: 40 }, (_, index) =>
      messages(opened.streams.get(4 * (index + 1)) ?? new Uint8Array(0)).map((entry) => entry.type),
    ),
  ).toEqual(Array.from({ length: 40 }, () => [0x07, 0x08]))
  expect(peer.carrier.receive(peer.stream(4 * 200, 0, new Uint8Array(0))).failure).toBe("protocol")
})

test("subgroup stream violations are carrier protocol failures", () => {
  const object = (payload: Uint8Array) => join(varint(0), varint(payload.length), payload)
  const header = join(Uint8Array.of(0x10), varint(9), Uint8Array.of(0, 0))
  const cases: [string, (peer: ReturnType<typeof rawResponder>, carrier: MoqCarrier) => MoqReceive][] = [
    ["fin", (peer, carrier) => carrier.receive(peer.stream(3, 0, join(header, object(frame(1, 4))), true))],
    [
      "empty object",
      (peer, carrier) => carrier.receive(peer.stream(3, 0, join(header, varint(0), varint(0), varint(0)))),
    ],
    [
      "gap",
      (peer, carrier) =>
        carrier.receive(peer.stream(3, 0, join(header, object(frame(1, 4)), varint(1), varint(1), Uint8Array.of(1)))),
    ],
    [
      "second group",
      (peer, carrier) => carrier.receive(peer.stream(3, 0, join(Uint8Array.of(0x10), varint(9), Uint8Array.of(1, 0)))),
    ],
    [
      "second subgroup stream",
      (peer, carrier) => {
        carrier.receive(peer.stream(3, 0, join(header, object(frame(1, 4)))))
        return carrier.receive(peer.stream(7, 0, header))
      },
    ],
    [
      "reset",
      (peer, carrier) => {
        carrier.receive(peer.stream(3, 0, header))
        return carrier.receive(join(varint(0x04), varint(3), varint(0), varint(header.length)))
      },
    ],
    [
      "wrong alias",
      (peer, carrier) => carrier.receive(peer.stream(3, 0, join(Uint8Array.of(0x10), varint(8), Uint8Array.of(0, 0)))),
    ],
    [
      "publish done",
      (peer, carrier) => carrier.receive(peer.control(message(0x0b, join(varint(0), varint(0), varint(0), varint(0))))),
    ],
  ]
  cases.forEach(([name, run]) => {
    const peer = rawResponder()
    const result = run(peer, peer.subscribed())
    expect([name, result.failure]).toEqual([name, "protocol"])
  })
  const peer = rawResponder()
  const carrier = peer.subscribed()
  const extended = carrier.receive(
    peer.stream(
      3,
      0,
      join(
        Uint8Array.of(0x19),
        varint(9),
        Uint8Array.of(0, 128),
        varint(0),
        varint(2),
        Uint8Array.of(0x10, 5),
        varint(frame(1, 4).length),
        frame(1, 4),
      ),
    ),
  )
  expect(extended.failure).toBeUndefined()
  expect(extended.frames).toEqual([frame(1, 4)])
})

test("pings are answered and transport parameters must come first", () => {
  const link = connect()
  settle(link)
  const pong = link.initiator.carrier.receive(join(varint(0x348c67529ef8c7bdn), varint(42)))
  expect(pong.send).toEqual([join(varint(0x348c67529ef8c7ben), varint(42))])
  const early = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: 10 })
  early.start()
  expect(early.receive(join(varint(0x10), varint(1))).failure).toBe("protocol")
  expect(() => MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: 0 })).toThrow()
  expect(() => link.initiator.carrier.send(new Uint8Array(0))).toThrow()
})

function rawInitiator() {
  const carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  carrier.start()
  const offsets = new Map<number, number>()
  const stream = (id: number, offset: number, data: Uint8Array, fin = false) =>
    join(varint(fin ? 0x0f : 0x0e), varint(id), varint(offset), sized(data))
  const control = (data: Uint8Array) => {
    const offset = offsets.get(0) ?? 0
    offsets.set(0, offset + data.length)
    return stream(0, offset, data)
  }
  carrier.receive(parameters())
  const setup = carrier.receive(control(message(0x20, join(varint(1), varint(2), varint(64)))))
  expect(setup.failure).toBeUndefined()
  return { carrier, control, stream }
}

function rawResponder() {
  const carrier = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: WireLimit.SERVER_FRAME_BYTES })
  carrier.start()
  const offsets = new Map<number, number>()
  const stream = (id: number, offset: number, data: Uint8Array, fin = false) =>
    join(varint(fin ? 0x0f : 0x0e), varint(id), varint(offset), sized(data))
  const control = (data: Uint8Array) => {
    const offset = offsets.get(0) ?? 0
    offsets.set(0, offset + data.length)
    return stream(0, offset, data)
  }
  const subscribed = () => {
    const opened = parse(carrier.receive(parameters()).send)
    expect(messages(opened.streams.get(0) ?? new Uint8Array(0)).map((entry) => entry.type)).toEqual([0x20])
    const setup = parse(carrier.receive(control(message(0x21, join(varint(1), varint(2), varint(64))))).send)
    expect(messages(setup.streams.get(0) ?? new Uint8Array(0)).map((entry) => entry.type)).toEqual([0x03])
    expect(carrier.receive(control(message(0x04, join(varint(0), varint(9), varint(0))))).failure).toBeUndefined()
    return carrier
  }
  return { carrier, control, stream, subscribed }
}

function parameters() {
  const values = [
    [4, 1 << 24],
    [5, 1 << 20],
    [6, 1 << 20],
    [7, 1 << 22],
    [8, 16],
    [9, 16],
  ].map(([key, value]) => join(varint(key), sized(varint(value))))
  return join(varint(0x3f5153300d0a0d0an), sized(join(...values)))
}

function parse(records: readonly Uint8Array[]) {
  const streams = new Map<number, Uint8Array>()
  const fins: number[] = []
  const limits: [number, number][] = []
  records.forEach((record) => {
    const cursor = { bytes: record, offset: 0 }
    while (cursor.offset < record.length) {
      const type = read(cursor)
      if (type === 0x3f5153300d0a0d0an) cursor.offset += Number(read(cursor))
      if (type === 0x11n) read(cursor)
      if (type >= 0x10n && type <= 0x13n) limits.push([Number(type), Number(read(cursor))])
      if (type === 0x0en || type === 0x0fn) {
        const id = Number(read(cursor))
        read(cursor)
        const length = Number(read(cursor))
        streams.set(
          id,
          join(streams.get(id) ?? new Uint8Array(0), record.subarray(cursor.offset, cursor.offset + length)),
        )
        cursor.offset += length
        if (type === 0x0fn) fins.push(id)
      }
    }
  })
  return { streams, fins, limits }
}

function messages(bytes: Uint8Array) {
  const cursor = { bytes, offset: 0 }
  const entries: { type: number; fields: number[] }[] = []
  while (cursor.offset < bytes.length) {
    const type = Number(read(cursor))
    const length = (bytes[cursor.offset] << 8) | bytes[cursor.offset + 1]
    const body = { bytes: bytes.subarray(cursor.offset + 2, cursor.offset + 2 + length), offset: 0 }
    cursor.offset += 2 + length
    entries.push({ type, fields: [Number(read(body)), body.offset < body.bytes.length ? Number(read(body)) : -1] })
  }
  return entries
}

function read(cursor: { bytes: Uint8Array; offset: number }) {
  const first = cursor.bytes[cursor.offset]
  const width = 1 << (first >> 6)
  const value = Array.from(cursor.bytes.subarray(cursor.offset + 1, cursor.offset + width)).reduce(
    (total, byte) => (total << 8n) | BigInt(byte),
    BigInt(first & 63),
  )
  cursor.offset += width
  return value
}

function varint(value: number | bigint) {
  const big = BigInt(value)
  const width = big < 64n ? 1 : big < 16_384n ? 2 : big < 1_073_741_824n ? 4 : 8
  const encoded = big | (BigInt(Math.log2(width)) << BigInt(width * 8 - 2))
  return Uint8Array.from({ length: width }, (_, index) => Number((encoded >> BigInt((width - 1 - index) * 8)) & 255n))
}

function join(...parts: Uint8Array[]) {
  const bytes = new Uint8Array(parts.reduce((length, part) => length + part.length, 0))
  parts.reduce((offset, part) => (bytes.set(part, offset), offset + part.length), 0)
  return bytes
}

function sized(bytes: Uint8Array) {
  return join(varint(bytes.length), bytes)
}

function tuple(...parts: string[]) {
  return join(varint(parts.length), ...parts.map((part) => sized(utf8.encode(part))))
}

function message(type: number, body: Uint8Array) {
  return join(varint(type), Uint8Array.of(body.length >> 8, body.length & 255), body)
}
