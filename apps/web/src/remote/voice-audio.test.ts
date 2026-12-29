import { openPcmOutput } from "./voice-preview"
import { afterEach, expect, test } from "bun:test"
import { runInNewContext } from "node:vm"
import { openVoiceAudio } from "./voice-audio"

const workletModule = new URL("./voice-audio-worklet.js", import.meta.url)

class Track extends EventTarget {
  enabled = true
  readyState: MediaStreamTrackState = "live"
  stopCalls = 0

  stop() {
    this.stopCalls++
    this.readyState = "ended"
  }
}

class Node extends EventTarget {
  destination?: object
  disconnectCalls = 0

  connect(destination: object) {
    this.destination = destination
    return destination
  }

  disconnect() {
    this.disconnectCalls++
    this.destination = undefined
  }
}

class Port {
  peer?: Port
  onmessage: ((event: { data: unknown }) => void) | null = null
  closed = false
  pending: unknown[] = []
  hold = false

  postMessage(data: unknown) {
    if (this.hold) {
      this.pending.push(data)
      return
    }
    if (!this.peer?.closed) this.peer?.onmessage?.({ data })
  }

  deliver() {
    this.hold = false
    for (const data of this.pending.splice(0)) this.postMessage(data)
  }

  close() {
    this.closed = true
    this.onmessage = null
  }
}

class Buffer {
  readonly samples: Float32Array

  constructor(readonly length: number, readonly sampleRate: number) {
    this.samples = new Float32Array(length)
  }

  get duration() {
    return this.length / this.sampleRate
  }

  getChannelData(channel: number) {
    expect(channel).toBe(0)
    return this.samples
  }
}

class Output extends Node {
  buffer?: Buffer
  startTime?: number
  stops = 0
  onended: (() => void) | null = null

  start(time: number) {
    this.startTime = time
  }

  stop() {
    this.stops++
  }
}

type Processor = { process(inputs: Float32Array[][]): boolean }
type WorkletConstructor = new () => Processor

const restore: (() => void)[] = []

function replaceGlobal(name: string, value: unknown) {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, name)
  Object.defineProperty(globalThis, name, { configurable: true, writable: true, value })
  restore.push(() => {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor)
    if (!descriptor) Reflect.deleteProperty(globalThis, name)
  })
}

afterEach(() => {
  for (const release of restore.splice(0).reverse()) release()
})

function fakeDevice(sampleRate = 48_000) {
  const track = new Track()
  const stream = Object.assign(new EventTarget(), { getTracks: () => [track], getAudioTracks: () => [track] })
  const source = new Node()
  const outputs: Output[] = []
  const calls: string[] = []
  const constraints: MediaStreamConstraints[] = []
  const timers = new Map<number, () => void>()
  const mainPort = new Port()
  const workletPort = new Port()
  mainPort.peer = workletPort
  workletPort.peer = mainPort
  let Processor: WorkletConstructor | undefined
  let processor: Processor | undefined
  let timerID = 0
  const options = {
    resume: () => Promise.resolve(),
    microphone: () => Promise.resolve(stream),
    moduleError: undefined as Error | undefined,
    outputClock: true,
  }

  const worklet = Object.assign(new Node(), { port: mainPort })
  const context = {
    state: "suspended" as AudioContextState,
    sampleRate,
    currentTime: 0,
    audibleTime: 0,
    baseLatency: 0.01,
    outputLatency: 0.025,
    destination: {},
    getOutputTimestamp() {
      return options.outputClock ? { contextTime: this.audibleTime, performanceTime: 1000 } : {}
    },
    resume() {
      calls.push("resume")
      return options.resume().then(() => { this.state = "running" })
    },
    close() {
      calls.push("close")
      this.state = "closed"
      return Promise.resolve()
    },
    audioWorklet: {
      async addModule(url: string) {
        expect(new URL(url).pathname).toBe(workletModule.pathname)
        if (options.moduleError) throw options.moduleError
        const script = await Bun.file(workletModule).text()
        runInNewContext(script, {
          AudioWorkletProcessor: class { port = workletPort },
          registerProcessor(name: string, constructor: WorkletConstructor) {
            expect(name).toBe("ycoding-voice-capture")
            Processor = constructor
          },
          sampleRate,
          DataView,
          Uint8Array,
        }, { filename: workletModule.pathname })
      },
    },
    createMediaStreamSource(actual: unknown) {
      expect(actual).toBe(stream)
      return source
    },
    createBuffer(channels: number, length: number, rate: number) {
      expect(channels).toBe(1)
      return new Buffer(length, rate)
    },
    createBufferSource() {
      const output = new Output()
      outputs.push(output)
      return output
    },
  }

  replaceGlobal("AudioContext", function () {
    calls.push("context")
    return context
  })
  replaceGlobal("AudioWorkletNode", function (actual: unknown, name: string, nodeOptions: AudioWorkletNodeOptions) {
    expect(actual).toBe(context)
    expect(name).toBe("ycoding-voice-capture")
    expect(nodeOptions).toMatchObject({ channelCount: 1, channelCountMode: "explicit" })
    if (!Processor) throw new Error("Capture worklet was not registered")
    processor = new Processor()
    return worklet
  })
  replaceGlobal("navigator", {
    mediaDevices: {
      getUserMedia(value: MediaStreamConstraints) {
        calls.push("microphone")
        constraints.push(value)
        return options.microphone()
      },
    },
  })
  replaceGlobal("setTimeout", (callback: () => void) => {
    timerID++
    timers.set(timerID, callback)
    return timerID
  })
  replaceGlobal("clearTimeout", (id: number) => timers.delete(id))

  return {
    calls, constraints, context, options, outputs, source, stream, timers, track, worklet, workletPort,
    input(samples: Float32Array) {
      if (!processor) throw new Error("No capture device")
      for (let start = 0; start < samples.length; start += 127) {
        expect(processor.process([[samples.subarray(start, start + 127)]])).toBe(true)
      }
    },
    advance(rendered: number, audible: number) {
      context.currentTime = rendered
      context.audibleTime = audible
      for (const entry of Array.from(timers)) {
        timers.delete(entry[0])
        entry[1]()
      }
    },
  }
}

