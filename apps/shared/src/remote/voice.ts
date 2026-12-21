import catalog from "../protocol/voice-catalog.json"

export type VoiceProvider = "geminiLive" | "openaiRealtime"
export type VoiceStatus = "listening" | "speaking" | "thinking" | "interrupted"
export type VoiceError =
  | "unavailable"
  | "denied"
  | "invalid"
  | "overloaded"
  | "provider"
  | "unsupported"
  | "profile_required"
  | "disabled"
export type VoicePersona = "direct" | "guide" | "coach"
export type VoiceOptions = {
  readonly sessionID: string
  readonly provider: VoiceProvider
  readonly clientEpoch: string
  readonly voice?: string
  readonly persona?: VoicePersona
  readonly locale?: string
  readonly speedPercent?: number
  readonly preview?: boolean
  readonly profile?: string
  readonly routeToken?: string
  readonly check?: boolean
  readonly signal?: AbortSignal
}
export type VoiceChoice = { readonly id: string; readonly description: string }
export type VoiceRoute = {
  readonly model: string
  readonly defaultVoice: string
  readonly voices: readonly VoiceChoice[]
  readonly locales: readonly string[]
  readonly speed: boolean
}
export const voiceCatalog: { readonly geminiLive: VoiceRoute; readonly openAiRealtime: VoiceRoute } = catalog

export function voiceSelectionValid(options: Pick<VoiceOptions, "voice" | "locale" | "speedPercent" | "persona" | "profile" | "routeToken">) {
  const voice = options.voice === undefined || /^[A-Za-z0-9_.-]{1,64}$/.test(options.voice)
  const locale = options.locale === undefined ||
    (options.locale.length >= 2 && options.locale.length <= 35 && /^[A-Za-z0-9]{1,8}(-[A-Za-z0-9]{1,8})*$/.test(options.locale))
  const speed = options.speedPercent === undefined ||
    (Number.isInteger(options.speedPercent) && options.speedPercent >= 75 && options.speedPercent <= 130 && options.speedPercent % 5 === 0)
  const persona = options.persona === undefined || ["direct", "guide", "coach"].includes(options.persona)
  const profile = options.profile === undefined || (options.profile.length > 0 && new TextEncoder().encode(options.profile).length <= 128)
  const route = options.routeToken === undefined || (options.profile === undefined && typeof options.routeToken === "string" && /^[0-9a-f]{64}$/.test(options.routeToken))
  return voice && locale && speed && persona && profile && route
}
export type VoiceEvent =
  | { readonly type: "audio"; readonly pcm: Uint8Array; readonly outputID: string }
  | { readonly type: "status"; readonly status: VoiceStatus }
  | { readonly type: "error"; readonly error: VoiceError }
  | { readonly type: "end" }

export interface VoiceStream extends AsyncIterable<VoiceEvent> {
  readonly conversationID: string
  sendAudio(pcm: Uint8Array): void
  mute(muted: boolean): void
  interrupt(outputID: string, playedSamples: number): void
  stop(): void
}

export class VoiceStartError extends Error {
  constructor(readonly code: VoiceError) {
    super(`Voice start failed: ${code}`)
  }
}

export type VoiceClient = {
  readonly startVoice?: (options: VoiceOptions) => Promise<VoiceStream>
}

export async function startVoice(client: VoiceClient, options: VoiceOptions): Promise<VoiceStream> {
  if (!client.startVoice) throw new VoiceStartError("unavailable")
  return client.startVoice(options)
}

export function voiceEvents(stop: () => void) {
  const queue: VoiceEvent[] = []
  let ended = false
  let waiting: ((result: IteratorResult<VoiceEvent>) => void) | undefined
  function push(event: VoiceEvent) {
    if (!waiting) {
      queue.push(event)
      return
    }
    waiting({ done: false, value: event })
    waiting = undefined
  }
  const iterator: AsyncIterator<VoiceEvent> = {
    async next() {
      const event = queue.shift()
      if (event) return { done: false, value: event }
      if (ended) return { done: true, value: undefined }
      if (waiting) throw new Error("Voice stream already has a pending read")
      return new Promise<IteratorResult<VoiceEvent>>((resolve) => { waiting = resolve })
    },
    async return() {
      stop()
      queue.length = 0
      return { done: true, value: undefined }
    },
  }
  return {
    iterator,
    offer(event: VoiceEvent) {
      if (queue.length >= 32) return false
      push(event)
      return true
    },
    interrupt(outputID: string, interruption?: Extract<VoiceEvent, { type: "status" }>) {
      for (let i = queue.length - 1; i >= 0; i--) {
        const event = queue[i]!
        if (event === interruption || (event.type === "audio" && event.outputID === outputID)) queue.splice(i, 1)
      }
    },
    finish(error?: VoiceError, drain = false) {
      if (!drain) queue.length = 0
      if (error) push({ type: "error", error })
      push({ type: "end" })
      ended = true
    },
  }
}
