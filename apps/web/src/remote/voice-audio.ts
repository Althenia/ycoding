import { readVoiceOutput, routeVoiceOutput, watchVoiceOutput } from "./voice-output"

const sampleRate = 24_000
const frameBytes = 960
const leadSeconds = 0.02
const maxQueuedSamples = sampleRate * 4
const maxQueuedChunks = 192

type Interruption = { outputID: string; playedSamples: number }
type PlaybackChange = (outputID: string | undefined) => void

export interface VoiceAudio {
  readonly activeOutputID: string | undefined
  setMuted(muted: boolean): void
  play(outputID: string, pcm: Uint8Array): void
  interrupt(): Interruption | undefined
  close(): void
}

type Chunk = {
  node: AudioBufferSourceNode
  start: number
  end: number
  samples: number
  rendered: boolean
}

class Playback {
  private output?: { id: string; playedSamples: number; overflowing: boolean }
  private readonly chunks: Chunk[] = []
  private readonly retired = new Set<string>()
  private drainTimer?: ReturnType<typeof setTimeout>
  private audibleTime = 0
  private closed = false

  constructor(private readonly context: AudioContext, private readonly onChange?: PlaybackChange) {}

  get activeOutputID() {
    return this.chunks.length ? this.output?.id : undefined
  }

  play(outputID: string, pcm: Uint8Array) {
    if (this.closed || this.retired.has(outputID) || !pcm.length || pcm.length % 2) return
    this.drain()
    if (this.closed || this.retired.has(outputID)) return
    const previouslyActive = this.activeOutputID
    if (this.output?.id !== outputID) {
      if (this.output) this.retire(this.output.id)
      this.clear()
      this.output = { id: outputID, playedSamples: 0, overflowing: false }
    }
    if (this.output.overflowing) return
    const queued = this.chunks.reduce((samples, chunk) => samples + chunk.samples, 0)
    const samples = Math.min(pcm.length / 2, maxQueuedSamples - queued)
    if (samples < pcm.length / 2 || this.chunks.length === maxQueuedChunks) this.output.overflowing = true
    if (!samples || this.chunks.length === maxQueuedChunks) return

    const buffer = this.context.createBuffer(1, samples, sampleRate)
    const channel = buffer.getChannelData(0)
    const view = new DataView(pcm.buffer, pcm.byteOffset, samples * 2)
    for (let ix = 0; ix < samples; ix++) channel[ix] = view.getInt16(ix * 2, true) / 32768

    const now = this.context.currentTime
    const tail = this.chunks.at(-1)
    const start = tail && tail.end > now ? tail.end : now + leadSeconds
    const node = this.context.createBufferSource()
    node.buffer = buffer
    node.connect(this.context.destination)
    const chunk: Chunk = { node, start, end: start + buffer.duration, samples, rendered: false }
    node.onended = () => {
      chunk.rendered = true
      this.drain()
    }
    node.start(start)
    this.chunks.push(chunk)
    if (previouslyActive !== outputID) this.onChange?.(outputID)
  }

  interrupt(): Interruption | undefined {
    if (!this.output) return undefined
    const wasPlaying = this.chunks.length > 0
    const outputID = this.output.id
    const cursor = this.cursor()
    const playedSamples = this.chunks.reduce((total, chunk) => {
      if (cursor >= chunk.end) return total + chunk.samples
      return total + Math.max(0, Math.floor((cursor - chunk.start) * sampleRate))
    }, this.output.playedSamples)
    this.retire(outputID)
    this.output = undefined
    this.clear()
    if (wasPlaying) this.onChange?.(undefined)
    return { outputID, playedSamples }
  }

  close() {
    this.closed = true
    const wasActive = this.chunks.length > 0
    this.clear()
    this.output = undefined
    this.retired.clear()
    if (wasActive) this.onChange?.(undefined)
  }

  private retire(outputID: string) {
    this.retired.add(outputID)
    if (this.retired.size > 16) {
      const oldest = this.retired.values().next()
      if (!oldest.done) this.retired.delete(oldest.value)
    }
  }

  private cursor() {
    const timestamp = this.context.getOutputTimestamp?.().contextTime
    const now = this.context.currentTime
    const outputLatency = this.context.outputLatency > 0 ? this.context.outputLatency : 0.25
    const fallback = now - Math.max(0, this.context.baseLatency || 0) - outputLatency - 128 / this.context.sampleRate
    const audible = timestamp !== undefined && Number.isFinite(timestamp) ? timestamp : fallback
    this.audibleTime = Math.max(this.audibleTime, Math.min(audible, now))
    return this.audibleTime
  }

  private drain() {
    const output = this.output
    if (!output || !this.chunks.length) return
    const cursor = this.cursor()
    while (true) {
      const chunk = this.chunks[0]
      if (!chunk || chunk.end > cursor) break
      this.chunks.shift()
      output.playedSamples += chunk.samples
      chunk.node.onended = null
      chunk.node.disconnect()
    }
    if (this.drainTimer !== undefined) clearTimeout(this.drainTimer)
    this.drainTimer = undefined
    const tail = this.chunks.at(-1)
    if (!tail) {
      this.onChange?.(undefined)
      return
    }
    if (tail.rendered) {
      const delay = Math.max(10, Math.min(100, (tail.end - cursor) * 1000))
      this.drainTimer = setTimeout(() => this.drain(), delay)
    }
  }