function open(
  frames: Uint8Array[],
  onLost = () => {},
  onPlaybackChange?: (outputID: string | undefined) => void,
  signal?: AbortSignal,
) {
  return openVoiceAudio((frame) => frames.push(frame), onLost, onPlaybackChange, signal)
}

function pcm(samples: number, value = 0) {
  const bytes = new Uint8Array(samples * 2)
  const view = new DataView(bytes.buffer)
  for (let ix = 0; ix < samples; ix++) view.setInt16(ix * 2, value, true)
  return bytes
}

test("starts audio and requests an echo-cancelled mono microphone in the initiating stack", async () => {
  const device = fakeDevice()
  const opened = openVoiceAudio(() => {}, () => {})
  expect(device.calls).toEqual(["context", "resume", "microphone"])
  expect(device.constraints).toEqual([{ audio: { echoCancellation: true, channelCount: 1 }, video: false }])
  const audio = await opened
  expect(device.source.destination).toBe(device.worklet)
  expect(device.worklet.destination).toBe(device.context.destination)
  audio.close()
})

async function expectOutputRefusal(opening: ReturnType<typeof openVoiceAudio>) {
  const result = await opening.then(() => undefined, (cause: unknown) => cause)
  expect(result).toBeInstanceOf(DOMException)
  expect(result).toMatchObject({ name: "AudioOutputError", message: expect.stringMatching(/output/i) })
}

test("voice chat uses the saved speaker before playback and a lost output never leaks speech to the default", async () => {
  const device = fakeDevice()
  const routes: string[] = []
  replaceGlobal("localStorage", { getItem: (key: string) => key === "ycoding.voice.output" ? "speaker-a" : null })
  Object.assign(device.context, { setSinkId: async (id: string) => { routes.push(id) } })
  const audio = await openVoiceAudio(() => {}, () => {})
  expect(routes).toEqual(["speaker-a"])
  audio.play("choice", pcm(15))
  expect(device.outputs).toHaveLength(1)
  audio.close()
  const unsupported = fakeDevice()
  await expectOutputRefusal(openVoiceAudio(() => {}, () => {}))
  expect(unsupported.outputs).toHaveLength(0)
  expect(unsupported.constraints).toHaveLength(0)
  expect(unsupported.context.state).toBe("closed")
  const missing = fakeDevice()
  Object.assign(missing.context, { setSinkId: async () => { throw new Error("Unavailable") } })
  await expectOutputRefusal(openVoiceAudio(() => {}, () => {}))
  expect(missing.outputs).toHaveLength(0)
  expect(missing.constraints).toHaveLength(0)
  expect(missing.context.state).toBe("closed")
})

