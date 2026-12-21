import type { MessageInitShape } from "@bufbuild/protobuf"
import { create, encodeStrict, VoicePacketSchema, VoicePersona, VoiceProvider, VoiceStatus, VoiceError } from "../protocol/v5"
import {
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TRACK_ENDED,
  MOQ_PUBLISH_DONE_UNAUTHORIZED,
  MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
  type MoqCarrier,
  type MoqTrackEvent,
  type MoqTrackFrame,
} from "../protocol/v5/moq"
import { decodeVoicePacket, voicePacketBytes } from "../protocol/v5/voice"
import { VoiceStartError, voiceEvents, voiceSelectionValid, type VoiceEvent, type VoiceOptions, type VoiceStream } from "./voice"

const statuses = {
  [VoiceStatus.LISTENING]: "listening",
  [VoiceStatus.SPEAKING]: "speaking",
  [VoiceStatus.THINKING]: "thinking",
  [VoiceStatus.INTERRUPTED]: "interrupted",
} as const
const errors = {
  [VoiceError.UNAVAILABLE]: "unavailable",
  [VoiceError.DENIED]: "denied",
  [VoiceError.INVALID]: "invalid",
  [VoiceError.OVERLOADED]: "overloaded",
  [VoiceError.PROVIDER]: "provider",
  [VoiceError.UNSUPPORTED]: "unsupported",
  [VoiceError.PROFILE_REQUIRED]: "profile_required",
  [VoiceError.DISABLED]: "disabled",
} as const
type Failure = VoiceStartError["code"]
type Body = MessageInitShape<typeof VoicePacketSchema>["body"]
type Pair = {
  event(event: MoqTrackEvent): void
  frame(frame: MoqTrackFrame): void
  disconnect(): void
}

function validID(value: string) {
  return typeof value === "string" && value.length > 0 && value.length <= 128 &&
    !/[\p{Cc}\p{Cs}]/u.test(value) && new TextEncoder().encode(value).length <= 128
}

