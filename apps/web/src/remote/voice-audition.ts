import { outputIssue, outputUnavailable, readVoiceOutput, routeVoiceOutput, watchVoiceOutput } from "./voice-output"
import type { VoicePersona } from "@ycoding-ai/remote"
import type { VoiceChoice } from "./voice-session"

export type CueMoment = "listen" | "pause" | "done"

export type SpeechRequest = { readonly key: string; readonly route: "device" | VoiceChoice; readonly text: string; readonly voice: string; readonly persona: VoicePersona; readonly locale: string; readonly speed: number; readonly profile?: string; readonly routeToken?: string }
export type CueRequest = { readonly key: string; readonly route: "cue"; readonly cue: "glass" | "felt"; readonly moment: CueMoment }
export type AuditionRequest = SpeechRequest | CueRequest

export type PlaybackEvents = {
  readonly levels?: (pcm: Float32Array) => void
  readonly position: (progress: number, duration: number) => void
  readonly ended: () => void
  readonly interrupted: () => void
  readonly failed: (message: string) => void
}

export type AuditionEngine = {
  readonly start: (request: AuditionRequest, events: PlaybackEvents) => { readonly stop: () => void }
}

export type AuditionErrorKind = "busy" | "profile" | "output" | "other"

export function classifyAuditionError(message: string): AuditionErrorKind {
  const text = message.toLowerCase()
  if (/(busy|audio-busy|in use|concurrency|rate limit|429|another call)/.test(text)) return "busy"
  if (/(profile|api key|api-key|credential|not configured|voice\.google|voice\.openai|unauthorized)/.test(text)) return "profile"
  if (/(could not play|audio is allowed|audio output|output device|autoplay|notallowederror|blocked)/.test(text)) return "output"
  return "other"
}

export type AuditionState =
  | { readonly kind: "idle" }
  | { readonly kind: "loading"; readonly key: string }
  | { readonly kind: "playing"; readonly key: string; readonly progress: number; readonly duration: number }
  | { readonly kind: "error"; readonly key: string; readonly message: string }

let playbackOwner: { readonly stop: () => void } | undefined

export function createAudition(engine: AuditionEngine, onState: (state: AuditionState) => void, onLevels?: (pcm: Float32Array) => void) {
  let generation = 0
  let current: { readonly key: string; readonly stop: () => void } | undefined
  let state: AuditionState = { kind: "idle" }
  const update = (next: AuditionState) => {
    if (JSON.stringify(next) === JSON.stringify(state)) return
    state = next
    onState(next)
  }
  const halt = () => {
    generation++
    const previous = current
    current = undefined
    previous?.stop()
  }
  const stop = () => {
    halt()
    update({ kind: "idle" })
  }
  const self = { stop: () => { if (current) stop() } }
  const play = (request: AuditionRequest) => {
    if (playbackOwner && playbackOwner !== self) playbackOwner.stop()
    playbackOwner = self
    const repeat = current?.key === request.key
    halt()
    if (repeat) {
      update({ kind: "idle" })
      return
    }
    const mine = generation
    const live = () => mine === generation
    update({ kind: "loading", key: request.key })
    const events: PlaybackEvents = {
      levels: (pcm) => { if (live()) onLevels?.(pcm) },
      position: (progress, duration) => { if (live()) update({ kind: "playing", key: request.key, progress: Math.min(1, Math.max(0, progress)), duration }) },
      ended: () => { if (live()) { current = undefined; generation++; update({ kind: "idle" }) } },
      interrupted: () => { if (live()) stop() },
      failed: (message) => { if (live()) { halt(); update({ kind: "error", key: request.key, message }) } },
    }
    try {
      const playback = engine.start(request, events)
      if (live()) current = { key: request.key, stop: playback.stop }
      if (!live()) playback.stop()
    } catch (cause) {
      if (live()) update({ kind: "error", key: request.key, message: cause instanceof Error ? cause.message : "Playback could not start." })
    }
  }
  return { play, stop, state: () => state }
}

const cueNotes: Record<"glass" | "felt", Record<CueMoment, readonly number[]>> = {
  glass: { listen: [1318.51, 1760], pause: [1760, 1318.51], done: [1318.51, 1661.22, 1975.53] },
  felt: { listen: [392, 523.25], pause: [523.25, 392], done: [392, 493.88, 587.33] },
}

const cueRate = 22_050
const cueBuffers = new Map<string, Promise<AudioBuffer>>()

export function renderCue(cue: "glass" | "felt", moment: CueMoment) {
  const key = `${cue}:${moment}`
  const cached = cueBuffers.get(key)
  if (cached) return cached
  const notes = cueNotes[cue][moment]
  const spacing = cue === "glass" ? 0.11 : 0.14
  const ring = cue === "glass" ? 0.55 : 0.42
  const length = spacing * (notes.length - 1) + ring
  const context = new OfflineAudioContext(1, Math.ceil(length * cueRate), cueRate)
  notes.forEach((frequency, index) => {
    const start = index * spacing
    const voice = context.createOscillator()
    const envelope = context.createGain()
    voice.type = cue === "glass" ? "sine" : "triangle"
    voice.frequency.value = frequency
    envelope.gain.setValueAtTime(0, start)
    envelope.gain.linearRampToValueAtTime(cue === "glass" ? 0.32 : 0.22, start + (cue === "glass" ? 0.006 : 0.03))
    envelope.gain.exponentialRampToValueAtTime(0.0008, start + ring)
    voice.connect(envelope).connect(context.destination)
    voice.start(start)
    voice.stop(start + ring)
  })
  const rendered = context.startRendering()
  cueBuffers.set(key, rendered)
  return rendered
}

