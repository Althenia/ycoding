import { afterEach, expect, test } from "bun:test"
import { isFieldSet, type MessageInitShape } from "@bufbuild/protobuf"
import { BinaryReader } from "@bufbuild/protobuf/wire"
import { create, encodeStrict, VoiceError, VoicePacketSchema, VoicePersona, VoiceProvider, VoiceStartSchema, VoiceStatus } from "../src/protocol/v5"
import {
  MOQ_PUBLISH_DONE_TRACK_ENDED,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
  MOQ_SUBPROTOCOL,
  MoqCarrier,
  type MoqTrackEvent,
  type MoqTrackFrame,
} from "../src/protocol/v5/moq"
import { decodeVoicePacket } from "../src/protocol/v5/voice"
import {
  createRelayConnection, handoffBinary, PeerRole, receiveBinary, ReservationBudget, startVoice, WireLimit,
  VoiceStartError, voiceCatalog, type VoiceEvent, type VoiceOptions, type VoiceStream,
} from "../src/remote"
import { createRemoteTransport, type RemoteTransport } from "../src/remote/transport"

const input = { sessionID: "ses_example", provider: "geminiLive", clientEpoch: "epoch-1" } as const
const conversationId = "110e8400-e29b-41d4-a716-446655440000"
const clients: RemoteTransport[] = []
afterEach(() => {
  for (const client of clients.splice(0)) client.close()
})

class Peer extends EventTarget {
  readyState = 1
  bufferedAmount = 0
  readonly protocol = MOQ_SUBPROTOCOL
  readonly carrier: MoqCarrier
  readonly connection = createRelayConnection(PeerRole.REMOTE_CLIENT, "connection", "source", 0, new ReservationBudget(32 << 20))
  readonly events: MoqTrackEvent[] = []
  readonly frames: MoqTrackFrame[] = []
  readonly controls: string[] = []
  readonly failures: string[] = []
  private started = false
  constructor(mode: "tracks" | "legacy") {
    super()
    this.carrier = MoqCarrier.create({ side: "responder", mode, maxIncomingFrameBytes: WireLimit.CLIENT_FRAME_BYTES })
  }
  transmit(records: readonly Uint8Array[]) {
    for (const record of records) this.dispatchEvent(new MessageEvent("message", { data: record.slice().buffer }))
  }
  send(record: Uint8Array) {
    if (!this.started) {
      this.started = true
      this.transmit(this.carrier.start())
    }
    const result = this.carrier.receive(record)
    if (result.failure) this.failures.push(result.failure)
    this.events.push(...result.events)
    this.frames.push(...result.trackFrames)
    this.transmit(result.send)
    if (result.ready && this.connection.state === "hello") this.connection.setTracks(result.mode === "tracks")
    for (const frame of result.frames) {
      const incoming = receiveBinary(this.connection, frame, 0)
      this.controls.push(incoming.frame?.body.case ?? "invalid")
      const decisions = handoffBinary(this.connection, (bytes) => this.transmit(this.carrier.send(bytes)), 0)
      if ([...incoming.decisions, ...decisions].some((item) => item.type === "closed")) this.failures.push("closed")
    }
  }
  close() {
    this.readyState = 3
    this.dispatchEvent(new Event("close"))
  }
  reverse(epoch: string) {
    const result = this.carrier.subscribe(`voice/v1/${epoch}/in`)
    this.transmit(result.send)
    return result.requestID
  }
  subscription(track: string) {
    const event = this.events.findLast((item) => item.type === "subscribe" && item.track === track)
    if (!event) throw new Error(`Missing subscription: ${track}`)
    return event.requestID
  }
  packet(id: number, sequence: bigint, body: MessageInitShape<typeof VoicePacketSchema>["body"],
    clientEpoch: string = input.clientEpoch, conversation = conversationId) {
    const bytes = encodeStrict(VoicePacketSchema, create(VoicePacketSchema, {
      clientEpoch, sequence, conversationId: conversation, body,
    }))
    this.transmit(this.carrier.sendOnTrack(id, bytes))
  }
  sent() {
    return this.frames.map((frame) => decodeVoicePacket(frame.bytes, "in"))
  }
}

