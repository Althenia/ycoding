import { expect, test } from "bun:test"
import {
  ControlSchema, create, EmptySchema, operations, toBinary, VoiceAudioSchema, VoiceError, VoicePacketSchema,
  VoiceProvider, VoiceStartSchema, VoiceStatus, type VoicePacket,
} from "../../../apps/shared/src/protocol/v5"
import {
  MOQ_PUBLISH_DONE_GOING_AWAY, MOQ_PUBLISH_DONE_INTERNAL_ERROR, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
  MOQ_PUBLISH_DONE_TRACK_ENDED, MOQ_REQUEST_ERROR_UNAUTHORIZED,
} from "../../../apps/shared/src/protocol/v5/moq"
import { withDevice, type DeviceFixture, type DevicePeer } from "./support/device-relay"

async function open(d: DeviceFixture) {
  const agent = d.peer("agent", "device", operations, "tracks")
  const client = d.peer("client", "owner", operations, "tracks")
  await agent.open(60_000)
  await client.open(60_000)
  return { agent, client }
}

async function subscription(peer: DevicePeer, track: string) {
  await peer.exchange()
  const event = peer.trackEvents.findLast((item) => item.type === "subscribe" && item.track === track)
  expect(event?.track).toBe(track)
  return event!.requestID
}

const conversation = "c1014aab-3797-43c1-8029-878c3b8561cb"
const start = { case: "start", value: create(VoiceStartSchema, { sessionId: "ses_voice", provider: VoiceProvider.GEMINI_LIVE }) } as const
const ready = { case: "ready", value: create(EmptySchema) } as const
const status = { case: "status", value: VoiceStatus.LISTENING } as const
const end = { case: "end", value: create(EmptySchema) } as const

function packet(clientEpoch: string, sequence: bigint, body: VoicePacket["body"], conversationId = conversation) {
  return toBinary(VoicePacketSchema, create(VoicePacketSchema, { clientEpoch, sequence, conversationId, body }))
}

function audio(downstream: boolean, size = 960) {
  return { case: "audio", value: create(VoiceAudioSchema, {
    pcm: new Uint8Array(size).fill(217), ...(downstream && { outputId: "synthetic-output" }),
  }) } as const
}

async function offer(agent: DevicePeer, client: DevicePeer, epoch: string) {
  const out = `voice/v1/${epoch}/out`
  const input = `voice/v1/${epoch}/in`
  const clientOut = await client.subscribeTrack(out)
  const agentOut = await subscription(agent, out)
  await agent.acceptTrack(agentOut)
  const agentIn = await agent.subscribeTrack(input)
  const clientIn = await subscription(client, input)
  expect(client.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: clientOut, track: out }))
  return { clientOut, agentOut, clientIn, agentIn }
}

async function pair(agent: DevicePeer, client: DevicePeer, epoch: string) {
  const legs = await offer(agent, client, epoch)
  await client.acceptTrack(legs.clientIn)
  await agent.exchange()
  expect(agent.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: legs.agentIn }))
  const first = packet(epoch, 1n, start, "")
  await client.sendOnTrack(legs.clientIn, first)
  await agent.exchange()
  expect(agent.trackFrames.at(-1)).toMatchObject({ requestID: legs.agentIn, subgroup: 0, bytes: first })
  return legs
}

function hasBinary(value: unknown): boolean {
  if (ArrayBuffer.isView(value) || value instanceof ArrayBuffer) return true
  return value !== null && typeof value === "object" && Object.values(value).some(hasBinary)
}

test("voice mirrors each client subscription to the runtime and scopes runtime denial to that request", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    for (let cycle = 0; cycle < 40; cycle++) {
      const track = `voice/v1/attempt_${cycle}/out`
      const requestID = await client.subscribeTrack(track)
      const upstream = await subscription(agent, track)
      await agent.rejectTrack(upstream, MOQ_REQUEST_ERROR_UNAUTHORIZED, "private detail")
      await client.exchange()
      expect(client.trackEvents.at(-1)).toMatchObject({
        type: "subscribeError", track, requestID, code: MOQ_REQUEST_ERROR_UNAUTHORIZED,
      })
    }
    expect(JSON.stringify(client.trackEvents)).not.toContain("private detail")
    expect(d.closed).toEqual([])
  })
})

