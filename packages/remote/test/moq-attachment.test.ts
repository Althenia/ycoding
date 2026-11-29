import assert from "node:assert/strict"
import { expect, test } from "bun:test"
import { openMoqAttachment } from "../src/moq-attachment"

const endpoint = new URL("wss://relay.example.test/attachment?connectionEpoch=epoch-1&requestID=1&transferID=transfer-1")
const token = "qmux-01.moqt-16"
const magic = [255, 81, 83, 48, 13, 10, 13, 10]
const serverParams = [...magic, 11, 4, 2, 0x60, 0, 6, 2, 0x50, 0, 8, 1, 2]
const serverSetup = [0x21, 0, 3, 1, 2, 4]
const subscribed = [0x04, 0, 3, 0, 0, 0]
const done = [0x0b, 0, 4, 0, 2, 1, 0]
const group = [0x18, 0, 0, 128]

function integer(value: number) {
  if (value < 64) return [value]
  if (value < 16384) return [0x40 + (value >> 8), value & 255]
  return [0x80 + (value >> 24), (value >> 16) & 255, (value >> 8) & 255, value & 255]
}

class Peer extends EventTarget implements WebSocket {
  readonly url = endpoint.href
  readonly URL = this.url
  readonly extensions = ""
  readonly bufferedAmount = 0
  readonly CONNECTING = 0
  readonly OPEN = 1
  readonly CLOSING = 2
  readonly CLOSED = 3
  readonly readyState = 1
  onopen = null
  onmessage = null
  onerror = null
  onclose = null
  protocol = ""
  binaryType: WebSocket["binaryType"] = "nodebuffer"
  readonly sent: number[][] = []
  closes = 0

  send(bytes: Parameters<WebSocket["send"]>[0]) {
    if (!(bytes instanceof Uint8Array)) throw new Error("Expected a binary QMux record")
    this.sent.push([...bytes])
  }

  ping(): never { throw new Error("Expected QMux ping, not WebSocket ping") }
  pong(): never { throw new Error("Expected QMux pong, not WebSocket pong") }
  terminate(): never { throw new Error("Expected a browser WebSocket close") }

  close() {
    this.closes++
  }

  open(protocol = token) {
    this.protocol = protocol
    this.dispatchEvent(new Event("open"))
  }

  receive(data: readonly number[]) {
    this.dispatchEvent(new MessageEvent("message", { data: Uint8Array.from(data).buffer }))
  }

  stream(id: number, offset: number, data: readonly number[], fin = false) {
    this.receive([fin ? 0x0f : 0x0e, id, ...integer(offset), ...integer(data.length), ...data])
  }
}

function connection(size: number) {
  const server = new Peer()
  const abort = new AbortController()
  const stream = openMoqAttachment(endpoint, "transfer-1", BigInt(size), abort.signal, (url, requested) => {
    expect(url).toBe(endpoint.href)
    expect(requested).toBe(token)
    return server
  })
  async function admit() {
    server.open()
    server.receive(serverParams)
    server.stream(0, 0, serverSetup)
    server.stream(0, serverSetup.length, subscribed)
    return (await stream).getReader()
  }
  return { server, stream, abort, admit }
}

test("offers the exact binding and subscribes only after fragmented SERVER_SETUP", async () => {
  const { server, stream, abort } = connection(1)
  let admitted = false
  void stream.then(() => { admitted = true })
  server.open()
  expect(server.binaryType).toBe("arraybuffer")
  server.receive(serverParams)
  expect(server.sent[1]).toEqual([0x0e, 0, 0, 4, 0x20, 0, 1, 0])
  server.stream(0, 0, serverSetup.slice(0, 2))
  expect(server.sent).toHaveLength(2)
  server.stream(0, 2, serverSetup.slice(2))
  expect(server.sent[2]).toEqual([
    0x0e, 0, 4, 36, 3, 0, 33, 0, 2, 7, 121, 99, 111, 100, 105, 110, 103,
    10, 97, 116, 116, 97, 99, 104, 109, 101, 110, 116, 10, 116, 114, 97, 110, 115, 102, 101, 114, 45, 49, 0,
  ])
  await Promise.resolve()
  expect(admitted).toBe(false)
  server.stream(0, 6, subscribed)
  const body = await stream
  expect(admitted).toBe(true)
  await body.cancel()
  abort.abort()
  expect(server.closes).toBe(1)
})

test("rejects a different negotiated subprotocol before sending data", async () => {
  const { server, stream } = connection(1)
  server.open("qmux-02.moqt-16")
  await assert.rejects(stream)
  expect(server.sent).toEqual([])
  expect(server.closes).toBe(1)
})