function fixture(mode: "tracks" | "legacy" = "tracks") {
  const peer = new Peer(mode)
  const lost: string[] = []
  const timers = new Map<() => void, number>()
  const client = createRemoteTransport({
    url: "wss://example.invalid", revision: () => 0, admit: () => false, now: () => 0,
    createSocket: () => peer as unknown as WebSocket,
    handlers: { onSubscriptionLost: (id) => lost.push(id) },
    schedule(callback, ms) {
      timers.set(callback, ms)
      return () => { timers.delete(callback) }
    },
  })
  clients.push(client)
  client.connect()
  peer.dispatchEvent(new Event("open"))
  expect(client.status().kind).toBe("open")
  function negotiate(options: VoiceOptions = input) {
    const pending = startVoice(client, options)
    const id = peer.subscription(`voice/v1/${options.clientEpoch}/out`)
    peer.transmit(peer.carrier.acceptSubscribe(id, 1))
    const reverse = peer.reverse(options.clientEpoch)
    return { pending, id, reverse }
  }
  async function ready(options: VoiceOptions = input) {
    const pair = negotiate(options)
    peer.packet(pair.id, 1n, { case: "ready", value: {} }, options.clientEpoch)
    return { id: pair.id, reverse: pair.reverse, stream: await pair.pending }
  }
  return { peer, client, timers, lost, negotiate, ready }
}

async function drain(stream: VoiceStream) {
  const events: VoiceEvent[] = []
  for await (const event of stream) events.push(event)
  return events
}

async function rejected(start: Promise<VoiceStream>, code: VoiceStartError["code"]) {
  const result = await start.catch((error: unknown) => error)
  expect(result).toBeInstanceOf(VoiceStartError)
  expect(result).toMatchObject({ code })
}

test("voice requires an established tracks connection and does not connect implicitly", async () => {
  const client = createRemoteTransport({ url: "wss://example.invalid", revision: () => 0, admit: () => false })
  const remote = await import("../src/remote")
  expect(typeof remote.startVoice).toBe("function")
  await rejected(remote.startVoice(client, input), "unavailable")
  expect(client.status().kind).toBe("idle")
  const legacy = fixture("legacy")
  await rejected(startVoice(legacy.client, input), "unavailable")
  expect(legacy.peer.events).toHaveLength(0)
  expect(legacy.peer.controls).not.toContain("request")
})

test("only a matching pair can start, and only ready unlocks a stream", async () => {
  const f = fixture()
  const peer = f.peer
  peer.reverse(input.clientEpoch)
  expect(peer.events.at(-1)?.type).toBe("subscribeError")
  const pending = startVoice(f.client, input)
  const id = peer.subscription("voice/v1/epoch-1/out")
  await rejected(startVoice(f.client, input), "overloaded")
  peer.reverse("other")
  expect(peer.events.at(-1)?.type).toBe("subscribeError")
  const reverse = peer.reverse(input.clientEpoch)
  expect(peer.events.at(-1)).toMatchObject({ type: "subscribeOk", requestID: reverse })
  peer.reverse(input.clientEpoch)
  expect(peer.events.at(-1)?.type).toBe("subscribeError")
  expect(peer.frames).toHaveLength(0)
  peer.transmit(peer.carrier.acceptSubscribe(id, 1))
  expect(peer.frames).toHaveLength(1)
  expect(peer.frames[0]).toMatchObject({ requestID: reverse, track: "voice/v1/epoch-1/in", subgroup: 0 })
  expect(peer.sent()[0]).toMatchObject({
    clientEpoch: input.clientEpoch, sequence: 1n, conversationId: "",
    body: { case: "start", value: { sessionId: input.sessionID, provider: VoiceProvider.GEMINI_LIVE } },
  })
  peer.packet(id, 1n, { case: "ready", value: {} }, "other", "other")
  peer.packet(id, 1n, { case: "ready", value: {} })
  const stream = await pending
  expect(stream.conversationID).toBe(conversationId)
  const pcm = new Uint8Array(960).fill(7)
  stream.sendAudio(pcm)
  stream.mute(true)
  stream.sendAudio(pcm)
  stream.mute(false)
  peer.packet(id, 2n, { case: "audio", value: { outputId: "out-1", pcm } })
  stream.interrupt("out-1", 123)
  stream.stop()
  stream.stop()
  stream.sendAudio(pcm)
  const packets = peer.sent().slice(1)
  expect(packets.map((item) => item?.sequence)).toEqual([2n, 3n, 4n, 5n, 6n])
  expect(packets.every((item) => item?.clientEpoch === input.clientEpoch && item.conversationId === conversationId)).toBe(true)
  expect(packets.map((item) => item?.body)).toMatchObject([
    { case: "audio", value: { pcm } }, { case: "muted", value: true }, { case: "muted", value: false },
    { case: "interrupt", value: { outputId: "out-1", playedSamples: 123n } }, { case: "stop" },
  ])
  expect(await drain(stream)).toEqual([{ type: "end" }])
  expect(peer.events).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: id }))
  expect(peer.events).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: reverse }))
  expect(peer.controls).not.toContain("request")
  expect(peer.failures).toEqual([])
})