test("only Ready tracks peers can negotiate a matching one-to-one pair; early media and reverse denial stay scoped", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    const early = d.peer("client", "early", operations, "tracks")
    await early.open(60_000, { handshake: false })
    for (const [peer, track] of [
      [early, "voice/v1/pre_ready/out"], [client, "voice/v1/bad.epoch/out"],
      [client, `voice/v1/${"x".repeat(65)}/out`], [client, "voice/v1/reversed/in"],
      [agent, "voice/v1/reversed/out"], [agent, "voice/v1/missing/in"],
    ] as const) {
      const requestID = await peer.subscribeTrack(track)
      await peer.exchange()
      expect(peer.trackEvents.at(-1)).toMatchObject({ type: "subscribeError", requestID, track })
    }
    await agent.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "subscribe")).toEqual([])
    const denied = await offer(agent, client, "denied")
    await client.rejectTrack(denied.clientIn, MOQ_REQUEST_ERROR_UNAUTHORIZED, "secret")
    await agent.exchange()
    await client.exchange()
    expect(agent.trackEvents).toContainEqual(expect.objectContaining({
      type: "subscribeError", requestID: denied.agentIn, code: MOQ_REQUEST_ERROR_UNAUTHORIZED,
    }))
    expect(client.trackEvents.at(-1)).toMatchObject({ type: "publishDone", requestID: denied.clientOut })
    const premature = await offer(agent, client, "early")
    await agent.sendOnTrack(premature.agentOut, packet("early", 1n, ready))
    await client.exchange()
    expect(client.trackFrames).toEqual([])
    expect(client.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: premature.clientOut, code: MOQ_PUBLISH_DONE_INTERNAL_ERROR,
    }))
    expect(d.closed).toEqual([])
  })
})

test("reverse subscription may precede the runtime's out acceptance but media still needs both acceptances", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    for (const epoch of ["early_input", "both_accepted"]) {
      const out = `voice/v1/${epoch}/out`
      const input = `voice/v1/${epoch}/in`
      const clientOut = await client.subscribeTrack(out)
      const agentOut = await subscription(agent, out)
      const agentIn = await agent.subscribeTrack(input)
      const clientIn = await subscription(client, input)
      expect(client.trackEvents.filter((event) => event.type === "subscribeOk" && event.requestID === clientOut)).toEqual([])
      await client.acceptTrack(clientIn)
      await agent.exchange()
      expect(agent.trackEvents.at(-1)).toMatchObject({ type: "subscribeOk", requestID: agentIn })
      if (epoch === "both_accepted") {
        await agent.acceptTrack(agentOut)
        await client.exchange()
        expect(client.trackEvents.at(-1)).toMatchObject({ type: "subscribeOk", requestID: clientOut })
      }
      const first = packet(epoch, 1n, start, "")
      await client.sendOnTrack(clientIn, first)
      await agent.exchange()
      await client.exchange()
      if (epoch === "early_input") {
        expect(agent.trackFrames).toEqual([])
        expect(client.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeError", requestID: clientOut }))
        continue
      }
      expect(agent.trackFrames.at(-1)).toMatchObject({ requestID: agentIn, bytes: first })
    }
    expect(d.closed).toEqual([])
  })
})