test("a speaker lost while microphone permission is pending cannot silently become the default output", async () => {
  const device = fakeDevice()
  replaceGlobal("localStorage", { getItem: () => "speaker-a" })
  const asked = Promise.withResolvers<void>()
  const permission = Promise.withResolvers<typeof device.stream>()
  const output = Object.assign(device.context, { sinkId: "speaker-a", setSinkId: async () => {} })
  device.options.microphone = () => { asked.resolve(); return permission.promise }
  const started = openVoiceAudio(() => {}, () => {})
  await asked.promise
  output.sinkId = ""
  permission.resolve(device.stream)
  await expectOutputRefusal(started)
  expect(device.track.stopCalls).toBe(1)
  expect(output.state).toBe("closed")
  expect(device.outputs).toHaveLength(0)
})

test("losing the selected speaker closes active voice before any subsequent playback", async () => {
  const device = fakeDevice()
  const events = new EventTarget()
  const losses: unknown[] = []
  replaceGlobal("localStorage", { getItem: () => "speaker-a" })
  const output = Object.assign(device.context, {
    sinkId: "speaker-a",
    setSinkId: async () => {},
    addEventListener: events.addEventListener.bind(events),
    removeEventListener: events.removeEventListener.bind(events),
  })
  const audio = await openVoiceAudio(() => {}, reason => losses.push(reason))
  output.sinkId = ""
  events.dispatchEvent(new Event("sinkchange"))
  events.dispatchEvent(new Event("sinkchange"))
  audio.play("late", pcm(30))
  expect(losses).toEqual(["output"])
  expect(output.state).toBe("closed")
  expect(device.outputs).toHaveLength(0)
  expect(device.track.stopCalls).toBe(1)
})

test("sample PCM waits for the selected speaker, drops cancelled samples and reports a blocked speaker without a microphone", async () => {
  const device = fakeDevice()
  replaceGlobal("localStorage", { getItem: (key: string) => key === "ycoding.voice.output" ? "speaker-b" : null })
  replaceGlobal("requestAnimationFrame", () => 1)
  replaceGlobal("cancelAnimationFrame", () => {})
  const routed = Promise.withResolvers<void>()
  const routes: string[] = []
  let failures = 0
  Object.assign(device.context, { setSinkId: (id: string) => { routes.push(id); return routed.promise } })
  const handlers = { blocked: () => { failures++ }, progress: () => {}, idle: () => {} }
  const output = openPcmOutput(handlers)
  output.play(pcm(20))
  expect(device.outputs).toHaveLength(0)
  routed.resolve()
  await Bun.sleep(0)
  expect(routes).toEqual(["speaker-b"])
  expect(device.outputs).toHaveLength(1)
  expect(device.constraints).toHaveLength(0)
  output.close()
  const cancelled = fakeDevice()
  const pending = Promise.withResolvers<void>()
  Object.assign(cancelled.context, { setSinkId: () => pending.promise })
  const closed = openPcmOutput(handlers)
  closed.play(pcm(20))
  closed.close()
  pending.resolve()
  await Bun.sleep(0)
  expect(cancelled.outputs).toHaveLength(0)
  expect(failures).toBe(0)
  const missing = fakeDevice()
  Object.assign(missing.context, { setSinkId: async () => { throw new Error("Disconnected") } })
  const blocked = openPcmOutput(handlers)
  blocked.play(pcm(20))
  await Bun.sleep(0)
  expect(failures).toBe(1)
  expect(missing.outputs).toHaveLength(0)
  blocked.close()
})

test("streams split 44.1 kHz input into 20 ms of clipped PCM16 little endian at 24 kHz", async () => {
  const device = fakeDevice(44_100)
  const frames: Uint8Array[] = []
  const audio = await open(frames)
  device.input(new Float32Array(441).fill(1.25))
  device.input(new Float32Array(440).fill(-1.25))
  expect(frames).toHaveLength(0)
  device.input(new Float32Array([-1.25]))
  expect(frames).toHaveLength(1)
  expect(frames[0]?.length).toBe(960)
  expect(frames[0]?.slice(0, 480)).toEqual(pcm(240, 32767))
  expect(frames[0]?.slice(480)).toEqual(pcm(240, -32768))
  device.input(new Float32Array(930).fill(-0.5))
  expect(frames[1]).toEqual(pcm(480, -16384))
  audio.close()
})