test("stale epoch, conversation, sequence and interrupted output never reach playback", async () => {
  const f = fixture()
  const pair = await f.ready({ ...input, provider: "openaiRealtime" })
  expect(f.peer.sent()[0]?.body.value).toMatchObject({ provider: VoiceProvider.OPEN_AI_REALTIME })
  const pcm = Uint8Array.of(1, 2)
  const audio = { case: "audio", value: { pcm, outputId: "out-1" } } as const
  f.peer.packet(pair.id, 2n, audio)
  pair.stream.interrupt("out-1", 1)
  f.peer.packet(pair.id, 3n, audio)
  f.peer.packet(pair.id, 4n, { case: "status", value: VoiceStatus.LISTENING })
  f.peer.packet(pair.id, 4n, { case: "end", value: {} })
  f.peer.packet(pair.id, 5n, { case: "end", value: {} }, "other")
  f.peer.packet(pair.id, 5n, { case: "end", value: {} }, input.clientEpoch, "other")
  f.peer.packet(pair.id, 5n, { case: "audio", value: { pcm, outputId: "out-2" } })
  f.peer.packet(pair.id, 6n, { case: "end", value: {} })
  expect(await drain(pair.stream)).toEqual([
    { type: "status", status: "listening" }, { type: "audio", pcm, outputID: "out-2" }, { type: "end" },
  ])
  expect(f.peer.failures).toEqual([])
})

test("a server interruption follows its audio once and accepts one cumulative playback cursor", async () => {
  const f = fixture()
  const pair = await f.ready()
  const interrupted = { case: "status", value: VoiceStatus.INTERRUPTED } as const
  const pcm = new Uint8Array(960).fill(1)
  const audio = { case: "audio", value: { pcm, outputId: "first" } } as const
  f.peer.packet(pair.id, 2n, interrupted)
  f.peer.packet(pair.id, 3n, audio)
  f.peer.packet(pair.id, 4n, audio)
  f.peer.packet(pair.id, 5n, interrupted)
  f.peer.packet(pair.id, 6n, interrupted)
  f.peer.packet(pair.id, 7n, audio)
  const events = pair.stream[Symbol.asyncIterator]()
  const expected = { type: "audio", outputID: "first", pcm }
  expect((await events.next()).value).toEqual(expected)
  expect((await events.next()).value).toEqual(expected)
  expect((await events.next()).value).toEqual({ type: "status", status: "interrupted" })
  pair.stream.interrupt("first", 961)
  pair.stream.interrupt("first", 713)
  pair.stream.interrupt("first", 714)
  f.peer.packet(pair.id, 8n, interrupted)
  f.peer.packet(pair.id, 9n, { case: "audio", value: { outputId: "second", pcm } })
  f.peer.packet(pair.id, 10n, audio)
  f.peer.packet(pair.id, 11n, { case: "end", value: {} })
  expect(f.peer.sent().slice(1)).toMatchObject([{
    sequence: 2n, body: { case: "interrupt", value: { outputId: "first", playedSamples: 713n } },
  }])
  expect(await drain(pair.stream)).toEqual([{ type: "audio", outputID: "second", pcm }, { type: "end" }])
})

