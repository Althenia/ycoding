import { VoiceStartError, type VoiceError, type VoiceOptions, type VoiceStream } from "@ycoding-ai/remote"
import type { VoiceSessionEvent } from "./voice-session"

const errors: Record<VoiceError, string> = {
  unavailable: "Voice is unavailable on this machine. Check the connection and try again.",
  denied: "The machine did not allow voice for this Session.",
  invalid: "The machine rejected the voice request. Update the clients and try again.",
  overloaded: "Voice is busy. Wait briefly, then start again.",
  provider: "The provider could not connect. Check its setup on the machine and try again.",
  unsupported: "The machine cannot use this voice, language or speed on this route. Choose another in Voice & audio.",
  profile_required: "voice.<provider>.profile is not set. Add an API-key profile in Integrations, then set voice.<provider>.profile in ycoding.json.",
  disabled: "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json.",
}

async function receiveVoice(stream: VoiceStream, signal: AbortSignal, receive: (event: VoiceSessionEvent) => void) {
  for await (const event of stream) {
    if (signal.aborted) return
    if (event.type === "audio") receive({ kind: "audio", pcm: event.pcm, outputID: event.outputID })
    if (event.type === "error") receive({ kind: "error", message: errors[event.error] })
    if (event.type === "status") {
      if (event.status === "thinking" || event.status === "listening") receive({ kind: event.status })
      if (event.status === "interrupted") receive({ kind: "speechStarted" })
    }
    if (event.type === "end") break
  }
  if (!signal.aborted) receive({ kind: "end" })
}

export const voiceErrorMessage = (code: VoiceError) => errors[code]

export function remoteVoiceError(cause: unknown) {
  return cause instanceof VoiceStartError ? errors[cause.code] : undefined
}

const unconfirmed = "The machine did not confirm the voice route. Update it, check the connection and try again."

export async function checkRemoteVoice(start: (input: VoiceOptions) => Promise<VoiceStream>, input: VoiceOptions, timeoutMs = 5_000) {
  const stream = await start({ ...input, check: true }).catch((cause: unknown) => remoteVoiceError(cause) ?? unconfirmed)
  if (typeof stream === "string") return stream
  const iterator = stream[Symbol.asyncIterator]()
  let timer: ReturnType<typeof setTimeout> | undefined
  const first = await Promise.race([
    iterator.next().catch(() => undefined),
    new Promise<undefined>((resolve) => { timer = setTimeout(() => resolve(undefined), timeoutMs) }),
  ])
  clearTimeout(timer)
  stream.stop()
  if (first?.done === false && first.value.type === "end") return undefined
  if (first?.done === false && first.value.type === "error") return errors[first.value.error]
  return unconfirmed
}

export async function openRemoteVoice(start: (input: VoiceOptions) => Promise<VoiceStream>, input: VoiceOptions, receive: (event: VoiceSessionEvent) => void, signal: AbortSignal) {
  const stream = await start({ ...input, signal })
  return {
    listen: () => { void receiveVoice(stream, signal, receive).catch(() => { if (!signal.aborted) receive({ kind: "end" }) }) },
    sendAudio: (pcm: Uint8Array) => { stream.sendAudio(pcm); return !signal.aborted },
    setMuted: (muted: boolean) => { stream.mute(muted); return !signal.aborted },
    interrupt: (outputID: string, played: number) => { stream.interrupt(outputID, played); return !signal.aborted },
    stop: () => stream.stop(),
  }
}
