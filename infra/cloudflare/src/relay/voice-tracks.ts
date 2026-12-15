import { WireLimit } from "../../../../apps/shared/src/protocol/v5"
import type { ReservationBudget } from "../../../../apps/shared/src/protocol/v5/connection"
import {
  MOQ_PUBLISH_DONE_GOING_AWAY,
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
  MOQ_PUBLISH_DONE_TRACK_ENDED,
  MOQ_PUBLISH_DONE_UNAUTHORIZED,
  MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
  MOQ_REQUEST_ERROR_NOT_SUPPORTED,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
  type MoqTrackEvent,
  type MoqTrackFrame,
} from "../../../../apps/shared/src/protocol/v5/moq"
import { decodeVoicePacket, voicePacketBytes } from "../../../../apps/shared/src/protocol/v5/voice"
import { RelayLimits } from "../../../../apps/shared/src/remote/index"
import type { Peer, RelayDeps, RelayDiagnostic } from "./binary-core"

const name = /^voice\/v1\/([A-Za-z0-9_-]{1,64})\/(in|out)$/
const maxPendingPackets = 8
const pairBytes = 4 * RelayLimits.forwardingMetadataBytes

type Leg = {
  readonly subscriber: Peer
  readonly publisher: Peer
  readonly requestID: number
  upstreamID?: number
  accepted: boolean
  pending: number
  sequence: bigint
}

type Pair = {
  readonly epoch: string
  readonly opened: number
  readonly out: Leg
  input?: Leg
  conversation?: string
  stopping?: boolean
  deadline: number
}

function leg(subscriber: Peer, publisher: Peer, requestID: number): Leg {
  return { subscriber, publisher, requestID, accepted: false, pending: 0, sequence: 0n }
}