test("only current ordered audio permits a local cut and stale attempts never consume sequence or silence the next output", async () => {
  const f = fixture()
  const pair = await f.ready()
  const stream = pair.stream
  const pcm = Uint8Array.of(1, 0, 2, 0)
  const audio = (outputId: string) => ({ case: "audio", value: { outputId, pcm } } as const)
  const interrupted = { case: "status", value: VoiceStatus.INTERRUPTED } as const
  stream.interrupt("a", 0)
  f.peer.packet(pair.id, 2n, audio("a"))
  stream.interrupt("b", 0)
  f.peer.packet(pair.id, 3n, { case: "status", value: VoiceStatus.SPEAKING })
  f.peer.packet(pair.id, 4n, audio("b"))
  f.peer.packet(pair.id, 5n, audio("a"))
  f.peer.packet(pair.id, 6n, audio("c"), "stale")
  f.peer.packet(pair.id, 6n, audio("c"), input.clientEpoch, "stale")
  f.peer.packet(pair.id, 5n, audio("c"))
  stream.interrupt("a", 1)
  stream.interrupt("c", 0)
  stream.interrupt("b", 3)
  expect(f.peer.frames).toHaveLength(1)
  stream.interrupt("b", 2)
  stream.interrupt("b", 1)
  f.peer.packet(pair.id, 6n, interrupted)
  f.peer.packet(pair.id, 7n, audio("b"))
  f.peer.packet(pair.id, 8n, audio("c"))
  f.peer.packet(pair.id, 9n, interrupted, "stale")
  f.peer.packet(pair.id, 8n, interrupted)
  stream.interrupt("b", 0)
  f.peer.packet(pair.id, 9n, audio("c"))
  f.peer.packet(pair.id, 10n, audio("d"))
  stream.interrupt("d", 0)
  f.peer.packet(pair.id, 11n, audio("b"))
  f.peer.packet(pair.id, 12n, audio("a"))
  f.peer.packet(pair.id, 13n, { case: "end", value: {} })
  expect(f.peer.sent().slice(1)).toMatchObject([
    { sequence: 2n, body: { case: "interrupt", value: { outputId: "b", playedSamples: 2n } } },
    { sequence: 3n, body: { case: "interrupt", value: { outputId: "d", playedSamples: 0n } } },
  ])
  expect(await drain(stream)).toEqual([
    { type: "audio", outputID: "a", pcm }, { type: "status", status: "speaking" },
    { type: "audio", outputID: "c", pcm }, { type: "audio", outputID: "c", pcm }, { type: "end" },
  ])
})

test("output identity history admits 4096 distinct IDs then overloads instead of reviving an old ID", async () => {
  const f = fixture()
  const pair = await f.ready()
  const events = pair.stream[Symbol.asyncIterator]()
  const audio = (outputId: string) => ({ case: "audio", value: { outputId, pcm: Uint8Array.of(0, 1) } } as const)
  for (let index = 0; index < 4096; index++) {
    const outputID = `item-${index}`
    f.peer.packet(pair.id, BigInt(index + 2), audio(outputID))
    expect((await events.next()).value).toMatchObject({ type: "audio", outputID })
  }
  f.peer.packet(pair.id, 4098n, audio("item-0"))
  f.peer.packet(pair.id, 4099n, audio("item-4095"))
  expect((await events.next()).value).toMatchObject({ type: "audio", outputID: "item-4095" })
  f.peer.packet(pair.id, 4100n, audio("item-4096"))
  f.peer.packet(pair.id, 4101n, { case: "end", value: {} })
  expect(await drain(pair.stream)).toEqual([{ type: "error", error: "overloaded" }, { type: "end" }])
  expect(f.client.status().kind).toBe("open")
  expect(f.peer.failures).toEqual([])
})

test("a local cut removes only its own buffered audio and interruption signal", async () => {
  const f = fixture()
  const pair = await f.ready()
  const pcm = Uint8Array.of(1, 0)
  const interrupted = { case: "status", value: VoiceStatus.INTERRUPTED } as const
  f.peer.packet(pair.id, 2n, { case: "audio", value: { outputId: "old", pcm } })
  f.peer.packet(pair.id, 3n, interrupted)
  f.peer.packet(pair.id, 4n, { case: "audio", value: { outputId: "current", pcm } })
  f.peer.packet(pair.id, 5n, interrupted)
  f.peer.packet(pair.id, 6n, { case: "status", value: VoiceStatus.THINKING })
  pair.stream.interrupt("current", 0)
  f.peer.packet(pair.id, 7n, { case: "end", value: {} })
  expect(await drain(pair.stream)).toEqual([
    { type: "audio", outputID: "old", pcm }, { type: "status", status: "interrupted" },
    { type: "status", status: "thinking" }, { type: "end" },
  ])
})

