import { VoicePacketSchema } from "../generated/v5/index.js"
import type { VoicePacket } from "../generated/v5/index.js"
import { decodeStrict } from "./validate.js"

export const voicePacketBytes = 1536

function validID(value: string) {
  return value.length > 0 && !/\p{Cc}/u.test(value)
}

function valid(packet: VoicePacket, direction: "in" | "out") {
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(packet.clientEpoch) || packet.sequence === 0n) return false
  const bound = validID(packet.conversationId)
  const initial = packet.conversationId === "" && packet.sequence === 1n
  const body = packet.body
  switch (body.case) {
    case "start":
      return direction === "in" && initial && validID(body.value.sessionId)
    case "ready":
      return direction === "out" && bound && packet.sequence === 1n
    case "error":
      return direction === "out" && (initial || bound)
    case "audio": {
      const size = body.value.pcm.length
      return (
        bound &&
        size >= 2 &&
        size <= 960 &&
        size % 2 === 0 &&
        (direction === "in" ? body.value.outputId === "" : validID(body.value.outputId))
      )
    }
    case "status":
    case "end":
      return direction === "out" && bound
    case "interrupt":
      return direction === "in" && bound && validID(body.value.outputId)
    case "muted":
    case "stop":
      return direction === "in" && bound
    default:
      return false
  }
}

export function decodeVoicePacket(bytes: Uint8Array, direction: "in" | "out"): VoicePacket | undefined {
  if (bytes.length > voicePacketBytes) return undefined
  try {
    const packet = decodeStrict(VoicePacketSchema, bytes)
    return valid(packet, direction) ? packet : undefined
  } catch {
    return undefined
  }
}