export function createVoiceTracks(input: {
  deps: RelayDeps
  budget: ReservationBudget
  peers: ReadonlyMap<string, Peer>
  agent: () => Peer | undefined
  alive: (peer: Peer) => boolean
  authorize: (peer: Peer) => Promise<boolean>
  available: (client: Peer) => boolean
  diagnose: (record: RelayDiagnostic) => void
  inLane: (lane: string, work: () => Promise<void>) => Promise<void>
}) {
  const deps = input.deps
  const pairs = new Map<string, Pair>()

  function ready(peer: Peer) {
    return input.alive(peer) && peer.mode === "tracks" && peer.connection.state === "established"
  }

  function finish(pair: Pair, code: number, reason: string, refusal = MOQ_REQUEST_ERROR_DOES_NOT_EXIST) {
    if (pairs.get(pair.epoch) !== pair) return
    pairs.delete(pair.epoch)
    input.budget.release(pairBytes)
    input.diagnose({ event: "voice.ended", code, reason, uptimeMs: Math.max(0, Math.round(deps.monotonic() - pair.opened)) })
    for (const side of [pair.out, pair.input]) {
      if (!side) continue
      const id = side.subscriber.identity.connectionID
      if (input.alive(side.subscriber)) {
        if (side.accepted) deps.publishDone?.(id, side.requestID, code, reason)
        else deps.rejectTrack?.(id, side.requestID, refusal, reason)
      }
      if (side.upstreamID !== undefined && input.alive(side.publisher))
        deps.unsubscribeTrack?.(side.publisher.identity.connectionID, side.upstreamID)
    }
  }

  async function authorized(pair: Pair) {
    const client = pair.out.subscriber
    const agent = pair.out.publisher
    const granted = await Promise.all([input.authorize(client), input.authorize(agent)]).catch(() => undefined)
    if (pairs.get(pair.epoch) !== pair) return false
    if (granted?.every(Boolean) && input.agent() === agent && ready(client) && ready(agent) &&
        deps.now() < Math.min(client.identity.credentialExpiresAt, agent.identity.credentialExpiresAt)) return true
    finish(pair, MOQ_PUBLISH_DONE_UNAUTHORIZED, "voice denied", MOQ_REQUEST_ERROR_UNAUTHORIZED)
    return false
  }

  async function mirror(pair: Pair, side: Leg, track: string) {
    if (!(await authorized(pair)) || pairs.get(pair.epoch) !== pair) return
    side.upstreamID = deps.subscribeTrack?.(side.publisher.identity.connectionID, track)
    if (side.upstreamID === undefined) finish(pair, MOQ_PUBLISH_DONE_GOING_AWAY, "voice unavailable")
  }

  async function event(peer: Peer, epoch: string, direction: string, event: MoqTrackEvent) {
    if (!input.alive(peer)) return
    const pair = pairs.get(epoch)
    const agent = input.agent()
    const id = peer.identity.connectionID
    if (event.type === "subscribe") {
      const deny = (code = MOQ_REQUEST_ERROR_DOES_NOT_EXIST) => deps.rejectTrack?.(id, event.requestID, code, "voice unavailable")
      if (!ready(peer) || !agent || !ready(agent)) return deny()
      if (direction === "out") {
        if (peer.identity.role !== "client" || pair) return deny()
        if (!input.available(peer) || !input.budget.reserve(pairBytes)) return deny(MOQ_REQUEST_ERROR_NOT_SUPPORTED)
        const opened = deps.monotonic()
        const fresh = {
          epoch, opened, out: leg(peer, agent, event.requestID), deadline: opened + WireLimit.DELIVERY_TIMEOUT_MS,
        }
        pairs.set(epoch, fresh)
        return mirror(fresh, fresh.out, event.track)
      }
      if (peer !== agent || !pair || pair.out.publisher !== peer || pair.out.upstreamID === undefined || pair.input) return deny()
      pair.input = leg(peer, pair.out.subscriber, event.requestID)
      return mirror(pair, pair.input, event.track)
    }
    const side = direction === "out" ? pair?.out : pair?.input
    if (!pair || !side) return
    if (event.type === "unsubscribe") {
      if (peer === side.subscriber && event.requestID === side.requestID)
        finish(pair, MOQ_PUBLISH_DONE_GOING_AWAY, "voice cancelled")
      return
    }
    if (peer !== side.publisher || event.requestID !== side.upstreamID) return
    if (event.type === "subscribeOk") {
      if (side.accepted || !(await authorized(pair)) || pairs.get(epoch) !== pair) return
      side.accepted = true
      deps.acceptTrack?.(side.subscriber.identity.connectionID, side.requestID, 1)
      return
    }
    if (event.type === "subscribeError") {
      const denied = event.code === MOQ_REQUEST_ERROR_UNAUTHORIZED
      return finish(pair, denied ? MOQ_PUBLISH_DONE_UNAUTHORIZED : MOQ_PUBLISH_DONE_GOING_AWAY, "voice refused", event.code)
    }
    if (event.type === "publishDone") return finish(pair, event.code, "voice ended")
    finish(pair, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "voice track failed")
  }

  async function forward(pair: Pair, side: Leg, frame: MoqTrackFrame) {
    if (pairs.get(pair.epoch) !== pair) return
    const invalid = () => finish(pair, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "invalid voice packet")
    if (!pair.out.accepted || !pair.input?.accepted) return invalid()
    const packet = decodeVoicePacket(frame.bytes, side === pair.out ? "out" : "in")
    if (!packet) return invalid()
    if (packet.clientEpoch !== pair.epoch || packet.sequence <= side.sequence) return
    if (pair.conversation !== undefined && packet.conversationId !== pair.conversation) return
    if (side.sequence === 0n && packet.sequence !== 1n) return invalid()
    const kind = packet.body.case
    if (pair.stopping && kind !== "end" && kind !== "error") return
    if (!pair.input.sequence && kind !== "start") return invalid()
    if (pair.input.sequence && !pair.conversation && kind !== "ready" && !(kind === "error" && !packet.conversationId))
      return invalid()
    if (!(await authorized(pair)) || pairs.get(pair.epoch) !== pair) return
    if (pair.stopping && kind !== "end" && kind !== "error") return
    side.sequence = packet.sequence
    if (kind === "ready") {
      pair.conversation = packet.conversationId
      pair.deadline = Infinity
    }
    if (kind === "stop") {
      pair.stopping = true
      pair.deadline = deps.monotonic() + WireLimit.DELIVERY_TIMEOUT_MS
    }
    const target = side.subscriber.identity.connectionID
    if (!deps.sendTrack?.(target, side.requestID, frame.bytes, { priority: 1, subgroup: 0 }))
      return finish(pair, MOQ_PUBLISH_DONE_GOING_AWAY, "voice unavailable")
    if (deps.trackPendingBytes?.(target, side.requestID))
      return finish(pair, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "voice stalled")
    if (kind === "error" || kind === "end") finish(pair, MOQ_PUBLISH_DONE_TRACK_ENDED, "voice ended")
  }

  return {
    count(client?: Peer) {
      return client ? [...pairs.values()].filter((pair) => pair.out.subscriber === client).length : pairs.size
    },
    drop(peer: Peer) {
      for (const pair of pairs.values())
        if (pair.out.publisher === peer || pair.out.subscriber === peer)
          finish(pair, MOQ_PUBLISH_DONE_GOING_AWAY, "voice disconnected")
    },
    deadline: () => Math.min(...[...pairs.values()].map((pair) => pair.deadline)),
    sweep(now: number) {
      for (const pair of pairs.values())
        if (now >= pair.deadline) finish(pair, MOQ_PUBLISH_DONE_GOING_AWAY, "voice timeout")
    },
    async event(connectionID: string, item: MoqTrackEvent) {
      const peer = input.peers.get(connectionID)
      if (!peer || !input.alive(peer)) return
      const match = name.exec(item.track)
      if (!match) {
        if (item.type === "subscribe") deps.rejectTrack?.(connectionID, item.requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
        return
      }
      peer.seenAt = deps.monotonic()
      await input.inLane(`${connectionID}:voice:${match[1]}`, () => event(peer, match[1]!, match[2]!, item))
    },
    async frame(connectionID: string, frame: MoqTrackFrame) {
      const match = name.exec(frame.track)
      const pair = match && pairs.get(match[1]!)
      if (!pair) return
      const side = match[2] === "out" ? pair.out : pair.input
      if (!side || side.publisher !== input.peers.get(connectionID) || side.upstreamID !== frame.requestID) return
      side.publisher.seenAt = deps.monotonic()
      if (frame.subgroup !== 0 || frame.bytes.length > voicePacketBytes)
        return finish(pair, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "invalid voice object")
      const bytes = frame.bytes.length + RelayLimits.forwardingMetadataBytes
      if (side.pending >= maxPendingPackets || !input.budget.reserve(bytes))
        return finish(pair, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "voice overloaded")
      side.pending++
      try {
        await input.inLane(`${connectionID}:voice:${pair.epoch}`, () => forward(pair, side, frame))
      } finally {
        side.pending--
        input.budget.release(bytes)
      }
    },
  }
}
