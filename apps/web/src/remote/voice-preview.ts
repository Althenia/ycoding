import { outputIssue, outputUnavailable, readVoiceOutput, routeVoiceOutput, watchVoiceOutput } from "./voice-output"
import type { VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import type { PlaybackEvents, SpeechRequest } from "./voice-audition"
import { voiceErrorMessage, remoteVoiceError } from "./voice-remote"
import type { VoiceChoice } from "./voice-session"

export type PcmOutputHandlers = { readonly progress: (played: number, queued: number) => void; readonly idle: () => void; readonly blocked?: (message?: string) => void; readonly levels?: (pcm: Float32Array) => void }
export type PcmOutput = { readonly ready?: Promise<void>; readonly play: (pcm: Uint8Array) => void; readonly close: () => void }
export type PreviewRoute = { readonly sessionID: string; readonly start: (input: VoiceOptions) => Promise<VoiceStream> }

const speedRoutes: ReadonlySet<VoiceChoice> = new Set(["openaiRealtime"])

export function cloudPreviewEngine(route: PreviewRoute, openOutput: (handlers: PcmOutputHandlers) => PcmOutput, epoch = () => crypto.randomUUID().replaceAll("-", "")) {
  return (request: SpeechRequest & { readonly route: VoiceChoice }, events: PlaybackEvents) => {
    const abort = new AbortController()
    let finished = false
    let streamEnded = false
    let bytes = 0
    let drained = false
    let stream: VoiceStream | undefined
    const done = () => {
      if (finished) return
      finished = true
      clearTimeout(deadline)
      abort.abort()
      stream?.stop()
      output.close()
    }
    const output = openOutput({
      blocked: message => fail(message ?? "Audio output is blocked. Allow audio in this browser, then retry the preview."),
      levels: (pcm) => { if (!finished) events.levels?.(pcm) },
      progress: (played, queued) => { if (!finished && queued > 0) events.position(played / queued, queued) },
      idle: () => { drained = true; if (!finished && streamEnded) { done(); events.ended() } },
    })
    const fail = (message: string) => { if (!finished) { done(); events.failed(message) } }
    const deadline = setTimeout(() => fail("The sample timed out. Check the connection and try again."), 45_000)
    void (async () => {
      if (output.ready) await output.ready
      if (finished) return
      stream = await route.start({
        sessionID: route.sessionID, provider: request.route, clientEpoch: epoch(), voice: request.voice, persona: request.persona, locale: request.locale,
        ...(request.routeToken ? { routeToken: request.routeToken } : request.profile ? { profile: request.profile } : {}),
        ...(speedRoutes.has(request.route) ? { speedPercent: request.speed } : {}), preview: true, signal: abort.signal,
      })
      if (finished) { stream.stop(); return }
      for await (const event of stream) {
        if (finished) return
        if (event.type === "audio" && event.pcm.byteLength > 0) {
          bytes += event.pcm.byteLength
          if (bytes > sampleRate * 2 * 30) return fail("The sample exceeded 30 seconds. Choose another voice.")
          drained = false
          output.play(event.pcm)
        }
        if (event.type === "error") return fail(voiceErrorMessage(event.error))
        if (event.type === "end") break
      }
      if (finished) return
      if (!bytes) return fail("No audio arrived. Choose another voice or try again.")
      streamEnded = true
      if (drained) { done(); events.ended() }
    })().catch((cause: unknown) => fail(remoteVoiceError(cause) ?? "The machine could not start this preview. Check the connection, then try again."))
    return { stop: done }
  }
}

const sampleRate = 24_000

export function openPcmOutput(handlers: PcmOutputHandlers): PcmOutput {
  const context = new AudioContext({ sampleRate })
  let end = 0
  let duration = 0
  let completed = 0
  let closed = false
  let frame = 0
  const pending: { start: number; end: number; duration: number }[] = []
  const tick = () => {
    if (closed) return
    const now = context.currentTime
    while (pending[0] && pending[0].end <= now) {
      completed += pending[0].duration
      pending.shift()
    }
    const playing = pending[0]
    if (playing && now >= playing.start) handlers.progress(completed + now - playing.start, duration)
    if (!playing && duration > 0) {
      handlers.progress(duration, duration)
      handlers.idle()
      frame = 0
      return
    }
    if (!closed) frame = requestAnimationFrame(tick)
  }
  const device = readVoiceOutput()
  const waiting: Uint8Array[] = []
  let unwatchOutput: (() => void) | undefined
  let routed = false
  const close = () => {
    if (closed) return
    closed = true
    waiting.length = 0
    pending.length = 0
    unwatchOutput?.()
    cancelAnimationFrame(frame)
    void context.close().catch(() => undefined)
  }
  const blocked = (message?: string) => {
    if (closed) return
    close()
    handlers.blocked?.(message)
  }
  const schedule = (pcm: Uint8Array) => {
    const view = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength)
    const samples = Math.floor(pcm.byteLength / 2)
    const buffer = context.createBuffer(1, samples, sampleRate)
    const channel = buffer.getChannelData(0)
    for (let index = 0; index < samples; index++) channel[index] = view.getInt16(index * 2, true) / 32768
    const source = context.createBufferSource()
    source.buffer = buffer
    source.connect(context.destination)
    const at = Math.max(context.currentTime + 0.05, end)
    source.start(at)
    end = at + buffer.duration
    duration += buffer.duration
    pending.push({ start: at, end, duration: buffer.duration })
    handlers.levels?.(channel)
    if (!frame) frame = requestAnimationFrame(tick)
  }
  const ready = Promise.all([context.resume(), routeVoiceOutput(context, device)]).then(() => {
    if (closed) return
    unwatchOutput = watchVoiceOutput(context, device, () => blocked(outputUnavailable))
    routed = true
    for (const pcm of waiting) schedule(pcm)
    waiting.length = 0
  }).catch((cause: unknown) => blocked(outputIssue(cause)))
  return {
    ready,
    play(pcm) {
      if (closed) return
      if (routed) return schedule(pcm)
      waiting.push(pcm)
    },
    close,
  }
}
