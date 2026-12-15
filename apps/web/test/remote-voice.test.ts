import { expect, test } from "bun:test"
import { VoicePacketSchema, VoiceProvider, create, encodeStrict } from "../../shared/src/protocol/v5"
import { decodeVoicePacket } from "../../shared/src/protocol/v5/voice"
import { createVoiceSession } from "../src/remote/voice-session"
import { storeTracksFixture } from "./tracks-store"

const transportAdapter = import("../src/remote/voice-remote").then((module) => module.openRemoteVoice, () => undefined)
const conversationId = "110e8400-e29b-41d4-a716-446655440000"

test("Web's selected store, controller and shared transport exchange synthetic PCM and isolate the audio interrupt on the wire", async () => {
  const openRemoteVoice = await transportAdapter
  expect(openRemoteVoice).toBeFunction()
  if (!openRemoteVoice) throw new Error("Missing Web consumer adapter")
  const packets: NonNullable<ReturnType<typeof decodeVoicePacket>>[] = []
  const outputs = new Map<string, number>()
  const fixture = storeTracksFixture({
    trackSubscribe(requestID, track, socket) {
      socket.acceptTrackSubscribe(requestID, track)
      const epoch = /^voice\/v1\/([\w-]+)\/out$/.exec(track)?.[1]
      if (!epoch) return
      outputs.set(epoch, requestID)
      socket.transmit(socket.carrier.subscribe(`voice/v1/${epoch}/in`).send)
    },
    trackFrame(frame, socket) {
      expect(frame.track).toMatch(/^voice\/v1\/[\w-]+\/in$/)
      const packet = decodeVoicePacket(frame.bytes, "in")!
      expect(packet).toBeDefined()
      packets.push(packet)
      if (packet.body.case !== "start") return
      socket.sendOnTrack(outputs.get(packet.clientEpoch)!, encodeStrict(VoicePacketSchema, create(VoicePacketSchema, {
        clientEpoch: packet.clientEpoch, conversationId, sequence: 1n, body: { case: "ready", value: {} },
      })))
    },
  })
  let capture: ((pcm: Uint8Array) => void) | undefined
  let playback: ((id: string | undefined) => void) | undefined
  const played: number[] = []
  let deviceClosed = 0
  let epoch = 0
  const voice = createVoiceSession({
    openAudio: (events) => {
      capture = events.frame
      playback = events.playback
      return Promise.resolve({ close: () => { deviceClosed += 1 }, setMuted: () => {}, play: (id, pcm) => { played.push(pcm.byteLength); playback?.(id) },
        interrupt: () => ({ outputID: "output_1", playedSamples: 120 }) })
    },
    openStream: (input, receive, signal) => openRemoteVoice(fixture.store.startVoice, input, receive, signal),
    epoch: () => `browser_epoch_${++epoch}`,
    onState: () => {},
  })
  try {
    await fixture.flushMicrotasks()
    await fixture.store.selectSession("ses_a")
    await fixture.flushMicrotasks()
    expect(packets).toHaveLength(0)
    const starting = voice.start("ses_a", "geminiLive")
    await fixture.flushMicrotasks()
    await starting
    const socket = fixture.sockets[0]!
    const pcm = new Uint8Array(960).fill(0x17)
    const output = (sequence: bigint) => socket.sendOnTrack(outputs.get("browser_epoch_1")!, encodeStrict(VoicePacketSchema, create(VoicePacketSchema, {
      clientEpoch: "browser_epoch_1", conversationId, sequence, body: { case: "audio", value: { pcm, outputId: "output_1" } },
    })))
    output(2n)
    await fixture.flushMicrotasks()
    expect(voice.state()).toMatchObject({ kind: "live", playing: true })
    expect(played).toEqual([960])
    capture?.(pcm)
    capture?.(pcm)
    capture?.(pcm)
    output(3n)
    await fixture.flushMicrotasks()
    expect(played).toEqual([960])
    voice.mute(true)
    capture?.(pcm)
    voice.mute(false)
    voice.stop()
    await fixture.flushMicrotasks()
    expect(packets.map((packet) => packet.body)).toMatchObject([
      { case: "start", value: { sessionId: "ses_a", provider: VoiceProvider.GEMINI_LIVE } },
      { case: "audio", value: { pcm } }, { case: "audio", value: { pcm } },
      { case: "interrupt", value: { outputId: "output_1", playedSamples: 120n } },
      { case: "audio", value: { pcm } }, { case: "muted", value: true }, { case: "muted", value: false }, { case: "stop" },
    ])
    expect(packets.map((packet) => packet.sequence)).toEqual([1n, 2n, 3n, 4n, 5n, 6n, 7n, 8n])
    expect(packets.slice(1).every((packet) => packet.conversationId === conversationId && packet.clientEpoch === "browser_epoch_1")).toBe(true)
    expect(deviceClosed).toBe(1)
    expect(socket.dispatches.some((item) => item.operation.diagnosticName === "session.interrupt")).toBe(false)
    await fixture.store.selectSession("ses_b")
    await fixture.flushMicrotasks()
    await expect(fixture.store.startVoice({ sessionID: "ses_a", provider: "openaiRealtime", clientEpoch: "old" })).rejects.toMatchObject({ code: "unavailable" })
    const next = voice.start("ses_b", "openaiRealtime")
    await fixture.flushMicrotasks()
    await next
    expect(packets.at(-1)).toMatchObject({ clientEpoch: "browser_epoch_2", sequence: 1n, body: { case: "start", value: { sessionId: "ses_b", provider: VoiceProvider.OPEN_AI_REALTIME } } })
    await fixture.store.selectSession("ses_a")
    await fixture.flushMicrotasks()
    expect(packets.at(-1)).toMatchObject({ clientEpoch: "browser_epoch_2", sequence: 2n, body: { case: "stop" } })
    expect(deviceClosed).toBe(2)
    expect(socket.failures).toEqual([])
    expect(fixture.store.state().transport.kind).toBe("open")
  } finally { voice.stop(); fixture.cleanup() }
}, 10_000)