  private clear() {
    if (this.drainTimer !== undefined) clearTimeout(this.drainTimer)
    this.drainTimer = undefined
    for (const chunk of this.chunks.splice(0)) {
      chunk.node.onended = null
      if (!chunk.rendered) chunk.node.stop()
      chunk.node.disconnect()
    }
  }
}

function stopTracks(stream: MediaStream) {
  for (const track of stream.getTracks()) track.stop()
}

export function voiceInputConstraints(inputID?: string): MediaStreamConstraints {
  return {
    audio: { ...(inputID ? { deviceId: { exact: inputID } } : {}), echoCancellation: true, channelCount: 1 },
    video: false,
  }
}

export async function openVoiceAudio(
  onFrame: (pcm: Uint8Array) => void,
  onLost: (reason?: "output") => void,
  onPlaybackChange?: PlaybackChange,
  signal?: AbortSignal,
  inputID?: string,
): Promise<VoiceAudio> {
  signal?.throwIfAborted()
  const devices = navigator.mediaDevices
  if (!devices?.getUserMedia) throw new Error("Microphone capture is unavailable")
  const context = new AudioContext()
  const playback = new Playback(context, onPlaybackChange)
  const output = readVoiceOutput()
  let unwatchOutput: (() => void) | undefined
  let stream: MediaStream | undefined
  let track: MediaStreamTrack | undefined
  let source: MediaStreamAudioSourceNode | undefined
  let worklet: AudioWorkletNode | undefined
  let rejectOpen: ((reason: unknown) => void) | undefined
  let closed = false
  let muted = false
  let generation = 0

  function close() {
    if (closed) return
    closed = true
    signal?.removeEventListener("abort", abort)
    unwatchOutput?.()
    track?.removeEventListener("ended", lost)
    stream?.removeEventListener("inactive", lost)
    if (worklet) {
      worklet.removeEventListener("processorerror", lost)
      worklet.port.close()
      worklet.disconnect()
    }
    source?.disconnect()
    if (stream) stopTracks(stream)
    try {
      playback.close()
    } finally {
      if (context.state !== "closed") void context.close().catch(() => undefined)
    }
  }

  function lost() {
    loseDevice()
  }

  function loseDevice(reason?: "output") {
    if (closed) return
    try {
      close()
    } finally {
      onLost(reason)
    }
  }

  function abort() {
    rejectOpen?.(signal?.reason)
    close()
  }

  async function acquireMicrophone() {
    if (output) await routeVoiceOutput(context, output)
    if (closed) return
    const acquired = await devices.getUserMedia(voiceInputConstraints(inputID))
    if (closed) {
      stopTracks(acquired)
      return
    }
    stream = acquired
    track = stream.getAudioTracks()[0]
    if (inputID && track?.getSettings().deviceId !== inputID) throw new Error("The selected microphone could not be verified")
  }

  async function start() {
    const resume = context.resume().catch((cause: unknown) => {
      throw new DOMException(cause instanceof Error ? cause.message : "Audio output failed", "AudioOutputError")
    })
    await Promise.all([resume, acquireMicrophone()])
    if (closed) return
    unwatchOutput = watchVoiceOutput(context, output, () => loseDevice("output"))
    if (!context.audioWorklet) throw new DOMException("Audio worklets are unavailable", "AudioProcessorError")
    await context.audioWorklet.addModule(new URL("./voice-audio-worklet.js?no-inline", import.meta.url).href).catch((cause: unknown) => {
      throw new DOMException(cause instanceof Error ? cause.message : "Audio processor failed", "AudioProcessorError")
    })
    if (closed) return
    if (!stream || track?.readyState !== "live") throw new Error("Microphone disconnected during setup")
    source = context.createMediaStreamSource(stream)
    worklet = new AudioWorkletNode(context, "ycoding-voice-capture", {
      channelCount: 1,
      channelCountMode: "explicit",
      outputChannelCount: [1],
    })
    const port = worklet.port
    port.onmessage = (event: MessageEvent<unknown>) => {
      if (closed) return
      port.postMessage({ consumed: true })
      const data = event.data
      if (muted || !data || typeof data !== "object" || !("generation" in data) || data.generation !== generation) return
      if (!("pcm" in data) || !(data.pcm instanceof Uint8Array) || data.pcm.byteLength !== frameBytes) return
      onFrame(data.pcm)
    }
    track.addEventListener("ended", lost)
    stream.addEventListener("inactive", lost)
    worklet.addEventListener("processorerror", lost)
    source.connect(worklet)
    worklet.connect(context.destination)
  }

  const cancelled = new Promise<never>((_, reject) => { rejectOpen = reject })
  signal?.addEventListener("abort", abort, { once: true })
  let opened = false
  try {
    await Promise.race([start(), cancelled])
    signal?.throwIfAborted()
    opened = true
  } finally {
    rejectOpen = undefined
    if (!opened) close()
  }

  return {
    get activeOutputID() { return playback.activeOutputID },
    setMuted(value) {
      if (closed || !track || !worklet || value === muted) return
      muted = value
      generation++
      track.enabled = !muted
      worklet.port.postMessage({ muted, generation })
    },
    play: (outputID, pcm) => playback.play(outputID, pcm),
    interrupt: () => playback.interrupt(),
    close,
  }
}