export function createVoiceChannel(
  carrier: MoqCarrier,
  write: (records: readonly Uint8Array<ArrayBuffer>[]) => void,
  bufferedBytes: () => number,
  schedule: (callback: () => void, ms: number) => () => void,
) {
  let current: Pair | undefined
  function refuse(requestID: number) {
    write(carrier.rejectSubscribe(requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "voice unavailable"))
  }
  async function start(options: VoiceOptions): Promise<VoiceStream> {
    const epoch = options.clientEpoch
    const sessionId = options.sessionID
    const signal = options.signal
    if (typeof epoch !== "string" || !/^[A-Za-z0-9_-]{1,64}$/.test(epoch) || !validID(sessionId) ||
      (options.provider !== "geminiLive" && options.provider !== "openaiRealtime") || !voiceSelectionValid(options))
      throw new VoiceStartError("invalid")
    if (signal?.aborted) throw new VoiceStartError("unavailable")
    if (current) throw new VoiceStartError("overloaded")
    const provider = options.provider === "geminiLive" ? VoiceProvider.GEMINI_LIVE : VoiceProvider.OPEN_AI_REALTIME
    const personas = { direct: VoicePersona.DIRECT, guide: VoicePersona.GUIDE, coach: VoicePersona.COACH }
    const selection = {
      voice: options.voice,
      persona: options.persona === undefined ? undefined : personas[options.persona],
      locale: options.locale,
      speedPercent: options.speedPercent,
      preview: options.preview ? true : undefined,
      profile: options.profile,
      routeToken: options.routeToken,
      check: options.check ? true : undefined,
    }
    const prefix = `voice/v1/${epoch}/`
    const out = prefix + "out"
    const incoming = prefix + "in"
    let subscription: ReturnType<MoqCarrier["subscribe"]>
    try {
      subscription = carrier.subscribe(out)
    } catch (error) {
      throw new VoiceStartError(error instanceof RangeError ? "overloaded" : "unavailable")
    }
    return new Promise<VoiceStream>((resolve, reject) => {
      let accepted = false
      let input: number | undefined
      let sent = 0n
      let received = 0n
      let conversationId = ""
      let muted = false
      const outputIDs = new Set<string>()
      let active: { id: string; samples: number; interruption?: Extract<VoiceEvent, { type: "status" }> } | undefined
      let closed = false
      const events = voiceEvents(stop)
      const cancel = schedule(() => finish("unavailable"), 30_000)
      function finish(error?: Failure, drain = false, disconnected = false) {
        if (closed) return
        closed = true
        current = undefined
        active = undefined
        outputIDs.clear()
        cancel()
        signal?.removeEventListener("abort", stop)
        if (!conversationId) reject(new VoiceStartError(error ?? "unavailable"))
        else events.finish(error, drain)
        if (disconnected) return
        if (input !== undefined) {
          const fault = error || carrier.trackQueuedBytes(input) > 0
          write(carrier.publishDone(input, fault ? MOQ_PUBLISH_DONE_INTERNAL_ERROR : MOQ_PUBLISH_DONE_TRACK_ENDED,
            fault ? "voice failed" : "voice ended"))
        }
        write(carrier.unsubscribe(subscription.requestID))
      }
      function send(body: Body) {
        if (closed || input === undefined || !accepted) return
        if (carrier.trackQueuedBytes(input) + bufferedBytes() >= 32 * voicePacketBytes) return finish("overloaded")
        try {
          const packet = create(VoicePacketSchema, { clientEpoch: epoch, sequence: ++sent, conversationId, body })
          const bytes = encodeStrict(VoicePacketSchema, packet)
          if (bytes.length > voicePacketBytes) return finish("invalid")
          write(carrier.sendOnTrack(input, bytes, { subgroup: 0, priority: 1 }))
        } catch {
          finish("invalid")
        }
      }
      function stop() {
        if (conversationId) send({ case: "stop", value: {} })
        finish()
      }
      function event(event: MoqTrackEvent) {
        if (event.type === "subscribe") {
          if (event.track !== incoming || input !== undefined) return refuse(event.requestID)
          input = event.requestID
          write(carrier.acceptSubscribe(input, 1))
        } else if (event.type === "unsubscribe") {
          if (event.requestID === input && event.track === incoming) finish("unavailable")
          return
        } else {
          if (event.requestID !== subscription.requestID || event.track !== out) return
          if (event.type === "subscribeError" && event.code === MOQ_REQUEST_ERROR_UNAUTHORIZED) return finish("denied")
          if (event.type === "publishDone" && event.code === MOQ_PUBLISH_DONE_UNAUTHORIZED) return finish("denied")
          if (event.type !== "subscribeOk") return finish("unavailable")
          accepted = true
        }
        if (accepted && input !== undefined && sent === 0n) send({ case: "start", value: { sessionId, provider, ...selection } })
      }
      function frame(frame: MoqTrackFrame) {
        if (frame.requestID !== subscription.requestID || frame.track !== out) return
        if (frame.subgroup !== 0 || sent === 0n) return finish("invalid")
        const packet = decodeVoicePacket(frame.bytes, "out")
        if (!packet) return finish("invalid")
        if (packet.clientEpoch !== epoch || packet.sequence <= received) return
        if (conversationId && packet.conversationId !== conversationId) return
        const body = packet.body
        if (!conversationId) {
          if (packet.sequence !== 1n) return finish("invalid")
          if (body.case === "error" && !packet.conversationId) return finish(errors[body.value])
          if (body.case !== "ready") return finish("invalid")
          received = packet.sequence
          conversationId = packet.conversationId
          cancel()
          resolve({
            conversationID: conversationId,
            [Symbol.asyncIterator]: () => events.iterator,
            sendAudio(pcm) {
              if (closed || muted) return
              if (!(pcm instanceof Uint8Array) || pcm.length < 2 || pcm.length > 960 || pcm.length % 2) return finish("invalid")
              send({ case: "audio", value: { pcm } })
            },
            mute(value) {
              if (typeof value !== "boolean") return finish("invalid")
              muted = value
              send({ case: "muted", value })
            },
            interrupt(outputID, playedSamples) {
              if (closed) return
              if (!validID(outputID) || !Number.isSafeInteger(playedSamples) || playedSamples < 0) return finish("invalid")
              if (!active || active.id !== outputID || playedSamples > active.samples) return
              events.interrupt(outputID, active.interruption)
              active = undefined
              send({ case: "interrupt", value: { outputId: outputID, playedSamples: BigInt(playedSamples) } })
            },
            stop,
          })
          return
        }
        received = packet.sequence
        if (body.case === "end") return finish(undefined, true)
        if (body.case === "error") return finish(errors[body.value])
        if (body.case === "status") {
          const event = { type: "status", status: statuses[body.value] } as const
          if (body.value === VoiceStatus.INTERRUPTED) {
            if (!active || active.interruption) return
            active.interruption = event
          }
          if (!events.offer(event)) finish("overloaded")
          return
        }
        if (body.case !== "audio") return finish("invalid")
        const outputID = body.value.outputId
        if (active?.id !== outputID) {
          if (outputIDs.has(outputID)) return
          if (outputIDs.size >= 4096) return finish("overloaded")
          outputIDs.add(outputID)
          active = { id: outputID, samples: 0 }
        }
        if (active.interruption) return
        active.samples += body.value.pcm.length / 2
        if (!events.offer({ type: "audio", outputID, pcm: body.value.pcm })) finish("overloaded")
      }
      current = { event, frame, disconnect: () => finish("unavailable", false, true) }
      signal?.addEventListener("abort", stop, { once: true })
      write(subscription.send)
    })
  }
  return {
    start,
    event(event: MoqTrackEvent) {
      if (current) return current.event(event)
      if (event.type === "subscribe") refuse(event.requestID)
    },
    frame: (frame: MoqTrackFrame) => current?.frame(frame),
    disconnect: () => current?.disconnect(),
  }
}