export function cueLevels(buffer: AudioBuffer, bars: number) {
  const samples = buffer.getChannelData(0)
  const size = Math.max(1, Math.floor(samples.length / bars))
  const peaks = Array.from({ length: bars }, (_, index) => samples.subarray(index * size, (index + 1) * size).reduce((peak, value) => Math.max(peak, Math.abs(value)), 0))
  const top = Math.max(...peaks, 1e-6)
  return peaks.map((peak) => peak / top)
}

let output: AudioContext | undefined

function playBuffer(load: Promise<AudioBuffer>, events: PlaybackEvents, volume: number) {
  let stopped = false
  let frame = 0
  let source: AudioBufferSourceNode | undefined
  let unwatchOutput: (() => void) | undefined
  const device = readVoiceOutput()
  const stop = () => {
    if (stopped) return
    stopped = true
    unwatchOutput?.()
    cancelAnimationFrame(frame)
    if (source) { source.onended = null; source.stop() }
  }
  void load.then(async (buffer) => {
    if (stopped) return
    output ??= new AudioContext()
    await Promise.all([output.state === "suspended" ? output.resume() : undefined, routeVoiceOutput(output, device)])
    if (stopped) return
    unwatchOutput = watchVoiceOutput(output, device, () => { stop(); events.failed(outputUnavailable) })
    const gain = output.createGain()
    gain.gain.value = volume
    source = output.createBufferSource()
    source.buffer = buffer
    source.connect(gain).connect(output.destination)
    const context = output
    const began = context.currentTime
    source.onended = () => { unwatchOutput?.(); cancelAnimationFrame(frame); if (!stopped) events.ended() }
    source.start()
    const tick = () => {
      if (context.state === "running") events.position((context.currentTime - began) / buffer.duration, buffer.duration)
      frame = requestAnimationFrame(tick)
    }
    tick()
  }).catch((cause: unknown) => {
    unwatchOutput?.()
    if (!stopped) events.failed(outputIssue(cause) ?? "This sound could not play. Check that audio is allowed in this browser.")
  })
  return { stop }
}

export function localVoices(locale: string) {
  const synth = globalThis.speechSynthesis
  if (!synth) return []
  const language = locale.split("-")[0]!.toLowerCase()
  return synth.getVoices()
    .filter((voice) => voice.localService && voice.lang.toLowerCase().split(/[-_]/)[0] === language)
    .toSorted((a, b) => Number(b.default) - Number(a.default) || a.name.localeCompare(b.name))
}

function speakLocally(request: SpeechRequest, events: PlaybackEvents) {
  const synth = globalThis.speechSynthesis
  const voice = localVoices(request.locale).find((candidate) => candidate.voiceURI === request.voice)
  if (!synth || !voice) throw new Error("The chosen voice is not installed in this browser. Choose another voice.")
  const utterance = new SpeechSynthesisUtterance(request.text)
  utterance.voice = voice
  utterance.lang = voice.lang
  utterance.rate = request.speed / 100
  utterance.onstart = () => events.position(0, 0)
  utterance.onboundary = (event) => events.position(event.charIndex / request.text.length, 0)
  utterance.onend = () => events.ended()
  utterance.onerror = (event) => {
    if (event.error === "interrupted" || event.error === "canceled") events.interrupted()
    else events.failed("This device voice could not speak. Choose another voice.")
  }
  synth.cancel()
  synth.speak(utterance)
  return { stop: () => { utterance.onstart = utterance.onboundary = utterance.onend = utterance.onerror = null; synth.cancel() } }
}

export function browserAuditionEngine(cloud?: (request: SpeechRequest & { readonly route: VoiceChoice }, events: PlaybackEvents) => { readonly stop: () => void }): AuditionEngine {
  return {
    start(request, events) {
      if (request.route === "cue") return playBuffer(renderCue(request.cue, request.moment), events, 0.7)
      if (request.route === "device") return speakLocally(request, events)
      if (!cloud) throw new Error("Provider voices play from a connected machine. Open a Session on one, or choose On this device.")
      return cloud({ ...request, route: request.route }, events)
    },
  }
}

export function playAttentionCue(cue: "glass" | "felt" | "off", moment: CueMoment) {
  if (cue === "off" || typeof OfflineAudioContext === "undefined" || typeof AudioContext === "undefined") return undefined
  return playBuffer(Promise.resolve().then(() => renderCue(cue, moment)), { position: () => undefined, ended: () => undefined, interrupted: () => undefined, failed: () => undefined }, 0.5)
}

let activeCue: { stop: () => void } | undefined

export function playCue(cue: "glass" | "felt" | "off", moment: CueMoment) {
  activeCue?.stop()
  activeCue = playAttentionCue(cue, moment)
}
