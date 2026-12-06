import { expect, test } from "bun:test"
import { createMoqAttachmentWire, moqAttachmentProtocol } from "../src/relay/moq-attachment-wire"

const parameters = [0xff, 0x51, 0x53, 0x30, 0x0d, 0x0a, 0x0d, 0x0a, 12, 4, 1, 63, 5, 1, 63, 7, 1, 8, 9, 1, 1]
const setup = [0x20, 0, 3, 1, 2, 8]
const namespace = [0x11, 0, 4, 0, 0, 1, 0]
const fullNamespace = [2, 7, ...new TextEncoder().encode("ycoding"), 10, ...new TextEncoder().encode("attachment")]
const subscribeOptions = [4, 0x10, 1, 0x10, 0x40, 128, 1, 1, 2, 1, 2]

function subscription(last = 49) {
  const body = [2, ...fullNamespace, 2, 116, last, ...subscribeOptions]
  return [3, 0, body.length, ...body]
}

const subscribe = subscription()

function peer(open: () => Promise<ReadableStream<Uint8Array>>, groupStreams = 1) {
  const records: number[][] = []
  const closes: (number | undefined)[] = []
  let sent: (() => void) | undefined
  const wire = createMoqAttachmentWire({
    namespace: "ycoding/attachment",
    track: "t1",
    socket: {
      send(data) {
        if (!(data instanceof Uint8Array)) throw new Error("Expected binary QMux record")
        records.push(Array.from(data))
        sent?.()
      },
      close(code) {
        closes.push(code)
      },
    },
    open,
  })
  function receive(record: number[]) {
    wire.receive(Uint8Array.from(record).buffer)
  }
  function stream(id: number, offset: number, data: number[]) {
    receive([0x0e, id, offset, data.length, ...data])
  }
  wire.start()
  receive([...parameters.slice(0, -1), groupStreams])
  stream(0, 0, setup)
  stream(4, 0, namespace)
  async function waitForRecords(count: number) {
    while (records.length < count) await new Promise<void>((resolve) => (sent = resolve))
    sent = undefined
  }
  return { records, closes, receive, stream, wire, waitForRecords }
}

test("serves only the explicitly subscribed attachment and FINs after clean EOF", async () => {
  let opened = 0
  const session = peer(async () => {
    opened++
    return new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(Uint8Array.of(10, 11, 12))
        controller.close()
      },
    })
  }, 0)
  expect(moqAttachmentProtocol).toBe("qmux-01.moqt-16")
  expect(opened).toBe(0)
  expect(session.records[1]).toEqual([0x0e, 0, 0, 6, 0x21, 0, 3, 1, 2, 4])
  expect(session.records[2]).toEqual([0x0e, 4, 0, 28, 7, 0, 2, 0, 0, 8, 0, 20, ...fullNamespace])
  session.stream(0, setup.length, subscribe.slice(0, 8))
  expect(opened).toBe(0)
  session.stream(0, setup.length + 8, subscribe.slice(8))
  expect(opened).toBe(1)
  expect(session.records.some((frame) => frame[1] === 3)).toBe(false)
  session.receive([0x13, 1])
  await session.waitForRecords(6)
  expect(session.records[3]).toEqual([0x0e, 0, 6, 6, 4, 0, 3, 2, 0, 0])
  expect(session.records.filter((frame) => frame[1] === 3)).toEqual([
    [0x0e, 3, 0, 4, 0x18, 0, 0, 128],
    [0x0e, 3, 4, 4, 0, 3, 10, 11],
  ])
  session.receive([0x11, 3, 9])
  await session.waitForRecords(9)
  expect(session.records.filter((frame) => frame[1] === 3)).toEqual([
    [0x0e, 3, 0, 4, 0x18, 0, 0, 128],
    [0x0e, 3, 4, 4, 0, 3, 10, 11],
    [0x0e, 3, 8, 1, 12],
    [0x0f, 3, 9, 0],
  ])
  expect(session.records.at(-1)).toEqual([0x0e, 0, 12, 7, 0x0b, 0, 4, 2, 2, 1, 0])
  expect(session.closes).toEqual([])
  session.wire.close()
})

test("rejects a different track before opening attachment data", () => {
  let opened = 0
  const session = peer(async () => {
    opened++
    return new ReadableStream()
  })
  session.stream(0, setup.length, subscription(50))
  expect(opened).toBe(0)
  expect(session.closes).toEqual([1008])
  expect(session.records.some((frame) => frame[1] === 3)).toBe(false)
})

test("revocation cancels a pending attachment reader without FIN or replay", async () => {
  let cancelCount = 0
  let pull!: () => void
  const pulled = new Promise<void>((resolve) => (pull = resolve))
  let cancel!: () => void
  const canceled = new Promise<void>((resolve) => (cancel = resolve))
  const session = peer(async () => new ReadableStream({
    pull,
    cancel() {
      cancelCount++
      cancel()
    },
  }, { highWaterMark: 0 }))
  session.stream(0, setup.length, subscribe)
  await pulled
  session.wire.close()
  session.wire.close()
  session.receive([0x11, 3, 30])
  await canceled
  expect(cancelCount).toBe(1)
  expect(session.closes).toEqual([1000])
  expect(session.records.some((frame) => frame[0] === 0x0f)).toBe(false)
})

test("cancels attachment data that arrives after the socket has closed", async () => {
  let resolve!: (stream: ReadableStream<Uint8Array>) => void
  const source = new Promise<ReadableStream<Uint8Array>>((done) => (resolve = done))
  let cancel!: () => void
  const canceled = new Promise<void>((done) => (cancel = done))
  const session = peer(() => source)
  session.stream(0, setup.length, subscribe)
  session.wire.close()
  resolve(new ReadableStream({ cancel }))
  await canceled
  expect(session.records.filter((frame) => frame[1] === 3)).toEqual([])
  expect(session.closes).toEqual([1000])
})

test("sends a 65536-byte object across bounded QMux records without changing the payload", async () => {
  const payload = Uint8Array.from({ length: 65_536 }, (_, index) => index % 251)
  const session = peer(async () => new ReadableStream({
    start(controller) {
      controller.enqueue(payload)
      controller.enqueue(Uint8Array.of(65536 % 251))
      controller.close()
    },
  }))
  session.receive([0x10, 0x80, 2, 0, 0, 0x11, 3, 0x80, 2, 0, 0])
  session.stream(0, setup.length, subscribe)
  await session.waitForRecords(13)
  const records = session.records.filter((record) => record[1] === 3)
  const body = new Uint8Array(payload.length + 12)
  let position = 0
  for (const record of records) {
    expect(record.length).toBeLessThanOrEqual(16_382)
    const lengthAt = 2 + (1 << ((record[2] ?? 0) >> 6))
    const payloadAt = lengthAt + (1 << ((record[lengthAt] ?? 0) >> 6))
    body.set(record.slice(payloadAt), position)
    position += record.length - payloadAt
  }
  expect(body.slice(0, 9)).toEqual(Uint8Array.of(0x18, 0, 0, 128, 0, 0x80, 1, 0, 0))
  expect(body.slice(9, -3)).toEqual(payload)
  expect(body.slice(-3)).toEqual(Uint8Array.of(0, 1, 65536 % 251))
  expect(records.at(-1)?.[0]).toBe(0x0f)
  session.wire.close()
})