test("abort after Start before Ready retires both legs before an immediate fresh attempt", async () => {
  const f = fixture()
  const controller = new AbortController()
  const old = f.negotiate({ ...input, signal: controller.signal })
  expect(f.peer.sent()[0]?.body.case).toBe("start")
  const late = f.peer.carrier.sendOnTrack(old.id, encodeStrict(VoicePacketSchema, create(VoicePacketSchema, {
    clientEpoch: input.clientEpoch, sequence: 1n, conversationId: "old", body: { case: "ready", value: {} },
  })))
  expect(late.length).toBeGreaterThan(0)
  const transmit = f.peer.transmit.bind(f.peer)
  const held: Uint8Array[] = [...late]
  f.peer.transmit = (records) => { held.push(...records) }
  controller.abort()
  const next = f.negotiate({ ...input, clientEpoch: "fresh" })
  await rejected(old.pending, "unavailable")
  expect(f.peer.events).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: old.id }))
  expect(f.peer.events).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: old.reverse }))
  f.peer.transmit = transmit
  transmit(held)
  f.peer.reverse(input.clientEpoch)
  expect(f.peer.events.at(-1)?.type).toBe("subscribeError")
  f.peer.packet(next.id, 1n, { case: "ready", value: {} }, "fresh")
  const stream = await next.pending
  expect(stream.conversationID).toBe(conversationId)
  f.peer.packet(next.id, 2n, { case: "status", value: VoiceStatus.SPEAKING }, input.clientEpoch)
  f.peer.packet(next.id, 2n, { case: "status", value: VoiceStatus.LISTENING }, "fresh")
  f.peer.packet(next.id, 3n, { case: "end", value: {} }, "fresh")
  expect(await drain(stream)).toEqual([{ type: "status", status: "listening" }, { type: "end" }])
  expect(f.peer.sent().map((packet) => [packet?.clientEpoch, packet?.sequence, packet?.body.case])).toEqual([
    [input.clientEpoch, 1n, "start"], ["fresh", 1n, "start"],
  ])
  expect(f.peer.failures).toEqual([])
})

test("startup validation, refusal, provider error, abort and timeout release the pair", async () => {
  const f = fixture()
  const handshake = [{ type: "subscribe", requestID: 4, track: "index", receiptID: "delivery:4" }]
  expect(f.peer.events).toEqual(handshake)
  for (const invalid of [{ clientEpoch: "x/y" }, { clientEpoch: "a".repeat(65) }, { sessionID: "a\nb" }, { sessionID: "é".repeat(65) }])
    await rejected(startVoice(f.client, { ...input, ...invalid }), "invalid")
  expect(f.peer.events).toEqual(handshake)
  const refused = startVoice(f.client, input)
  f.peer.transmit(f.peer.carrier.rejectSubscribe(f.peer.subscription("voice/v1/epoch-1/out"), MOQ_REQUEST_ERROR_UNAUTHORIZED, "refused"))
  await rejected(refused, "denied")
  const pair = f.negotiate()
  f.peer.packet(pair.id, 1n, { case: "error", value: VoiceError.PROVIDER }, input.clientEpoch, "")
  await rejected(pair.pending, "provider")
  const controller = new AbortController()
  const aborted = startVoice(f.client, { ...input, signal: controller.signal })
  controller.abort()
  await rejected(aborted, "unavailable")
  const stalled = startVoice(f.client, input)
  for (const [callback, ms] of f.timers) if (ms === 30_000) callback()
  await rejected(stalled, "unavailable")
  expect(Array.from(f.timers.values())).not.toContain(30_000)
  f.peer.reverse(input.clientEpoch)
  expect(f.peer.events.at(-1)?.type).toBe("subscribeError")
  expect(f.client.status().kind).toBe("open")
  expect(f.peer.failures).toEqual([])
})