test("grants more QMux credit only when a split 65536-byte object is read", async () => {
  const { server, admit, abort } = connection(65_537)
  const reader = await admit()
  expect(server.sent[0]).toEqual([
    ...magic, 19, 4, 4, ...integer(65_545 + 4_096), 5, 2, ...integer(4_096), 7, 4, ...integer(65_545), 9, 1, 1,
  ])
  const value = Uint8Array.from({ length: 65_536 }, (_, index) => index % 251)
  const wire = [...group, 0, ...integer(value.length), ...value]
  const records = [...server.sent]
  for (let at = 0; at < wire.length;) {
    const end = Math.min(at + (at < 12 ? 2 : 16350), wire.length)
    server.stream(3, at, wire.slice(at, end))
    at = end
  }
  expect(server.sent).toEqual(records)
  expect(await reader.read()).toEqual({ done: false, value })
  expect(server.sent.at(-1)).toEqual([0x11, 3, ...integer(65_545 + 65_541), 0x10, ...integer(65_545 + 4_096 + 65_541)])

  server.stream(3, wire.length, [0, 1, 123], true)
  expect(await reader.read()).toEqual({ done: false, value: Uint8Array.of(123) })
  const eof = reader.read()
  let ended = false
  void eof.then(() => { ended = true })
  await Promise.resolve()
  expect(ended).toBe(false)
  server.stream(0, 12, done)
  expect(await eof).toEqual({ done: true, value: undefined })
  expect(abort.signal.aborted).toBe(false)
  expect(server.closes).toBe(1)
})

test.each([
  ["wrong group", [0x18, 0, 1, 128, 0, 1, 42]],
  ["wrong alias", [0x18, 1, 0, 128, 0, 1, 42]],
  ["nonconsecutive object", [...group, 1, 1, 42]],
  ["too many payload bytes", [...group, 0, 2, 42, 43]],
  ["empty object in a nonempty attachment", [...group, 0, 0, 0]],
  ["FIN before the declared length", [...group, 0, 1]],
] as const)("rejects %s", async (_, bytes) => {
  const { server, admit } = connection(1)
  const reader = await admit()
  server.stream(3, 0, bytes, true)
  await assert.rejects(reader.read())
  expect(server.closes).toBe(1)
})

test("a WebSocket disconnect after FIN without PUBLISH_DONE errors the stream", async () => {
  const { server, admit } = connection(1)
  const reader = await admit()
  server.stream(3, 0, [...group, 0, 1, 42], true)
  expect(await reader.read()).toEqual({ done: false, value: Uint8Array.of(42) })
  const eof = reader.read()
  server.dispatchEvent(new Event("close"))
  await assert.rejects(eof)
})

test("reading a small object releases enough credit to finish an overlapping final object", async () => {
  const { server, admit } = connection(65_537)
  const reader = await admit()
  const value = new Uint8Array(65_536).fill(7)
  const wire = [...group, 0, 1, 42, 0, ...integer(value.length), ...value]
  const limit = 65_545
  for (let at = 0; at < limit;) {
    const end = Math.min(at + 16_350, limit)
    server.stream(3, at, wire.slice(at, end))
    at = end
  }
  expect(await reader.read()).toEqual({ done: false, value: Uint8Array.of(42) })
  expect(server.sent.at(-1)).toEqual([0x11, 3, ...integer(limit + 3), 0x10, ...integer(limit + 3 + 4096)])
  server.stream(3, limit, wire.slice(limit), true)
  server.stream(0, 12, done)
  expect(await reader.read()).toEqual({ done: false, value })
  expect(await reader.read()).toEqual({ done: true, value: undefined })
})

test("rejects a publisher that exceeds the advertised stream credit", async () => {
  const { server, admit } = connection(65_537)
  const reader = await admit()
  const wire = [...group, 0, ...integer(65_536), ...new Uint8Array(65_536)]
  for (let at = 0; at < wire.length;) {
    const end = Math.min(at + 16_350, wire.length)
    server.stream(3, at, wire.slice(at, end))
    at = end
  }
  server.stream(3, wire.length, [0, 1, 42])
  await assert.rejects(reader.read())
  expect(server.closes).toBe(1)
})

test("rejects unsuccessful PUBLISH_DONE even after all expected bytes and FIN", async () => {
  const { server, admit } = connection(1)
  const reader = await admit()
  server.stream(3, 0, [...group, 0, 1, 42], true)
  server.stream(0, 12, [0x0b, 0, 4, 0, 1, 1, 0])
  await assert.rejects(reader.read())
})

test("finishes an empty attachment only after its normal empty object and both terminal records", async () => {
  const { server, admit } = connection(0)
  const reader = await admit()
  server.stream(0, 12, done)
  server.stream(3, 0, [...group, 0, 0, 0], true)
  expect(await reader.read()).toEqual({ done: true, value: undefined })
  expect(server.closes).toBe(1)
})

test("aborts a pending upgrade and a pending body read without providing EOF", async () => {
  const first = connection(1)
  const reason = new Error("attachment revoked")
  first.abort.abort(reason)
  await assert.rejects(first.stream, (error) => error === reason)
  first.server.open()
  expect(first.server.sent).toEqual([])
  expect(first.server.closes).toBe(1)

  const retry = connection(1)
  const reader = await retry.admit()
  const piece = reader.read()
  retry.abort.abort(reason)
  await assert.rejects(piece, (error) => error === reason)
  retry.server.stream(3, 0, [...group, 0, 1, 42], true)
  expect(retry.server.closes).toBe(1)
})

test("does not open a socket for a mismatched URL selector", async () => {
  const signal = new AbortController().signal
  await assert.rejects(openMoqAttachment(endpoint, "another-track", 1n, signal, () => {
    throw new Error("must not construct a socket")
  }), /Invalid attachment binding/)
})