test("voice never falls back to a legacy agent or an RPC", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "legacy")
    const client = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await client.open(60_000)
    const requestID = await client.subscribeTrack("voice/v1/unsupported/out")
    await client.exchange()
    await agent.exchange()
    expect(client.trackEvents.at(-1)).toMatchObject({ type: "subscribeError", requestID })
    expect(agent.decisions.filter((item) => item.type === "dispatch")).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test("one owner receives raw packets in both directions, stale packets are dropped, and no attachment retains media", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    const other = d.peer("client", "other", operations, "tracks")
    await other.open(60_000)
    const epoch = "Test_1-epoch"
    const legs = await pair(agent, client, epoch)
    const duplicate = await other.subscribeTrack(`voice/v1/${epoch}/out`)
    await other.exchange()
    expect(other.trackEvents.at(-1)).toMatchObject({ type: "subscribeError", requestID: duplicate })
    const first = packet(epoch, 1n, ready)
    const output = packet(epoch, 2n, audio(true))
    const input = packet(epoch, 2n, audio(false))
    await agent.sendOnTrack(legs.agentOut, first)
    await agent.sendOnTrack(legs.agentOut, output)
    await agent.sendOnTrack(legs.agentOut, output)
    await agent.sendOnTrack(legs.agentOut, packet("stale", 3n, status))
    await agent.sendOnTrack(legs.agentOut, packet(epoch, 3n, status, "00000000-0000-4000-8000-000000000000"))
    await client.exchange()
    await client.sendOnTrack(legs.clientIn, input)
    await client.sendOnTrack(legs.clientIn, input)
    await agent.exchange()
    await other.exchange()
    expect(client.trackFrames.map((item) => [item.requestID, item.subgroup, item.bytes])).toEqual([
      [legs.clientOut, 0, first], [legs.clientOut, 0, output],
    ])
    expect(agent.trackFrames.slice(1).map((item) => [item.requestID, item.subgroup, item.bytes])).toEqual([[legs.agentIn, 0, input]])
    expect(other.trackFrames).toEqual([])
    expect(other.trackEvents.filter((item) => item.type === "subscribe")).toEqual([])
    for (const peer of [agent, client]) {
      expect(peer.attachment()).not.toHaveProperty("device")
      expect(peer.attachment()).toHaveProperty("carrier.outTracks.0.3", 1)
      expect(hasBinary(peer.attachments)).toBe(false)
      expect(JSON.stringify(peer.attachments, (_, value) => typeof value === "bigint" ? String(value) : value)).not.toContain(conversation)
    }
    await agent.sendOnTrack(legs.agentOut, packet(epoch, 3n, end))
    await client.exchange()
    await agent.exchange()
    expect(client.trackFrames.at(-1)?.bytes).toEqual(packet(epoch, 3n, end))
    expect(client.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: legs.clientOut, code: MOQ_PUBLISH_DONE_TRACK_ENDED,
    }))
    expect(client.attachment()).toHaveProperty("device")
    d.hibernate()
    await pair(agent, client, "after_wake")
    expect(d.closed).toEqual([])
  })
})

test("repeated malformed, oversized, out-of-order and subgroup faults end both legs but not sibling traffic", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    const sibling = await pair(agent, client, "sibling")
    await agent.sendOnTrack(sibling.agentOut, packet("sibling", 1n, ready))
    await client.exchange()
    for (let cycle = 0; cycle < 40; cycle++) {
      const epoch = `bad_${cycle}`
      const bad = await pair(agent, client, epoch)
      const fault = [Uint8Array.of(255), new Uint8Array(1537), packet(epoch, 2n, status), packet(epoch, 1n, ready)].at(cycle % 4)!
      await agent.sendOnTrack(bad.agentOut, fault, { subgroup: cycle % 4 === 3 ? 1 : 0 })
      await client.exchange()
      await agent.exchange()
      for (const [peer, requestID] of [[agent, bad.agentIn], [client, bad.clientOut]] as const) {
        expect(peer.trackEvents).toContainEqual(expect.objectContaining({ type: "publishDone", requestID, code: MOQ_PUBLISH_DONE_INTERNAL_ERROR }))
        expect(peer.moq).toEqual({ failures: [], closes: [] })
      }
      const next = packet("sibling", BigInt(cycle + 2), status)
      await agent.sendOnTrack(sibling.agentOut, next)
      await client.exchange()
      expect(client.trackFrames.at(-1)).toMatchObject({ requestID: sibling.clientOut, bytes: next })
    }
    expect(client.trackFrames).toHaveLength(41)
    await agent.send({ case: "control", value: create(ControlSchema, { kind: { case: "status", value: { running: ["ses_ok"] } } }) })
    await client.exchange()
    expect(d.controls).toContain("status")
    expect(d.closed).toEqual([])
  })
})