test("malformed objects, direction faults and invalid sends end only voice across repeated starts", async () => {
  const f = fixture()
  const peer = f.peer
  const live = f.client.request("event.subscribe", { sessionID: input.sessionID })
  const sibling = peer.subscription(`session/${input.sessionID}/live`)
  peer.transmit(peer.carrier.acceptSubscribe(sibling, 1))
  expect((await live).status).toBe("ok")
  const faults = [
    (id: number) => peer.transmit(peer.carrier.sendOnTrack(id, new Uint8Array(1537))),
    (id: number) => peer.packet(id, 2n, { case: "muted", value: false }),
    (id: number) => peer.packet(id, 2n, { case: "audio", value: { pcm: new Uint8Array(2) } }),
    (id: number) => peer.transmit(peer.carrier.sendOnTrack(id, Uint8Array.of(1), { subgroup: 1 })),
    (_: number, stream: VoiceStream) => stream.sendAudio(new Uint8Array(961)),
    (_: number, stream: VoiceStream) => stream.sendAudio(new Uint8Array(3)),
    (_: number, stream: VoiceStream) => stream.interrupt("", 0),
    (_: number, stream: VoiceStream) => stream.interrupt("out-1", -1),
  ]
  for (const [index, fault] of faults.entries()) {
    const pair = await f.ready({ ...input, clientEpoch: `epoch-${index}` })
    fault(pair.id, pair.stream)
    expect(await drain(pair.stream)).toEqual([{ type: "error", error: "invalid" }, { type: "end" }])
  }
  expect(peer.frames).toHaveLength(faults.length)
  expect(f.lost).toEqual([])
  peer.transmit(peer.carrier.publishDone(sibling, MOQ_PUBLISH_DONE_TRACK_ENDED, "complete"))
  expect(f.lost).toEqual([input.sessionID])
  expect(peer.failures).toEqual([])
  expect(f.client.status().kind).toBe("open")
})

test("queues fail closed on stalled playback and socket backpressure", async () => {
  const f = fixture()
  const downstream = await f.ready()
  for (let sequence = 2n; sequence <= 34n; sequence++) f.peer.packet(downstream.id, sequence, {
    case: "audio", value: { pcm: new Uint8Array(960), outputId: "out-1" },
  })
  const overloaded: VoiceEvent[] = [{ type: "error", error: "overloaded" }, { type: "end" }]
  expect(await drain(downstream.stream)).toEqual(overloaded)
  const upstream = await f.ready({ ...input, clientEpoch: "epoch-2" })
  f.peer.bufferedAmount = 1 << 20
  upstream.stream.sendAudio(new Uint8Array(960))
  expect(await drain(upstream.stream)).toEqual(overloaded)
  expect(f.peer.sent().map((item) => item?.body.case)).toEqual(["start", "start"])
  expect(f.peer.failures).toEqual([])
})

test("errors and disconnect settle pending reads and starts without replay", async () => {
  const f = fixture()
  const pair = await f.ready()
  const pending = drain(pair.stream)
  f.peer.packet(pair.id, 2n, { case: "error", value: VoiceError.PROVIDER })
  expect(await pending).toEqual([{ type: "error", error: "provider" }, { type: "end" }])
  const active = await f.ready({ ...input, clientEpoch: "epoch-2" })
  const reading = drain(active.stream)
  f.peer.close()
  expect(await reading).toEqual([{ type: "error", error: "unavailable" }, { type: "end" }])
  active.stream.sendAudio(new Uint8Array(2))
  expect(f.peer.frames).toHaveLength(2)
  const other = fixture()
  const starting = startVoice(other.client, input)
  other.client.close()
  await rejected(starting, "unavailable")
  expect(other.timers.size).toBe(0)
})

test("media before readiness, cancellation by either peer, and iterator return retire both tracks", async () => {
  const f = fixture()
  const early = f.negotiate()
  f.peer.packet(early.id, 1n, { case: "audio", value: { pcm: new Uint8Array(2), outputId: "out-1" } })
  await rejected(early.pending, "invalid")
  const active = await f.ready({ ...input, clientEpoch: "epoch-2" })
  f.peer.transmit(f.peer.carrier.unsubscribe(active.reverse))
  expect(await drain(active.stream)).toEqual([{ type: "error", error: "unavailable" }, { type: "end" }])
  const controller = new AbortController()
  const cancelled = await f.ready({ ...input, clientEpoch: "epoch-3", signal: controller.signal })
  controller.abort()
  expect(await drain(cancelled.stream)).toEqual([{ type: "end" }])
  expect(f.peer.sent().at(-1)?.body.case).toBe("stop")
  const last = await f.ready({ ...input, clientEpoch: "epoch-4" })
  const events = last.stream[Symbol.asyncIterator]()
  await events.return?.()
  expect((await events.next()).done).toBe(true)
  expect(f.peer.events).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: last.id }))
  expect(f.peer.events).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: last.reverse }))
  expect(f.peer.failures).toEqual([])
})