test("mute drops in-flight capture and partial frames; unmute starts a fresh frame", async () => {
  const device = fakeDevice(24_000)
  const frames: Uint8Array[] = []
  const audio = await open(frames)
  device.workletPort.hold = true
  device.input(new Float32Array(600).fill(-1))
  audio.setMuted(true)
  expect(device.track.enabled).toBe(false)
  device.input(new Float32Array(960).fill(-1))
  audio.setMuted(false)
  expect(device.track.enabled).toBe(true)
  device.workletPort.deliver()
  device.input(new Float32Array(479).fill(1))
  expect(frames).toHaveLength(0)
  device.input(new Float32Array([1]))
  expect(frames).toEqual([pcm(480, 32767)])
  audio.close()
})

test("capture in flight remains bounded while the page is busy", async () => {
  const device = fakeDevice(24_000)
  const frames: Uint8Array[] = []
  const audio = await open(frames)
  device.workletPort.hold = true
  device.input(new Float32Array(480 * 40))
  expect(device.workletPort.pending).toHaveLength(4)
  device.workletPort.deliver()
  device.input(new Float32Array(480).fill(-1))
  expect(frames).toHaveLength(5)
  expect(frames[4]).toEqual(pcm(480, -32768))
  audio.close()
})

test("mic loss tears down capture, queued playback and timers once without delivering stale input", async () => {
  const device = fakeDevice()
  const frames: Uint8Array[] = []
  const transitions: (string | undefined)[] = []
  let losses = 0
  const audio = await open(frames, () => { losses++ }, (id) => transitions.push(id))
  const track = device.track
  audio.play("speaking", pcm(480))
  device.workletPort.hold = true
  device.input(new Float32Array(960))
  track.readyState = "ended"
  track.dispatchEvent(new Event("ended"))
  device.stream.dispatchEvent(new Event("inactive"))
  device.worklet.dispatchEvent(new Event("processorerror"))
  audio.close()
  device.workletPort.deliver()
  audio.play("following", pcm(480))
  expect(losses).toBe(1)
  expect(track.stopCalls).toBe(1)
  expect(frames).toHaveLength(0)
  expect(transitions).toEqual(["speaking", undefined])
  expect(device.source.disconnectCalls).toBe(1)
  expect(device.worklet.disconnectCalls).toBe(1)
  expect(device.worklet.port.closed).toBe(true)
  expect(device.outputs).toHaveLength(1)
  expect(device.outputs[0]?.stops).toBe(1)
  expect(device.timers.size).toBe(0)
  expect(device.calls.filter((call) => call === "close")).toHaveLength(1)
})

test("failed setup releases the context and every acquired or late microphone track", async () => {
  const device = fakeDevice()
  device.options.moduleError = new Error("worklet unavailable")
  expect(await open([]).catch((error: unknown) => error)).toMatchObject({
    name: "AudioProcessorError", message: "worklet unavailable",
  })
  expect(device.track.stopCalls).toBe(1)
  expect(device.context.state).toBe("closed")

  const late = fakeDevice()
  let allowMicrophone = () => {}
  late.options.resume = () => Promise.reject(new Error("cannot resume"))
  late.options.microphone = () => new Promise((resolve) => { allowMicrophone = () => resolve(late.stream) })
  expect(await open([]).catch((error: unknown) => error)).toMatchObject({
    name: "AudioOutputError", message: "cannot resume",
  })
  expect(late.context.state).toBe("closed")
  expect(late.track.stopCalls).toBe(0)
  allowMicrophone()
  await Promise.resolve()
  expect(late.track.stopCalls).toBe(1)
})

test("abort during the permission prompt closes immediately and never keeps late microphone access", async () => {
  const device = fakeDevice()
  const controller = new AbortController()
  let allowMicrophone = () => {}
  device.options.microphone = () => new Promise((resolve) => { allowMicrophone = () => resolve(device.stream) })
  const opening = open([], undefined, undefined, controller.signal)
  await Promise.resolve()
  controller.abort()
  expect(device.context.state).toBe("closed")
  expect(await opening.catch((error: unknown) => error)).toHaveProperty("name", "AbortError")
  allowMicrophone()
  await Promise.resolve()
  expect(device.track.stopCalls).toBe(1)
  expect(device.source.destination).toBeUndefined()
})