test("revocation during input authorization prevents delivery without dropping the runtime", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    const legs = await pair(agent, client, "revoked")
    await agent.sendOnTrack(legs.agentOut, packet("revoked", 1n, ready))
    await client.exchange()
    const held = d.holdNextBrowserRead("owner")
    const pending = client.sendOnTrack(legs.clientIn, packet("revoked", 2n, audio(false)))
    await held.entered
    try {
      const response = await d.fetch(new Request("https://relay.internal/_ycoding/v5/revoke-session", {
        method: "POST", headers: { "x-ycoding-internal": "1", "x-ycoding-target-session": "owner" },
      }))
      expect(response.status).toBe(204)
    } finally {
      held.release()
    }
    await pending
    await agent.exchange()
    await client.exchange()
    expect(agent.trackFrames).toHaveLength(1)
    expect(client.moq.closes).toContainEqual(expect.objectContaining({ code: 4401 }))
    expect(agent.moq).toEqual({ failures: [], closes: [] })
    const other = d.peer("client", "other", operations, "tracks")
    await other.open(60_000)
    await pair(agent, other, "authorized")
  })
})

test("authorization backlog is bounded, and a cancelled or disconnected owner cannot leak a delayed delivery", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    for (const cause of ["cancel", "overload", "disconnect"]) {
      const active = await pair(agent, client, cause)
      const held = d.holdNextBrowserRead("owner")
      const pending = agent.sendOnTrack(active.agentOut, packet(cause, 1n, ready))
      await held.entered
      const burst: Promise<void>[] = []
      try {
        if (cause === "cancel") await client.unsubscribeTrack(active.clientOut)
        if (cause === "overload") {
          for (let i = 2; i <= 12; i++) burst.push(agent.sendOnTrack(active.agentOut, packet(cause, BigInt(i), audio(true))))
        }
        if (cause === "disconnect") await client.disconnect({ deviceStaysActive: true, wake: false })
      } finally {
        held.release()
      }
      await Promise.all([pending, ...burst])
      await agent.exchange()
      await client.exchange()
      expect(agent.trackEvents).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: active.agentOut }))
      expect(agent.trackEvents).toContainEqual(expect.objectContaining({
        type: "publishDone", requestID: active.agentIn,
        code: cause === "overload" ? MOQ_PUBLISH_DONE_TOO_FAR_BEHIND : MOQ_PUBLISH_DONE_GOING_AWAY,
      }))
      expect(client.trackFrames).toEqual([])
      expect(agent.moq).toEqual({ failures: [], closes: [] })
    }
    expect(d.closed).toEqual([])
  })
})

test("a pre-ready error is delivered once and cleans up both legs before reconnect", async () => {
  await withDevice(async (d) => {
    const { agent, client } = await open(d)
    const denied = await pair(agent, client, "unavailable")
    const failure = packet("unavailable", 1n, { case: "error", value: VoiceError.UNAVAILABLE }, "")
    await agent.sendOnTrack(denied.agentOut, failure)
    await client.exchange()
    await agent.exchange()
    expect(client.trackFrames.map((item) => item.bytes)).toEqual([failure])
    expect(agent.trackEvents).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: denied.agentOut }))
    const active = await pair(agent, client, "active")
    await agent.disconnect({ deviceStaysActive: true })
    await client.exchange()
    expect(client.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: active.clientOut, code: MOQ_PUBLISH_DONE_GOING_AWAY,
    }))
    const replacement = d.peer("agent", "device", operations, "tracks")
    await replacement.open(60_000)
    await pair(replacement, client, "replacement")
    expect(d.closed).toEqual([])
  })
})