test("selected voice, persona, locale, speed and preview reach the start packet and unsupported choices are refused", async () => {
  const f = fixture()
  const selected = {
    ...input, provider: "openaiRealtime", voice: "cedar", persona: "coach", locale: "th-TH", speedPercent: 125, preview: true, profile: "work key",
  } as const
  const pair = f.negotiate(selected)
  const start = f.peer.sent().at(-1)?.body
  expect(start?.case).toBe("start")
  expect(start?.value).toMatchObject({
    sessionId: input.sessionID, provider: VoiceProvider.OPEN_AI_REALTIME, voice: "cedar",
    persona: VoicePersona.COACH, locale: "th-TH", speedPercent: 125, preview: true, profile: "work key",
  })
  f.peer.packet(pair.id, 1n, { case: "error", value: VoiceError.UNSUPPORTED }, input.clientEpoch, "")
  await rejected(pair.pending, "unsupported")
  const plain = f.negotiate({ ...input, clientEpoch: "epoch-plain" })
  const bare = f.peer.sent().at(-1)?.body
  expect(bare?.case).toBe("start")
  expect(Object.keys(bare?.value ?? {}).sort()).toEqual(["$typeName", "provider", "sessionId"])
  f.peer.packet(plain.id, 1n, { case: "error", value: VoiceError.DENIED }, "epoch-plain", "")
  await rejected(plain.pending, "denied")
  for (const invalid of [{ voice: "two words" }, { locale: "en_US" }, { speedPercent: 102 }, { speedPercent: 140 }, { profile: "" }, { profile: "x".repeat(129) }, { profile: "é".repeat(65) }])
    await rejected(startVoice(f.client, { ...input, clientEpoch: "epoch-bad", ...invalid }), "invalid")
  expect(f.peer.failures).toEqual([])
})

test("the shared voice catalog lists each route's default voice and speed capability", () => {
  expect(voiceCatalog.geminiLive.defaultVoice).toBe("Kore")
  expect(voiceCatalog.geminiLive.speed).toBe(false)
  expect(voiceCatalog.openAiRealtime.defaultVoice).toBe("vesper")
  expect(voiceCatalog.openAiRealtime.speed).toBe(true)
  expect(voiceCatalog.openAiRealtime.voices.map((voice) => voice.id)).toContain("marin")
  expect(voiceCatalog.openAiRealtime.voices.map((voice) => voice.id)).toContain("cedar")
  expect(voiceCatalog.geminiLive.locales).toEqual(["en-US", "th-TH"])
})

test("route-bound voice starts send the opaque reference alone and reject ambiguous or malformed selections", async () => {
  const f = fixture()
  const routeToken = "ab".repeat(32)
  for (const invalid of [{ routeToken, profile: "legacy" }, { routeToken: "f".repeat(63) }, { routeToken: "A".repeat(64) }, { routeToken: "g".repeat(64) }]) {
    await rejected(startVoice(f.client, { ...input, ...invalid }), "invalid")
  }
  const pair = f.negotiate({ ...input, routeToken, preview: true })
  const raw = f.peer.frames.at(-1)?.bytes
  const start = f.peer.sent().at(-1)?.body
  f.peer.packet(pair.id, 1n, { case: "error", value: VoiceError.DENIED }, input.clientEpoch, "")
  await rejected(pair.pending, "denied")
  expect(raw).toBeDefined()
  const packetReader = new BinaryReader(raw!)
  const startWireFields: number[] = []
  while (packetReader.pos < packetReader.len) {
    const [fieldNo, wireType] = packetReader.tag()
    if (fieldNo === 4) {
      const startReader = new BinaryReader(packetReader.bytes())
      while (startReader.pos < startReader.len) {
        const [startField, startWire] = startReader.tag()
        startWireFields.push(startField)
        startReader.skip(startWire)
      }
    }
    if (fieldNo !== 4) packetReader.skip(wireType)
  }
  expect(startWireFields).toContain(12)
  expect(startWireFields).not.toContain(8)
  expect(start?.case).toBe("start")
  if (start?.case !== "start") throw new Error("Expected VoiceStart packet")
  expect(start.value).toMatchObject({ routeToken, preview: true, provider: VoiceProvider.GEMINI_LIVE })
  expect(isFieldSet(start.value, VoiceStartSchema.field.routeToken)).toBe(true)
  expect(isFieldSet(start.value, VoiceStartSchema.field.profile)).toBe(false)
  expect(Object.hasOwn(start.value, "profile")).toBe(false)
  expect(start.value.profile).toBe("")
  expect(f.peer.failures).toEqual([])
})