test("interrupt stops locally and counts prior audio plus only the audible part of the current chunk", async () => {
  const device = fakeDevice()
  const transitions: (string | undefined)[] = []
  const audio = await open([], undefined, (id) => transitions.push(id))
  audio.play("one", pcm(480, -32768))
  audio.play("one", pcm(480, 16384))
  expect(audio.activeOutputID).toBe("one")
  expect(device.outputs[0]?.buffer?.sampleRate).toBe(24_000)
  expect(device.outputs[0]?.buffer?.samples[0]).toBe(-1)
  expect(device.outputs[1]?.buffer?.samples[0]).toBe(0.5)
  expect(device.outputs[1]?.startTime).toBeCloseTo((device.outputs[0]?.startTime ?? -1) + 0.02)
  const audible = (device.outputs[1]?.startTime ?? -1) + 0.00502
  device.advance(audible + 0.04, audible)
  device.outputs[0]?.onended?.()
  expect(audio.interrupt()).toEqual({ outputID: "one", playedSamples: 600 })
  expect(device.outputs[1]?.stops).toBe(1)
  expect(device.outputs[1]?.destination).toBeUndefined()
  expect(audio.activeOutputID).toBeUndefined()
  expect(audio.interrupt()).toBeUndefined()
  audio.play("one", pcm(480))
  expect(device.outputs).toHaveLength(2)
  audio.play("two", pcm(480))
  expect(transitions).toEqual(["one", undefined, "two"])
  expect(audio.interrupt()).toEqual({ outputID: "two", playedSamples: 0 })
  audio.close()
})

test("audible drain drives transitions and cumulative accounting survives a gap in the same stream", async () => {
  const device = fakeDevice()
  const transitions: (string | undefined)[] = []
  const audio = await open([], undefined, (id) => transitions.push(id))
  audio.play("same", pcm(480))
  const end = (device.outputs[0]?.startTime ?? -1) + 0.02
  device.advance(end + 0.03, end - 0.001)
  device.outputs[0]?.onended?.()
  expect(audio.activeOutputID).toBe("same")
  device.advance(end + 0.06, end + 0.001)
  expect(audio.activeOutputID).toBeUndefined()
  audio.play("same", pcm(480))
  const next = (device.outputs[1]?.startTime ?? -1) + 0.01001
  device.advance(next + 0.03, next)
  expect(audio.interrupt()).toEqual({ outputID: "same", playedSamples: 720 })
  expect(transitions).toEqual(["same", undefined, "same", undefined])
  audio.close()
})

test("bounds future playback and never advances an interrupted cursor through rejected audio", async () => {
  const device = fakeDevice()
  const audio = await open([])
  audio.play("large", new Uint8Array([1]))
  expect(device.outputs).toHaveLength(0)
  audio.play("large", pcm(24_000 * 20))
  for (let ix = 0; ix < 500; ix++) audio.play("large", pcm(480))
  expect(device.outputs.reduce((sum, output) => sum + (output.buffer?.length ?? 0), 0)).toBeLessThanOrEqual(96_000)
  expect(device.outputs).not.toHaveLength(0)
  const start = device.outputs[0]?.startTime ?? -1
  device.options.outputClock = false
  device.advance(start + 0.045, 0)
  const receipt = audio.interrupt()
  expect(receipt?.outputID).toBe("large")
  expect(receipt?.playedSamples).toBeGreaterThan(0)
  expect(receipt?.playedSamples).toBeLessThan(240)
  expect(device.outputs.every((output) => output.stops === 1 || output.destination === undefined)).toBe(true)
  audio.close()
})

test("interrupt in a network gap retires the audible prefix and keeps the microphone live", async () => {
  const device = fakeDevice()
  const frames: Uint8Array[] = []
  const transitions: (string | undefined)[] = []
  const audio = await open(frames, undefined, id => transitions.push(id))
  audio.play("first", pcm(480))
  const end = (device.outputs[0]?.startTime ?? -1) + 0.02
  device.advance(end + 0.04, end + 0.01)
  device.outputs[0]?.onended?.()
  expect(audio.activeOutputID).toBeUndefined()
  expect(audio.interrupt()).toEqual({ outputID: "first", playedSamples: 480 })
  expect(audio.interrupt()).toBeUndefined()
  audio.play("first", pcm(480))
  expect(device.outputs).toHaveLength(1)
  audio.play("next", pcm(480))
  device.input(new Float32Array(device.context.sampleRate / 50).fill(0.2))
  expect(frames).toHaveLength(1)
  expect(transitions).toEqual(["first", undefined, "next"])
  audio.close()
})
